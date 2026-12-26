// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The operations of a WebSocket connection, of which only those are asked that
//! have something to say.

use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll, Wake, Waker},
};

use futures_util::{StreamExt, stream::BoxStream};

use crate::{Response, hash::HashMap};

/// For how many operations there is always room, once there were as many.
const KEPT: usize = 64;

/// The operations that run, by their id.
pub(super) struct Operations {
    /// The numbers are never used again, so what an operation leaves behind in the
    /// queue is not of another one with the same id.
    numbers: HashMap<Arc<str>, u64>,
    running: HashMap<u64, Operation>,
    next: u64,
    /// About how many bytes they hold together.
    size: Arc<Mutex<usize>>,
    queue: Arc<Queue>,
}

/// What an operation takes of the bytes that those of its connection hold together.
///
/// How long the document of a hash is turns out when the operation is prepared. So the
/// request of one that has only a hash carries this in its data, and
/// [`Persisted`](crate::persisted_queries) takes the room for the document before the
/// operation runs.
pub(crate) struct Room {
    all: Arc<Mutex<usize>>,
    max: usize,
    own: Mutex<Own>,
}

struct Own {
    size: usize,
    state: RoomState,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RoomState {
    Open,
    /// The operation wanted more than there is, and does not run.
    Refused,
    /// The operation ended.
    Ended,
}

impl Room {
    /// Takes as much more. `false` if there is no room for it, and then the operation is
    /// not to run. One that is the only one always has room.
    #[cfg_attr(
        not(feature = "persisted-queries"),
        allow(dead_code, reason = "without the feature no request has a hash")
    )]
    pub(crate) fn take(&self, more: usize) -> bool {
        let mut own = lock(&self.own);
        if own.state != RoomState::Open {
            return false;
        }
        let mut all = lock(&self.all);
        let beside = all.saturating_sub(own.size);
        let together = all.saturating_add(more);
        if beside > 0 && together > self.max {
            own.state = RoomState::Refused;
            return false;
        }
        *all = together;
        own.size = own.size.saturating_add(more);
        true
    }

    fn size(&self) -> usize {
        lock(&self.own).size
    }

    /// Gives back what it took. Nothing is taken after this, also if the executor still
    /// has the request.
    fn end(&self) {
        let mut own = lock(&self.own);
        own.state = RoomState::Ended;
        let mut all = lock(&self.all);
        *all = all.saturating_sub(std::mem::take(&mut own.size));
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Operation {
    room: Arc<Room>,
    id: Arc<str>,
    stream: BoxStream<'static, Response>,
    signal: Arc<Signal>,
    waker: Waker,
}

/// The operations to ask, in the order in which they called.
#[derive(Default)]
struct Queue(Mutex<Queued>);

#[derive(Default)]
struct Queued {
    numbers: VecDeque<u64>,
    /// That of the connection.
    task: Option<Waker>,
}

/// Puts an operation into the queue when it is woken.
struct Signal {
    number: u64,
    is_queued: AtomicBool,
    queue: Arc<Queue>,
}

impl Queue {
    fn lock(&self) -> MutexGuard<'_, Queued> {
        lock(&self.0)
    }
}

impl Signal {
    /// The waker to call, if the operation was not in the queue.
    fn queue(&self) -> Option<Waker> {
        if self.is_queued.swap(true, Ordering::AcqRel) {
            return None;
        }
        let mut queued = self.queue.lock();
        queued.numbers.push_back(self.number);
        queued.task.clone()
    }
}

impl Wake for Signal {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        if let Some(task) = self.queue() {
            task.wake();
        }
    }
}

impl Operations {
    pub(super) fn new() -> Self {
        Self {
            numbers: HashMap::default(),
            running: HashMap::default(),
            next: 0,
            size: Arc::default(),
            queue: Arc::default(),
        }
    }

    pub(super) fn len(&self) -> usize {
        self.running.len()
    }

    pub(super) fn contains(&self, id: &str) -> bool {
        self.numbers.contains_key(id)
    }

    /// About how many bytes the operations hold that have another id.
    pub(super) fn size_beside(&self, id: &str) -> usize {
        let same = self.room_of(id).map_or(0, Room::size);
        lock(&self.size).saturating_sub(same)
    }

    fn room_of(&self, id: &str) -> Option<&Room> {
        let operation = self.running.get(self.numbers.get(id)?)?;
        Some(&operation.room)
    }

    /// Whether there was no room for the document of this operation.
    pub(super) fn is_refused(&self, id: &str) -> bool {
        self.room_of(id)
            .is_some_and(|room| lock(&room.own).state == RoomState::Refused)
    }

    /// The room for the next operation, which holds about `size` bytes until it ends. It
    /// can take more as long as all of them do not hold more than `max`.
    pub(super) fn room(&self, size: usize, max: usize) -> Arc<Room> {
        let mut all = lock(&self.size);
        *all = all.saturating_add(size);
        Arc::new(Room {
            all: self.size.clone(),
            max,
            own: Mutex::new(Own {
                size,
                state: RoomState::Open,
            }),
        })
    }

    /// Starts an operation, instead of the one that has the same id.
    pub(super) fn insert(
        &mut self,
        id: String,
        room: Arc<Room>,
        stream: BoxStream<'static, Response>,
    ) {
        self.remove(&id);
        let (id, number) = (Arc::<str>::from(id), self.next);
        self.next += 1;
        let signal = Arc::new(Signal {
            number,
            is_queued: AtomicBool::new(false),
            queue: self.queue.clone(),
        });
        // The connection asks it in the same turn.
        signal.queue();
        let operation = Operation {
            id: id.clone(),
            room,
            stream,
            waker: signal.clone().into(),
            signal,
        };
        self.numbers.insert(id, number);
        self.running.insert(number, operation);
    }

    /// Ends an operation. `false` if there is none with this id.
    pub(super) fn remove(&mut self, id: &str) -> bool {
        let Some(number) = self.numbers.remove(id) else {
            return false;
        };
        let Some(operation) = self.running.remove(&number) else {
            return false;
        };
        operation.room.end();
        drop(operation);
        // A connection may live long after it had many.
        if self.running.capacity() > KEPT && self.running.len() < self.running.capacity() / 8 {
            let room = self.running.len() * 2;
            self.running.shrink_to(room);
            self.numbers.shrink_to(room);
            self.queue.lock().numbers.shrink_to(room);
        }
        true
    }

    /// The next response of any operation, or its end. An operation that had one
    /// goes behind the others that are ready.
    pub(super) fn poll(&mut self, cx: &Context<'_>) -> Poll<(Arc<str>, Option<Response>)> {
        let mut queued = self.queue.lock();
        match &mut queued.task {
            Some(task) => task.clone_from(cx.waker()),
            task => *task = Some(cx.waker().clone()),
        }
        // One that wakes itself is asked again in the next turn of the connection.
        let len = queued.numbers.len();
        drop(queued);
        for _ in 0..len {
            let Some(number) = self.queue.lock().numbers.pop_front() else {
                break;
            };
            let Some(operation) = self.running.get_mut(&number) else {
                continue;
            };
            // Before the stream is asked: what wakes it from now on is news, and what
            // woke it until now is seen by the stream.
            operation.signal.is_queued.swap(false, Ordering::AcqRel);
            let mut cx = Context::from_waker(&operation.waker);
            let Poll::Ready(response) = operation.stream.poll_next_unpin(&mut cx) else {
                continue;
            };
            let id = operation.id.clone();
            if response.is_some() {
                // There may be another one, and the stream does not say so. The
                // connection asks again after a message.
                operation.signal.queue();
            } else {
                self.remove(&id);
            }
            return Poll::Ready((id, response));
        }
        Poll::Pending
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use futures_util::stream;

    use super::*;

    fn start(
        operations: &mut Operations,
        id: &str,
        size: usize,
        stream: BoxStream<'static, Response>,
    ) {
        let room = operations.room(size, usize::MAX);
        operations.insert(id.to_string(), room, stream);
    }

    #[derive(Default)]
    struct Count(AtomicUsize);

    impl Wake for Count {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    impl Count {
        fn take(&self) -> usize {
            self.0.swap(0, Ordering::Relaxed)
        }
    }

    /// Has a response each time it is told to, and counts how often it is asked.
    #[derive(Default)]
    struct Source {
        ready: AtomicUsize,
        asked: Count,
        waker: Mutex<Option<Waker>>,
    }

    impl Source {
        fn stream(self: &Arc<Self>) -> BoxStream<'static, Response> {
            let source = self.clone();
            stream::poll_fn(move |cx| {
                source.asked.0.fetch_add(1, Ordering::Relaxed);
                *source.waker.lock().unwrap() = Some(cx.waker().clone());
                match source.ready.load(Ordering::Relaxed) {
                    0 => Poll::Pending,
                    _ => {
                        source.ready.fetch_sub(1, Ordering::Relaxed);
                        Poll::Ready(Some(Response::default()))
                    }
                }
            })
            .boxed()
        }

        fn wake(&self, ready: usize) {
            self.ready.fetch_add(ready, Ordering::Relaxed);
            self.waker.lock().unwrap().as_ref().unwrap().wake_by_ref();
        }
    }

    #[test]
    fn only_what_is_woken_is_asked() {
        let task = Arc::new(Count::default());
        let waker = Waker::from(task.clone());
        let cx = Context::from_waker(&waker);
        let mut operations = Operations::new();
        let sources: Vec<Arc<Source>> = (0..100).map(|_| Arc::default()).collect();
        for (id, source) in sources.iter().enumerate() {
            start(&mut operations, &id.to_string(), 0, source.stream());
        }
        let asked = || sources.iter().map(|source| source.asked.take());
        let next = |operations: &mut Operations| match operations.poll(&cx) {
            Poll::Ready((id, response)) => Some((id.to_string(), response.is_some())),
            Poll::Pending => None,
        };
        assert_eq!(next(&mut operations), None);
        assert!(asked().all(|asked| asked == 1));
        assert_eq!(next(&mut operations), None);
        assert_eq!(asked().sum::<usize>(), 0);

        // Once is enough until it is asked.
        sources[70].wake(2);
        sources[70].wake(0);
        sources[7].wake(1);
        assert_eq!(task.take(), 2);
        let ready = [(); 4].map(|()| next(&mut operations));
        let [seventy, seven] = ["70", "7"].map(|id| Some((id.to_string(), true)));
        assert_eq!(ready, [seventy.clone(), seven, seventy, None]);
        assert_eq!(asked().sum::<usize>(), 5);

        // One that ended, and another one with its id.
        sources[3].wake(1);
        assert!(operations.remove("3"));
        assert!(!operations.remove("3"));
        assert_eq!(next(&mut operations), None);
        sources[4].wake(1);
        start(&mut operations, "4", 0, sources[3].stream());
        assert_eq!(next(&mut operations), Some(("4".to_string(), true)));
        assert_eq!(sources[4].asked.take(), 0);
        assert_eq!((operations.len(), operations.contains("3")), (99, false));
        start(&mut operations, "5", 0, stream::empty().boxed());
        assert_eq!(next(&mut operations), Some(("5".to_string(), false)));
        assert!(!operations.contains("5"));
    }

    /// One that always wakes itself does not keep the connection from its other
    /// work.
    #[test]
    fn one_that_wakes_itself_waits_for_the_next_turn() {
        let task = Arc::new(Count::default());
        let waker = Waker::from(task.clone());
        let mut operations = Operations::new();
        let restless = stream::poll_fn(|cx| {
            cx.waker().wake_by_ref();
            Poll::Pending
        });
        start(&mut operations, "1", 0, restless.boxed());
        for _ in 0..3 {
            assert!(operations.poll(&Context::from_waker(&waker)).is_pending());
            assert_eq!(task.take(), 1);
        }
    }

    #[test]
    fn what_ended_leaves_no_memory_behind() {
        let mut operations = Operations::new();
        let pending = || stream::pending().boxed();
        for id in 0..10_000 {
            start(&mut operations, &id.to_string(), 10, pending());
        }
        // Instead of the one that is there.
        start(&mut operations, "0", 7, pending());
        assert_eq!(*lock(&operations.size), 99_997);
        assert_eq!(operations.size_beside("0"), 99_990);
        assert_eq!(operations.size_beside("none"), 99_997);
        for id in 1..10_000 {
            assert!(operations.remove(&id.to_string()));
        }
        assert!(!operations.remove("1"));
        assert_eq!((operations.len(), *lock(&operations.size)), (1, 7));
        let queued = operations.queue.lock().numbers.capacity();
        for room in [operations.running.capacity(), operations.numbers.capacity()] {
            assert!(room <= 2 * KEPT, "{room}");
        }
        // Those that were never asked are still in there.
        assert!(queued >= 10_000);
        let _ = operations.poll(&Context::from_waker(Waker::noop()));
        assert!(operations.remove("0"));
        assert_eq!(*lock(&operations.size), 0);
    }

    #[test]
    fn a_document_takes_room_until_its_operation_ends() {
        let mut operations = Operations::new();
        let mut open = |id: &str| {
            let room = operations.room(10, 100);
            operations.insert(id.to_string(), room.clone(), stream::pending().boxed());
            (room, *lock(&operations.size))
        };
        // The only one has any size.
        let (first, size) = open("1");
        assert!(first.take(200));
        assert_eq!(size, 10);
        let (second, size) = open("2");
        assert_eq!(size, 220);
        assert!(!second.take(1));
        assert!(!second.take(0));
        assert!(operations.is_refused("2") && !operations.is_refused("1"));
        assert_eq!(operations.size_beside("1"), 10);

        assert!(operations.remove("1"));
        assert_eq!(*lock(&operations.size), 10);
        // Its request may still be there.
        assert!(!first.take(1));
        assert_eq!(*lock(&operations.size), 10);

        let third = operations.room(10, 100);
        assert!(!third.take(81));
        let fourth = operations.room(10, 100);
        assert!(fourth.take(70));
        assert_eq!(*lock(&operations.size), 100);
    }
}
