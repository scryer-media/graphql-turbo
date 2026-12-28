// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What the response takes: its bytes, its errors, and the values that are kept for it.

use std::sync::{Mutex, OnceLock, atomic::Ordering};

use super::Spent;
use crate::{
    ErrorCode, PathSegment, Response, ServerError, ServerResult, Value,
    document_cache::PreparedOperation, error_order, validation::Limits,
};

/// How many selections the resolvers of a request look at before it counts. A thousand
/// objects that each look at a thousand are as many.
const LOOKED_AT: u32 = 1024 * 1024;

impl Spent {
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
