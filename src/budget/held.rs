// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The input values that resolvers hold while they wait.
//!
//! One task calls the resolvers of a request, one after the other. So what one reads counts
//! on from what those hold that wait, and nothing has to be done for one that returns at once:
//! the next one that reads something starts at the same number again. Only what a resolver
//! holds that has to wait is added to it, and given back once its future is dropped.

use std::sync::atomic::Ordering;

use super::{Batch, Counters};

/// What a resolver holds that has to wait, until this is dropped.
pub(crate) struct HeldValues<'a> {
    counters: &'a Counters,
    batch: Option<&'a Batch>,
    count: usize,
}

impl Counters {
    /// Whoever reads arguments next holds none yet.
    #[inline]
    pub(crate) fn begin_values(&self) {
        let held = self.held_values.load(Ordering::Relaxed);
        self.values.store(held, Ordering::Relaxed);
    }

    /// Adds what was read since [`Counters::begin_values`] to what is held.
    fn hold_values(&self, batch: Option<&Batch>) -> usize {
        let values = self.values.load(Ordering::Relaxed);
        let held = self.held_values.load(Ordering::Relaxed);
        let count = values.saturating_sub(held);
        self.held_values.store(held + count, Ordering::Relaxed);
        if let Some(batch) = batch {
            let held = &batch.values.held;
            held.fetch_add(count, Ordering::Relaxed);
        }
        count
    }
}

#[cfg(test)]
impl Counters {
    pub(crate) fn held_values(&self) -> usize {
        self.held_values.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
impl Batch {
    pub(crate) fn held_values(&self) -> usize {
        self.values.held.load(Ordering::Relaxed)
    }
}

impl<'a> HeldValues<'a> {
    /// What was read since [`Counters::begin_values`], for as long as there is what this
    /// gives.
    pub(crate) fn new(counters: &'a Counters, batch: Option<&'a Batch>) -> Self {
        let count = counters.hold_values(batch);
        Self {
            counters,
            batch,
            count,
        }
    }

    pub(crate) const fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Does something that may read more, which counts for this then.
    pub(crate) fn during<T>(&mut self, step: impl FnOnce() -> T) -> T {
        self.counters.begin_values();
        let done = step();
        self.count += self.counters.hold_values(self.batch);
        done
    }
}

impl Drop for HeldValues<'_> {
    fn drop(&mut self) {
        let held = self.counters.held_values.load(Ordering::Relaxed);
        let left = held.saturating_sub(self.count);
        self.counters.held_values.store(left, Ordering::Relaxed);
        if let Some(batch) = self.batch {
            let held = &batch.values.held;
            held.fetch_sub(self.count, Ordering::Relaxed);
        }
    }
}

#[cfg(all(test, feature = "resolvers"))]
mod tests {
    use std::{panic::AssertUnwindSafe, sync::Arc};

    use futures_util::{FutureExt, StreamExt, future::BoxFuture, stream};

    use super::*;
    use crate::{
        BatchRequest, BatchResponse, Context, Error, Object, Request, Response, Result, Schema,
        SchemaBuilder, ServerResult, Subscription, Value,
        extensions::{Extension, ExtensionContext, ExtensionFactory, NextResolve, ResolveInfo},
        value,
    };

    struct Query;

    struct Row {
        id: i32,
    }

    async fn turn() {
        tokio::task::yield_now().await;
    }

    /// For as long as nobody asks for more.
    async fn forever() {
        std::future::pending().await
    }

    #[Object(crate = "crate")]
    impl Row {
        async fn id(&self) -> i32 {
            self.id
        }

        async fn now(&self, of: Vec<i32>) -> usize {
            of.len()
        }

        async fn later(&self, of: Vec<i32>) -> usize {
            turn().await;
            of.len()
        }

        async fn fails(&self, of: Vec<i32>) -> Result<Option<usize>> {
            turn().await;
            Err(Error::new(format!("{}", of.len())))
        }

        async fn panics(&self, of: Vec<i32>) -> Option<usize> {
            turn().await;
            assert!(of.is_empty(), "it is to panic");
            None
        }

        async fn never(&self, of: Vec<i32>) -> usize {
            forever().await;
            of.len()
        }

        /// Ends the object, and all that waits in it.
        async fn ends(&self) -> Result<usize> {
            turn().await;
            Err(Error::new("no"))
        }

        #[graphql(guard = "Has(of.len())")]
        async fn guarded(&self, of: Vec<i32>) -> Option<usize> {
            turn().await;
            Some(of.len())
        }
    }

    struct Has(usize);

    impl crate::Guard for Has {
        async fn check(&self, _: &Context<'_>) -> Result<()> {
            turn().await;
            if self.0 > 2 {
                return Err(Error::new("no"));
            }
            Ok(())
        }
    }

    #[Object(crate = "crate")]
    impl Query {
        async fn rows(&self, count: i32) -> Vec<Option<Row>> {
            (0..count).map(|id| Some(Row { id })).collect()
        }
    }

    /// Its fields run one after the other.
    struct Mutation;

    #[Object(crate = "crate")]
    impl Mutation {
        async fn rows(&self, count: i32) -> Vec<Option<Row>> {
            (0..count).map(|id| Some(Row { id })).collect()
        }

        /// What resolvers hold now, of the request and of its batch.
        async fn held(&self, ctx: &Context<'_>) -> Vec<usize> {
            ctx.query_env.held_values()
        }
    }

    struct Events;

    #[Subscription(crate = "crate")]
    impl Events {
        async fn rows(&self, of: Vec<i32>) -> impl futures_util::Stream<Item = Event> {
            stream::iter(of).map(|count| Event { count })
        }
    }

    struct Event {
        count: i32,
    }

    #[Object(crate = "crate")]
    impl Event {
        async fn rows(&self) -> Vec<Option<Row>> {
            (0..self.count).map(|id| Some(Row { id })).collect()
        }
    }

    /// Makes an error of a panic.
    struct Catches;

    impl ExtensionFactory for Catches {
        fn create(&self) -> Arc<dyn Extension> {
            Arc::new(Self)
        }
    }

    impl Extension for Catches {
        fn resolve<'a>(
            &'a self,
            ctx: &'a ExtensionContext<'_>,
            info: ResolveInfo<'a>,
            next: NextResolve<'a>,
        ) -> BoxFuture<'a, ServerResult<Option<Value>>> {
            let run = AssertUnwindSafe(next.run(ctx, info)).catch_unwind();
            Box::pin(async { run.await.unwrap_or(Ok(None)) })
        }
    }

    fn build() -> SchemaBuilder<Query, Mutation, Events> {
        Schema::build(Query, Mutation, Events)
    }

    /// What is held once the field was resolved for so many rows, alone and in a batch.
    async fn left(schema: &Schema<Query, Mutation, Events>, field: &str, rows: usize) {
        let query =
            format!("mutation($of: [Int!]!) {{ rows(count: {rows}) {{ id {field} }} held }}");
        let request = || {
            let variables = value!({ "of": [1, 2, 3] });
            Request::new(&query).variables(crate::Variables::from_value(variables))
        };
        let held = |response: &Response| {
            let data = serde_json::to_string(&response.data).unwrap();
            let held = data.rsplit_once(r#""held":"#);
            held.unwrap_or_else(|| panic!("{field}: {response:?}"))
                .1
                .to_owned()
        };
        assert_eq!(held(&schema.execute(request()).await), "[0]}", "{field}");
        let batch = BatchRequest::Batch(vec![request()]);
        let BatchResponse::Batch(responses) = schema.execute_batch(batch).await else {
            panic!("no batch");
        };
        assert_eq!(held(&responses[0]), "[0,0]}", "{field}");
    }

    #[tokio::test]
    async fn nothing_is_held_once_the_resolvers_are_done() {
        let schema = build().finish().unwrap();
        for field in [
            "now(of: $of)",
            "later(of: $of)",
            "fails(of: $of)",
            "guarded(of: [1, 2]) now(of: $of)",
            // The guard refuses these.
            "guarded(of: $of)",
            // This is dropped while it waits.
            "never(of: $of) ends",
            "a: later(of: $of) b: later(of: $of) now(of: $of)",
        ] {
            left(&schema, field, 10).await;
        }
        // Some of them are refused.
        let small = build().limit_input_values(10).finish().unwrap();
        left(&small, "later(of: $of)", 100).await;
    }

    #[tokio::test]
    async fn nothing_is_held_after_a_panic() {
        let schema = build().extension(Catches).finish().unwrap();
        left(&schema, "panics(of: $of)", 10).await;
    }

    /// More than wait at once.
    #[tokio::test]
    async fn a_hundred_thousand_fields_leave_nothing() {
        let schema = build().limit_waiting(1_000).finish().unwrap();
        left(&schema, "later(of: $of)", 100_000).await;
    }

    /// An event has what the one before it held, which was dropped.
    #[tokio::test]
    async fn an_event_starts_with_nothing_held() {
        let schema = build().limit_input_values(200).finish().unwrap();
        let query =
            "subscription { rows(of: [50, 50, 50]) { rows { later(of: [1, 2, 3]) ends } } }";
        let events = schema.execute_stream(query).collect::<Vec<_>>().await;
        assert_eq!(events.len(), 3);
        for event in events {
            assert_eq!(event.errors.len(), 50);
            assert!(event.errors.iter().all(|err| err.message == "no"));
        }
    }

    #[test]
    fn what_is_read_later_is_held_as_well() {
        let (counters, batch) = (Counters::default(), Batch::default());
        let add = |count| counters.values.fetch_add(count, Ordering::Relaxed);
        let held = || {
            let own = counters.held_values.load(Ordering::Relaxed);
            assert_eq!(batch.values.held.load(Ordering::Relaxed), own);
            own
        };
        counters.begin_values();
        add(3);
        let mut first = HeldValues::new(&counters, Some(&batch));
        assert_eq!(held(), 3);
        counters.begin_values();
        add(4);
        let second = HeldValues::new(&counters, Some(&batch));
        assert_eq!(held(), 7);
        first.during(|| add(5));
        assert_eq!(held(), 12);
        // One that returned at once.
        counters.begin_values();
        add(100);
        drop(first);
        assert_eq!(held(), 4);
        counters.begin_values();
        assert!(HeldValues::new(&counters, Some(&batch)).is_empty());
        drop(second);
        assert_eq!(held(), 0);
    }
}
