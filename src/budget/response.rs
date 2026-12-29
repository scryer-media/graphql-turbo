// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What the response takes: its bytes, its errors, and the values that are kept for it.

use std::sync::{Mutex, OnceLock, atomic::Ordering};

use graphql_turbo_value::Rendered;

use super::{Counters, Meter};
use crate::{
    ErrorCode, JsonWriter, PathSegment, Response, ServerError, ServerResult, Value,
    document_cache::PreparedOperation, error_order, validation::Limits,
};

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

    /// Notes less of the response, of which some was noted ahead. What is over a limit stays
    /// so: whatever was to be told of that is told.
    #[cfg(feature = "incremental-delivery")]
    pub(crate) fn give_back(&self, count: usize, limits: &Limits) {
        if !self.is_over(limits) {
            self.bytes.fetch_sub(count, Ordering::Relaxed);
        }
    }

    /// Notes an error, and gives how many there were before it.
    pub(crate) fn note_error(&self, error: &ServerError) -> u32 {
        self.add_bytes(length_of(error));
        self.errors.fetch_add(1, Ordering::Relaxed)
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
            (
                ErrorCode::ResponseTooLarge,
                "The response is too large. Ask for fewer fields, or for fewer items at a time.",
            )
        } else {
            (
                ErrorCode::TooManyExecutionErrors,
                "Too many fields of the response have an error.",
            )
        };
        Err(limits.refuse(code, message, None, None))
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

/// How many parts of an answer are in each other at most: groups of fields and streams. Each
/// is polled by the one that it is in, so they are on the stack together, with the fields
/// between them. `limit_nested_selections` lets a query have many more of them. A client has
/// to be ready for fields that come sooner than it asked, so none is an error.
///
/// Without optimizations each takes up to 18 KiB of the stack.
#[cfg(feature = "incremental-delivery")]
const MOST_PARTS: usize = 16;

impl Answer {
    /// For what is sent after the first response, or after the part that this is for.
    #[cfg(feature = "incremental-delivery")]
    pub(crate) fn part(&self) -> Self {
        let mut part = Self::default();
        part.counters.parts = self.counters.parts.saturating_add(1);
        part
    }

    /// Whether so many parts in each other may be in this one. Those that are in it are not
    /// to be left for later otherwise.
    #[cfg(feature = "incremental-delivery")]
    pub(crate) fn has_room_for_parts(&self, parts: usize) -> bool {
        usize::from(self.counters.parts).saturating_add(parts) <= MOST_PARTS
    }

    #[inline]
    pub(crate) const fn is_part(&self) -> bool {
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

/// How long an error is as JSON, about.
pub(crate) fn length_of(error: &ServerError) -> usize {
    const AROUND: usize = r#"{"message":"","locations":[{"line":1,"column":1}],"path":[]},"#.len();
    let path = error.path().iter().map(|segment| match segment {
        PathSegment::Field(name) => name.len() + 3,
        PathSegment::Index(_) => 2,
    });
    let extensions = error.extensions().iter();
    let extensions = extensions.map(|(name, value)| name.len() + 4 + value.json_len());
    AROUND + error.message.len() + path.sum::<usize>() + extensions.sum::<usize>()
}
