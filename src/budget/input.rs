// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The input values that are read.

use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

use graphql_turbo_value::{Kind, Node, Value as InputValue, Variables};

use super::{
    Batch, BatchValues, Counters, Requested, ValueMeter,
    weight::{literal_weight, literal_weight_of_items, node_weight, weight, weight_of_items},
};
#[cfg(feature = "resolvers")]
use crate::resolver_utils::Source;
use crate::{ErrorCode, Pos, ServerError, Value, error::InputErrorParts};

impl Requested {
    /// Notes how many items the document of a request has that is not in a batch, for a step
    /// that reads its input values. Each value that is written there is one of them, and what
    /// is none of them, such as spaces and comments, allows nothing.
    ///
    /// The variables are not counted here. The [`Values`] have them, as hardly any request
    /// gets as far as the limit without them.
    #[inline]
    pub(crate) fn set_own_values(&self, own_items: u32) {
        self.own_values.store(own_items, Ordering::Relaxed);
    }

    #[cfg(feature = "shared-subscriptions")]
    pub(crate) fn own_values(&self) -> u32 {
        self.own_values.load(Ordering::Relaxed)
    }
}

impl Batch {
    /// Notes what one of its requests has itself, before the first step that reads it: the
    /// items of its document, and its variables. This is done once for each request, as all
    /// steps go by the same number, each with a count of its own.
    pub(crate) fn add_own_values(&self, own_items: u32, variables: &Variables) {
        let own = (own_items as usize).saturating_add(weight_of_all(variables));
        let own = u32::try_from(own).unwrap_or(u32::MAX);
        let add = |others: u32| Some(others.saturating_add(own));
        let own_values = &self.requested.own_values;
        // It never fails.
        let _ = own_values.fetch_update(Ordering::Relaxed, Ordering::Relaxed, add);
    }
}

/// What reads input values before the fields do. Each has the whole limit.
#[derive(Clone, Copy)]
pub(crate) enum Step {
    /// The check of the variables.
    Variables,
    Validation,
}

impl<'a> ValueMeter<'a> {
    /// Counts the input values that the fields of a request with these `variables` hold.
    #[inline]
    pub(crate) fn values(self, limit: usize, variables: &'a Variables) -> Values<'a> {
        Values {
            counts: Some((self.own, self.requested)),
            limit,
            most_read: usize::MAX,
            of: match self.batch {
                None => Of::Fields(variables),
                Some(batch) => Of::BatchFields(batch),
            },
        }
    }

    /// Counts the input values that a step before the fields reads, which has counters of its
    /// own. They are not kept, so this is for the time that it takes: all of them count, also
    /// those that are gone.
    #[inline]
    pub(crate) fn step_values(
        self,
        step: Step,
        limit: usize,
        variables: &'a Variables,
    ) -> Values<'a> {
        let of = match self.batch {
            None => {
                self.own.sure_values.store(limit, Ordering::Relaxed);
                Of::Step(variables)
            }
            Some(batch) => Of::BatchStep(match step {
                Step::Variables => &batch.checked,
                Step::Validation => &batch.validated,
            }),
        };
        Values {
            of,
            ..self.values(limit, variables)
        }
    }
}

/// Counts the input values that are read, for as long as they are held: see
/// [`held`](super::held). A value of a variable is copied wherever the variable is, a literal
/// for each object whose field has it, and an input object has room for all fields of its type,
/// so there can be a lot more of them than the request has.
// It is read where it is, also by what counts: a copy for each argument takes longer than to
// count one.
#[derive(Copy, Clone)]
pub(crate) struct Values<'a> {
    /// `None` if nothing is counted.
    counts: Option<(&'a Counters, &'a Requested)>,
    limit: usize,
    /// How many may be read in all, also of those that are held no more. See
    /// [`Values::may_read`].
    most_read: usize,
    of: Of<'a>,
}

/// What reads the values that [`Values`] count, and with what else they count. For a request
/// that is not in a batch that is with its variables, which nobody counted for it
/// yet.
#[derive(Copy, Clone)]
enum Of<'a> {
    Nobody,
    Fields(&'a Variables),
    /// See [`ValueMeter::step_values`].
    Step(&'a Variables),
    BatchFields(&'a BatchValues),
    /// With how many the step has read for all requests.
    BatchStep(&'a AtomicUsize),
}

impl<'a> Of<'a> {
    fn variables(self) -> Option<&'a Variables> {
        match self {
            Self::Fields(variables) | Self::Step(variables) => Some(variables),
            Self::Nobody | Self::BatchFields(_) | Self::BatchStep(_) => None,
        }
    }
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

    #[cfg(feature = "dynamic-schema")]
    #[inline]
    pub(crate) fn copy(self, value: &Value) -> Value {
        value.clone()
    }
}

/// Whether more values were read than the limit and those that the request has itself.
// It is given no `Values`: these would have to be in memory for each value that is read, as
// this may be called.
#[cold]
fn is_beyond_own(
    variables: Option<&Variables>,
    limit: usize,
    requested: &Requested,
    values: usize,
) -> bool {
    let variables = variables.map_or(0, |variables| {
        let known = requested.variables.load(Ordering::Relaxed);
        if known != 0 {
            return known as usize;
        }
        // Whoever else counts them gets the same number.
        let count = weight_of_all(variables);
        let known = u32::try_from(count).unwrap_or(u32::MAX);
        requested.variables.store(known, Ordering::Relaxed);
        known as usize
    });
    let own = requested.own_values.load(Ordering::Relaxed) as usize;
    values > limit.saturating_add(own).saturating_add(variables)
}

impl Values<'_> {
    pub(crate) const UNCOUNTED: Self = Self {
        counts: None,
        limit: usize::MAX,
        most_read: usize::MAX,
        of: Of::Nobody,
    };

    /// The same for fields that may read so many in all.
    #[inline]
    pub(crate) const fn reading(self, most_read: usize) -> Self {
        Self { most_read, ..self }
    }

    /// Whoever reads some next holds none yet.
    #[cfg(feature = "resolvers")]
    #[inline]
    pub(crate) fn begin(&self) {
        if let Some((counters, _)) = self.counts {
            counters.begin_values();
        }
    }

    /// Whether they are those of a request.
    #[inline]
    pub(crate) const fn are_counted(&self) -> bool {
        self.counts.is_some()
    }

    /// Counts some that are read, if there may be as many. However few they are, they may
    /// be read for each of a lot of objects.
    // This is all there is for most arguments, so it is where they are read.
    #[inline]
    pub(crate) fn add(&self, count: usize) -> Option<Charged> {
        // To read a single one is no more than its field does anyway.
        let may_read = count <= 1 || self.may_read(count);
        let Some((counters, requested)) = self.counts else {
            return Some(Charged(()));
        };
        // One task reads all values of a request.
        let values = counters
            .values
            .load(Ordering::Relaxed)
            .saturating_add(count);
        counters.values.store(values, Ordering::Relaxed);
        let sure = counters.sure_values.load(Ordering::Relaxed);
        let may_have = values <= sure || self.may_have(counters, requested, values, count);
        (may_read && may_have).then_some(Charged(()))
    }

    /// Counts some for the time that it takes to read them. What a resolver gives back is
    /// there for the next one, but each reads all of it again, so a variable with a long list
    /// that a lot of fields take is a lot of work and never many values at once.
    fn may_read(&self, count: usize) -> bool {
        let Some((counters, requested)) = self.counts else {
            return true;
        };
        let count = u32::try_from(count).unwrap_or(u32::MAX);
        let read = self.read_by(counters);
        let add = |others: u32| Some(others.saturating_add(count));
        // It never fails.
        let _ = read.fetch_update(Ordering::Relaxed, Ordering::Relaxed, add);
        !self.has_read_too_many(counters, requested)
    }

    /// Where all that is read counts, which is one place for a batch.
    #[inline]
    const fn read_by<'c>(&'c self, counters: &'c Counters) -> &'c AtomicU32 {
        match self.of {
            Of::BatchFields(batch) => &batch.read,
            Of::Nobody | Of::Fields(_) | Of::Step(_) | Of::BatchStep(_) => &counters.read_values,
        }
    }

    /// Whether more was read in all than the fields may. It stays so for the whole answer.
    #[inline]
    fn has_read_too_many(&self, counters: &Counters, requested: &Requested) -> bool {
        let read = self.read_by(counters).load(Ordering::Relaxed) as usize;
        read > self.most_read && is_beyond_own(self.of.variables(), self.most_read, requested, read)
    }

    /// Whether there may be as many `values`, of which the last `count` were just added. Most
    /// requests ask this once or twice.
    #[cold]
    #[inline(never)]
    fn may_have(
        &self,
        counters: &Counters,
        requested: &Requested,
        values: usize,
        count: usize,
    ) -> bool {
        if let Of::BatchStep(read) = self.of {
            read.fetch_add(count, Ordering::Relaxed);
        }
        let values = self.in_all(counters, values);
        let may_have = !self.is_beyond(requested, values);
        match self.of {
            Of::BatchFields(batch) => {
                batch.most.fetch_max(values, Ordering::Relaxed);
            }
            Of::Fields(_) if may_have => counters.sure_values.store(values, Ordering::Relaxed),
            Of::Fields(_) => {
                let values = u32::try_from(values).unwrap_or(u32::MAX);
                counters.refused_values.fetch_max(values, Ordering::Relaxed);
            }
            Of::Nobody | Of::Step(_) | Of::BatchStep(_) => {}
        }
        may_have
    }

    /// How many there are of all requests that count together, if one has `values` of them.
    fn in_all(&self, counters: &Counters, values: usize) -> usize {
        match self.of {
            Of::Nobody | Of::Fields(_) | Of::Step(_) => values,
            Of::BatchFields(batch) => {
                let held = counters.held_values.load(Ordering::Relaxed);
                let of_all = batch.held.load(Ordering::Relaxed);
                of_all.saturating_sub(held).saturating_add(values)
            }
            Of::BatchStep(read) => read.load(Ordering::Relaxed),
        }
    }

    #[inline]
    pub(crate) fn is_used_up(&self) -> bool {
        self.counts.is_some_and(|(counters, requested)| {
            self.has_read_too_many(counters, requested) || self.has_too_many(counters, requested)
        })
    }

    /// Whether there are more at once than there may be, with the last that were refused.
    #[inline]
    fn has_too_many(&self, counters: &Counters, requested: &Requested) -> bool {
        let values = counters.values.load(Ordering::Relaxed);
        values > counters.sure_values.load(Ordering::Relaxed)
            && self.is_beyond(requested, self.in_all(counters, values))
    }

    fn is_beyond(&self, requested: &Requested, values: usize) -> bool {
        values > self.limit && self.is_beyond_own(requested, values)
    }

    #[inline(always)]
    fn is_beyond_own(&self, requested: &Requested, values: usize) -> bool {
        is_beyond_own(self.of.variables(), self.limit, requested, values)
    }

    /// How many a step has read, or the most that the fields had at once, beyond those that
    /// the request has itself. That is what the limit is for.
    pub(crate) fn used(&self) -> usize {
        self.counts.map_or(0, |(counters, requested)| {
            let values = match self.of {
                Of::Nobody => 0,
                Of::Step(_) => counters.values.load(Ordering::Relaxed),
                Of::BatchStep(read) => read.load(Ordering::Relaxed),
                Of::BatchFields(batch) => batch.most.load(Ordering::Relaxed),
                Of::Fields(_) => {
                    let most = counters.sure_values.load(Ordering::Relaxed);
                    most.max(counters.refused_values.load(Ordering::Relaxed) as usize)
                }
            };
            self.without_own(requested, values)
        })
    }

    /// How many the fields have read in all, beyond those too.
    pub(crate) fn read(&self) -> usize {
        self.counts.map_or(0, |(counters, requested)| {
            let read = self.read_by(counters).load(Ordering::Relaxed) as usize;
            self.without_own(requested, read)
        })
    }

    fn without_own(&self, requested: &Requested, values: usize) -> usize {
        let own = requested.own_values.load(Ordering::Relaxed) as usize;
        let variables = self.of.variables().map_or(0, weight_of_all);
        values.saturating_sub(own).saturating_sub(variables)
    }

    /// Counts a value, if it may be read. The caller makes the error, as a result with one
    /// in it takes longer to hand over than the rest.
    // One call less for each argument: left to itself, the compiler makes it one if the
    // library is compiled as one unit.
    #[inline(always)]
    pub(crate) fn spend(&self, value: &Value) -> Option<Charged> {
        match value {
            Value::List(_) | Value::Object(_) => self.spend_items(value),
            _ => self.add(weight(value)),
        }
    }

    /// The same for the value of a variable that is at `pos`, which is lent `into` what is
    /// absent.
    #[cfg(feature = "resolvers")]
    #[inline(always)]
    pub(crate) fn lend<'v>(
        &self,
        node: Node<'v>,
        pos: Pos,
        into: &mut Source<'v>,
    ) -> Result<Charged, Box<ServerError>> {
        let Some(value) = node.as_value() else {
            return self.lend_node(node, pos, into);
        };
        let Some(charged) = self.spend(value) else {
            return Err(self.error_at(pos));
        };
        into.put(Source::Lent(value));
        Ok(charged)
    }

    /// The same for a value that is no [`Value`]. It is not in the one before, which a value
    /// that a program gives is read with as well.
    #[cfg(feature = "resolvers")]
    #[inline(never)]
    fn lend_node<'v>(
        &self,
        node: Node<'v>,
        pos: Pos,
        into: &mut Source<'v>,
    ) -> Result<Charged, Box<ServerError>> {
        let Some(charged) = self.spend_node(node) else {
            return Err(self.error_at(pos));
        };
        into.put(Source::Json(node));
        Ok(charged)
    }

    #[cfg(feature = "resolvers")]
    #[cold]
    #[inline(never)]
    fn error_at(&self, pos: Pos) -> Box<ServerError> {
        Box::new(self.error(Some(pos)))
    }

    /// [`spend`](Self::spend) for a value that is no [`Value`].
    #[cfg(feature = "resolvers")]
    fn spend_node(&self, node: Node<'_>) -> Option<Charged> {
        if matches!(node.kind(), Kind::List | Kind::Object) && self.is_used_up() {
            return None;
        }
        self.add(node_weight(node))
    }

    /// Does not look into a value once all is used up. So all that is looked at is
    /// counted, but for the one value that uses up the rest.
    #[inline]
    fn spend_items(&self, value: &Value) -> Option<Charged> {
        if self.is_used_up() {
            return None;
        }
        self.add(weight_of_items(value))
    }

    /// Counts a literal without the values of its variables.
    // One call less for each argument: left to itself, the compiler makes it one if the
    // library is compiled as one unit.
    #[inline(always)]
    pub(crate) fn spend_literal(&self, value: &InputValue) -> Option<Charged> {
        match value {
            InputValue::List(_) | InputValue::Object(_) => self.spend_literal_items(value),
            _ => self.add(literal_weight(value)),
        }
    }

    #[inline]
    fn spend_literal_items(&self, value: &InputValue) -> Option<Charged> {
        if self.is_used_up() {
            return None;
        }
        self.add(literal_weight_of_items(value))
    }

    /// The code, the message and the limit for what was refused last. If both limits refuse it,
    /// it is about what there may be at once: more reads would not help.
    fn refusal(&self) -> (ErrorCode, &'static str, usize) {
        let is_about_reads = |(counters, requested)| {
            self.has_read_too_many(counters, requested) && !self.has_too_many(counters, requested)
        };
        if self.counts.is_some_and(is_about_reads) {
            (ErrorCode::TooManyInputReads, TOO_MANY_READ, self.most_read)
        } else {
            (ErrorCode::TooManyInputValues, TOO_MANY, self.limit)
        }
    }

    #[cold]
    pub(crate) fn error(&self, pos: Option<Pos>) -> ServerError {
        let (code, message, limit) = self.refusal();
        ServerError::past_limit(code, message, pos, Some(limit), None)
    }

    /// The same error where a value is read. It is about no value in particular.
    #[cold]
    pub(crate) fn refused(&self) -> Box<InputErrorParts> {
        let (code, message, limit) = self.refusal();
        InputErrorParts::too_many_values(code, message.to_owned(), limit)
    }
}

/// What the error says.
pub(crate) const TOO_MANY: &str = "The arguments of the request take too many values.";
const TOO_MANY_READ: &str = "The fields of the request read too many values of arguments. \
                             Ask for fewer fields that take a long list.";

#[inline(never)]
fn weight_of_all(variables: &Variables) -> usize {
    let values = variables.entries().map(|(_, value)| value);
    values.map(node_weight).sum()
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use futures_util::FutureExt;

    use super::*;
    use crate::budget::weight::WEIGHED;
    use crate::{EmptyMutation, EmptySubscription, Object, Request, Response, Schema, value};

    /// Reads a list of so many numbers in so many fields, and says how many were
    /// weighed for it.
    fn weighed_for(
        reads: usize,
        field: &str,
        uses: usize,
        numbers: usize,
        last: &str,
    ) -> (Response, usize) {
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
            .limit_input_reads(reads)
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

    /// Each resolver returns before the next one reads the same list: at no time is there more
    /// than the request has itself. What it has is weighed once.
    #[test]
    fn what_a_resolver_gave_back_is_there_for_the_next() {
        let (response, weighed) = weighed_for(usize::MAX, "sum", 50, 10_000, "");
        assert_eq!(response.errors, []);
        assert!(weighed <= 51 * 10_000, "{weighed}");
    }

    /// The first field reads what the request has itself, and the second goes beyond it. The
    /// others do not look into the list.
    #[test]
    fn a_variable_is_not_looked_into_once_too_much_was_read() {
        let (response, weighed) = weighed_for(0, "sum", 50, 10_000, "");
        assert_eq!(response.errors.len(), 49);
        let code = Some(ErrorCode::TooManyInputReads);
        assert!(response.errors.iter().all(|err| err.code == code));
        assert_eq!(weighed, 30_000);
    }

    #[test]
    fn the_complexity_ends_once_all_is_used_up() {
        let (response, weighed) = weighed_for(usize::MAX, "weighed", 50, 10_000, "last");
        assert_eq!(response.errors.len(), 1);
        assert_eq!(response.errors[0].code, Some(ErrorCode::TooManyInputValues));
        assert_eq!(response.data, Value::Null);
        assert_eq!(weighed, 30_000);
    }
}
