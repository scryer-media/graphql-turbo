// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{
    sync::Arc,
    time::{Duration, Instant, SystemTime},
};

use futures_util::lock::Mutex;
use serde_core::{Serialize, Serializer, ser::SerializeMap};

use crate::{
    DateTime, QueryPathNode, QueryPathSegment, Response, ServerResult, Value,
    extensions::{
        BoxFuture, EventSharing, Extension, ExtensionContext, ExtensionFactory, NextExecute,
        NextResolve, ResolveInfo,
    },
    value,
};

struct ResolveState {
    path: Vec<String>,
    field_name: String,
    parent_type: String,
    return_type: String,
    start_offset: Duration,
    duration: Duration,
}

impl Serialize for ResolveState {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("path", &self.path)?;
        map.serialize_entry("fieldName", &self.field_name)?;
        map.serialize_entry("parentType", &self.parent_type)?;
        map.serialize_entry("returnType", &self.return_type)?;
        map.serialize_entry("startOffset", &nanoseconds(self.start_offset))?;
        map.serialize_entry("duration", &nanoseconds(self.duration))?;
        map.end()
    }
}

fn nanoseconds(time: Duration) -> u64 {
    u64::try_from(time.as_nanos()).unwrap_or(u64::MAX)
}

/// The time of the clock in UTC. It is `null` for a clock whose year does not have four
/// digits, as RFC 3339 has no text for that.
fn now() -> Option<DateTime> {
    DateTime::try_from(SystemTime::now()).ok()
}

/// Apollo tracing extension for performance tracing
///
/// Apollo Tracing works by including data in the extensions field of the
/// GraphQL response, which is reserved by the GraphQL spec for extra
/// information that a server wants to return. That way, you have access to
/// performance traces alongside the data returned by your query. It's already
/// supported by `Apollo Engine`, and we're excited to see what other kinds of
/// integrations people can build on top of this format.
///
/// It has the first 10,000 resolvers of each response, or fewer if the names in their paths
/// are longer than 4 MiB together. The rest run without being measured, as each one takes
/// about 3 KB until the response is written.
///
/// With the feature `incremental-delivery`, an operation with `@defer` or `@stream` has the
/// resolvers of its first response there. Those of the later ones are not measured.
#[cfg_attr(docsrs, doc(cfg(feature = "apollo_tracing")))]
pub struct ApolloTracing;

impl ExtensionFactory for ApolloTracing {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(ApolloTracingExtension {
            inner: Mutex::new(Inner {
                start_time: now(),
                start: Instant::now(),
                started: 0,
                names: 0,
                resolves: Default::default(),
            }),
        })
    }

    /// Each response has the times of its own resolvers.
    fn event_sharing(&self) -> EventSharing {
        EventSharing::Never
    }
}

/// How many resolvers of a response are measured.
const MAX_RESOLVERS: usize = 10_000;

/// How long the names in the paths of all of them are. The client chooses these, and each
/// resolver has a copy of those around it.
const MAX_NAMES: usize = 4 * 1024 * 1024;

fn names_len(path: &QueryPathNode<'_>) -> usize {
    let mut len = path.field_name().len();
    path.for_each(|segment| {
        if let QueryPathSegment::Name(name) = segment {
            len += name.len();
        }
    });
    len
}

struct Inner {
    start_time: Option<DateTime>,
    /// The same time. What takes how long goes by it, as the clock of the machine may be
    /// set in between.
    start: Instant,
    /// How many resolvers of this response there are so far, up to `MAX_RESOLVERS`.
    started: usize,
    /// How long the names are that these have.
    names: usize,
    resolves: Vec<ResolveState>,
}

struct ApolloTracingExtension {
    inner: Mutex<Inner>,
}

impl Extension for ApolloTracingExtension {
    fn execute<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        operation_name: Option<&'a str>,
        next: NextExecute<'a>,
    ) -> BoxFuture<'a, Response> {
        Box::pin(async move {
            {
                let mut inner = self.inner.lock().await;
                inner.start_time = now();
                inner.start = Instant::now();
                inner.started = 0;
                inner.names = 0;
                inner.resolves.clear();
            }
            let resp = next.run(ctx, operation_name).await;

            let mut inner = self.inner.lock().await;
            let (end_time, duration) = (now(), inner.start.elapsed());
            // Nor is what is resolved after the response, for `@defer` and `@stream`.
            inner.started = MAX_RESOLVERS;
            // A subscription has the same extension for the next response.
            let mut resolves = std::mem::take(&mut inner.resolves);
            resolves.sort_by_key(|resolve| resolve.start_offset);
            resp.extension(
                "tracing",
                value!({
                    "version": 1,
                    "startTime": inner.start_time,
                    "endTime": end_time,
                    "duration": nanoseconds(duration),
                    "execution": {
                        "resolvers": resolves
                    }
                }),
            )
        })
    }

    fn resolve<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        info: ResolveInfo<'a>,
        next: NextResolve<'a>,
    ) -> BoxFuture<'a, ServerResult<Option<Value>>> {
        Box::pin(async move {
            let started = {
                let mut inner = self.inner.lock().await;
                let mut measured = inner.started < MAX_RESOLVERS;
                if measured {
                    inner.names += names_len(info.path_node);
                    measured = inner.names <= MAX_NAMES;
                    // It stops at the first that there is no room for.
                    inner.started = if measured {
                        inner.started + 1
                    } else {
                        MAX_RESOLVERS
                    };
                }
                measured.then_some(inner.start)
            };
            let Some(started) = started else {
                return next.run(ctx, info).await;
            };
            let path = info.path_node.to_string_vec();
            let field_name = info.path_node.field_name().to_string();
            let parent_type = info.parent_type.to_string();
            let return_type = info.return_type.to_string();
            let start = Instant::now();

            let res = next.run(ctx, info).await;
            let duration = start.elapsed();

            self.inner.lock().await.resolves.push(ResolveState {
                path,
                field_name,
                parent_type,
                return_type,
                start_offset: start.duration_since(started),
                duration,
            });
            res
        })
    }
}

#[cfg(test)]
mod tests {
    use futures_util::{Stream, StreamExt, stream};

    use super::*;
    use crate::{EmptyMutation, Object, Schema, Subscription};

    struct Item;

    #[Object(internal)]
    impl Item {
        async fn id(&self) -> i32 {
            1
        }
    }

    struct Query;

    #[Object(internal)]
    impl Query {
        async fn items(&self, count: usize) -> Vec<Item> {
            (0..count).map(|_| Item).collect()
        }
    }

    struct Events;

    #[Subscription(internal)]
    impl Events {
        async fn item(&self) -> impl Stream<Item = Item> {
            stream::iter([Item, Item, Item])
        }
    }

    fn resolvers(response: &Response) -> usize {
        let Some(Value::Object(tracing)) = response.extensions.get("tracing") else {
            panic!("no tracing");
        };
        let Some(Value::Object(execution)) = tracing.get("execution") else {
            panic!("no execution");
        };
        match execution.get("resolvers") {
            Some(Value::List(resolvers)) => resolvers.len(),
            _ => panic!("no resolvers"),
        }
    }

    #[tokio::test]
    async fn a_response_has_its_own_resolvers_and_not_all_of_them() {
        let schema = Schema::build(Query, EmptyMutation, Events)
            .extension(ApolloTracing)
            .finish()
            .unwrap();
        let few = schema.execute("{ items(count: 10) { id } }").await;
        // The list, its items and their fields.
        assert_eq!(resolvers(&few), 21);
        let many = schema.execute("{ items(count: 6000) { id } }").await;
        assert!(many.errors.is_empty());
        assert_eq!(resolvers(&many), MAX_RESOLVERS);

        let events = schema.execute_stream("subscription { item { id } }");
        let events: Vec<_> = events.collect().await;
        let each: Vec<_> = events.iter().map(resolvers).collect();
        assert_eq!(each.len(), 3);
        assert!(each.iter().all(|count| *count == each[0]), "{each:?}");
    }

    #[tokio::test]
    async fn the_times_are_those_of_the_clock_in_utc() {
        let schema = Schema::build(Query, EmptyMutation, Events)
            .extension(ApolloTracing)
            .finish()
            .unwrap();
        let before = now();
        let response = schema.execute("{ items(count: 1) { id } }").await;
        let after = now();
        let Some(Value::Object(tracing)) = response.extensions.get("tracing") else {
            panic!("no tracing");
        };
        let [start, end] = ["startTime", "endTime"].map(|name| match tracing.get(name) {
            Some(Value::String(text)) => {
                assert!(text.ends_with('Z'), "{text}");
                Some(DateTime::parse(text).unwrap())
            }
            other => panic!("{name}: {other:?}"),
        });
        assert!(before <= start && start <= end && end <= after);
    }

    #[cfg(feature = "incremental-delivery")]
    #[tokio::test]
    async fn the_first_response_has_what_it_resolved() {
        let schema = Schema::build(Query, EmptyMutation, Events)
            .extension(ApolloTracing)
            .finish()
            .unwrap();
        let query = "{ items(count: 10) { __typename ... @defer { id } } }";
        let request = crate::Request::new(query).accept_parts();
        let all: Vec<_> = schema.execute_stream(request).collect().await;
        let whole = schema.execute("{ items(count: 10) { __typename } }").await;
        assert_eq!(resolvers(&all[0]), resolvers(&whole));
        assert!(all.len() > 1);
        assert!(all[1..].iter().all(|later| later.extensions.is_empty()));
    }
}
