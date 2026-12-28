// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Resolves values side by side that are not written as text at once: what a dynamic
//! object or list has, and the entities of `_entities`.

use std::task::{Context, Poll};

use futures_util::future::{BoxFuture, poll_fn};

use super::{Requested, Waits, turns::Turns};
use crate::{ServerError, ServerResult, Value, validation::Limits};

/// A field or an item that was begun.
pub(crate) enum Child<'a> {
    /// The response has nothing for it.
    #[cfg(feature = "dynamic-schema")]
    Nothing,
    Done(Value),
    Waits(BoxFuture<'a, ServerResult<Value>>),
}

/// What is resolved side by side, which says how many of those that wait count.
#[derive(Copy, Clone)]
pub(crate) enum Siblings {
    /// Items of a list. Each that waits counts.
    Items,
    /// Fields of an object. All but one count: what the object is in waits as well, and
    /// counts for that one.
    #[cfg(feature = "dynamic-schema")]
    Fields,
}

impl Siblings {
    fn count(self, waiting: u32, waits: &mut Waits<'_>) {
        waits.set_others(match self {
            Self::Items => waiting.saturating_add(1),
            #[cfg(feature = "dynamic-schema")]
            Self::Fields => waiting,
        });
    }
}

/// Begins the one at an index.
pub(crate) type Begin<'b, 'a> = &'b mut (dyn FnMut(usize) -> ServerResult<Child<'a>> + Send + 'b);

/// The values of `len` fields or items in their order, or the first error there is. They
/// are begun in order as well, and no more than may wait at once.
pub(crate) async fn side_by_side(
    requested: &Requested,
    limits: &Limits,
    siblings: Siblings,
    len: usize,
    begin: Begin<'_, '_>,
) -> ServerResult<Vec<Option<Value>>> {
    let mut all = SideBySide {
        children: Vec::with_capacity(len),
        len,
        first: 0,
        siblings,
        waiting: 0,
        waits: Waits::new(requested),
        limits,
        turns: Turns::new(),
        begin,
    };
    poll_fn(|cx| all.poll(cx)).await?;
    let children = std::mem::take(&mut all.children);
    Ok(children.into_iter().map(value_of).collect())
}

/// The same for fields that are resolved one after the other.
#[cfg(feature = "dynamic-schema")]
pub(crate) async fn one_by_one(
    len: usize,
    begin: Begin<'_, '_>,
) -> ServerResult<Vec<Option<Value>>> {
    let mut values = Vec::with_capacity(len);
    for at in 0..len {
        values.push(match begin(at)? {
            Child::Waits(future) => Some(future.await?),
            child => value_of(child),
        });
    }
    Ok(values)
}

fn value_of(child: Child<'_>) -> Option<Value> {
    match child {
        Child::Done(value) => Some(value),
        Child::Waits(_) => None,
        #[cfg(feature = "dynamic-schema")]
        Child::Nothing => None,
    }
}

struct SideBySide<'b, 'a> {
    /// Those that were begun.
    children: Vec<Child<'a>>,
    len: usize,
    /// None of those before this one waits.
    first: usize,
    siblings: Siblings,
    /// How many of them wait.
    waiting: u32,
    waits: Waits<'b>,
    limits: &'b Limits,
    turns: Turns,
    begin: Begin<'b, 'a>,
}

impl SideBySide<'_, '_> {
    fn poll(&mut self, cx: &mut Context<'_>) -> Poll<ServerResult<()>> {
        self.turns.begin(cx.waker());
        if self.waiting > 0 {
            self.go_on(cx)?;
        }
        while self.children.len() < self.len
            && self.waits.has_room_next_to(self.waiting, self.limits)
        {
            self.begin_next(cx)?;
        }
        if self.waiting == 0 {
            Poll::Ready(Ok(()))
        } else {
            Poll::Pending
        }
    }

    fn go_on(&mut self, cx: &Context<'_>) -> ServerResult<()> {
        let Self {
            children,
            siblings,
            waiting,
            waits,
            ..
        } = self;
        let len = children.len();
        self.turns.each(self.first, len, cx.waker(), |at, cx| {
            let child = &mut children[at];
            let Child::Waits(future) = child else {
                return Ok(false);
            };
            let Poll::Ready(value) = future.as_mut().poll(cx) else {
                return Ok(true);
            };
            *child = Child::Done(value?);
            *waiting -= 1;
            siblings.count(*waiting, waits);
            Ok::<_, ServerError>(false)
        })?;
        let before = &children[self.first..];
        self.first += before
            .iter()
            .take_while(|child| !matches!(child, Child::Waits(_)))
            .count();
        Ok(())
    }

    fn begin_next(&mut self, cx: &Context<'_>) -> ServerResult<()> {
        let at = self.children.len();
        // The others of its block are asked for in order, so it has a waker even if it
        // does not wait.
        let mut cx = Context::from_waker(self.turns.waker(at, cx.waker()));
        let mut child = (self.begin)(at)?;
        if let Child::Waits(future) = &mut child {
            match future.as_mut().poll(&mut cx) {
                Poll::Ready(value) => child = Child::Done(value?),
                Poll::Pending => {
                    self.waiting += 1;
                    self.siblings.count(self.waiting, &mut self.waits);
                }
            }
        }
        self.children.push(child);
        Ok(())
    }
}
