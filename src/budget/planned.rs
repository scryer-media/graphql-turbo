// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What a request has planned: how its selections are resolved, for each type of object
//! that they are resolved on.

use std::sync::atomic::{AtomicU32, Ordering};

use super::{Counters, Meter};
use crate::{ErrorCode, LimitKind, ServerError, validation::Limits};

/// How many selections went into the plans of a request.
///
/// A plan is kept with its selection set, for each type of object that there was in the
/// data. The selections of an operation are counted once before it begins, so without
/// this they would take as much again for each type. The numbers stay at the most that
/// fits here.
#[derive(Debug, Default)]
pub(super) struct Planned {
    /// The fields of the plans, each once. A plan without any counts as one with one.
    fields: AtomicU32,
    /// The selections that were copied to make one selection set of several.
    merged: AtomicU32,
}

/// What selections are counted for, each with the limit for itself: an operation has each
/// of its selections no more than once in one of these for a type.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Selected {
    Fields,
    Merged,
}

impl Meter<'_> {
    /// Notes selections that are planned next. If these are too many the answer is refused,
    /// and there is to be no plan. Then the others that follow are refused as well.
    pub(crate) fn plan(
        self,
        selected: Selected,
        count: usize,
        limits: &Limits,
    ) -> Result<(), Box<ServerError>> {
        let planned = &self.requested.planned;
        let planned = match selected {
            Selected::Fields => &planned.fields,
            Selected::Merged => &planned.merged,
        };
        let count = u32::try_from(count).unwrap_or(u32::MAX);
        let add = |before: u32| Some(before.saturating_add(count));
        let (Ok(before) | Err(before)) =
            planned.fetch_update(Ordering::Relaxed, Ordering::Relaxed, add);
        if before.saturating_add(count) as usize <= limits.selections {
            return Ok(());
        }
        self.counters.refuse_plans();
        Err(Box::new(too_many(limits)))
    }
}

/// Set in the length of an answer that is refused for its plans. No response is as long,
/// and no limit: see [`Limits::MOST_BYTES`].
const REFUSED: usize = Limits::MOST_BYTES + 1;

impl Counters {
    /// Ends the answer as a response does that is too long. So all that looks whether there
    /// is to be more of it looks at one number.
    #[cold]
    fn refuse_plans(&self) {
        self.bytes.fetch_or(REFUSED, Ordering::Relaxed);
    }

    /// How long the response is without what [`Self::refuse_plans`] set.
    pub(super) const fn written(bytes: usize) -> usize {
        bytes & !REFUSED
    }

    /// The error if it was refused for its plans.
    pub(super) fn check_planned(&self, limits: &Limits) -> Result<(), ServerError> {
        if self.bytes.load(Ordering::Relaxed) & REFUSED != 0 {
            return Err(too_many(limits));
        }
        Ok(())
    }
}

fn too_many(limits: &Limits) -> ServerError {
    let limit = limits.selections;
    ServerError::coded(
        ErrorCode::TooManySelections,
        format!(
            "The query has more than `{limit}` selections if each counts for every type of \
             object it is resolved on"
        ),
        None,
    )
    .with_limit(LimitKind::Selections, limits, None)
}
