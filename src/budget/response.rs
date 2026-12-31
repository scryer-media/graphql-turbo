// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What the response takes: its bytes, its errors, and the values that are kept for it.

use std::sync::{Mutex, OnceLock, atomic::Ordering};

use graphql_turbo_value::Rendered;

use super::{Counters, Meter};
#[cfg(feature = "incremental-delivery")]
use crate::parser::__private::plan::Later;
use crate::{
    ErrorCode, JsonWriter, Response, ServerError, ServerResult, Value,
    document_cache::PreparedOperation, error_order, validation::Limits,
};
#[cfg(feature = "dynamic-schema")]
use crate::{PathSegment, hash::HashSet};

pub(crate) const TOO_LARGE: &str =
    "The response is too large. Ask for fewer fields, or for fewer items at a time.";

impl Meter<'_> {
    /// Notes some more of the response.
    #[inline]
    pub(crate) fn add_bytes(self, count: usize) {
        let bytes = &self.counters.bytes;
        if self.is_shared {
            bytes.fetch_add(count, Ordering::Relaxed);
        } else {
            // One task writes the response.
            let before = bytes.load(Ordering::Relaxed);
            bytes.store(before.saturating_add(count), Ordering::Relaxed);
        }
    }

    /// Notes that there was to be more than the response may have. That is not made, and the
    /// response is refused wherever this is found.
    #[cold]
    #[inline(never)]
    pub(crate) fn go_over(self, limits: &Limits) {
        if !self.counters.is_over(limits) {
            let more = limits.response_bytes.saturating_add(1);
            self.add_bytes(more.min(Limits::MOST_BYTES));
        }
    }
}

impl Counters {
    /// Notes some more of the response where another task may do so as well.
    pub(super) fn add_bytes(&self, count: usize) {
        self.bytes.fetch_add(count, Ordering::Relaxed);
    }

    /// How long the response is so far.
    pub(crate) fn bytes(&self) -> usize {
        Self::written(self.bytes.load(Ordering::Relaxed))
    }

    /// How many errors of fields there were.
    pub(crate) fn errors(&self) -> u32 {
        self.errors.load(Ordering::Relaxed)
    }

    /// Notes that a resolver goes over so many selections of its field. It may do that for
    /// each of a lot of objects, whose part of the response can be short. So beyond a number
    /// that few requests get to, each counts as a byte of the response, which is less than
    /// it takes if it is resolved.
    pub(crate) fn add_looked_at(&self, count: usize, limits: &Limits) {
        let more = u32::try_from(count).unwrap_or(u32::MAX);
        let before = self
            .looked_at
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |looked_at| {
                Some(looked_at.saturating_add(more))
            })
            .unwrap_or_else(|looked_at| looked_at);
        let counted = count.saturating_sub(limits.looked_at.saturating_sub(before) as usize);
        if counted > 0 {
            self.add_bytes(counted);
        }
    }

    /// Notes an error, and gives how many there were before it.
    pub(crate) fn note_error(&self, error: &ServerError) -> u32 {
        self.add_bytes(length_of(error));
        self.errors.fetch_add(1, Ordering::Relaxed)
    }

    /// The same for the error that ends the work. The one that says that a limit is reached
    /// does not count for it.
    pub(crate) fn note_last_error(&self, error: &ServerError, limits: &Limits) {
        if !self.is_over(limits) {
            self.note_error(error);
        }
    }

    /// Counts what an answer took that was made once for several, as if it was made here.
    #[cfg(feature = "shared-subscriptions")]
    pub(crate) fn count_as(&self, other: &Self) {
        // Destructured, so that nothing new is left out.
        let Self {
            bytes,
            errors,
            values,
            held_values,
            sure_values,
            refused_values,
            read_values,
            ahead,
            looked_at,
            is_made,
            #[cfg(feature = "incremental-delivery")]
                parts: _,
        } = other;
        for (own, other) in [
            (&self.bytes, bytes),
            (&self.values, values),
            (&self.held_values, held_values),
            (&self.sure_values, sure_values),
        ] {
            own.store(other.load(Ordering::Relaxed), Ordering::Relaxed);
        }
        for (own, other) in [
            (&self.refused_values, refused_values),
            (&self.read_values, read_values),
            (&self.errors, errors),
            (&self.ahead, ahead),
            (&self.looked_at, looked_at),
        ] {
            own.store(other.load(Ordering::Relaxed), Ordering::Relaxed);
        }
        self.is_made
            .store(is_made.load(Ordering::Relaxed), Ordering::Relaxed);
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
    pub(crate) fn noted(&self, limits: &Limits) -> Result<(), Box<ServerError>> {
        if self.is_over(limits) {
            self.check(limits).map_err(Box::new)?;
        }
        Ok(())
    }

    /// The error if it is.
    #[cold]
    pub(crate) fn check(&self, limits: &Limits) -> ServerResult<()> {
        if !self.is_over(limits) {
            return Ok(());
        }
        self.check_planned(limits)?;
        let bytes = self.bytes.load(Ordering::Relaxed);
        let looked_at = self.looked_at.load(Ordering::Relaxed);
        // What the response has without the selections that count as some of it.
        let written = bytes.saturating_sub(looked_at.saturating_sub(limits.looked_at) as usize);
        let (code, message) = if bytes > limits.response_bytes && written <= limits.response_bytes {
            (
                ErrorCode::TooManyLookaheadSelections,
                "Resolvers look at too many selections. Ask for fewer fields, or for fewer items \
                 at a time.",
            )
        } else if bytes > limits.response_bytes {
            (ErrorCode::ResponseTooLarge, TOO_LARGE)
        } else {
            (
                ErrorCode::TooManyExecutionErrors,
                "Too many fields of the response have an error.",
            )
        };
        Err(limits.refuse(code, message, None, None))
    }
}

/// Some of the response that is noted ahead, for what may have to be said later. It is given
/// back when this is dropped, and there is no other way to note less than there was.
#[cfg(feature = "incremental-delivery")]
#[must_use]
pub(crate) struct Reserved<'a> {
    meter: Meter<'a>,
    limits: &'a Limits,
    bytes: usize,
}

#[cfg(feature = "incremental-delivery")]
impl<'a> Reserved<'a> {
    pub(crate) const fn new(meter: Meter<'a>, limits: &'a Limits) -> Self {
        Self {
            meter,
            limits,
            bytes: 0,
        }
    }

    pub(crate) fn add(&mut self, count: usize) {
        self.meter.add_bytes(count);
        self.bytes = self.bytes.saturating_add(count);
    }
}

#[cfg(feature = "incremental-delivery")]
impl Drop for Reserved<'_> {
    fn drop(&mut self) {
        let counters = self.meter.counters;
        // What is over a limit stays so: whatever was to be told of that is told.
        if self.bytes == 0 || counters.is_over(self.limits) {
            return;
        }
        let less = |bytes: usize| bytes.checked_sub(self.bytes);
        let bytes = &counters.bytes;
        let given = bytes.fetch_update(Ordering::Relaxed, Ordering::Relaxed, less);
        debug_assert!(given.is_ok(), "less was noted than is given back");
    }
}

/// How much text there is before it is noted. All threads that work on a batch
/// count together, so this is not done for each value.
pub(crate) const CHARGED_AT_ONCE: usize = 64 * 1024;

/// The same for text that is kept on its own. There can be one for each item of a
/// list.
pub(crate) const CHARGED_ALONE: usize = 256;

/// A value of the response that is kept until there is what goes before it. It is noted, so
/// there is no other way to make one than [`Meter::keep`], and none to get the value back
/// but to write it, which can be done once.
#[derive(Debug)]
#[must_use]
pub(crate) struct Kept(Value);

// There is one for each field or item that is there before its turn.
const _: () = assert!(size_of::<Kept>() == size_of::<Value>());

impl Meter<'_> {
    /// Notes text to keep it. It is an error if the response is too long with it.
    pub(crate) fn keep_text(
        self,
        mut text: Rendered,
        limits: &Limits,
    ) -> Result<KeptText, Box<ServerError>> {
        self.add_bytes(text.charge());
        self.counters.noted(limits)?;
        Ok(KeptText(text))
    }

    /// Notes a value to keep it. It is an error if the response is too long with it.
    #[inline]
    pub(crate) fn keep(self, value: Value, limits: &Limits) -> Result<Kept, Box<ServerError>> {
        self.add_bytes(value.uncharged());
        self.counters.noted(limits)?;
        Ok(Kept(value))
    }
}

impl Kept {
    /// Writes it in its place.
    #[inline]
    pub(crate) fn put(self, out: &mut JsonWriter) {
        out.add_charged(self.0.uncharged());
        out.put(self.0);
    }
}

/// The same for text that may have more than one place. It was noted for the first copy,
/// and each further one is noted with what it goes into.
#[derive(Debug)]
#[must_use]
pub(crate) struct KeptText(Rendered);

impl KeptText {
    pub(crate) fn copy(&mut self, out: &mut JsonWriter) {
        out.copy_text(&mut self.0);
    }
}

/// What comes with the data of a response, or of one event of a subscription. Each event
/// has a new one, so nothing of one is there for the next.
#[derive(Debug, Default)]
pub(crate) struct Answer {
    /// Most have none, so there is only a pointer until there is one.
    errors: OnceLock<Box<Mutex<Vec<ServerError>>>>,
    pub(crate) counters: Counters,
}

/// How many of the errors a response has that is refused for having too many.
const FEW_ERRORS: usize = 10;

impl Answer {
    /// For what is sent after the first response, or after the part that this is for.
    #[cfg(feature = "incremental-delivery")]
    pub(crate) fn part(&self) -> Self {
        let mut part = Self::default();
        part.counters.parts = self.counters.parts.saturating_add(1);
        part
    }

    /// How many parts in each other may be in this one. What is deeper is not to be left for
    /// later.
    #[cfg(feature = "incremental-delivery")]
    pub(crate) fn room_for_parts(&self) -> usize {
        Later::MOST_IN_EACH_OTHER.saturating_sub(self.counters.parts.into())
    }

    const fn is_part(&self) -> bool {
        #[cfg(feature = "incremental-delivery")]
        return self.counters.parts != 0;
        #[cfg(not(feature = "incremental-delivery"))]
        false
    }

    /// Makes it a new one, unless that is more than to begin to count again.
    #[inline]
    pub(crate) fn begin_anew(&mut self) -> bool {
        let Self { errors, counters } = self;
        let has_none = errors.get_mut().is_none();
        if has_none {
            *counters = Counters::default();
        }
        has_none
    }

    #[inline]
    pub(crate) fn is_made(&self) -> bool {
        self.counters.is_made.load(Ordering::Relaxed)
    }

    /// The `counters` may be those of a batch.
    pub(crate) fn add_error(&self, counters: &Counters, limits: &Limits, error: ServerError) {
        if (counters.note_error(&error) as usize) < limits.execution_errors {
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
        counters: &Counters,
        limits: &Limits,
        operation: &PreparedOperation,
        is_event: bool,
    ) {
        self.counters.is_made.store(true, Ordering::Relaxed);
        if let Some(errors) = self.errors.get() {
            let mut errors = std::mem::take(&mut *errors.lock().unwrap());
            if response.errors.is_empty() {
                errors.shrink_to_fit();
                response.errors = errors;
            } else {
                response.errors.append(&mut errors);
            }
        }
        #[cfg(feature = "dynamic-schema")]
        drop_told_nulls(&mut response.errors);
        counters.add_bytes(uncounted);
        if let Err(err) = counters.check(limits) {
            // The error may be there already, from where the work ended.
            response.errors.retain(|other| other.code != err.code);
            error_order::sort_errors(&mut response.errors, operation);
            // There may be many parts that end like this.
            response
                .errors
                .truncate(if self.is_part() { 0 } else { FEW_ERRORS });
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

/// Takes out the errors that only say that a value is `null`, where a resolver told why it
/// is: there is one error for a place in the response. The error is looked for here and not
/// where the value is, so that it is one pass, and none for a response without errors.
#[cfg(feature = "dynamic-schema")]
fn drop_told_nulls(errors: &mut Vec<ServerError>) {
    if errors.len() < 2 || !errors.iter().any(ServerError::is_unwanted_null) {
        return;
    }
    let told = errors.iter().filter(|error| !error.is_unwanted_null());
    let told: HashSet<&[PathSegment]> = told.map(ServerError::path).collect();
    let is_kept = |error: &ServerError| !error.is_unwanted_null() || !told.contains(error.path());
    let kept: Vec<bool> = errors.iter().map(is_kept).collect();
    let mut kept = kept.into_iter();
    errors.retain(|_| kept.next().unwrap_or(true));
}

/// How long an error is as JSON in a list of them, with what is after it there.
pub(crate) fn length_of(error: &ServerError) -> usize {
    error.json_len() + 1
}

#[cfg(all(test, feature = "incremental-delivery"))]
mod tests {
    use super::*;
    use crate::budget::Requested;

    #[test]
    fn what_is_reserved_is_given_back_once() {
        let (counters, requested) = (Counters::default(), Requested::default());
        let limits = Limits {
            response_bytes: 1000,
            ..Limits::default()
        };
        let meter = Meter::new(&counters, &requested);
        meter.add_bytes(10);
        let reserve = |counts: &[usize]| {
            let mut reserved = Reserved::new(meter, &limits);
            counts.iter().for_each(|count| reserved.add(*count));
            reserved
        };
        let (one, other) = (reserve(&[256, 256]), reserve(&[256]));
        assert_eq!(counters.bytes(), 10 + 3 * 256);
        drop(one);
        assert_eq!(counters.bytes(), 10 + 256);
        drop(other);
        drop(reserve(&[]));
        assert_eq!(counters.bytes(), 10);
        // A response that is refused stays so.
        let one = reserve(&[256]);
        meter.add_bytes(1000);
        drop(one);
        assert!(counters.is_over(&limits));
        assert_eq!(counters.bytes(), 10 + 256 + 1000);
    }
}
