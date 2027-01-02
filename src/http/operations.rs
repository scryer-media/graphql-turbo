// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The operations of a WebSocket connection, of which only those are asked that
//! have something to say.

use std::{
    collections::{BTreeMap, VecDeque, hash_map::Entry},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError, Weak,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll, Wake, Waker},
};

use futures_util::{StreamExt, stream::BoxStream};

use crate::{
    Response,
    budget::connection::{Connection, Operation as Running},
    document_cache::{PreparedOperation, RequestSize},
    hash::HashMap,
};

/// For how many operations there is always room, once there were as many.
const KEPT: usize = 64;

/// The operations that run, by their id.
pub(super) struct Operations {
    /// The numbers are never used again, so what an operation leaves behind in the
    /// queue is not of another one with the same id.
    numbers: HashMap<Arc<str>, u64>,
    running: HashMap<u64, Operation>,
    next: u64,
    /// What they hold together.
    held: Arc<Mutex<Held>>,
    /// What they have together while they run.
    connection: Arc<Connection>,
    queue: Arc<Queue>,
    /// Those that were in the queue while another one had to be done first, by their place.
    /// For the queue they are in it. One that ends is taken out, so there are never more of
    /// these than operations.
    held_back: BTreeMap<u64, u64>,
    /// The next place among them, which is never used again either.
    next_place: u64,
}

/// What the operations of a connection hold.
#[derive(Default)]
struct Held {
    /// About how many bytes, where a document that some of them share counts once.
    size: usize,
    /// The documents that they may share, by the address of what the executor runs.
    documents: HashMap<DocumentId, SharedDocument>,
}

/// The address of what the executor runs. It is only compared.
type DocumentId = usize;

struct SharedDocument {
    /// Keeps the address from being that of another one.
    _operation: Weak<PreparedOperation>,
    size: usize,
    holders: usize,
}

/// What an operation takes of what those of its connection have together. Its request
/// carries this.
///
/// How long the document of a hash is turns out when the operation is prepared. So
/// [`Persisted`](crate::persisted_queries) takes the room for that before it runs.
pub(crate) struct Room {
    all: Arc<Mutex<Held>>,
    max: usize,
    own: Mutex<Own>,
    running: Running,
}

struct Own {
    /// With the document, unless that is one of those that may be shared.
    size: usize,
    document: usize,
    shared: Option<DocumentId>,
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
        let beside = all.size.saturating_sub(own.size);
        let together = all.size.saturating_add(more);
        if beside > 0 && together > self.max {
            own.state = RoomState::Refused;
            return false;
        }
        all.size = together;
        own.size = own.size.saturating_add(more);
        own.document = own.document.saturating_add(more);
        true
    }

    /// Says what the executor runs for it, which others on the connection may run as well.
    /// They hold its document together, so that counts for all of them once.
    pub(crate) fn share(&self, operation: Weak<PreparedOperation>) {
        let mut own = lock(&self.own);
        if own.state != RoomState::Open || own.shared.is_some() {
            return;
        }
        let id = operation.as_ptr().addr();
        let size = std::mem::take(&mut own.document);
        own.size = own.size.saturating_sub(size);
        own.shared = Some(id);
        let mut all = lock(&self.all);
        let all = &mut *all;
        match all.documents.entry(id) {
            Entry::Occupied(mut document) => {
                document.get_mut().holders += 1;
                all.size = all.size.saturating_sub(size);
            }
            Entry::Vacant(place) => {
                place.insert(SharedDocument {
                    _operation: operation,
                    size,
                    holders: 1,
                });
            }
        }
    }

    /// Its part of what they have while they run.
    pub(crate) fn operation(&self) -> &Running {
        &self.running
    }

    /// What there is less without it.
    fn size(&self) -> usize {
        let own = lock(&self.own);
        let Some(id) = own.shared else {
            return own.size;
        };
        let all = lock(&self.all);
        let document = all.documents.get(&id).filter(|it| it.holders == 1);
        own.size + document.map_or(0, |document| document.size)
    }

    /// Gives back what it took. Nothing is taken after this, also if the executor still
    /// has the request.
    fn end(&self) {
        self.running.end();
        let mut own = lock(&self.own);
        own.state = RoomState::Ended;
        let mut all = lock(&self.all);
        let all = &mut *all;
        let mut size = std::mem::take(&mut own.size);
        if let Some(id) = own.shared.take()
            && let Entry::Occupied(mut document) = all.documents.entry(id)
        {
            document.get_mut().holders -= 1;
            if document.get().holders == 0 {
                size += document.remove().size;
            }
        }
        all.size = all.size.saturating_sub(size);
        if all.documents.capacity() > KEPT && all.documents.len() < all.documents.capacity() / 8 {
            let room = all.documents.len() * 2;
            all.documents.shrink_to(room);
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Operation {
    room: Arc<Room>,
    /// Its last place among those that were held back.
    place: Option<u64>,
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
            held: Arc::default(),
            connection: Arc::default(),
            queue: Arc::default(),
            held_back: BTreeMap::new(),
            next_place: 0,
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
        lock(&self.held).size.saturating_sub(same)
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

    /// The room for the next operation, which holds about `size` until it ends. It
    /// can take more as long as all of them do not hold more than `max`. There are no more
    /// than `max_operations`.
    pub(super) fn room(&self, size: RequestSize, max_operations: usize, max: usize) -> Arc<Room> {
        let mut all = lock(&self.held);
        all.size = all.size.saturating_add(size.all());
        Arc::new(Room {
            all: self.held.clone(),
            max,
            own: Mutex::new(Own {
                size: size.all(),
                document: size.document,
                shared: None,
                state: RoomState::Open,
            }),
            running: Running::new(&self.connection, max_operations),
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
            place: None,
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
        if let Some(place) = operation.place {
            self.held_back.remove(&place);
        }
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
    ///
    /// Once the answers that are not done are too long together, only one operation is
    /// asked until its answer is there. The others keep their place for that long.
    pub(super) fn poll(&mut self, cx: &Context<'_>) -> Poll<(Arc<str>, Option<Response>)> {
        let mut queued = self.queue.lock();
        match &mut queued.task {
            Some(task) => task.clone_from(cx.waker()),
            task => *task = Some(cx.waker().clone()),
        }
        if !self.held_back.is_empty() && !self.connection.is_full() {
            // First those whose answers have begun, as there is more room without them.
            let has_begun = |number: &u64| {
                let operation = self.running.get(number);
                operation.is_some_and(|operation| operation.room.running.has_begun())
            };
            let held_back = std::mem::take(&mut self.held_back);
            let (mut first, others): (VecDeque<_>, VecDeque<_>) =
                held_back.into_values().partition(has_begun);
            first.extend(others);
            first.append(&mut queued.numbers);
            queued.numbers = first;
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
            if operation.room.running.is_held_back() {
                operation.place = Some(self.next_place);
                self.held_back.insert(self.next_place, number);
                self.next_place += 1;
                continue;
            }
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
        if !self.held_back.is_empty() && !self.connection.is_full() {
            // The one before them was done without a response.
            cx.waker().wake_by_ref();
        }
        Poll::Pending
    }
}

#[cfg(test)]
mod tests {
    use std::{
        future::poll_fn,
        panic::{AssertUnwindSafe, catch_unwind},
        pin::pin,
        sync::atomic::AtomicUsize,
    };

    use futures_util::stream;

    use super::*;
    use crate::{
        budget::{
            Counters, Meter, Requested,
            connection::{Answering, Fixed},
        },
        parser::parse_query,
        validation::Limits,
    };

    /// Of an operation without a document.
    fn sized(own: usize) -> RequestSize {
        RequestSize { document: 0, own }
    }

    fn start(
        operations: &mut Operations,
        id: &str,
        size: usize,
        stream: BoxStream<'static, Response>,
    ) {
        let room = operations.room(sized(size), 10, usize::MAX);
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
        assert_eq!(lock(&operations.held).size, 99_997);
        assert_eq!(operations.size_beside("0"), 99_990);
        assert_eq!(operations.size_beside("none"), 99_997);
        for id in 1..10_000 {
            assert!(operations.remove(&id.to_string()));
        }
        assert!(!operations.remove("1"));
        assert_eq!((operations.len(), lock(&operations.held).size), (1, 7));
        let queued = operations.queue.lock().numbers.capacity();
        for room in [operations.running.capacity(), operations.numbers.capacity()] {
            assert!(room <= 2 * KEPT, "{room}");
        }
        // Those that were never asked are still in there.
        assert!(queued >= 10_000);
        let _ = operations.poll(&Context::from_waker(Waker::noop()));
        assert!(operations.remove("0"));
        assert_eq!(lock(&operations.held).size, 0);
    }

    #[test]
    fn a_document_takes_room_until_its_operation_ends() {
        let mut operations = Operations::new();
        let mut open = |id: &str| {
            let room = operations.room(sized(10), 10, 100);
            operations.insert(id.to_string(), room.clone(), stream::pending().boxed());
            (room, lock(&operations.held).size)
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
        assert_eq!(lock(&operations.held).size, 10);
        // Its request may still be there.
        assert!(!first.take(1));
        assert_eq!(lock(&operations.held).size, 10);

        let third = operations.room(sized(10), 10, 100);
        assert!(!third.take(81));
        let fourth = operations.room(sized(10), 10, 100);
        assert!(fourth.take(70));
        assert_eq!(lock(&operations.held).size, 100);
    }

    fn operation(query: &str) -> Arc<PreparedOperation> {
        let document = parse_query(query).unwrap();
        Arc::new(
            PreparedOperation::new(
                document,
                None,
                None,
                #[cfg(feature = "incremental-delivery")]
                false,
            )
            .unwrap(),
        )
    }

    /// Operations with the same document hold it together. It counts once, until the last of
    /// them ends, in whatever order they do.
    #[test]
    fn a_document_that_operations_share_counts_once() {
        let (shared, other) = (operation("{ a }"), operation("{ a }"));
        let orders = [["1", "2", "3"], ["3", "1", "2"], ["2", "3", "1"]];
        for order in orders {
            let mut operations = Operations::new();
            let mut open = |id: &str, prepared: Option<&Arc<PreparedOperation>>| {
                let (document, own) = (100, 10);
                let room = operations.room(RequestSize { document, own }, 10, 1_000);
                operations.insert(id.to_string(), room.clone(), stream::pending().boxed());
                // In full, until it is known what it runs.
                let before = lock(&operations.held).size;
                if let Some(prepared) = prepared {
                    room.share(Arc::downgrade(prepared));
                    // Only the first time.
                    room.share(Arc::downgrade(prepared));
                }
                (before, lock(&operations.held).size)
            };
            assert_eq!(open("1", Some(&shared)), (110, 110));
            assert_eq!(open("2", Some(&shared)), (220, 120));
            assert_eq!(open("3", Some(&shared)), (230, 130));
            // These have a document each.
            assert_eq!(open("4", Some(&other)), (240, 240));
            assert_eq!(open("5", None), (350, 350));

            assert_eq!(operations.size_beside("1"), 340);
            assert_eq!(operations.size_beside("4"), 240);
            assert_eq!(operations.size_beside("5"), 240);
            for (id, left) in order.into_iter().zip([340, 330, 220]) {
                assert!(operations.remove(id));
                assert_eq!(lock(&operations.held).size, left, "{order:?} {id}");
            }
            assert!(operations.remove("4") && operations.remove("5"));
            let held = lock(&operations.held);
            assert_eq!((held.size, held.documents.len()), (0, 0));
        }
    }

    /// What ended before it was known what it runs holds nothing after that.
    #[test]
    fn an_operation_that_ended_shares_nothing() {
        let mut operations = Operations::new();
        let size = RequestSize {
            document: 100,
            own: 10,
        };
        let room = operations.room(size, 10, 1_000);
        operations.insert("1".to_string(), room.clone(), stream::pending().boxed());
        assert!(operations.remove("1"));
        room.share(Arc::downgrade(&operation("{ a }")));
        let held = lock(&operations.held);
        assert_eq!((held.size, held.documents.len()), (0, 0));
    }

    /// An extension may wait once the answer to an event is made, which is not sent yet then.
    #[test]
    fn an_answer_that_is_not_sent_has_a_part() {
        use futures_util::StreamExt;

        use crate::{
            EmptyMutation, Request, Schema,
            budget::Peers,
            extensions::{Extension, ExtensionContext, ExtensionFactory, NextExecute},
        };

        struct Query;

        #[crate::Object(internal)]
        impl Query {
            async fn value(&self) -> i32 {
                1
            }
        }

        struct Events;

        #[crate::Subscription(internal)]
        impl Events {
            async fn numbers(&self) -> impl futures_util::Stream<Item = i32> {
                stream::iter(0..2)
            }
        }

        struct WaitsOnce;

        impl ExtensionFactory for WaitsOnce {
            fn create(&self) -> Arc<dyn Extension> {
                Arc::new(Self)
            }
        }

        impl Extension for WaitsOnce {
            fn execute<'a>(
                &'a self,
                ctx: &'a ExtensionContext<'_>,
                operation_name: Option<&'a str>,
                next: NextExecute<'a>,
            ) -> futures_util::future::BoxFuture<'a, Response> {
                Box::pin(async move {
                    let response = next.run(ctx, operation_name).await;
                    let mut waits = true;
                    poll_fn(|_| match std::mem::take(&mut waits) {
                        true => Poll::Pending,
                        false => Poll::Ready(()),
                    })
                    .await;
                    response
                })
            }
        }

        let schema = Schema::build(Query, EmptyMutation, Events)
            .extension(WaitsOnce)
            .finish()
            .unwrap();
        let operations = Operations::new();
        let room = operations.room(sized(1), 10, usize::MAX);
        let mut request = Request::new("subscription { numbers }");
        request.peers = Some(Arc::new(Peers::Connection(room)));
        let mut responses = schema.execute_stream(request).boxed();
        let mut cx = Context::from_waker(Waker::noop());
        for _ in 0..2 {
            assert!(responses.poll_next_unpin(&mut cx).is_pending());
            let (_, bytes, _) = operations.connection.now();
            assert!(bytes > 0);
            let response = responses.poll_next_unpin(&mut cx);
            assert!(matches!(response, Poll::Ready(Some(response)) if response.is_ok()));
            assert_eq!(operations.connection.now(), (0, 0, false));
        }
        assert!(matches!(
            responses.poll_next_unpin(&mut cx),
            Poll::Ready(None)
        ));
    }

    /// One that is dropped in the middle of an event has no part any more when its stream goes.
    #[test]
    fn what_is_dropped_gives_its_part_back_before_its_stream() {
        use crate::{EmptyMutation, Request, Schema, budget::Peers};

        struct Query;

        #[crate::Object(internal)]
        impl Query {
            async fn value(&self) -> i32 {
                1
            }
        }

        struct Event;

        #[crate::Object(internal)]
        impl Event {
            async fn never(&self) -> i32 {
                std::future::pending().await
            }
        }

        type Seen = Arc<Mutex<Vec<(usize, usize, bool)>>>;

        struct Source(Arc<Connection>, Seen);

        impl Drop for Source {
            fn drop(&mut self) {
                lock(&self.1).push(self.0.now());
            }
        }

        struct Events(Arc<Connection>, Seen);

        #[crate::Subscription(internal)]
        impl Events {
            async fn events(&self) -> impl futures_util::Stream<Item = Event> {
                let source = Source(self.0.clone(), self.1.clone());
                let mut event = Some(Event);
                stream::poll_fn(move |_| {
                    let _ = &source;
                    event
                        .take()
                        .map_or(Poll::Pending, |event| Poll::Ready(Some(event)))
                })
            }
        }

        let operations = Operations::new();
        let connection = operations.connection.clone();
        let seen = Seen::default();
        let events = Events(connection.clone(), seen.clone());
        let schema = Schema::new(Query, EmptyMutation, events).unwrap();
        let room = operations.room(sized(1), 10, usize::MAX);
        let mut request = Request::new("subscription { events { a: never b: never } }");
        request.peers = Some(Arc::new(Peers::Connection(room)));
        let mut responses = schema.execute_stream(request).boxed();
        let mut cx = Context::from_waker(Waker::noop());
        assert!(responses.poll_next_unpin(&mut cx).is_pending());
        assert!(connection.now().0 > 0);
        drop(responses);
        assert_eq!(*lock(&seen), [(0, 0, false)]);
    }

    /// The part of an operation that resolves several events at once is that of all of them,
    /// also of those that are done and wait for one before them.
    #[test]
    fn events_at_once_have_one_part_together() {
        use tokio::sync::Semaphore;

        use crate::{EmptyMutation, Request, Schema, budget::Peers};

        /// Of `{"events":{"value":0}}`.
        const LEN: usize = 22;

        struct Query;

        #[crate::Object(internal)]
        impl Query {
            async fn value(&self) -> i32 {
                1
            }
        }

        struct Event(usize, Arc<[Semaphore; 3]>);

        #[crate::Object(internal)]
        impl Event {
            async fn value(&self) -> usize {
                self.1[self.0].acquire().await.unwrap().forget();
                self.0
            }
        }

        struct Events(Arc<[Semaphore; 3]>);

        #[crate::Subscription(internal)]
        impl Events {
            async fn events(&self) -> impl futures_util::Stream<Item = Event> {
                let gates = self.0.clone();
                stream::iter((0..3).map(move |number| Event(number, gates.clone())))
            }
        }

        let gates = Arc::new([(); 3].map(|()| Semaphore::new(0)));
        let schema = Schema::build(Query, EmptyMutation, Events(gates.clone()))
            .subscription_events_at_once(3)
            .finish()
            .unwrap();
        for is_dropped in [false, true] {
            let operations = Operations::new();
            let room = operations.room(sized(1), 10, usize::MAX);
            let mut request = Request::new("subscription { events { value } }");
            request.peers = Some(Arc::new(Peers::Connection(room)));
            let mut responses = schema.execute_stream(request).boxed();
            let mut cx = Context::from_waker(Waker::noop());
            let bytes = || operations.connection.now().1;

            assert!(responses.poll_next_unpin(&mut cx).is_pending());
            assert_eq!(bytes(), 0);
            for (number, done) in [(2, 1), (1, 2)] {
                gates[number].add_permits(1);
                assert!(responses.poll_next_unpin(&mut cx).is_pending());
                assert_eq!(bytes(), LEN * done);
            }
            if is_dropped {
                drop(responses);
                assert_eq!(operations.connection.now(), (0, 0, false));
                continue;
            }
            gates[0].add_permits(1);
            // The others are there until they are asked for.
            for left in [2, 1, 0] {
                let response = responses.poll_next_unpin(&mut cx);
                assert!(matches!(response, Poll::Ready(Some(response)) if response.is_ok()));
                assert_eq!(operations.connection.now(), (0, LEN * left, false));
            }
            assert!(matches!(
                responses.poll_next_unpin(&mut cx),
                Poll::Ready(None)
            ));
        }
    }

    /// What an operation has while it waits is given back however it ends, or a connection
    /// that is there for days would come to a stop.
    #[test]
    fn nothing_is_left_of_operations_that_ended() {
        let limits = Limits {
            waiting: 100,
            response_bytes: 1_000,
            ..Limits::default()
        };
        // Has 30 that wait and 400 bytes, and then does what is said.
        let answer = |room: Arc<Room>, end: Option<fn() -> Poll<()>>| {
            stream::once(async move {
                let (counters, requested) = (Counters::default(), Requested::default());
                let meter = Meter::new(&counters, &requested);
                let asked = Fixed {
                    meter,
                    limits: &limits,
                    is_sent: Arc::default(),
                };
                let mut answering = Answering::new(Some(room.operation()));
                let level = pin!(async {
                    let (_level, mut waits) = (meter.waits(30), false);
                    meter.add_bytes(400);
                    poll_fn(|cx| {
                        cx.waker().wake_by_ref();
                        match end {
                            Some(end) if std::mem::replace(&mut waits, true) => end(),
                            _ => Poll::Pending,
                        }
                    })
                    .await;
                });
                answering.run(&asked, level).await;
                Response::default()
            })
            .boxed()
        };
        let mut operations = Operations::new();
        let connection = operations.connection.clone();
        let start = |operations: &mut Operations, end| {
            let room = operations.room(sized(1), 10, usize::MAX);
            operations.insert("1".to_string(), room.clone(), answer(room, end));
        };
        let cx = Context::from_waker(Waker::noop());
        let cycles = if cfg!(miri) { 40 } else { 100_000 };
        for cycle in 0..cycles {
            let end: Option<fn() -> Poll<()>> = match cycle % 4 {
                // It is done, or fails, which is the same for a connection.
                0 => Some(|| Poll::Ready(())),
                // The client ends it.
                1 => None,
                // Another one has its id.
                2 => None,
                // Few, as each prints its message.
                _ if cycle < 20 => Some(|| panic!("of a test")),
                _ => None,
            };
            start(&mut operations, end);
            assert!(operations.poll(&cx).is_pending());
            assert_eq!(connection.now(), (30, 400, false));
            match cycle % 4 {
                0 => {
                    assert!(operations.poll(&cx).is_ready());
                    assert_eq!(connection.now(), (0, 0, false));
                    assert!(operations.poll(&cx).is_ready());
                }
                2 => start(&mut operations, None),
                3 if end.is_some() => {
                    let polled = AssertUnwindSafe(|| operations.poll(&cx).is_ready());
                    assert!(catch_unwind(polled).is_err());
                }
                _ => {}
            }
            assert_eq!(operations.remove("1"), cycle % 4 != 0);
            assert_eq!(connection.now(), (0, 0, false));
        }
        for _ in 0..3 {
            start(&mut operations, None);
            let _ = operations.poll(&cx);
        }
        drop(operations);
        assert_eq!(connection.now(), (0, 0, false));
        assert_eq!(connection.held(), 0);
    }

    /// While one operation has to be done first, those that end meanwhile leave nothing
    /// behind, and the others keep their order.
    #[test]
    fn what_ended_is_not_held_back() {
        let limits = Limits {
            response_bytes: 1_000,
            ..Limits::default()
        };
        // Has as many bytes as all may have, and waits.
        let long = |room: Arc<Room>| {
            stream::once(async move {
                let (counters, requested) = (Counters::default(), Requested::default());
                let meter = Meter::new(&counters, &requested);
                let asked = Fixed {
                    meter,
                    limits: &limits,
                    is_sent: Arc::default(),
                };
                let mut answering = Answering::new(Some(room.operation()));
                let answer = pin!(async {
                    meter.add_bytes(1_000);
                    std::future::pending::<()>().await;
                });
                answering.run(&asked, answer).await;
                Response::default()
            })
            .boxed()
        };
        let cx = Context::from_waker(Waker::noop());
        let mut operations = Operations::new();
        let room = operations.room(sized(1), 10, usize::MAX);
        operations.insert("long".to_string(), room.clone(), long(room));
        assert!(operations.poll(&cx).is_pending());
        assert!(operations.connection.is_full());

        let ready = || stream::iter([Response::default()]).boxed();
        for id in ["1", "2", "3", "4"] {
            start(&mut operations, id, 0, ready());
        }
        for _ in 0..if cfg!(miri) { 40 } else { 10_000 } {
            start(&mut operations, "again", 0, ready());
            assert!(operations.poll(&cx).is_pending());
            assert_eq!(operations.held_back.len(), operations.len() - 1);
            assert!(operations.remove("again"));
            assert_eq!(operations.held_back.len(), operations.len() - 1);
        }
        assert!(operations.remove("2"));
        assert!(operations.remove("long"));
        let answers = [(); 3].map(|()| match operations.poll(&cx) {
            Poll::Ready((id, Some(_))) => id.to_string(),
            _ => String::new(),
        });
        assert_eq!(answers, ["1", "3", "4"]);
        assert_eq!(operations.held_back.len(), 0);
    }
}
