// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What the operations of one WebSocket connection have together while they run.
//!
//! A connection can be there for days, so nothing here is a total. An [`Operation`] has a
//! part of each number only while it waits in the middle of an answer, and no part of any
//! once the answer is there, is dropped, or panics.
//!
//! One task polls the operations of a connection, one after the other. So what the others
//! have does not change while one runs, and is looked at once before that. An executor
//! that runs them elsewhere gets the same numbers, only a little later.

use std::{
    future::{Future, poll_fn},
    pin::Pin,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    task::{Context, Poll},
};

use pin_project_lite::pin_project;

use super::{Meter, held::PART};
use crate::{response_stream::has_sent, validation::Limits};

/// How many fields and items of an operation may wait at least, whatever the others have.
/// It is less for a connection that may have so many operations that this would be more
/// than the limit for all of them.
const LEAST_WAITING: usize = 16;

/// How much the objects of an operation may hold at least before they do with less, in parts.
/// It is less for a connection of many operations too.
const LEAST_HELD: usize = 1024 * 1024 / PART;

/// What the operations of a connection have together.
#[derive(Debug, Default)]
pub(crate) struct Connection {
    /// How many of their fields and items wait.
    waiting: AtomicUsize,
    /// What the objects among them hold, in parts, see `Requested::hold`.
    held: AtomicUsize,
    /// How long the answers are that are not done, so far.
    bytes: AtomicUsize,
    /// The number of the operation that took the bytes to the limit. Only this one goes on
    /// until its answer is there, or there is less for another reason. 0 if there is none.
    goes_on: AtomicU64,
    /// The number of the last operation.
    last: AtomicU64,
}

/// The part that one operation has.
#[derive(Debug)]
pub(crate) struct Operation {
    connection: Arc<Connection>,
    number: u64,
    /// How many operations the connection may have.
    max_operations: usize,
    held: Mutex<Held>,
}

#[derive(Debug, Default)]
struct Held {
    waiting: usize,
    held: usize,
    bytes: usize,
    /// The connection has no such operation any more, so it takes nothing, also if the
    /// executor still runs it.
    has_ended: bool,
}

impl Connection {
    /// Whether one operation has to be done before the others go on.
    pub(crate) fn is_full(&self) -> bool {
        self.goes_on.load(Ordering::Relaxed) != 0
    }
}

impl Operation {
    pub(crate) fn new(connection: &Arc<Connection>, max_operations: usize) -> Self {
        Self {
            connection: connection.clone(),
            number: connection.last.fetch_add(1, Ordering::Relaxed) + 1,
            max_operations,
            held: Mutex::default(),
        }
    }

    fn held(&self) -> MutexGuard<'_, Held> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether the connection is not to ask it now, as another one has to be done first.
    pub(crate) fn is_held_back(&self) -> bool {
        let goes_on = self.connection.goes_on.load(Ordering::Relaxed);
        goes_on != 0 && goes_on != self.number
    }

    /// Whether it waits in the middle of an answer that has some text.
    pub(crate) fn has_begun(&self) -> bool {
        self.held().bytes > 0
    }

    /// How much of the limit for those that wait is not for this operation, which has `own`
    /// of them itself.
    fn not_for_it(&self, own: usize, limits: &Limits) -> u32 {
        let all = self.connection.waiting.load(Ordering::Relaxed);
        self.of_others(all, own, limits.waiting, LEAST_WAITING)
    }

    /// The same for what the objects hold.
    fn held_by_others(&self, own: usize, limits: &Limits) -> u32 {
        let all = self.connection.held.load(Ordering::Relaxed);
        self.of_others(all, own, limits.held / PART, LEAST_HELD)
    }

    /// What there is of `all` without `own`, but so that `least` of the limit is left. If all
    /// operations take their least, that is no more than the limit once more.
    fn of_others(&self, all: usize, own: usize, limit: usize, least: usize) -> u32 {
        let least = (limit / self.max_operations.max(1)).clamp(1, least);
        let most = limit.saturating_sub(least);
        u32::try_from(all.saturating_sub(own).min(most)).unwrap_or(u32::MAX)
    }

    /// Notes what its objects hold now.
    fn holds(&self, parts: usize) {
        let mut held = self.held();
        if !held.has_ended {
            change(&self.connection.held, &mut held.held, parts);
        }
    }

    /// Notes what it has now, instead of what it had. `most_bytes` is the limit for the
    /// answers of all operations.
    fn has(&self, waiting: usize, bytes: usize, most_bytes: usize) {
        let mut held = self.held();
        if held.has_ended {
            return;
        }
        let connection = &*self.connection;
        change(&connection.waiting, &mut held.waiting, waiting);
        let all = change(&connection.bytes, &mut held.bytes, bytes);
        if all >= most_bytes && bytes > 0 {
            // Unless there is one already.
            let _ = connection.goes_on.compare_exchange(
                0,
                self.number,
                Ordering::Relaxed,
                Ordering::Relaxed,
            );
        } else if all < most_bytes {
            connection.goes_on.store(0, Ordering::Relaxed);
        }
    }

    /// Gives back all it has, and lets the others go on if they waited for this one.
    #[cold]
    #[inline(never)]
    fn has_none(&self, mut held: MutexGuard<'_, Held>) {
        let connection = &*self.connection;
        change(&connection.waiting, &mut held.waiting, 0);
        change(&connection.held, &mut held.held, 0);
        change(&connection.bytes, &mut held.bytes, 0);
        let _ = connection.goes_on.compare_exchange(
            self.number,
            0,
            Ordering::Relaxed,
            Ordering::Relaxed,
        );
    }

    /// The connection has it no more.
    pub(crate) fn end(&self) {
        let mut held = self.held();
        held.has_ended = true;
        self.has_none(held);
    }
}

/// Has the part `own` of `all` be `now`, and returns how much there is of all.
fn change(all: &AtomicUsize, own: &mut usize, now: usize) -> usize {
    let before = std::mem::replace(own, now);
    if now >= before {
        let more = now - before;
        all.fetch_add(more, Ordering::Relaxed).saturating_add(more)
    } else {
        let less = before - now;
        all.fetch_sub(less, Ordering::Relaxed).saturating_sub(less)
    }
}

/// Runs what makes one answer of an operation, and notes what it has each time it has to
/// wait. A request that is not of a connection only runs.
///
/// Whatever has both makes this first, so that it is dropped last: then nothing of the
/// answer is there when this one gives back what it has.
pub(crate) struct Answering<'a> {
    operation: Option<&'a Operation>,
    meter: Meter<'a>,
    limits: &'a Limits,
    /// How many wait, as they were noted last.
    waiting: usize,
    /// What its objects hold, as that was noted last.
    held: usize,
    /// How many of the others the request counts with its own, while it runs.
    others: u32,
    /// And what those hold.
    held_by_others: u32,
    /// Whether anything was noted.
    is_noted: bool,
    /// Whether the answer is there, so that nothing is noted any more.
    is_over: bool,
}

impl<'a> Answering<'a> {
    #[inline]
    pub(crate) const fn new(
        operation: Option<&'a Operation>,
        meter: Meter<'a>,
        limits: &'a Limits,
    ) -> Self {
        Self {
            operation,
            meter,
            limits,
            waiting: 0,
            held: 0,
            others: 0,
            held_by_others: 0,
            is_noted: false,
            is_over: false,
        }
    }

    #[inline]
    pub(crate) fn run<F: Future>(
        &mut self,
        mut answer: Pin<&mut F>,
    ) -> impl Future<Output = F::Output> {
        poll_fn(move |cx| self.poll(answer.as_mut(), cx, || false))
    }

    /// Asks what makes the answer once. That may wait for something else once the answer is
    /// there, which `is_there` says after each time that it has to wait.
    #[inline]
    fn poll<F: Future>(
        &mut self,
        answer: Pin<&mut F>,
        cx: &mut Context<'_>,
        is_there: impl FnOnce() -> bool,
    ) -> Poll<F::Output> {
        // Polled in one place, so that it is compiled into this one with a connection and
        // without one.
        let counts = self.operation.filter(|_| !self.is_over);
        if let Some(operation) = counts {
            self.join_others(operation);
        }
        let polled = answer.poll(cx);
        if let Some(operation) = counts {
            self.leave_others();
            if polled.is_pending() {
                if is_there() {
                    self.give_back();
                    self.is_over = true;
                } else {
                    self.note(operation);
                }
            }
        }
        polled
    }

    /// With them among those of the request, its levels need not know of a connection.
    #[inline]
    fn join_others(&mut self, operation: &Operation) {
        self.others = operation.not_for_it(self.waiting, self.limits);
        self.held_by_others = operation.held_by_others(self.held, self.limits);
        let requested = self.meter.requested;
        if self.others > 0 {
            requested.pending.fetch_add(self.others, Ordering::Relaxed);
        }
        if self.held_by_others > 0 {
            requested.hold_others(self.held_by_others);
        }
    }

    #[inline]
    fn leave_others(&mut self) {
        let requested = self.meter.requested;
        if self.others > 0 {
            let others = std::mem::take(&mut self.others);
            requested.pending.fetch_sub(others, Ordering::Relaxed);
        }
        if self.held_by_others > 0 {
            requested.let_go_others(std::mem::take(&mut self.held_by_others));
        }
    }

    /// Gives back what was noted, if anything was.
    #[inline]
    fn give_back(&mut self) {
        if std::mem::take(&mut self.is_noted)
            && let Some(operation) = self.operation
        {
            (self.waiting, self.held) = (0, 0);
            operation.has_none(operation.held());
        }
    }

    #[inline(never)]
    fn note(&mut self, operation: &Operation) {
        self.waiting = self.meter.requested.pending.load(Ordering::Relaxed) as usize;
        self.held = self.meter.requested.held() as usize;
        self.is_noted = true;
        let bytes = self.meter.counters.bytes();
        operation.has(self.waiting, bytes, self.limits.response_bytes);
        operation.holds(self.held);
    }
}

pin_project! {
    /// Makes the answer to one event of a subscription and sends it, and counts what that has
    /// until then.
    pub(crate) struct Answered<'a, F> {
        // Dropped first.
        #[pin]
        answer: F,
        answering: Answering<'a>,
    }
}

impl<'a, F: Future> Answered<'a, F> {
    #[inline]
    pub(crate) const fn new(answering: Answering<'a>, answer: F) -> Self {
        Self { answer, answering }
    }
}

impl<F: Future> Future for Answered<'_, F> {
    type Output = F::Output;

    #[inline]
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<F::Output> {
        let this = self.project();
        // It is still there while the response is on its way, but has nothing any more.
        this.answering.poll(this.answer, cx, has_sent)
    }
}

impl Drop for Answering<'_> {
    #[inline]
    fn drop(&mut self) {
        // After a panic they are still there.
        self.leave_others();
        self.give_back();
    }
}

#[cfg(test)]
impl Connection {
    pub(crate) fn held(&self) -> usize {
        self.held.load(Ordering::Relaxed)
    }

    /// How many wait, how many bytes there are, and whether one operation goes on alone.
    pub(crate) fn now(&self) -> (usize, usize, bool) {
        (
            self.waiting.load(Ordering::Relaxed),
            self.bytes.load(Ordering::Relaxed),
            self.goes_on.load(Ordering::Relaxed) != 0,
        )
    }
}

/// Some that wait, until this is dropped.
#[cfg(test)]
pub(crate) struct Waits<'a>(&'a super::Requested, u32);

#[cfg(test)]
impl<'a> Meter<'a> {
    pub(crate) fn waits(self, count: u32) -> Waits<'a> {
        self.requested.pending.fetch_add(count, Ordering::Relaxed);
        Waits(self.requested, count)
    }
}

#[cfg(test)]
impl Drop for Waits<'_> {
    fn drop(&mut self) {
        self.0.pending.fetch_sub(self.1, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMITS: Limits = Limits {
        waiting: 100,
        response_bytes: 1_000,
        ..Limits::DEFAULT
    };

    fn operations<const N: usize>(max: usize) -> (Arc<Connection>, [Operation; N]) {
        let connection = Arc::default();
        let operations = [(); N].map(|()| Operation::new(&connection, max));
        (connection, operations)
    }

    /// What the objects hold is given back as the rest is, and each operation has room for some.
    #[test]
    fn what_objects_hold_is_shared() {
        const LIMITS: Limits = Limits {
            held: 100 * PART,
            ..Limits::DEFAULT
        };
        let (connection, [first, second]) = operations(5);
        first.holds(100);
        assert_eq!(first.held_by_others(100, &LIMITS), 0);
        // A fifth of the limit is for each of the five.
        assert_eq!(second.held_by_others(0, &LIMITS), 80);
        second.holds(20);
        assert_eq!(connection.held(), 120);
        first.holds(30);
        assert_eq!(second.held_by_others(20, &LIMITS), 30);
        first.end();
        first.holds(30);
        second.has_none(second.held());
        assert_eq!(connection.held(), 0);
    }

    /// One that has all of the limit leaves the others the least, and gets no less itself.
    #[test]
    fn each_operation_has_room_for_some() {
        let (connection, [first, second]) = operations(5);
        assert_eq!(first.not_for_it(0, &LIMITS), 0);
        first.has(100, 0, 1_000);
        assert_eq!(first.not_for_it(100, &LIMITS), 0);
        assert_eq!(second.not_for_it(0, &LIMITS), 84);
        second.has(16, 0, 1_000);
        assert_eq!(first.not_for_it(100, &LIMITS), 16);
        first.has(30, 0, 1_000);
        assert_eq!(second.not_for_it(16, &LIMITS), 30);
        assert_eq!(connection.now(), (46, 0, false));

        // Together the least of all is no more than the limit once more.
        for (max, least) in [(0, 16), (6, 16), (10, 10), (100, 1), (10_000, 1)] {
            let (_, [first, second]) = operations(max);
            first.has(1_000, 0, 1_000);
            assert_eq!(second.not_for_it(0, &LIMITS), 100 - least, "{max}");
        }
        let none = Limits {
            waiting: 0,
            ..LIMITS
        };
        assert_eq!(second.not_for_it(0, &none), 0);
    }

    /// An event has a part while it is made, and none once its response is on its way, which
    /// the next one asks for only later.
    #[test]
    fn a_response_on_its_way_has_no_part() {
        use std::{pin::pin, task::Waker};

        use futures_util::StreamExt;

        use crate::{
            Response,
            budget::{Counters, Requested},
            response_stream::{ResponseStream, send},
        };

        let (connection, [operation]) = operations(5);
        let (counters, requested) = (Counters::default(), Requested::default());
        let meter = Meter::new(&counters, &requested);
        let respond = async {
            for _ in 0..2 {
                let answering = Answering::new(Some(&operation), meter, &LIMITS);
                let respond = pin!(async {
                    let waits = meter.waits(3);
                    let mut is_first = true;
                    poll_fn(|cx| match std::mem::take(&mut is_first) {
                        true => {
                            cx.waker().wake_by_ref();
                            Poll::Pending
                        }
                        false => Poll::Ready(()),
                    })
                    .await;
                    drop(waits);
                    // The bytes stay counted until the next event.
                    meter.add_bytes(400);
                    send(Response::default()).await;
                });
                Answered::new(answering, respond).await;
            }
        };
        let mut responses = pin!(ResponseStream::new(respond));
        let mut cx = Context::from_waker(Waker::noop());
        for bytes in [0, 400] {
            assert!(responses.poll_next_unpin(&mut cx).is_pending());
            assert_eq!(connection.now(), (3, bytes, false));
            assert!(matches!(
                responses.poll_next_unpin(&mut cx),
                Poll::Ready(Some(_))
            ));
            assert_eq!(connection.now(), (0, 0, false));
        }
        assert!(responses.poll_next_unpin(&mut cx).is_ready());
        assert_eq!(connection.now(), (0, 0, false));
    }

    /// Once there are too many bytes only the one goes on that took them there.
    #[test]
    fn one_operation_goes_on_until_there_is_room() {
        let (connection, [first, second, third]) = operations(5);
        let held_back = || [&first, &second, &third].map(Operation::is_held_back);
        first.has(1, 600, 1_000);
        assert_eq!(held_back(), [false; 3]);
        second.has(1, 400, 1_000);
        assert_eq!(held_back(), [true, false, true]);
        second.has(1, 900, 1_000);
        assert_eq!(held_back(), [true, false, true]);
        second.has_none(second.held());
        assert_eq!(held_back(), [false; 3]);
        assert_eq!(connection.now(), (1, 600, false));

        // There is less as another one ends, which is not the one that goes on.
        second.has(1, 500, 1_000);
        assert_eq!(held_back(), [true, false, true]);
        first.end();
        second.has(1, 510, 1_000);
        assert_eq!(held_back(), [false; 3]);
        second.end();
        assert_eq!(connection.now(), (0, 0, false));
    }

    #[test]
    fn what_ended_takes_nothing() {
        let (connection, [first, second]) = operations(5);
        first.has(7, 2_000, 1_000);
        assert!(second.is_held_back());
        first.end();
        first.has(7, 2_000, 1_000);
        first.end();
        assert!(!second.is_held_back());
        assert_eq!(connection.now(), (0, 0, false));
    }
}
