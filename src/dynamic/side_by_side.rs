// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Resolves the fields of an object, or the items of a list, side by side.

use std::task::{Context, Poll};

use futures_util::future::{BoxFuture, poll_fn};

use crate::{ServerError, ServerResult, Value, resolver_utils::turns::Turns, spent::Spent};

/// How many fields and items of a request wait at once, or of a batch of them. Those that
/// come after them are not begun before some of these are there. Each object and each list
/// has one that waits even so, or it would not go on.
const PENDING_AT_ONCE: u32 = 16 * 1024;

/// A field or an item that was begun.
pub(super) enum Child<'a> {
    /// The response has nothing for it.
    Nothing,
    Done(Value),
    Waits(BoxFuture<'a, ServerResult<Value>>),
}

/// Begins the one at an index.
pub(super) type Begin<'b, 'a> = &'b mut (dyn FnMut(usize) -> ServerResult<Child<'a>> + Send + 'b);

/// The values of `len` fields or items in their order, or the first error there is. They
/// are begun in order as well.
pub(super) async fn side_by_side(
    spent: &Spent,
    len: usize,
    begin: Begin<'_, '_>,
) -> ServerResult<Vec<Option<Value>>> {
    let mut all = SideBySide {
        spent,
        children: Vec::with_capacity(len),
        len,
        first: 0,
        waiting: 0,
        turns: Turns::new(),
        begin,
    };
    poll_fn(|cx| all.poll(cx)).await?;
    let children = std::mem::take(&mut all.children);
    Ok(children.into_iter().map(value_of).collect())
}

/// The same for fields that are resolved one after the other.
pub(super) async fn one_by_one(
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
        Child::Nothing | Child::Waits(_) => None,
    }
}

struct SideBySide<'b, 'a> {
    spent: &'b Spent,
    /// Those that were begun.
    children: Vec<Child<'a>>,
    len: usize,
    /// None of those before this one waits.
    first: usize,
    /// How many wait. The request counts them too.
    waiting: u32,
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
            && (self.waiting == 0 || self.spent.pending() < PENDING_AT_ONCE)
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
            spent,
            children,
            waiting,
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
            spent.remove_pending(1);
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
                    self.spent.add_pending();
                }
            }
        }
        self.children.push(child);
        Ok(())
    }
}

impl Drop for SideBySide<'_, '_> {
    fn drop(&mut self) {
        self.spent.remove_pending(self.waiting);
    }
}
