// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What begins several things at once and waits for them: the items of a list, the fields
//! of an object, the columns of many rows.
//!
//! There is one [`SideBySide`] for each such level. It says when the next ones are begun,
//! which of those that wait are polled, and how many of them the request counts. What
//! they are, and where their values go, is up to the [`Children`].

use std::{
    collections::VecDeque,
    future::{Future, poll_fn},
    ops::Range,
    pin::Pin,
    sync::atomic::Ordering,
    task::{Context, Poll, Waker},
};

use futures_util::future::BoxFuture;

use super::{Requested, turns::Turns};
use crate::{
    ServerError, ServerResult, Value,
    context::QueryEnv,
    resolver_utils::stage::{Rests, Staged, ToPoll, Waited},
    validation::Limits,
};

/// What a level has.
///
/// Those that have to wait are numbered from 0, in the order in which they are begun.
pub(crate) trait Children {
    type Error;
    /// What is there only while some are begun one after the other.
    type Round: Default;

    /// The numbers of those that were begun, without the first ones if these are done.
    fn there(&self) -> Range<usize>;

    /// Whether there is room for what becomes of the next ones before it is their turn to
    /// be written.
    fn has_room(&self, _limits: &Limits) -> bool {
        true
    }

    /// Begins the next ones up to the first that has to wait, and polls each with the
    /// waker for its number.
    fn begin(&mut self, next: &mut Next<'_>, round: &mut Self::Round)
    -> Result<Begun, Self::Error>;

    /// Polls the one with a number, if it still waits.
    fn go_on(&mut self, number: usize, cx: &mut Context<'_>) -> Result<Turn, Self::Error>;
}

/// How far [`Children::begin`] got.
#[derive(Clone, Copy, PartialEq, Eq)]
#[must_use]
pub(crate) enum Begun {
    /// The last one has to wait, and there may be more.
    Waits,
    /// There are no more, and none of those that were begun now has to wait.
    All,
}

/// What became of one that had a turn.
#[derive(Clone, Copy, PartialEq, Eq)]
#[must_use]
pub(crate) enum Turn {
    Waits,
    Done,
    /// It was done before.
    Not,
}

/// For those that are begun.
pub(crate) struct Next<'n> {
    turns: &'n mut Turns,
    task: &'n Waker,
    /// Whether others wait already.
    pub(crate) others_wait: bool,
}

impl Next<'_> {
    /// The waker for the next number. It may be asked for again if the one with it did not
    /// have to wait.
    #[inline]
    pub(crate) fn waker(&mut self, number: usize) -> &Waker {
        self.turns.waker(number, self.task)
    }
}

/// Which of those that wait the request counts.
#[derive(Copy, Clone, PartialEq, Eq)]
pub(crate) enum Siblings {
    /// Items of a list: each of them.
    Items,
    /// Fields of an object, or of many: all but one. What the object is in waits as well,
    /// and counts for that one.
    Fields,
}

/// When the next one is begun.
#[derive(Copy, Clone, PartialEq, Eq)]
pub(crate) enum Order {
    /// As long as the request has room for one more that waits, or if none does here.
    Together,
    /// Once the one before it is done.
    InTurn,
}

/// How far the children of a level are.
///
/// Whatever has both drops the children first: then none of them is there when this one
/// takes back what the request counts for them.
pub(crate) struct SideBySide<'a> {
    requested: &'a Requested,
    turns: Turns,
    /// How many wait. More than fit here do not fit in memory.
    waiting: u32,
    siblings: Siblings,
    order: Order,
    /// Whether all were begun.
    is_begun: bool,
}

// There is one for each object and each list that waits.
const _: () = assert!(size_of::<SideBySide<'_>>() <= 24);

impl<'a> SideBySide<'a> {
    #[inline]
    pub(crate) const fn new(requested: &'a Requested, siblings: Siblings, order: Order) -> Self {
        Self {
            requested,
            turns: Turns::new(),
            waiting: 0,
            siblings,
            order,
            is_begun: false,
        }
    }

    /// For the next children of the same level, once all there were are done.
    #[inline]
    pub(crate) fn begin_again(&mut self) {
        self.turns = Turns::new();
        self.is_begun = false;
    }

    /// There are more children than there were.
    #[cfg(feature = "incremental-delivery")]
    #[inline]
    pub(crate) fn has_more(&mut self) {
        self.is_begun = false;
    }

    /// Notes how many wait now, and tells the request.
    #[inline]
    fn set_waiting(&mut self, waiting: u32) {
        let counted = |count: u32| match self.siblings {
            Siblings::Items => count,
            Siblings::Fields => count.saturating_sub(1),
        };
        let (before, now) = (counted(self.waiting), counted(waiting));
        self.waiting = waiting;
        let pending = &self.requested.pending;
        if now > before {
            pending.fetch_add(now - before, Ordering::Relaxed);
        } else if now < before {
            pending.fetch_sub(before - now, Ordering::Relaxed);
        }
    }

    #[inline]
    fn has_room<C: Children>(&self, limits: &Limits, children: &C) -> bool {
        // One can always be begun if none waits, or the level would not go on.
        self.waiting == 0
            || (self.order == Order::Together
                && (self.requested.pending.load(Ordering::Relaxed) as usize) < limits.waiting
                && !self.requested.holds_enough(limits)
                && children.has_room(limits))
    }

    /// Takes them as far as they get. It is not to be called again after an error.
    ///
    /// Until one of them has to wait, this does no more than to begin them.
    #[inline]
    pub(crate) fn poll<C: Children>(
        &mut self,
        cx: &Context<'_>,
        limits: &Limits,
        children: &mut C,
    ) -> Poll<Result<(), C::Error>> {
        if self.waiting > 0 {
            return self.go_on(cx, limits, children);
        }
        let mut round = C::Round::default();
        match self.begin_next(cx, children, &mut round)? {
            Begun::Waits => self.begin_others(cx, limits, children, &mut round),
            Begun::All => Poll::Ready(Ok(())),
        }
    }

    #[inline]
    fn begin_next<C: Children>(
        &mut self,
        cx: &Context<'_>,
        children: &mut C,
        round: &mut C::Round,
    ) -> Result<Begun, C::Error> {
        let mut next = Next {
            turns: &mut self.turns,
            task: cx.waker(),
            others_wait: self.waiting > 0,
        };
        children.begin(&mut next, round)
    }

    /// For a level that is made only now: its first one was begun with the waker of the
    /// task, as [`Turns`] would give it, and has to wait. Begins others as long as there is
    /// room.
    pub(crate) fn first_waits<C: Children>(
        &mut self,
        cx: &Context<'_>,
        limits: &Limits,
        children: &mut C,
    ) -> Poll<Result<(), C::Error>> {
        self.begin_others(cx, limits, children, &mut C::Round::default())
    }

    /// Counts the one that was begun last, and begins others as long as there is room.
    #[inline(never)]
    fn begin_others<C: Children>(
        &mut self,
        cx: &Context<'_>,
        limits: &Limits,
        children: &mut C,
        round: &mut C::Round,
    ) -> Poll<Result<(), C::Error>> {
        self.set_waiting(self.waiting + 1);
        while self.has_room(limits, children) {
            match self.begin_next(cx, children, round)? {
                Begun::Waits => self.set_waiting(self.waiting + 1),
                Begun::All => {
                    self.is_begun = true;
                    break;
                }
            }
        }
        Poll::Pending
    }

    /// Polls those that wait and may go on, and begins others if there is room then.
    #[inline(never)]
    fn go_on<C: Children>(
        &mut self,
        cx: &Context<'_>,
        limits: &Limits,
        children: &mut C,
    ) -> Poll<Result<(), C::Error>> {
        let there = children.there();
        let mut waiting = self.waiting;
        self.turns.begin(cx.waker(), there.start);
        self.turns
            .each(there.start, there.end, cx.waker(), |number, cx| {
                Ok(match children.go_on(number, cx)? {
                    Turn::Waits => true,
                    Turn::Done => {
                        waiting -= 1;
                        false
                    }
                    Turn::Not => false,
                })
            })?;
        self.set_waiting(waiting);
        if !self.is_begun && self.has_room(limits, children) {
            let mut round = C::Round::default();
            match self.begin_next(cx, children, &mut round)? {
                Begun::Waits => return self.begin_others(cx, limits, children, &mut round),
                Begun::All => self.is_begun = true,
            }
        }
        if self.waiting > 0 {
            Poll::Pending
        } else {
            Poll::Ready(Ok(()))
        }
    }
}

impl<'a> SideBySide<'a> {
    /// The request that counts them.
    #[inline]
    pub(crate) const fn requested(&self) -> &'a Requested {
        self.requested
    }
}

impl Drop for SideBySide<'_> {
    #[inline]
    fn drop(&mut self) {
        if self.waiting > 0 {
            self.set_waiting(0);
        }
    }
}

/// How many entries a level has at most from the first that waits, if there would be one
/// for each that is done after that. There can be many more items than may wait at once,
/// and the first may be the last that is done.
pub(crate) fn has_room_for_entries(entries: usize, limits: &Limits) -> bool {
    const LEAST: usize = 64;
    entries < limits.waiting.max(LEAST).saturating_mul(4)
}

/// [`Children`] that are futures of one type, each at a place of its own.
pub(crate) trait Futures {
    type Future: ToPoll<Output = Self::Value>;
    /// What a future ends with.
    type Value;
    type Error;

    /// The future of the one at an index. `None` if it is done without one.
    fn begin(&mut self, at: usize) -> Result<Option<Self::Future>, Self::Error>;

    /// Takes the value of the one at an index.
    fn take(&mut self, at: usize, value: Self::Value) -> Result<(), Self::Error>;

    /// See [`Waited::may_have_text`]. `None` if none of these ever has one before it is done.
    fn may_have_text(&self, waited: Waited<Self::Value>) -> Option<Waited<Self::Value>>;

    /// Takes the text of one that waits, and keeps the future for what is left. If there is
    /// no text, this gives the future back.
    fn keep(
        &mut self,
        at: usize,
        future: Self::Future,
        waited: Waited<Self::Value>,
    ) -> Result<Option<Self::Future>, Self::Error>;
}

impl<F: Futures> Futures for &mut F {
    type Future = F::Future;
    type Value = F::Value;
    type Error = F::Error;

    #[inline]
    fn begin(&mut self, at: usize) -> Result<Option<F::Future>, F::Error> {
        (**self).begin(at)
    }

    #[inline]
    fn take(&mut self, at: usize, value: F::Value) -> Result<(), F::Error> {
        (**self).take(at, value)
    }

    #[inline(always)]
    fn may_have_text(&self, waited: Waited<F::Value>) -> Option<Waited<F::Value>> {
        (**self).may_have_text(waited)
    }

    fn keep(
        &mut self,
        at: usize,
        future: F::Future,
        waited: Waited<F::Value>,
    ) -> Result<Option<F::Future>, F::Error> {
        (**self).keep(at, future, waited)
    }
}

/// Futures that are begun in their order.
pub(crate) struct Begins<F: Futures> {
    all: F,
    /// How many there are.
    len: usize,
    /// How many were begun.
    begun: usize,
    /// How many futures before those below are done.
    passed: usize,
    /// Each with the index it is for, until it is done.
    futures: VecDeque<Option<(usize, F::Future)>>,
}

impl<F: Futures> Begins<F> {
    pub(crate) const fn new(all: F, len: usize) -> Self {
        Self {
            all,
            len,
            begun: 0,
            passed: 0,
            futures: VecDeque::new(),
        }
    }

    /// Keeps what is left of one that was polled just now, if its text is there.
    #[cold]
    #[inline(never)]
    fn keep(&mut self, number: usize, waited: Waited<F::Value>) -> Result<Turn, F::Error> {
        let entry = &mut self.futures[number - self.passed];
        let Some((at, future)) = entry.take() else {
            waited.is_over();
            return Ok(Turn::Not);
        };
        if let Some(waits) = self.all.keep(at, future, waited)? {
            *entry = Some((at, waits));
            return Ok(Turn::Waits);
        }
        self.pass();
        Ok(Turn::Done)
    }

    /// Notes that the first ones are done, if they are.
    #[inline]
    fn pass(&mut self) {
        while let Some(None) = self.futures.front() {
            self.futures.pop_front();
            self.passed += 1;
        }
    }
}

#[cfg(feature = "incremental-delivery")]
impl<F: Futures> Begins<F> {
    /// Adds `count` to them. The [`SideBySide`] is to know of it.
    pub(crate) fn add(&mut self, count: usize, level: &mut SideBySide<'_>) -> &mut F {
        self.len += count;
        if self.futures.is_empty() {
            self.passed = 0;
            level.begin_again();
        } else {
            level.has_more();
        }
        &mut self.all
    }
}

impl<F: Futures> Children for Begins<F> {
    type Error = F::Error;
    type Round = ();

    fn there(&self) -> Range<usize> {
        self.passed..self.passed + self.futures.len()
    }

    fn has_room(&self, limits: &Limits) -> bool {
        has_room_for_entries(self.futures.len(), limits)
    }

    fn begin(&mut self, next: &mut Next<'_>, (): &mut ()) -> Result<Begun, F::Error> {
        while self.begun < self.len {
            let at = self.begun;
            self.begun += 1;
            let Some(mut future) = self.all.begin(at)? else {
                continue;
            };
            let waker = next.waker(self.passed + self.futures.len());
            let (to_poll, waited) = future.to_poll();
            match Pin::new(to_poll).poll(&mut Context::from_waker(waker)) {
                Poll::Ready(value) => {
                    waited.is_over();
                    self.all.take(at, value)?;
                }
                Poll::Pending => {
                    self.futures.push_back(Some((at, future)));
                    let last = self.passed + self.futures.len() - 1;
                    if let Some(waited) = self.all.may_have_text(waited)
                        && let Turn::Done = self.keep(last, waited)?
                    {
                        continue;
                    }
                    return Ok(Begun::Waits);
                }
            }
        }
        Ok(Begun::All)
    }

    fn go_on(&mut self, number: usize, cx: &mut Context<'_>) -> Result<Turn, F::Error> {
        // Those before it may be gone since this turn began.
        let entry = number.checked_sub(self.passed);
        let Some(entry) = entry.and_then(|entry| self.futures.get_mut(entry)) else {
            return Ok(Turn::Not);
        };
        let Some((at, future)) = entry else {
            return Ok(Turn::Not);
        };
        let (future, waited) = future.to_poll();
        let Poll::Ready(value) = Pin::new(future).poll(cx) else {
            return match self.all.may_have_text(waited) {
                Some(waited) => self.keep(number, waited),
                None => Ok(Turn::Waits),
            };
        };
        waited.is_over();
        let at = *at;
        *entry = None;
        self.pass();
        self.all.take(at, value)?;
        Ok(Turn::Done)
    }
}

/// Resolves `len` futures, which are begun in their order.
pub(crate) fn resolve_all<'f, F: Futures>(
    level: SideBySide<'f>,
    limits: &'f Limits,
    len: usize,
    all: &'f mut F,
) -> impl Future<Output = Result<(), F::Error>> + use<'f, F> {
    // Dropped in this order.
    let mut both = (Begins::new(all, len), level);
    poll_fn(move |cx| {
        let (children, level) = &mut both;
        level.poll(cx, limits, children)
    })
}

/// A field or an item that was begun.
pub(crate) enum Child<'a> {
    Done(Value),
    Waits(BoxFuture<'a, ServerResult<Value>>),
}

/// Begins the one at an index.
pub(crate) type Begin<'b, 'a> = &'b mut (dyn FnMut(usize) -> ServerResult<Child<'a>> + Send + 'b);

/// The values of fields or items, by their indexes.
struct Values<'b, 'a> {
    begin: Begin<'b, 'a>,
    all: Resolved<'a>,
    env: &'a QueryEnv,
}

/// The values of fields or items, in their order.
#[derive(Default)]
pub(crate) struct Resolved<'a> {
    pub(crate) values: Vec<Option<Value>>,
    /// What is left of those that are not done.
    pub(crate) kept: Rests<'a>,
}

impl<'a> Futures for Values<'_, 'a> {
    type Future = Staged<BoxFuture<'a, ServerResult<Value>>>;
    type Value = ServerResult<Value>;
    type Error = ServerError;

    fn begin(&mut self, at: usize) -> ServerResult<Option<Self::Future>> {
        let (value, future) = match (self.begin)(at)? {
            Child::Done(value) => (Some(value), None),
            Child::Waits(future) => (None, Some(Staged::new(future))),
        };
        self.all.values.push(value);
        Ok(future)
    }

    fn take(&mut self, at: usize, value: ServerResult<Value>) -> ServerResult<()> {
        self.all.values[at] = Some(value?);
        Ok(())
    }

    #[inline(always)]
    fn may_have_text(&self, waited: Waited<Self::Value>) -> Option<Waited<Self::Value>> {
        waited.may_have_text(self.env)
    }

    fn keep(
        &mut self,
        at: usize,
        future: Self::Future,
        waited: Waited<Self::Value>,
    ) -> ServerResult<Option<Self::Future>> {
        let Some((text, stays)) = waited.text(self.env) else {
            return Ok(Some(future));
        };
        self.all.kept.push(self.env, (), future.rest(stays));
        self.take(at, text)?;
        Ok(None)
    }
}

/// The values of `len` fields or items of a request, or the first error there is.
pub(crate) async fn resolve_values<'a>(
    level: SideBySide<'_>,
    env: &'a QueryEnv,
    len: usize,
    begin: Begin<'_, 'a>,
) -> ServerResult<Resolved<'a>> {
    let mut all = Values {
        begin,
        all: Resolved {
            values: Vec::with_capacity(len),
            ..Resolved::default()
        },
        env,
    };
    resolve_all(level, &env.limits, len, &mut all).await?;
    Ok(all.all)
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use super::*;

    /// What became of some futures, in the order in which it did.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Did {
        Begin(usize),
        Take(usize),
        Drop(usize),
    }

    type Log = Rc<RefCell<Vec<Did>>>;

    /// Waits for as many turns as it is told.
    struct Waits {
        at: usize,
        turns: usize,
        log: Log,
    }

    impl Future for Waits {
        type Output = ();

        fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
            if self.turns == 0 {
                return Poll::Ready(());
            }
            self.turns -= 1;
            cx.waker().wake_by_ref();
            Poll::Pending
        }
    }

    impl Drop for Waits {
        fn drop(&mut self) {
            self.log.borrow_mut().push(Did::Drop(self.at));
        }
    }

    struct All {
        /// How many turns each of them waits. Without one there is no future.
        turns: Vec<Option<usize>>,
        /// The one that is an error.
        fails: Option<usize>,
        log: Log,
    }

    impl ToPoll for Waits {
        type Output = ();
        type Future = Self;

        fn to_poll(&mut self) -> (&mut Self, Waited<()>) {
            (self, Waited::new())
        }
    }

    impl Futures for All {
        type Future = Waits;
        type Value = ();
        type Error = usize;

        fn begin(&mut self, at: usize) -> Result<Option<Waits>, usize> {
            self.log.borrow_mut().push(Did::Begin(at));
            Ok(self.turns[at].map(|turns| Waits {
                at,
                turns,
                log: self.log.clone(),
            }))
        }

        fn take(&mut self, at: usize, (): ()) -> Result<(), usize> {
            self.log.borrow_mut().push(Did::Take(at));
            if self.fails == Some(at) {
                Err(at)
            } else {
                Ok(())
            }
        }

        fn may_have_text(&self, waited: Waited<()>) -> Option<Waited<()>> {
            waited.is_over();
            None
        }

        fn keep(
            &mut self,
            _: usize,
            future: Waits,
            waited: Waited<()>,
        ) -> Result<Option<Waits>, usize> {
            waited.is_over();
            Ok(Some(future))
        }
    }

    impl All {
        fn new(turns: impl IntoIterator<Item = Option<usize>>) -> Self {
            Self {
                turns: turns.into_iter().collect(),
                fails: None,
                log: Log::default(),
            }
        }

        fn did(&self, what: impl Fn(usize) -> Did) -> Vec<usize> {
            let log = self.log.borrow();
            (0..self.turns.len())
                .filter(|at| log.contains(&what(*at)))
                .collect()
        }
    }

    fn limits(waiting: usize) -> Limits {
        Limits {
            waiting,
            ..Limits::default()
        }
    }

    fn pending(requested: &Requested) -> u32 {
        requested.pending.load(Ordering::Relaxed)
    }

    /// Polls once, and drops all of it.
    fn poll_once(
        requested: &Requested,
        waiting: usize,
        siblings: Siblings,
        order: Order,
        all: &mut All,
    ) -> u32 {
        let (limits, len) = (limits(waiting), all.turns.len());
        let level = SideBySide::new(requested, siblings, order);
        let mut future = std::pin::pin!(resolve_all(level, &limits, len, all));
        let mut cx = Context::from_waker(Waker::noop());
        assert!(future.as_mut().poll(&mut cx).is_pending());
        pending(requested)
    }

    fn to_the_end<T>(future: impl Future<Output = T>) -> T {
        let mut future = std::pin::pin!(future);
        let mut cx = Context::from_waker(Waker::noop());
        loop {
            if let Poll::Ready(output) = future.as_mut().poll(&mut cx) {
                return output;
            }
        }
    }

    #[test]
    fn no_more_wait_than_there_may() {
        use Order::{InTurn, Together};
        use Siblings::{Fields, Items};

        for (waiting, siblings, order, begun, counted) in [
            (0, Items, Together, 1, 1),
            (3, Items, Together, 3, 3),
            (0, Fields, Together, 1, 0),
            (3, Fields, Together, 4, 3),
            (100, Items, Together, 10, 10),
            (100, Fields, Together, 10, 9),
            (100, Items, InTurn, 1, 1),
            (100, Fields, InTurn, 1, 0),
        ] {
            let requested = Requested::default();
            let mut all = All::new([Some(1); 10]);
            let count = poll_once(&requested, waiting, siblings, order, &mut all);
            assert_eq!(count, counted);
            // Each is dropped once, and none is counted any more.
            assert_eq!(all.did(Did::Begin), Vec::from_iter(0..begun));
            assert_eq!(all.did(Did::Drop), Vec::from_iter(0..begun));
            assert_eq!(all.log.borrow().len(), 2 * begun);
            assert_eq!(pending(&requested), 0);
        }
    }

    #[test]
    fn those_of_other_levels_count_as_well() {
        let requested = Requested::default();
        requested.pending.store(2, Ordering::Relaxed);
        let mut all = All::new([Some(1); 10]);
        let count = poll_once(&requested, 3, Siblings::Items, Order::Together, &mut all);
        assert_eq!((count, pending(&requested)), (3, 2));
        assert_eq!(all.did(Did::Begin), [0]);
    }

    #[test]
    fn one_after_the_other_is_strictly_that() {
        let requested = Requested::default();
        let mut all = All::new([Some(2), None, Some(0), Some(1)]);
        let level = SideBySide::new(&requested, Siblings::Fields, Order::InTurn);
        let limits = limits(100);
        let ended = to_the_end(resolve_all(level, &limits, 4, &mut all));
        assert_eq!(ended, Ok(()));
        let taken: Vec<_> = all.log.borrow().iter().copied().collect();
        use Did::{Begin, Drop, Take};
        let without_drops: Vec<_> = taken
            .into_iter()
            .filter(|did| !matches!(did, Drop(_)))
            .collect();
        assert_eq!(
            without_drops,
            [
                Begin(0),
                Take(0),
                Begin(1),
                Begin(2),
                Take(2),
                Begin(3),
                Take(3)
            ]
        );
        assert_eq!(pending(&requested), 0);
    }

    #[test]
    fn none_is_begun_after_an_error() {
        for (order, begun) in [(Order::InTurn, 2), (Order::Together, 3)] {
            let requested = Requested::default();
            let mut all = All::new([Some(1); 10]);
            all.fails = Some(1);
            let level = SideBySide::new(&requested, Siblings::Items, order);
            let limits = limits(3);
            let ended = to_the_end(resolve_all(level, &limits, 10, &mut all));
            assert_eq!(ended, Err(1));
            assert_eq!(all.did(Did::Begin), Vec::from_iter(0..begun));
            assert_eq!(all.did(Did::Drop), Vec::from_iter(0..begun));
            assert_eq!(pending(&requested), 0);
        }
    }
}
