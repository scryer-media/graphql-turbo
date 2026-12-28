// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What a request has used up of what a schema lets it use.

use std::sync::{
    Mutex, OnceLock,
    atomic::{AtomicU32, AtomicUsize, Ordering},
};

use graphql_turbo_value::{Value as InputValue, Variables};

use crate::{
    ErrorCode, PathSegment, Pos, Response, ServerError, ServerResult, Value,
    document_cache::PreparedOperation,
    error::InputErrorParts,
    error_order,
    parser::{self, ItemBudget, parse_query_within, types::ExecutableDocument},
    validation::Limits,
};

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

/// How many selections the resolvers of a request look at before it counts. A thousand
/// objects that each look at a thousand are as many.
const LOOKED_AT: u32 = 1024 * 1024;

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
}

/// Parses the document of a request. All that are parsed for a batch have no more items
/// together than one may have.
pub(crate) fn parse_document(
    query: &str,
    limit: usize,
    batch: Option<&Batch>,
) -> ServerResult<ExecutableDocument> {
    let before = batch.map_or(0, |batch| batch.items.load(Ordering::Relaxed));
    let allowed = limit.saturating_sub(before);
    let mut budget = ItemBudget::new(allowed);
    let document = parse_query_within(query, &mut budget);
    if let Some(batch) = batch {
        let taken = allowed - budget.left();
        batch.items.fetch_add(taken, Ordering::Relaxed);
    }
    document.map_err(|err| {
        let is_limit = matches!(err, parser::Error::TooManyItems { .. });
        let err = ServerError::from(err);
        match is_limit {
            true => err.with_limit(limit, None),
            false => err,
        }
    })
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

    /// Notes some more of the response of one request, which one task writes.
    #[inline]
    pub(crate) fn add_own_bytes(&self, count: usize) {
        let bytes = self.bytes.load(Ordering::Relaxed);
        self.bytes
            .store(bytes.saturating_add(count), Ordering::Relaxed);
    }

    /// The same where the requests of a batch may do so at once.
    pub(crate) fn add_bytes(&self, count: usize) {
        self.bytes.fetch_add(count, Ordering::Relaxed);
    }

    /// How many errors of fields there were.
    pub(crate) fn errors(&self) -> u32 {
        self.errors.load(Ordering::Relaxed)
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

    /// Notes that a resolver goes over so many selections of its field. It may do that for
    /// each of a lot of objects, whose part of the response can be short. So beyond a number
    /// that few requests get to, each counts as a byte of the response, which is less than
    /// it takes if it is resolved.
    pub(crate) fn add_looked_at(&self, count: usize) {
        let more = u32::try_from(count).unwrap_or(u32::MAX);
        let before = self
            .looked_at
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |looked_at| {
                Some(looked_at.saturating_add(more))
            })
            .unwrap_or_else(|looked_at| looked_at);
        let counted = count.saturating_sub(LOOKED_AT.saturating_sub(before) as usize);
        if counted > 0 {
            self.add_bytes(counted);
        }
    }

    pub(crate) fn bytes_left(&self, limits: &Limits) -> usize {
        let limit = limits.response_bytes;
        limit.saturating_sub(self.bytes.load(Ordering::Relaxed))
    }

    /// Whether the response is to have no more in it, as it is refused. What
    /// resolves it gives up then: a field with an error does not become null, but
    /// the whole operation ends with the error.
    pub(crate) fn is_over(&self, limits: &Limits) -> bool {
        self.bytes.load(Ordering::Relaxed) > limits.response_bytes
            || self.errors.load(Ordering::Relaxed) as usize > limits.execution_errors
    }

    /// Says that what was added is noted, unless the response is refused.
    #[inline]
    pub(crate) fn noted(&self, limits: &Limits) -> Result<Noted, Box<ServerError>> {
        if self.is_over(limits) {
            self.check(limits).map_err(Box::new)?;
        }
        Ok(Noted(()))
    }

    /// The error if it is.
    #[cold]
    pub(crate) fn check(&self, limits: &Limits) -> ServerResult<()> {
        if !self.is_over(limits) {
            return Ok(());
        }
        let bytes = self.bytes.load(Ordering::Relaxed);
        let looked_at = self.looked_at.load(Ordering::Relaxed);
        // What the response has without the selections that count as some of it.
        let written = bytes.saturating_sub(looked_at.saturating_sub(LOOKED_AT) as usize);
        let (limit, code, message) = if bytes > limits.response_bytes
            && written <= limits.response_bytes
        {
            (
                limits.response_bytes,
                ErrorCode::TooManyLookaheadSelections,
                "Resolvers look at too many selections. Ask for fewer fields, or for fewer items \
                 at a time.",
            )
        } else if bytes > limits.response_bytes {
            (
                limits.response_bytes,
                ErrorCode::ResponseTooLarge,
                "The response is too large. Ask for fewer fields, or for fewer items at a time.",
            )
        } else {
            (
                limits.execution_errors,
                ErrorCode::TooManyExecutionErrors,
                "Too many fields of the response have an error.",
            )
        };
        Err(ServerError::coded(code, message, None).with_limit(limit, None))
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

/// How much text there is before it is noted. All threads that work on a batch
/// count together, so this is not done for each value.
pub(crate) const CHARGED_AT_ONCE: usize = 64 * 1024;

/// The same for text that is kept on its own. There can be one for each item of a
/// list.
pub(crate) const CHARGED_ALONE: usize = 256;

/// Says that a part of the response is noted, so that it may be kept. What is only a
/// little is noted by [`Kept`] once it is more.
#[derive(Copy, Clone, Debug)]
pub(crate) struct Noted(());

impl Noted {
    /// For what does not go into the response.
    pub(crate) const NO_OUTPUT: Self = Self(());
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

/// The values that an object or a list keeps until there is what goes before them.
///
/// Every object that is resolved has one of these, so it is small.
#[derive(Default)]
pub(crate) struct Kept {
    /// How much was noted for them, beside what they noted themselves. If that is more than
    /// fits here, the rest is noted again with the text.
    noted: u32,
    /// How much was not, which is less than [`CHARGED_ALONE`].
    unnoted: u16,
}

impl Kept {
    pub(crate) const fn new() -> Self {
        Self {
            unnoted: 0,
            noted: 0,
        }
    }

    /// Notes values once there is some more of them. It is an error if the response is too
    /// long with them.
    pub(crate) fn add(
        &mut self,
        value: &Value,
        spent: &Spent,
        limits: &Limits,
    ) -> Result<Noted, Box<ServerError>> {
        let len = usize::from(self.unnoted).saturating_add(value.uncharged());
        if len < CHARGED_ALONE
            && let Ok(len) = u16::try_from(len)
        {
            self.unnoted = len;
            return Ok(Noted(()));
        }
        self.unnoted = 0;
        let noted = u32::try_from(len).unwrap_or(u32::MAX);
        self.noted = self.noted.saturating_add(noted);
        spent.add_bytes(len);
        spent.noted(limits)
    }

    /// How much was noted for a value that now goes into a text.
    pub(crate) fn take(&mut self, value: &Value) -> usize {
        let len = u32::try_from(value.uncharged()).unwrap_or(u32::MAX);
        let noted = len.min(self.noted);
        self.noted -= noted;
        let rest = u16::try_from(len - noted).unwrap_or(u16::MAX);
        self.unnoted = self.unnoted.saturating_sub(rest);
        noted as usize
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

/// What comes with the data of a response, or of one event of a subscription.
#[derive(Debug, Default)]
pub(crate) struct Answer {
    /// Most have none, so there is only a pointer until there is one.
    errors: OnceLock<Box<Mutex<Vec<ServerError>>>>,
    pub(crate) spent: Spent,
}

/// How many of the errors a response has that is refused for having too many.
const FEW_ERRORS: usize = 10;

impl Answer {
    /// Each event reads the arguments again, and counts them for itself.
    pub(crate) fn for_event(subscription: &Self) -> Self {
        let own = subscription.spent.own_values.load(Ordering::Relaxed);
        let answer = Self::default();
        answer.spent.own_values.store(own, Ordering::Relaxed);
        answer
    }

    /// Forgets the last event, also what is left of one that did not finish.
    pub(crate) fn restart(&self) {
        if let Some(errors) = self.errors.get() {
            errors.lock().unwrap().clear();
        }
        self.spent.bytes.store(0, Ordering::Relaxed);
        self.spent.errors.store(0, Ordering::Relaxed);
        self.spent.values.store(0, Ordering::Relaxed);
        self.spent.ahead.store(0, Ordering::Relaxed);
        self.spent.looked_at.store(0, Ordering::Relaxed);
    }

    /// `spent` may be that of a batch.
    pub(crate) fn add_error(&self, spent: &Spent, limits: &Limits, error: ServerError) {
        spent.add_bytes(length_of(&error));
        if (spent.errors.fetch_add(1, Ordering::Relaxed) as usize) < limits.execution_errors {
            let errors = self.errors.get_or_init(Default::default);
            errors.lock().unwrap().push(error);
        }
    }

    /// Moves the errors to the response, in the order of the query, and refuses it
    /// if there are too many of them or if it is too long with the `uncounted` bytes.
    pub(crate) fn finish(
        &self,
        response: &mut Response,
        uncounted: usize,
        spent: &Spent,
        limits: &Limits,
        operation: &PreparedOperation,
        is_event: bool,
    ) {
        if let Some(errors) = self.errors.get() {
            response.errors.append(&mut errors.lock().unwrap());
        }
        spent.add_bytes(uncounted);
        if let Err(err) = spent.check(limits) {
            // The error may be there already, from where the work ended.
            response.errors.retain(|other| other.code != err.code);
            error_order::sort_errors(&mut response.errors, operation);
            response.errors.truncate(FEW_ERRORS);
            response.errors.insert(0, err);
            // The stream goes on after an event.
            if is_event {
                response.data = Value::Null;
            } else {
                response.refuse_executed();
            }
        } else {
            error_order::sort_errors(&mut response.errors, operation);
        }
    }
}

/// How long an error is as JSON, about.
fn length_of(error: &ServerError) -> usize {
    const AROUND: usize = r#"{"message":"","locations":[{"line":1,"column":1}],"path":[]},"#.len();
    let path = error.path().iter().map(|segment| match segment {
        PathSegment::Field(name) => name.len() + 3,
        PathSegment::Index(_) => 2,
    });
    let extensions = error.extensions().iter();
    let extensions = extensions.map(|(name, value)| name.len() + 4 + value.json_len());
    AROUND + error.message.len() + path.sum::<usize>() + extensions.sum::<usize>()
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use futures_util::FutureExt;

    use super::*;
    use crate::{EmptyMutation, EmptySubscription, Name, Object, Request, Schema, value};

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
