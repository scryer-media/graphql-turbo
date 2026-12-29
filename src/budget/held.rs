// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What a request holds while it waits, each kind counted where it is taken and given back.
//!
//! These are the memory that its objects have, and the input values that its resolvers have.
//! One task calls the resolvers of a request, one after the other. So the values that one
//! reads count on from what those hold that wait, and nothing has to be done for one that
//! returns at once: the next one that reads something starts at the same number again. Only
//! what a resolver holds that has to wait is added to it, and given back once its future is
//! dropped.

use std::sync::atomic::Ordering;

use super::{Batch, Counters, Requested};
use crate::validation::Limits;

/// What is counted as one.
pub(super) const PART: usize = 256;

/// What an object takes to wait, see [`Requested::hold`]. It is to be given back.
#[derive(Debug, Default)]
#[must_use]
pub(crate) struct Held(u16);

/// The same for many objects at once, or for a list. It is given back when this is dropped.
#[cfg(feature = "incremental-delivery")]
pub(crate) struct HeldMemory<'a> {
    requested: &'a Requested,
    parts: u32,
}

#[cfg(feature = "incremental-delivery")]
impl Drop for HeldMemory<'_> {
    fn drop(&mut self) {
        self.requested.held.fetch_sub(self.parts, Ordering::Relaxed);
    }
}

impl Requested {
    /// Counts what an object takes to wait, which is there until it is done. That is
    /// before it has it.
    ///
    /// Many can wait inside of each other while only one of them counts as waiting. So
    /// once they have as much as they may, no further item of a list or field of an object
    /// is begun next to one that waits, and an object that goes on takes as little as it
    /// can. What they wrote so far counts for the response.
    #[inline]
    pub(crate) fn hold(&self, bytes: usize) -> Held {
        // One with so many fields that they do not fit counts for as many as do.
        let parts = u16::try_from(bytes.div_ceil(PART)).unwrap_or(u16::MAX);
        self.held.fetch_add(parts.into(), Ordering::Relaxed);
        Held(parts)
    }

    #[cfg(feature = "incremental-delivery")]
    pub(crate) fn hold_all(&self, bytes: usize) -> HeldMemory<'_> {
        // This is far more than there can be.
        let parts = u32::try_from(bytes.div_ceil(PART)).unwrap_or(u32::MAX / 2);
        self.held.fetch_add(parts, Ordering::Relaxed);
        HeldMemory {
            requested: self,
            parts,
        }
    }

    /// Counts more for an object that is there already.
    #[cfg(feature = "incremental-delivery")]
    pub(crate) fn hold_more(&self, held: &mut Held, bytes: usize) {
        let mut more = self.hold(bytes);
        let parts = held.0.saturating_add(more.0);
        more.0 -= parts - held.0;
        held.0 = parts;
        self.let_go(&mut more);
    }

    #[inline]
    pub(crate) fn let_go(&self, held: &mut Held) {
        let Held(parts) = std::mem::take(held);
        self.held.fetch_sub(parts.into(), Ordering::Relaxed);
    }

    /// How many parts are held now.
    #[inline]
    pub(crate) fn held(&self) -> u32 {
        self.held.load(Ordering::Relaxed)
    }

    /// Counts what the other operations of its connection hold, while it runs.
    #[inline]
    pub(super) fn hold_others(&self, parts: u32) {
        self.held.fetch_add(parts, Ordering::Relaxed);
    }

    #[inline]
    pub(super) fn let_go_others(&self, parts: u32) {
        self.held.fetch_sub(parts, Ordering::Relaxed);
    }

    /// Whether they may have so much more, and are not to do with less after that.
    #[cfg(feature = "incremental-delivery")]
    pub(crate) fn has_room_for(&self, bytes: usize, limits: &Limits) -> bool {
        let held = (self.held() as usize).saturating_add(bytes.div_ceil(PART));
        held < limits.held / PART
    }

    /// Whether the objects that wait have as much as they may.
    #[inline]
    pub(crate) fn holds_enough(&self, limits: &Limits) -> bool {
        self.held() as usize >= limits.held / PART
    }
}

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

    /// Counts some that are read, if as many were there before. Otherwise nothing is counted,
    /// and [`Values::add`](super::Values::add) says whether there may be as many. That is so
    /// for each of a batch. The first that a resolver reads count on from what the others
    /// hold, as after [`Counters::begin_values`].
    #[inline]
    pub(crate) fn add_as_before<const FIRST: bool>(&self, count: usize) -> bool {
        let before = if FIRST {
            &self.held_values
        } else {
            &self.values
        };
        let values = before.load(Ordering::Relaxed).saturating_add(count);
        let is_sure = values <= self.sure_values.load(Ordering::Relaxed);
        if is_sure {
            self.values.store(values, Ordering::Relaxed);
        }
        is_sure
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_held_counts_until_it_is_given_back() {
        let requested = Requested::default();
        let limits = Limits {
            held: 1024,
            ..Limits::default()
        };
        let mut all: Vec<_> = [1, 256, 257].map(|bytes| requested.hold(bytes)).into();
        assert!(requested.holds_enough(&limits));
        requested.let_go(&mut all[0]);
        assert!(!requested.holds_enough(&limits));
        let mut large = requested.hold(usize::MAX);
        assert!(requested.holds_enough(&limits));
        for held in all.iter_mut().chain([&mut large]) {
            requested.let_go(held);
        }
        assert_eq!(requested.held.load(Ordering::Relaxed), 0);
    }
}

#[cfg(all(test, feature = "resolvers"))]
mod value_tests {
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

        async fn lent(&self, ctx: &Context<'_>, #[graphql(default)] text: &str) -> Option<usize> {
            turn().await;
            // The most is what each of the ten holds with a list and a text, and the text of
            // the last one.
            let held = ctx.query_env.held_values()[0];
            assert!(held <= 10 * 5, "{held}");
            Some(text.len())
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
            // What the one before read is not of the text after it.
            "now(of: $of) lent",
            "now(of: $of) lent(text: \"a\") later(of: $of)",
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
