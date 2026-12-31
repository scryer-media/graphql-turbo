// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::sync::{Arc, Mutex, PoisonError};

use futures_util::{FutureExt, StreamExt, TryFutureExt, stream::BoxStream};

use crate::{
    Response, ServerError, ValidationResult,
    extensions::{
        BoxFuture, EventSharing, Extension, ExtensionContext, ExtensionFactory, NextRequest,
        NextSubscribe, NextValidation,
    },
    value,
};

/// Analyzer extension
///
/// This extension will output the `analyzer` field containing `complexity` and
/// `depth` in the response extension of each query and mutation, and in that of the first
/// event of each subscription.
pub struct Analyzer;

impl ExtensionFactory for Analyzer {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(AnalyzerExtension::default())
    }

    fn event_sharing(&self) -> EventSharing {
        EventSharing::WithoutResolve
    }
}

#[derive(Default)]
struct AnalyzerExtension {
    /// What the next response has.
    analysis: Arc<Mutex<Option<ValidationResult>>>,
}

fn with_analysis(analysis: &Mutex<Option<ValidationResult>>, response: Response) -> Response {
    let analysis = analysis
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take();
    match analysis {
        Some(ValidationResult {
            complexity, depth, ..
        }) => response.extension(
            "analyzer",
            value!({ "complexity": complexity, "depth": depth }),
        ),
        None => response,
    }
}

impl Extension for AnalyzerExtension {
    fn request<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        next: NextRequest<'a>,
    ) -> BoxFuture<'a, Response> {
        let response = next.run(ctx);
        Box::pin(response.map(|response| with_analysis(&self.analysis, response)))
    }

    fn subscribe<'s>(
        &self,
        ctx: &ExtensionContext<'_>,
        stream: BoxStream<'s, Response>,
        next: NextSubscribe<'_>,
    ) -> BoxStream<'s, Response> {
        let analysis = self.analysis.clone();
        let stream = next.run(ctx, stream);
        Box::pin(stream.map(move |response| with_analysis(&analysis, response)))
    }

    fn validation<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        next: NextValidation<'a>,
    ) -> BoxFuture<'a, Result<ValidationResult, Vec<ServerError>>> {
        let validation = next.run(ctx);
        Box::pin(validation.inspect_ok(|result| {
            let mut analysis = self.analysis.lock().unwrap_or_else(PoisonError::into_inner);
            *analysis = Some(*result);
        }))
    }

    fn has_resolve(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use crate::*;

    struct Query;

    #[derive(Copy, Clone)]
    struct MyObj;

    #[Object(internal)]
    impl MyObj {
        async fn value(&self) -> i32 {
            1
        }

        async fn obj(&self) -> MyObj {
            MyObj
        }
    }

    #[Object(internal)]
    impl Query {
        async fn value(&self) -> i32 {
            1
        }

        async fn obj(&self) -> MyObj {
            MyObj
        }

        #[graphql(complexity = "count * child_complexity")]
        async fn objs(&self, count: usize) -> Vec<MyObj> {
            vec![MyObj; count]
        }
    }

    #[tokio::test]
    async fn analyzer() {
        let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
            .extension(extensions::Analyzer)
            .finish()
            .unwrap();

        let res = schema
            .execute(
                r#"{
            value obj {
                value obj {
                    value
                }
            }
            objs(count: 10) { value }
        }"#,
            )
            .await
            .into_result()
            .unwrap()
            .extensions
            .remove("analyzer");
        assert_eq!(
            res,
            Some(value!({
                "complexity": 5 + 10,
                "depth": 3,
            }))
        );
    }

    #[tokio::test]
    async fn a_subscription_is_analyzed_once() {
        use futures_util::{StreamExt, stream};

        struct Subscription;

        #[Subscription(internal)]
        impl Subscription {
            #[graphql(complexity = 7)]
            async fn ticks(&self) -> impl futures_util::Stream<Item = i32> {
                stream::iter([1, 2])
            }
        }

        let schema = Schema::build(Query, EmptyMutation, Subscription)
            .extension(extensions::Analyzer)
            .finish()
            .unwrap();
        let of_all = |query| {
            let responses = schema.execute_stream(query);
            responses.map(|mut it| it.extensions.remove("analyzer"))
        };
        let costs = value!({ "complexity": 7, "depth": 1 });
        let ticks = of_all("subscription { ticks }").collect::<Vec<_>>().await;
        assert_eq!(ticks, [Some(costs), None]);
        let costs = value!({ "complexity": 1, "depth": 1 });
        let value = of_all("{ value }").collect::<Vec<_>>().await;
        assert_eq!(value, [Some(costs)]);
    }
}
