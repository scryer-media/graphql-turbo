// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What a request has used up of what a schema lets it use.

mod response;

use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

use graphql_turbo_value::{Value as InputValue, Variables};

pub(crate) use self::response::{Answer, CHARGED_ALONE, CHARGED_AT_ONCE, Kept, Noted};
use crate::{ErrorCode, Pos, ServerError, ServerResult, Value, error::InputErrorParts};

/// What only the requests of a batch count together.
#[derive(Debug, Default)]
pub(crate) struct Batch {
    pub(crate) spent: Spent,
    /// The selections of the operations.
    selections: AtomicUsize,
    /// The items of the documents that were parsed.
    items: AtomicUsize,
}

/// Counts for one request, or for all requests of a batch together.
#[derive(Debug, Default)]
pub(crate) struct Spent {
    /// How long the response is, with its errors.
    bytes: AtomicUsize,
    /// The errors of fields. More than fit here do not fit in memory.
    errors: AtomicU32,
    /// How many fields and items wait for something, see [`Waits`].
    pending: AtomicU32,
    /// The input values that were read, see [`Values`].
    values: AtomicUsize,
    /// How many of these are there because the request has them itself, without those
    /// of its variables unless it is in a batch.
    own_values: AtomicUsize,
    /// Those of its variables, once it matters how many these are. 0 until then.
    variables: AtomicUsize,
    /// How much memory it asked for because others like it took so much, see
    /// [`Self::takes_ahead`]. It takes no more than fits here.
    ahead: AtomicU32,
    /// How many selections its resolvers looked at, see [`Self::add_looked_at`]. It stays
    /// at the most that fits here.
    looked_at: AtomicU32,
}

/// The most memory that a request takes for no other reason than that others like it took
/// as much, beyond what it has in its response so far. There is no more than a little
/// for each object of a query, but a short query can have thousands of them.
const AHEAD: usize = 1024 * 1024;

impl Batch {
    /// Counts the selections of a request of a batch, which keeps the limit itself.
    pub(crate) fn add_selections(&self, count: usize, limit: usize) -> ServerResult<()> {
        let before = self.selections.fetch_add(count, Ordering::Relaxed);
        if before.saturating_add(count) <= limit {
            return Ok(());
        }
        Err(ServerError::coded(
            ErrorCode::TooManySelections,
            format!("The requests of the batch have more than `{limit}` selections with their fragments written out"),
            None,
        )
        .with_limit(limit, None))
    }

    /// How many items a document may have, if one may have so many without the others.
    pub(crate) fn items_left(&self, limit: usize) -> usize {
        limit.saturating_sub(self.items.load(Ordering::Relaxed))
    }

    pub(crate) fn add_items(&self, count: usize) {
        self.items.fetch_add(count, Ordering::Relaxed);
    }
}

impl Spent {
    /// Counts all but one of the `waiting` that wait together, of which `counted` are
    /// already. Returns how many are then, for [`Self::remove_others`].
    #[inline(never)]
    pub(crate) fn count_others(&self, counted: u32, waiting: u32) -> u32 {
        let others = waiting.saturating_sub(1);
        if others < counted {
            self.pending.fetch_sub(counted - others, Ordering::Relaxed);
        } else {
            self.pending.fetch_add(others - counted, Ordering::Relaxed);
        }
        others
    }

    /// Whether another field or item may be begun next to one that waits.
    #[inline]
    pub(crate) fn has_room(&self) -> bool {
        self.pending.load(Ordering::Relaxed) < PENDING_AT_ONCE
    }

    #[inline]
    pub(crate) fn remove_others(&self, counted: u32) {
        if counted > 0 {
            self.pending.fetch_sub(counted, Ordering::Relaxed);
        }
    }

    /// Memory of this size that the request has no use for yet, or of the `least` size if
    /// it took too much of it already.
    #[inline]
    pub(crate) fn take_ahead(&self, size: usize, least: usize) -> Ahead {
        if size <= least || self.takes_ahead(size) {
            Ahead(size)
        } else {
            Ahead(least)
        }
    }

    fn takes_ahead(&self, size: usize) -> bool {
        let ahead = self.ahead.load(Ordering::Relaxed);
        let most = AHEAD.saturating_add(self.bytes.load(Ordering::Relaxed));
        let size = u32::try_from(size).ok();
        let Some(after) = size.and_then(|size| ahead.checked_add(size)) else {
            return false;
        };
        let takes = after as usize <= most;
        if takes {
            self.ahead.fetch_add(after - ahead, Ordering::Relaxed);
        }
        takes
    }

    /// Notes what a request has itself, for each of the steps that reads it: the
    /// check of the variables, the validation, and the fields. To read it once takes
    /// no more than the request.
    ///
    /// The variables are only counted for a batch. Otherwise the [`Values`] have them,
    /// as hardly any request gets as far as the limit without them.
    // Without a batch it is one addition, which takes less than a call.
    #[inline]
    pub(crate) fn add_own_values(&self, query_bytes: u32, batched: Option<&Variables>) {
        // A value takes at least one byte there.
        let mut own = query_bytes as usize;
        if let Some(variables) = batched {
            own = own.saturating_add(weight_of_all(variables));
        }
        self.own_values.fetch_add(own, Ordering::Relaxed);
    }
}

/// How many fields and items of a request wait at once, or of a batch of them. Items of
/// lists and fields of objects that come after them are not begun before some of these are
/// there. Each list and each object has one that waits even so, or it would not go on.
const PENDING_AT_ONCE: u32 = 16 * 1024;

/// How many items of a list wait, or fields of an object. The request counts them too,
/// until they are done or this is dropped.
pub(crate) struct Waits<'a> {
    spent: &'a Spent,
    count: u32,
}

impl<'a> Waits<'a> {
    pub(crate) const fn new(spent: &'a Spent) -> Self {
        Self { spent, count: 0 }
    }

    /// Whether none of them waits.
    #[inline]
    pub(crate) const fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Whether another one may be begun.
    #[inline]
    pub(crate) fn has_room(&self) -> bool {
        self.count == 0 || self.spent.has_room()
    }

    /// One more waits.
    #[inline]
    pub(crate) fn add(&mut self) {
        self.count += 1;
        self.spent.pending.fetch_add(1, Ordering::Relaxed);
    }

    /// One of them is done.
    #[inline]
    pub(crate) fn remove(&mut self) {
        self.count -= 1;
        self.spent.pending.fetch_sub(1, Ordering::Relaxed);
    }

    /// Counts those that wait together with one that is counted already, or that has
    /// nothing to be counted for: all but one of `count`. They count until this is
    /// dropped.
    #[inline]
    pub(crate) fn add_others(&mut self, count: usize) {
        // More do not fit in memory.
        let count = u32::try_from(count).unwrap_or(u32::MAX);
        if count.saturating_sub(1) > self.count {
            self.count = self.spent.count_others(self.count, count);
        }
    }
}

impl Drop for Waits<'_> {
    #[inline]
    fn drop(&mut self) {
        self.spent.remove_others(self.count);
    }
}

/// Room that a request has for a text or for futures before it has a use for it, see
/// [`Spent::take_ahead`].
#[derive(Copy, Clone, Debug)]
pub(crate) struct Ahead(usize);

impl Ahead {
    pub(crate) const NONE: Self = Self(0);

    #[cfg(test)]
    pub(crate) const fn of(size: usize) -> Self {
        Self(size)
    }

    #[inline]
    pub(crate) const fn size(self) -> usize {
        self.0
    }
}

/// Says that what is done for the validation of a document was counted.
#[derive(Copy, Clone, Debug)]
pub(crate) struct Stepped(());

impl Stepped {
    /// For what is done once at most for each thing in a document.
    pub(crate) const ONCE: Self = Self(());
}

/// How many steps of one kind the validation of a document may still take. One task
/// validates a document, so these are plain numbers.
#[derive(Clone, Debug, Default)]
pub(crate) struct Steps {
    left: usize,
    /// Whether there were too few left, and so there are none any more.
    is_exhausted: bool,
}

impl Steps {
    pub(crate) const fn new(most: usize) -> Self {
        Self {
            left: most,
            is_exhausted: false,
        }
    }

    /// Uses up some of them, if there are as many.
    #[inline]
    pub(crate) fn take(&mut self, steps: usize) -> Option<Stepped> {
        match self.left.checked_sub(steps) {
            Some(left) => self.left = left,
            None => self.is_exhausted = true,
        }
        (!self.is_exhausted).then_some(Stepped(()))
    }

    pub(crate) const fn left(&self) -> usize {
        self.left
    }

    pub(crate) const fn is_exhausted(&self) -> bool {
        self.is_exhausted
    }
}

/// How much was gone through for the operations of a document, which can all lead to the
/// same fragments. A document with one operation needs one step for each thing in it.
#[derive(Debug, Default)]
pub(crate) struct Walked(usize);

impl Walked {
    const MIN: usize = 1_000_000;
    const PER_ENTRY: usize = 8;

    /// Lets another operation be gone through, unless it was too much already for a
    /// document that has so many `entries`.
    #[inline]
    pub(crate) fn go_on(&self, entries: usize) -> Option<Stepped> {
        let most = Self::MIN.saturating_add(Self::PER_ENTRY.saturating_mul(entries));
        (self.0 <= most).then_some(Stepped(()))
    }

    #[inline]
    pub(crate) fn add(&mut self, steps: usize) {
        self.0 += steps;
    }

    pub(crate) const fn steps(&self) -> usize {
        self.0
    }
}

/// Counts the input values that are read. A value of a variable is copied wherever
/// the variable is, a literal for each object whose field has it, and an input object
/// has room for all fields of its type, so there can be a lot more of them than the
/// request has.
#[derive(Copy, Clone)]
pub(crate) struct Values<'a> {
    /// `None` if nothing is counted.
    spent: Option<&'a Spent>,
    limit: usize,
    /// The variables of the request if it is not in a batch, for which
    /// [`Spent::add_own_values`] did not count them.
    variables: Option<&'a Variables>,
}

/// Says that the [`Values`] have counted what is read. What copies a value, or makes room
/// for one, asks for it. It is for a whole value, so it can be used for each part of it.
#[derive(Copy, Clone, Debug)]
#[must_use]
pub(crate) struct Charged(());

impl Charged {
    /// For what no request has a say in, and for what was counted in another step. That
    /// is said at each use.
    pub(crate) const ELSEWHERE: Self = Self(());

    #[inline]
    pub(crate) fn copy(self, value: &Value) -> Value {
        value.clone()
    }
}

impl<'a> Values<'a> {
    pub(crate) const UNCOUNTED: Self = Self {
        spent: None,
        limit: usize::MAX,
        variables: None,
    };

    pub(crate) fn new(spent: &'a Spent, limit: usize, variables: Option<&'a Variables>) -> Self {
        Self {
            spent: Some(spent),
            limit,
            variables,
        }
    }

    /// Counts some that are read, if there may be as many. However few they are, they may
    /// be read for each of a lot of objects.
    // This is all there is for most arguments, so it is where they are read.
    #[inline]
    pub(crate) fn add(self, count: usize) -> Option<Charged> {
        let Some(spent) = self.spent else {
            return Some(Charged(()));
        };
        let values = if self.variables.is_some() {
            // One task reads all values of a request that is not in a batch.
            let values = spent.values.load(Ordering::Relaxed).saturating_add(count);
            spent.values.store(values, Ordering::Relaxed);
            values
        } else {
            spent
                .values
                .fetch_add(count, Ordering::Relaxed)
                .saturating_add(count)
        };
        (values <= self.limit || !self.is_beyond_own(spent, values)).then_some(Charged(()))
    }

    #[inline]
    pub(crate) fn is_used_up(self) -> bool {
        self.spent.is_some_and(|spent| {
            let values = spent.values.load(Ordering::Relaxed);
            values > self.limit && self.is_beyond_own(spent, values)
        })
    }

    #[cold]
    fn is_beyond_own(self, spent: &Spent, values: usize) -> bool {
        let variables = self.variables.map_or(0, |variables| {
            let known = spent.variables.load(Ordering::Relaxed);
            if known != 0 {
                return known;
            }
            // Whoever else counts them gets the same number.
            let count = weight_of_all(variables);
            spent.variables.store(count, Ordering::Relaxed);
            count
        });
        let own = spent.own_values.load(Ordering::Relaxed);
        values > self.limit.saturating_add(own).saturating_add(variables)
    }

    /// Counts a value, if it may be read. The caller makes the error, as a result with one
    /// in it takes longer to hand over than the rest.
    // One call less for each argument: left to itself, the compiler makes it one if the
    // library is compiled as one unit.
    #[inline(always)]
    pub(crate) fn spend(self, value: &Value) -> Option<Charged> {
        match value {
            Value::List(_) | Value::Object(_) => self.spend_items(value),
            _ => self.add(weight(value)),
        }
    }

    /// Counts a text that is lent to a resolver, or null in its place.
    #[inline]
    pub(crate) fn spend_text(self, text: Option<&str>) -> Option<Charged> {
        self.add(text.map_or(1, text_weight))
    }

    /// Does not look into a value once all is used up. So all that is looked at is
    /// counted, but for the one value that uses up the rest.
    #[inline]
    fn spend_items(self, value: &Value) -> Option<Charged> {
        if self.is_used_up() {
            return None;
        }
        self.add(weight_of_items(value))
    }

    /// Counts a literal without the values of its variables.
    // One call less for each argument: left to itself, the compiler makes it one if the
    // library is compiled as one unit.
    #[inline(always)]
    pub(crate) fn spend_literal(self, value: &InputValue) -> Option<Charged> {
        match value {
            InputValue::List(_) | InputValue::Object(_) => self.spend_literal_items(value),
            _ => self.add(literal_weight(value)),
        }
    }

    #[inline]
    fn spend_literal_items(self, value: &InputValue) -> Option<Charged> {
        if self.is_used_up() {
            return None;
        }
        self.add(literal_weight_of_items(value))
    }

    #[cold]
    pub(crate) fn error(self, pos: Option<Pos>) -> ServerError {
        ServerError::coded(ErrorCode::TooManyInputValues, TOO_MANY, pos)
            .with_limit(self.limit, None)
    }

    /// The same error where a value is read. It is about no value in particular.
    #[cold]
    pub(crate) fn refused(self) -> Box<InputErrorParts> {
        InputErrorParts::too_many_values(TOO_MANY.to_owned(), self.limit)
    }
}

/// What the error says.
pub(crate) const TOO_MANY: &str = "The arguments of the request take too many values.";

/// Longer text counts more.
const TEXT_PER_VALUE: usize = 64;

#[inline]
pub(crate) const fn text_weight(text: &str) -> usize {
    weight_of_text(text.len())
}

/// The weight of a text with so many bytes.
#[inline]
pub(crate) const fn weight_of_text(bytes: usize) -> usize {
    1 + bytes / TEXT_PER_VALUE
}

#[inline(never)]
fn weight_of_all(variables: &Variables) -> usize {
    variables.values().map(weight).sum()
}

#[inline]
pub(crate) fn weight(value: &Value) -> usize {
    match value {
        Value::String(text) => text_weight(text),
        Value::List(_) | Value::Object(_) => weight_of_items(value),
        _ => 1,
    }
}

#[cfg(test)]
thread_local! {
    /// How many values of lists were weighed.
    static WEIGHED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn weight_of_items(value: &Value) -> usize {
    #[cfg(test)]
    if let Value::List(items) = value {
        WEIGHED.with(|weighed| weighed.set(weighed.get() + items.len()));
    }
    match value {
        Value::List(items) => 1 + items.iter().map(weight).sum::<usize>(),
        // The name of a field takes about as much as a value.
        Value::Object(fields) => 1 + fields.len() + fields.values().map(weight).sum::<usize>(),
        _ => 1,
    }
}

#[inline]
pub(crate) fn literal_weight(value: &InputValue) -> usize {
    match value {
        InputValue::String(text) => text_weight(text),
        InputValue::List(_) | InputValue::Object(_) => literal_weight_of_items(value),
        _ => 1,
    }
}

fn literal_weight_of_items(value: &InputValue) -> usize {
    match value {
        InputValue::List(items) => 1 + items.iter().map(literal_weight).sum::<usize>(),
        InputValue::Object(fields) => {
            1 + fields.len() + fields.values().map(literal_weight).sum::<usize>()
        }
        _ => 1,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use futures_util::FutureExt;

    use super::*;
    use crate::{
        EmptyMutation, EmptySubscription, Name, Object, Request, Response, Schema,
        request::parse_document, validation::Limits, value,
    };

    /// Reads a list of so many numbers in so many fields, and says how many were
    /// weighed for it.
    fn weighed_for(field: &str, uses: usize, numbers: usize, last: &str) -> (Response, usize) {
        /// How often the complexity of `last` was calculated.
        static LAST: AtomicUsize = AtomicUsize::new(0);

        struct Query;

        #[Object(crate = "crate")]
        impl Query {
            async fn sum(&self, numbers: Vec<i32>) -> Option<i32> {
                Some(numbers.into_iter().sum())
            }

            #[graphql(complexity = "numbers.len() * 0 + child_complexity")]
            async fn weighed(&self, numbers: Vec<i32>) -> Option<usize> {
                Some(numbers.len())
            }

            #[graphql(complexity = "LAST.fetch_add(1, Ordering::Relaxed) * 0")]
            async fn last(&self) -> usize {
                LAST.load(Ordering::Relaxed)
            }
        }

        let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
            .limit_input_values(0)
            .finish()
            .unwrap();
        let fields = (0..uses).map(|n| format!("a{n}: {field}(numbers: $n) "));
        let query = format!(
            "query($n: [Int!]!) {{ {} {last} }}",
            fields.collect::<String>()
        );
        let variables = Variables::from_value(value!({ "n": (vec![1; numbers]) }));
        let request = Request::new(query).variables(variables);
        WEIGHED.with(|weighed| weighed.set(0));
        let response = schema.execute(request).now_or_never().unwrap();
        if last == "last" {
            assert_eq!(LAST.load(Ordering::Relaxed), 0);
        }
        (response, WEIGHED.with(std::cell::Cell::get))
    }

    /// Once for what the request has, once for the field that may read it and once for
    /// the first that may not.
    #[test]
    fn nothing_is_weighed_once_all_is_used_up() {
        let (response, weighed) = weighed_for("sum", 50, 10_000, "");
        assert_eq!(response.errors.len(), 49);
        let code = Some(ErrorCode::TooManyInputValues);
        assert!(response.errors.iter().all(|err| err.code == code));
        let Value::Rendered(data) = &response.data else {
            panic!("the data is not rendered");
        };
        let Value::Object(data) = data.to_value().unwrap() else {
            panic!("the data is no object");
        };
        assert_eq!(data[&Name::new("a0")], Value::from(10_000));
        assert_eq!(data[&Name::new("a49")], Value::Null);
        assert_eq!(weighed, 30_000);
    }

    #[test]
    fn the_complexity_ends_once_all_is_used_up() {
        let (response, weighed) = weighed_for("weighed", 50, 10_000, "last");
        assert_eq!(response.errors.len(), 1);
        assert_eq!(response.errors[0].code, Some(ErrorCode::TooManyInputValues));
        assert_eq!(response.data, Value::Null);
        assert_eq!(weighed, 30_000);
    }

    /// A step that there is no room for does not leave the rest to smaller ones.
    #[test]
    fn steps_end_for_good() {
        let mut steps = Steps::new(10);
        assert!(steps.take(4).is_some());
        assert_eq!(steps.left(), 6);
        assert!(steps.take(6).is_some());
        assert!(steps.take(0).is_some());
        assert!(!steps.is_exhausted());

        let mut steps = Steps::new(10);
        assert!(steps.take(11).is_none());
        assert!(steps.is_exhausted());
        assert!(steps.take(1).is_none());
    }

    #[test]
    fn a_document_is_gone_through_as_often_as_its_size_allows() {
        let mut walked = Walked::default();
        walked.add(1_000_080);
        assert!(walked.go_on(10).is_some());
        walked.add(1);
        assert!(walked.go_on(10).is_none());
        assert!(walked.go_on(11).is_some());
        assert!(walked.go_on(usize::MAX).is_some());
    }

    /// What was written so far may be taken once more.
    #[test]
    fn memory_ahead_ends_with_a_little_for_each() {
        let spent = Spent::default();
        let half = 512 * 1024;
        assert_eq!(spent.take_ahead(half, 512).size(), half);
        assert_eq!(spent.take_ahead(half, 512).size(), half);
        assert_eq!(spent.take_ahead(half, 512).size(), 512);
        assert_eq!(spent.take_ahead(100, 512).size(), 100);
        spent.add_bytes(half);
        assert_eq!(spent.take_ahead(half, 512).size(), half);
        assert_eq!(spent.take_ahead(half, 512).size(), 512);
    }

    /// Each of these is within the limit alone, and the second is not after the first.
    #[test]
    fn the_requests_of_a_batch_share_each_limit() {
        let batch = Batch::default();
        let limits = Limits {
            response_bytes: 10,
            ..Limits::default()
        };

        assert!(parse_document("{ a b }", 3, Some(&batch)).is_ok());
        let err = parse_document("{ a b }", 3, Some(&batch)).unwrap_err();
        assert_eq!(err.code, Some(ErrorCode::TooManyDocumentItems));
        assert!(parse_document("{ a b }", 3, None).is_ok());

        assert!(batch.add_selections(6, 10).is_ok());
        let err = batch.add_selections(6, 10).unwrap_err();
        assert_eq!(err.code, Some(ErrorCode::TooManySelections));

        let list = value!([1, 2, 3, 4, 5]);
        let values = || Values::new(&batch.spent, 10, None);
        assert!(values().spend(&list).is_some());
        assert!(values().spend(&list).is_none());

        batch.spent.add_bytes(6);
        assert!(batch.spent.noted(&limits).is_ok());
        batch.spent.add_bytes(6);
        let err = batch.spent.noted(&limits).unwrap_err();
        assert_eq!(err.code, Some(ErrorCode::ResponseTooLarge));
    }
}
