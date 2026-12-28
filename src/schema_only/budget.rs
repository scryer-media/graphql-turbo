// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Without the feature `resolvers` there is no request whose values are counted. So
//! [`Values`] has neither counters nor a limit here, but what a value weighs is the same.

#[path = "../budget/weight.rs"]
mod weight;

pub(crate) use self::weight::{SMALL_ROOM, literal_weight, room_weight, text_weight, weight};
use crate::{Pos, ServerError, Value, error::InputErrorParts};

#[derive(Copy, Clone)]
pub(crate) struct Values<'a>(std::marker::PhantomData<&'a ()>);

/// Says that something was counted, and there is nothing to count.
#[must_use]
pub(crate) struct Charged(());

impl Charged {
    pub(crate) const ELSEWHERE: Self = Self(());

    pub(crate) const fn part(&self) -> Self {
        Self(())
    }
}

impl Values<'_> {
    pub(crate) const UNCOUNTED: Self = Self(std::marker::PhantomData);

    pub(crate) const fn are_counted(&self) -> bool {
        false
    }

    pub(crate) const fn add(&self, _count: usize) -> Option<Charged> {
        Some(Charged(()))
    }

    pub(crate) const fn lend<'v>(
        &self,
        value: &'v Value,
        _pos: Pos,
    ) -> Result<(&'v Value, Charged), Box<ServerError>> {
        Ok((value, Charged(())))
    }

    /// There is never one, as nothing is refused.
    #[cold]
    pub(crate) fn refused(&self) -> Box<InputErrorParts> {
        InputErrorParts::new(String::new(), None)
    }
}
