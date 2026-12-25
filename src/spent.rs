//! What a request has used up of what a schema lets it use.

use std::sync::{
    Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

use crate::{ErrorCode, Response, ServerError, document_cache::PreparedOperation, error_order};

/// Counts for one request, or for all requests of a batch together.
#[derive(Debug, Default)]
pub(crate) struct Spent {
    /// The errors of fields.
    errors: AtomicUsize,
}

/// What comes with the data of a response, or of one event of a subscription.
#[derive(Debug, Default)]
pub(crate) struct Answer {
    errors: Mutex<Vec<ServerError>>,
    /// Whether there were more errors than are kept.
    is_cut: AtomicBool,
    pub(crate) spent: Spent,
}

impl Answer {
    /// `spent` may be that of a batch.
    pub(crate) fn add_error(&self, spent: &Spent, limit: usize, error: ServerError) {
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
