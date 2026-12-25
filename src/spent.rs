//! What a request has used up of what a schema lets it use.

use std::sync::{
    Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

use graphql_turbo_value::{Value as InputValue, Variables};

use crate::{
    ErrorCode, Pos, Response, ServerError, ServerResult, Value, document_cache::PreparedOperation,
    error_order,
};

/// Counts for one request, or for all requests of a batch together.
#[derive(Debug, Default)]
pub(crate) struct Spent {
    /// The selections of the operations.
    selections: AtomicUsize,
    /// The errors of fields.
    errors: AtomicUsize,
    /// The input values that were read, see [`Values`].
    values: AtomicUsize,
    /// How many of these are there because the request has them itself, without those
    /// of its variables unless it is in a batch.
    own_values: AtomicUsize,
    /// Those of its variables, once it matters how many these are. 0 until then.
    variables: AtomicUsize,
}

impl Spent {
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
            spent.values.fetch_add(count, Ordering::Relaxed) + count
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
    #[inline]
    pub(crate) fn spend(self, value: &Value) -> bool {
        self.spends(weight(value))
    }

    /// Counts a literal without the values of its variables.
    #[inline]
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
    errors: Mutex<Vec<ServerError>>,
    /// Whether there were any, as most answers have none and need no lock to know.
    has_errors: AtomicBool,
    /// Whether there were more errors than are kept.
    is_cut: AtomicBool,
    pub(crate) spent: Spent,
}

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
        if self.has_errors.swap(false, Ordering::Relaxed) {
            self.errors.lock().unwrap().clear();
            self.is_cut.store(false, Ordering::Relaxed);
        }
        self.spent.errors.store(0, Ordering::Relaxed);
        self.spent.values.store(0, Ordering::Relaxed);
    }

    /// `spent` may be that of a batch.
    pub(crate) fn add_error(&self, spent: &Spent, limit: usize, error: ServerError) {
        self.has_errors.store(true, Ordering::Relaxed);
        if spent.errors.fetch_add(1, Ordering::Relaxed) < limit {
            self.errors.lock().unwrap().push(error);
        } else {
            self.is_cut.store(true, Ordering::Relaxed);
        }
    }

    /// Moves the errors to the response, in the order of the query.
    pub(crate) fn finish(
        &self,
        response: &mut Response,
        limit: usize,
        operation: &PreparedOperation,
    ) {
        // The fields are done, by this task.
        if !self.has_errors.load(Ordering::Relaxed) {
            return;
        }
        response.errors.append(&mut self.errors.lock().unwrap());
        error_order::sort_errors(&mut response.errors, operation);
        if self.is_cut.load(Ordering::Relaxed) {
            response.errors.push(
                ServerError::coded(
                    ErrorCode::TooManyExecutionErrors,
                    "Too many errors in the fields. The others are not listed.",
                    None,
                )
                .with_limit(limit, None),
            );
        }
    }
}
