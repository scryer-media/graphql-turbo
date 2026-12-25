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
    document_cache::PreparedOperation, error_order, validation::Limits,
};

/// What only the requests of a batch count together.
#[derive(Debug, Default)]
pub(crate) struct Batch {
    pub(crate) spent: Spent,
    /// The selections of the operations.
    selections: AtomicUsize,
}

/// Counts for one request, or for all requests of a batch together.
#[derive(Debug, Default)]
pub(crate) struct Spent {
    /// How long the response is, with its errors.
    bytes: AtomicUsize,
    /// The errors of fields. More than fit here do not fit in memory.
    errors: AtomicU32,
    /// The input values that were read, see [`Values`].
    values: AtomicUsize,
    /// How many of these are there because the request has them itself, without those
    /// of its variables unless it is in a batch.
    own_values: AtomicUsize,
    /// Those of its variables, once it matters how many these are. 0 until then.
    variables: AtomicUsize,
    /// How much memory it asked for because others like it took so much, see
    /// [`Self::takes_ahead`].
    ahead: AtomicUsize,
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
}

impl Spent {
    /// Notes some more of the response of one request, which one task writes.
    #[inline]
    pub(crate) fn add_own_bytes(&self, count: usize) {
        let bytes = self.bytes.load(Ordering::Relaxed);
        self.bytes
            .store(bytes.saturating_add(count), Ordering::Relaxed);
    }

    /// The same for a request of a batch, whose others may do so as well.
    pub(crate) fn add_bytes(&self, count: usize) {
        self.bytes.fetch_add(count, Ordering::Relaxed);
    }

    /// How many errors of fields there were.
    pub(crate) fn errors(&self) -> u32 {
        self.errors.load(Ordering::Relaxed)
    }

    /// Whether the request may take so much memory before it has a use for it.
    pub(crate) fn takes_ahead(&self, size: usize) -> bool {
        let ahead = self.ahead.load(Ordering::Relaxed);
        let most = AHEAD.saturating_add(self.bytes.load(Ordering::Relaxed));
        let takes = ahead.saturating_add(size) <= most;
        if takes {
            self.ahead.fetch_add(size, Ordering::Relaxed);
        }
        takes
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

    /// The error if it is.
    #[cold]
    pub(crate) fn check(&self, limits: &Limits) -> ServerResult<()> {
        if !self.is_over(limits) {
            return Ok(());
        }
        let (limit, code, message) = if self.bytes_left(limits) == 0 {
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
    pub(crate) fn add_own_values(&self, query_bytes: u32, batched: Option<&Variables>) {
        // A value takes at least one byte there.
        let own = (query_bytes as usize).saturating_add(batched.map_or(0, weight_of_all));
        self.own_values.fetch_add(own, Ordering::Relaxed);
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

/// What is not worth counting: a number for each field would have the requests of a
/// batch wait for each other.
const FEW_VALUES: usize = 16;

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

    /// Counts some that are read, and says whether there may be as many.
    pub(crate) fn add(self, count: usize) -> bool {
        let Some(spent) = self.spent else {
            return true;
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
        values <= self.limit || !self.is_beyond_own(spent, values)
    }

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

    /// Counts what is worth it, and says whether it may be read. The caller makes the
    /// error, as a result with one in it takes longer to hand over than the rest.
    // One call less for each argument: left to itself, the compiler makes it one if the
    // library is compiled as one unit.
    #[inline(always)]
    pub(crate) fn spend(self, value: &Value) -> bool {
        self.spends(weight(value))
    }

    /// Counts a literal without the values of its variables.
    // One call less for each argument: left to itself, the compiler makes it one if the
    // library is compiled as one unit.
    #[inline(always)]
    pub(crate) fn spend_literal(self, value: &InputValue) -> bool {
        self.spends(literal_weight(value))
    }

    #[inline]
    fn spends(self, count: usize) -> bool {
        count < FEW_VALUES || self.add(count)
    }

    #[cold]
    pub(crate) fn error(self, pos: Option<Pos>) -> ServerError {
        ServerError::coded(
            ErrorCode::TooManyInputValues,
            "The arguments of the request take too many values.",
            pos,
        )
        .with_limit(self.limit, None)
    }
}

/// Longer text counts more.
const TEXT_PER_VALUE: usize = 64;

fn weight_of_all(variables: &Variables) -> usize {
    variables.values().map(weight).sum()
}

#[inline]
pub(crate) fn weight(value: &Value) -> usize {
    match value {
        Value::String(text) => 1 + text.len() / TEXT_PER_VALUE,
        Value::List(_) | Value::Object(_) => weight_of_items(value),
        _ => 1,
    }
}

fn weight_of_items(value: &Value) -> usize {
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
        InputValue::String(text) => 1 + text.len() / TEXT_PER_VALUE,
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
    /// if there are too many of them or if it is too long.
    pub(crate) fn finish(
        &self,
        response: &mut Response,
        spent: &Spent,
        limits: &Limits,
        operation: &PreparedOperation,
        is_event: bool,
    ) {
        if let Some(errors) = self.errors.get() {
            response.errors.append(&mut errors.lock().unwrap());
        }
        spent.add_bytes(response.data.take_uncharged());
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
