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
    future::Future,
    pin::Pin,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    task::{Context, Poll},
};

#[cfg(feature = "shared-subscriptions")]
use std::sync::atomic::AtomicBool;

use super::{Meter, Requested, held::PART};
use crate::validation::Limits;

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
    /// How many operations have any part of these.
    noted: AtomicUsize,
    /// The number of the last operation.
    last: AtomicU64,
    /// Whether an event is resolved for a group of subscribers that it was the first to ask
    /// for.
    #[cfg(feature = "shared-subscriptions")]
    resolves_shared: AtomicBool,
}

/// An event of a group that one of the operations was the first to ask for, for as long as it
/// is resolved.
///
/// That has the limits of a request of its own, and no part of what the operations have
/// together. So a connection has one of these at a time, however many groups it is in.
#[cfg(feature = "shared-subscriptions")]
pub(crate) struct ResolvesShared(Arc<Connection>);

#[cfg(feature = "shared-subscriptions")]
impl Drop for ResolvesShared {
    fn drop(&mut self) {
        self.0.resolves_shared.store(false, Ordering::Release);
    }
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
    is_noted: bool,
    /// The connection has no such operation any more, so it takes nothing, also if the
    /// executor still runs it.
    has_ended: bool,
}

impl Connection {
    /// Whether any operation waits in the middle of an answer.
    #[inline]
    fn has_any(&self) -> bool {
        self.noted.load(Ordering::Relaxed) != 0
    }

    /// `None` if there is one already.
    #[cfg(feature = "shared-subscriptions")]
    pub(crate) fn resolve_shared(self: &Arc<Self>) -> Option<ResolvesShared> {
        let had = self.resolves_shared.swap(true, Ordering::Acquire);
        (!had).then(|| ResolvesShared(self.clone()))
    }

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

    #[cfg(feature = "shared-subscriptions")]
    pub(crate) const fn connection(&self) -> &Arc<Connection> {
        &self.connection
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

    /// Notes what it has now, instead of what it had. `parts` is what its objects hold, and
    /// `most_bytes` is the limit for the answers of all operations.
    fn has(&self, waiting: usize, parts: usize, bytes: usize, most_bytes: usize) {
        let mut held = self.held();
        if held.has_ended {
            return;
        }
        let connection = &*self.connection;
        if !std::mem::replace(&mut held.is_noted, true) {
            connection.noted.fetch_add(1, Ordering::Relaxed);
        }
        change(&connection.waiting, &mut held.waiting, waiting);
        change(&connection.held, &mut held.held, parts);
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
        if std::mem::take(&mut held.is_noted) {
            connection.noted.fetch_sub(1, Ordering::Relaxed);
        }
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
    /// What was noted last, if anything was since it had nothing.
    noted: Option<Noted>,
}

#[derive(Clone, Copy, Default)]
struct Noted {
    /// How many wait.
    waiting: usize,
    /// What its objects hold.
    held: usize,
}

/// What the others of the connection have. The request counts it with its own while it runs,
/// which is until this is dropped, so its levels need not know of a connection.
struct Others<'a> {
    requested: &'a Requested,
    waiting: u32,
    held: u32,
}

impl Drop for Others<'_> {
    #[inline]
    fn drop(&mut self) {
        self.requested
            .pending
            .fetch_sub(self.waiting, Ordering::Relaxed);
        self.requested.let_go_others(self.held);
    }
}

/// One answer of an operation, as far as a connection has to know it.
pub(crate) trait Asked {
    fn meter(&self) -> Meter<'_>;
    fn limits(&self) -> &Limits;
    /// Whether it was sent, by what makes it. That has nothing any more then, but is still
    /// there until the next answer is asked for.
    fn is_sent(&self) -> bool;
    /// How long it is so far.
    #[inline]
    fn bytes(&self) -> usize {
        self.meter().counters.bytes()
    }
}

impl<'a> Answering<'a> {
    #[inline]
    pub(crate) const fn new(operation: Option<&'a Operation>) -> Self {
        Self {
            operation,
            noted: None,
        }
    }

    /// Runs what makes the answer that was `asked` for.
    #[inline]
    pub(crate) const fn run<'r, F: Future + ?Sized, A: Asked>(
        &'r mut self,
        asked: &'r A,
        answer: Pin<&'r mut F>,
    ) -> Run<'r, 'a, F, A> {
        Run {
            answering: self,
            asked,
            answer,
        }
    }

    #[cold]
    #[inline(never)]
    fn others<'r>(&self, operation: &Operation, asked: &'r impl Asked) -> Others<'r> {
        let limits = asked.limits();
        let Noted { waiting, held } = self.noted.unwrap_or_default();
        let others = Others {
            requested: asked.meter().requested,
            waiting: operation.not_for_it(waiting, limits),
            held: operation.held_by_others(held, limits),
        };
        let requested = others.requested;
        requested
            .pending
            .fetch_add(others.waiting, Ordering::Relaxed);
        requested.hold_others(others.held);
        others
    }

    /// Gives back what was noted, if anything was.
    #[inline]
    fn give_back(&mut self) {
        if self.noted.is_some() {
            self.noted = None;
            if let Some(operation) = self.operation {
                operation.has_none(operation.held());
            }
        }
    }

    #[cold]
    #[inline(never)]
    fn note(&mut self, operation: &Operation, asked: &impl Asked) {
        let requested = asked.meter().requested;
        let waiting = requested.pending.load(Ordering::Relaxed) as usize;
        let held = requested.held() as usize;
        self.noted = Some(Noted { waiting, held });
        operation.has(waiting, held, asked.bytes(), asked.limits().response_bytes);
    }
}

/// See [`Answering::run`].
pub(crate) struct Run<'r, 'a, F: ?Sized, A> {
    answering: &'r mut Answering<'a>,
    asked: &'r A,
    answer: Pin<&'r mut F>,
}

impl<F: Future + ?Sized, A: Asked> Future for Run<'_, '_, F, A> {
    type Output = F::Output;

    // Part of the loop over the events of a subscription.
    #[inline(always)]
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<F::Output> {
        let Self {
            answering,
            asked,
            answer,
        } = &mut *self;
        // Polled in one place, so that it is compiled into this one with a connection and
        // without one. Most of the time nothing of the connection waits.
        let operation = answering.operation;
        let others = match operation {
            Some(operation) if operation.connection.has_any() => {
                Some(answering.others(operation, *asked))
            }
            _ => None,
        };
        let polled = answer.as_mut().poll(cx);
        drop(others);
        if let Some(operation) = operation {
            if polled.is_pending() && !asked.is_sent() {
                answering.note(operation, *asked);
            } else {
                answering.give_back();
            }
        }
        polled
    }
}

impl Drop for Answering<'_> {
    #[inline]
    fn drop(&mut self) {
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

/// An answer that is not of a request.
#[cfg(test)]
pub(crate) struct Fixed<'a> {
    pub(crate) meter: Meter<'a>,
    pub(crate) limits: &'a Limits,
    pub(crate) is_sent: Arc<std::sync::atomic::AtomicBool>,
}

#[cfg(test)]
impl Asked for Fixed<'_> {
    fn meter(&self) -> Meter<'_> {
        self.meter
    }

    fn limits(&self) -> &Limits {
        self.limits
    }

    fn is_sent(&self) -> bool {
        self.is_sent.load(Ordering::Relaxed)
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
    use std::future::poll_fn;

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
        first.has(0, 100, 0, 1_000);
        assert_eq!(first.held_by_others(100, &LIMITS), 0);
        // A fifth of the limit is for each of the five.
        assert_eq!(second.held_by_others(0, &LIMITS), 80);
        second.has(0, 20, 0, 1_000);
        assert_eq!(connection.held(), 120);
        first.has(0, 30, 0, 1_000);
        assert_eq!(second.held_by_others(20, &LIMITS), 30);
        first.end();
        first.has(0, 30, 0, 1_000);
        second.has_none(second.held());
        assert_eq!(connection.held(), 0);
    }

    /// One that has all of the limit leaves the others the least, and gets no less itself.
    #[test]
    fn each_operation_has_room_for_some() {
        let (connection, [first, second]) = operations(5);
        assert_eq!(first.not_for_it(0, &LIMITS), 0);
        first.has(100, 0, 0, 1_000);
        assert_eq!(first.not_for_it(100, &LIMITS), 0);
        assert_eq!(second.not_for_it(0, &LIMITS), 84);
        second.has(16, 0, 0, 1_000);
        assert_eq!(first.not_for_it(100, &LIMITS), 16);
        first.has(30, 0, 0, 1_000);
        assert_eq!(second.not_for_it(16, &LIMITS), 30);
        assert_eq!(connection.now(), (46, 0, false));

        // Together the least of all is no more than the limit once more.
        for (max, least) in [(0, 16), (6, 16), (10, 10), (100, 1), (10_000, 1)] {
            let (_, [first, second]) = operations(max);
            first.has(1_000, 0, 0, 1_000);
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
        use std::{pin::pin, sync::atomic::AtomicBool, task::Waker};

        use futures_util::StreamExt;

        use crate::{
            Response,
            budget::Counters,
            response_stream::{ResponseStream, send},
        };

        let (connection, [operation]) = operations(5);
        let (counters, requested) = (Counters::default(), Requested::default());
        let meter = Meter::new(&counters, &requested);
        let respond = async {
            for _ in 0..2 {
                let is_sent = Arc::new(AtomicBool::new(false));
                let asked = Fixed {
                    meter,
                    limits: &LIMITS,
                    is_sent: is_sent.clone(),
                };
                let mut answering = Answering::new(Some(&operation));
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
                    is_sent.store(true, Ordering::Relaxed);
                    send(Response::default()).await;
                });
                answering.run(&asked, respond).await;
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
        first.has(1, 0, 600, 1_000);
        assert_eq!(held_back(), [false; 3]);
        second.has(1, 0, 400, 1_000);
        assert_eq!(held_back(), [true, false, true]);
        second.has(1, 0, 900, 1_000);
        assert_eq!(held_back(), [true, false, true]);
        second.has_none(second.held());
        assert_eq!(held_back(), [false; 3]);
        assert_eq!(connection.now(), (1, 600, false));

        // There is less as another one ends, which is not the one that goes on.
        second.has(1, 0, 500, 1_000);
        assert_eq!(held_back(), [true, false, true]);
        first.end();
        second.has(1, 0, 510, 1_000);
        assert_eq!(held_back(), [false; 3]);
        second.end();
        assert_eq!(connection.now(), (0, 0, false));
    }

    #[test]
    fn what_ended_takes_nothing() {
        let (connection, [first, second]) = operations(5);
        first.has(7, 0, 2_000, 1_000);
        assert!(second.is_held_back());
        first.end();
        first.has(7, 0, 2_000, 1_000);
        first.end();
        assert!(!second.is_held_back());
        assert_eq!(connection.now(), (0, 0, false));
    }
}
