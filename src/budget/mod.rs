// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What a request has used up of what a schema lets it use.

mod ahead;
pub(crate) mod connection;
#[cfg(feature = "resolvers")]
mod defaults;
mod held;
pub(crate) mod input;
mod planned;
mod response;
pub(crate) mod side_by_side;
pub(crate) mod turns;
mod validation;
pub(crate) mod weight;

use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering},
};

pub(crate) use self::ahead::Ahead;
#[cfg(feature = "resolvers")]
pub(crate) use self::defaults::Defaults;
#[cfg(feature = "incremental-delivery")]
pub(crate) use self::held::HeldMemory;
pub(crate) use self::held::{Held, HeldValues};
pub(crate) use self::input::{Charged, Step, Values};
use self::planned::Planned;
pub(crate) use self::planned::Selected;
#[cfg(feature = "incremental-delivery")]
pub(crate) use self::response::Reserved;
pub(crate) use self::response::{
    Answer, CHARGED_ALONE, CHARGED_AT_ONCE, Kept, KeptText, TOO_LARGE, length_of,
};
pub(crate) use self::validation::{Stepped, Steps, Walked};
pub(crate) use self::weight::{SMALL_ROOM, literal_weight, room_weight, text_weight, weight};
use crate::{ErrorCode, LimitMode, ServerResult, http::Room, validation::Limits};

/// What a request counts with, if it is not alone. No request is of both.
pub(crate) enum Peers {
    /// The other requests of its batch.
    Batch(Batch),
    /// The other operations of its WebSocket connection.
    Connection(Arc<Room>),
}

impl Peers {
    #[inline]
    pub(crate) fn batch(&self) -> Option<&Batch> {
        match self {
            Self::Batch(batch) => Some(batch),
            Self::Connection(_) => None,
        }
    }

    #[inline]
    pub(crate) fn room(&self) -> Option<&Room> {
        match self {
            Self::Batch(_) => None,
            Self::Connection(room) => Some(room),
        }
    }
}

/// What the requests of a batch count together: what each has of its own if it is not in
/// one, and what only a batch counts.
#[derive(Debug, Default)]
pub(crate) struct Batch {
    /// The limits that all of its requests are held to, if they are marked.
    pub(crate) limit_mode: Option<LimitMode>,
    pub(crate) counters: Counters,
    pub(crate) requested: Requested,
    /// The selections of the operations.
    selections: AtomicUsize,
    /// The items of the documents that were parsed.
    items: AtomicUsize,
    values: BatchValues,
}

/// The input values of all requests of a batch.
#[derive(Debug, Default)]
pub(crate) struct BatchValues {
    /// Those of the resolvers that wait.
    held: AtomicUsize,
    /// The most that the resolvers had at once, or that one was refused.
    most: AtomicUsize,
    /// How many the resolvers have read in all.
    read: AtomicU32,
    /// How many the check of the variables has read.
    checked: AtomicUsize,
    /// How many the validation has read.
    validated: AtomicUsize,
}

/// Counts for one answer: the response of a request, or one event of a subscription, which
/// has all of the limits again. The requests of a batch have one of these together.
#[derive(Debug, Default)]
pub(crate) struct Counters {
    /// How long the response is, with its errors.
    bytes: AtomicUsize,
    /// The errors of fields. More than fit here do not fit in memory.
    errors: AtomicU32,
    /// The input values that resolvers hold which wait, with those that the last one has read,
    /// or all that a step before the fields has read. See [`Values`]. Each request of a batch
    /// has these for itself.
    values: AtomicUsize,
    /// Those of the resolvers that wait.
    held_values: AtomicUsize,
    /// Fewer than this many may be read without another look at the limit. For the fields it
    /// is the most there were, and it stays at 0 in a batch.
    sure_values: AtomicUsize,
    /// The most that a resolver was refused. It stays at the most that fits here.
    refused_values: AtomicU32,
    /// How many input values the resolvers have read in all, without the single ones. Those
    /// of a batch count together. It stays at the most that fits here, and a limit that is
    /// larger is none.
    read_values: AtomicU32,
    /// How much memory it asked for because others like it took so much, see
    /// [`Self::takes_ahead`]. It takes no more than fits here.
    ahead: AtomicU32,
    /// How many selections its resolvers looked at, see [`Self::add_looked_at`]. It stays
    /// at the most that fits here.
    looked_at: AtomicU32,
    /// Whether the response is made. That of a batch does not tell this.
    is_made: AtomicBool,
    /// How many parts of an answer are in each other down to the one that this is for, which
    /// has errors of its own. All else counts where the answer does. None for the answer.
    #[cfg(feature = "incremental-delivery")]
    parts: u8,
}

/// Counts for one request for as long as it goes on, over all events of a subscription.
/// The requests of a batch have one of these together.
///
/// Nothing in here is used up. What waits counts until it is done, and the values that a
/// request has itself are what each of its answers may read beyond the limit.
#[derive(Debug, Default)]
pub(crate) struct Requested {
    /// How many fields and items wait for something, see
    /// [`SideBySide`](side_by_side::SideBySide). While an operation of a WebSocket connection
    /// runs, those of the others are among them, see [`connection`].
    pending: AtomicU32,
    /// What the objects among them take, see [`Self::hold`].
    held: AtomicU32,
    /// How many input values the request has itself, without those of its variables unless
    /// it is in a batch. It stays at the most that fits here.
    own_values: AtomicU32,
    /// What the plans were made of that it asked for first.
    planned: Planned,
    /// Those of its variables, once it matters how many these are. 0 until then. It stays
    /// at the most that fits here.
    variables: AtomicU32,
}

/// Where a request counts: for itself, for an event, or together with a batch.
#[derive(Clone, Copy)]
pub(crate) struct Meter<'a> {
    pub(crate) counters: &'a Counters,
    pub(crate) requested: &'a Requested,
    /// Whether other requests count there at the same time.
    // The rest for the input values is in a `ValueMeter`: this is at hand for each field.
    is_shared: bool,
}

/// Where a request counts its input values, which it does for itself also in a batch.
#[derive(Clone, Copy)]
pub(crate) struct ValueMeter<'a> {
    own: &'a Counters,
    requested: &'a Requested,
    /// Those of all requests of its batch if it is in one.
    batch: Option<&'a BatchValues>,
}

impl<'a> Meter<'a> {
    /// For what one task works on.
    #[inline]
    pub(crate) const fn new(counters: &'a Counters, requested: &'a Requested) -> Self {
        Self {
            counters,
            requested,
            is_shared: false,
        }
    }
}

impl<'a> ValueMeter<'a> {
    /// For a request alone, or an event.
    #[inline]
    pub(crate) const fn new(own: &'a Counters, requested: &'a Requested) -> Self {
        Self {
            own,
            requested,
            batch: None,
        }
    }
}

impl Batch {
    pub(crate) fn new(limit_mode: Option<LimitMode>) -> Self {
        Self {
            limit_mode,
            ..Self::default()
        }
    }

    /// Where its requests count.
    #[inline]
    pub(crate) const fn meter(&self) -> Meter<'_> {
        Meter {
            counters: &self.counters,
            requested: &self.requested,
            is_shared: true,
        }
    }

    /// Where one of its requests counts its input values, which has these for itself.
    #[inline]
    pub(crate) const fn value_meter<'a>(&'a self, own: &'a Counters) -> ValueMeter<'a> {
        ValueMeter {
            own,
            requested: &self.requested,
            batch: Some(&self.values),
        }
    }

    /// Counts the selections of a request of a batch, which keeps the limit itself.
    pub(crate) fn add_selections(&self, count: usize, limits: &Limits) -> ServerResult<()> {
        let limit = limits.selections;
        let before = self.selections.fetch_add(count, Ordering::Relaxed);
        if before.saturating_add(count) <= limit {
            return Ok(());
        }
        Err(limits.refuse(
            ErrorCode::TooManySelections,
            format!("The requests of the batch have more than `{limit}` selections with their fragments written out"),
            None,
            None,
        ))
    }

    /// How many items a document may have, if one may have so many without the others.
    pub(crate) fn items_left(&self, limit: usize) -> usize {
        limit.saturating_sub(self.items.load(Ordering::Relaxed))
    }

    /// How many selections and how many items there were so far.
    pub(crate) fn document_totals(&self) -> (usize, usize) {
        let [selections, items] = [&self.selections, &self.items];
        (
            selections.load(Ordering::Relaxed),
            items.load(Ordering::Relaxed),
        )
    }

    pub(crate) fn add_items(&self, count: usize) {
        self.items.fetch_add(count, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use graphql_turbo_value::Variables;

    use super::*;
    use crate::{request::parse_document, value};

    /// Each of these is within the limit alone, and the second is not after the first.
    #[test]
    fn the_requests_of_a_batch_share_each_limit() {
        let batch = Batch::default();
        let limits = Limits {
            response_bytes: 10,
            document_items: 3,
            selections: 10,
            ..Limits::default()
        };

        assert!(parse_document("{ a b }", &limits, Some(&batch)).is_ok());
        let err = parse_document("{ a b }", &limits, Some(&batch)).unwrap_err();
        assert_eq!(err.code, Some(ErrorCode::TooManyDocumentItems));
        assert!(parse_document("{ a b }", &limits, None).is_ok());

        assert!(batch.add_selections(6, &limits).is_ok());
        let err = batch.add_selections(6, &limits).unwrap_err();
        assert_eq!(err.code, Some(ErrorCode::TooManySelections));

        let list = value!([1, 2, 3, 4, 5]);
        let (own, none) = (Counters::default(), Variables::default());
        let values = || batch.value_meter(&own).values(10, &none);
        assert!(values().spend(&list).is_some());
        assert!(values().spend(&list).is_none());

        batch.meter().add_bytes(6);
        assert!(batch.counters.noted(&limits).is_ok());
        batch.meter().add_bytes(6);
        let err = batch.counters.noted(&limits).unwrap_err();
        assert_eq!(err.code, Some(ErrorCode::ResponseTooLarge));
    }

    /// Each answer may read what the request has itself, beyond the limit.
    #[test]
    fn what_a_request_has_itself_is_there_for_each_answer() {
        let requested = Requested::default();
        let variables = Variables::from_value(value!({ "list": [1, 2, 3] }));
        requested.set_own_values(5);
        for counters in [(); 3].map(|()| Counters::default()) {
            let values = ValueMeter::new(&counters, &requested).values(10, &variables);
            assert!(values.add(10 + 5 + 4).is_some());
            assert!(values.add(1).is_none());
        }
    }

    /// The requests of a batch may read what all of them have, and only once.
    #[test]
    fn what_the_requests_of_a_batch_have_is_there_once() {
        let (batch, own) = (Batch::default(), Counters::default());
        let variables = Variables::from_value(value!({ "list": [1, 2, 3] }));
        for _ in 0..2 {
            batch.add_own_values(5, &variables);
        }
        let values = || batch.value_meter(&own).values(10, &variables);
        assert!(values().add(10 + 5 + 4).is_some());
        assert!(values().add(5 + 4).is_some());
        assert!(values().add(1).is_none());
    }
}
