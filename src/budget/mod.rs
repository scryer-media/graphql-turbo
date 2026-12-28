// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What a request has used up of what a schema lets it use.

mod input;
mod response;
pub(crate) mod side_by_side;
pub(crate) mod turns;
mod validation;
mod waiting;

use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

pub(crate) use self::input::{
    Charged, TOO_MANY, Values, literal_weight, text_weight, weight, weight_of_text,
};
pub(crate) use self::response::{Answer, CHARGED_ALONE, CHARGED_AT_ONCE, Kept, Noted};
pub(crate) use self::validation::{Stepped, Steps, Walked};
pub(crate) use self::waiting::Waits;
use crate::{ErrorCode, ServerError, ServerResult};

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{request::parse_document, validation::Limits, value};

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
