// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The input values that are read.

use std::sync::atomic::Ordering;

use graphql_turbo_value::{Value as InputValue, Variables};

use super::{Counters, Meter, Requested};
use crate::{ErrorCode, Pos, ServerError, Value, error::InputErrorParts};

impl<'a> Meter<'a> {
    /// Notes what a request has itself, for each of the steps that reads it: the
    /// check of the variables, the validation, and the fields. To read it once takes
    /// no more than the request.
    ///
    /// The variables are only counted for a batch. Otherwise the [`Values`] have them,
    /// as hardly any request gets as far as the limit without them.
    // Without a batch it is little more than one store, which takes less than a call.
    #[inline]
    pub(crate) fn add_own_values(self, query_bytes: u32, variables: &Variables) {
        // A value takes at least one byte there.
        let own = query_bytes as usize;
        let own_values = &self.requested.own_values;
        let fit = |own| u32::try_from(own).unwrap_or(u32::MAX);
        if self.is_shared {
            let own = fit(own.saturating_add(weight_of_all(variables)));
            let add = |others: u32| Some(others.saturating_add(own));
            // It never fails.
            let _ = own_values.fetch_update(Ordering::Relaxed, Ordering::Relaxed, add);
        } else {
            own_values.store(fit(own), Ordering::Relaxed);
        }
    }

    /// Counts the input values that a request with these `variables` reads.
    #[inline]
    pub(crate) fn values(self, limit: usize, variables: &'a Variables) -> Values<'a> {
        Values {
            counts: Some((self.counters, self.requested)),
            limit,
            // Those of a batch are counted when it starts.
            variables: (!self.is_shared).then_some(variables),
        }
    }
}

/// Counts the input values that are read. A value of a variable is copied wherever
/// the variable is, a literal for each object whose field has it, and an input object
/// has room for all fields of its type, so there can be a lot more of them than the
/// request has.
#[derive(Copy, Clone)]
pub(crate) struct Values<'a> {
    /// `None` if nothing is counted.
    counts: Option<(&'a Counters, &'a Requested)>,
    limit: usize,
    /// The variables of the request if it is not in a batch, for which
    /// [`Meter::add_own_values`] did not count them.
    variables: Option<&'a Variables>,
}

/// Says that the [`Values`] have counted what is read. What copies a value takes it, so a
/// value that was counted once is copied once.
#[derive(Debug)]
#[must_use]
pub(crate) struct Charged(());

impl Charged {
    /// For what no request has a say in, and for what was counted in another step. That
    /// is said at each use.
    pub(crate) const ELSEWHERE: Self = Self(());

    /// For something in the value, which was counted with it.
    #[inline]
    pub(crate) const fn part(&self) -> Self {
        Self(())
    }

    #[inline]
    pub(crate) fn copy(self, value: &Value) -> Value {
        value.clone()
    }
}

impl Values<'_> {
    pub(crate) const UNCOUNTED: Self = Self {
        counts: None,
        limit: usize::MAX,
        variables: None,
    };

    /// Counts some that are read, if there may be as many. However few they are, they may
    /// be read for each of a lot of objects.
    // This is all there is for most arguments, so it is where they are read.
    #[inline]
    pub(crate) fn add(self, count: usize) -> Option<Charged> {
        let Some((counters, requested)) = self.counts else {
            return Some(Charged(()));
        };
        let values = if self.variables.is_some() {
            // One task reads all values of a request that is not in a batch.
            let values = counters
                .values
                .load(Ordering::Relaxed)
                .saturating_add(count);
            counters.values.store(values, Ordering::Relaxed);
            values
        } else {
            counters
                .values
                .fetch_add(count, Ordering::Relaxed)
                .saturating_add(count)
        };
        (values <= self.limit || !self.is_beyond_own(requested, values)).then_some(Charged(()))
    }

    #[inline]
    pub(crate) fn is_used_up(self) -> bool {
        self.counts.is_some_and(|(counters, requested)| {
            let values = counters.values.load(Ordering::Relaxed);
            values > self.limit && self.is_beyond_own(requested, values)
        })
    }

    #[cold]
    fn is_beyond_own(self, requested: &Requested, values: usize) -> bool {
        let variables = self.variables.map_or(0, |variables| {
            let known = requested.variables.load(Ordering::Relaxed);
            if known != 0 {
                return known;
            }
            // Whoever else counts them gets the same number.
            let count = weight_of_all(variables);
            requested.variables.store(count, Ordering::Relaxed);
            count
        });
        let own = requested.own_values.load(Ordering::Relaxed) as usize;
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
    use crate::{EmptyMutation, EmptySubscription, Name, Object, Request, Response, Schema, value};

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
}
