// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What has to happen once a request has been polled, and so once the resolvers of
//! all fields that are there have been called. And what has to happen before that, so
//! that all of them go on together.

use std::{
    cell::{Cell, RefCell},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU16, Ordering},
    },
    task::{Context, Waker},
};

/// See [`add`].
pub(crate) trait Act {
    fn act(self: Box<Self>);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    /// No request is polled on this thread.
    Idle,
    Polling,
    /// The same, and there is something to do after it.
    Waiting,
}

thread_local! {
    static STATE: Cell<State> = const { Cell::new(State::Idle) };
    static LIST: RefCell<Vec<Box<dyn Act>>> = const { RefCell::new(Vec::new()) };
}

/// Whether this thread polls a request.
pub(crate) fn is_polling() -> bool {
    STATE.get() != State::Idle
}

/// Does something after this poll of the request, for which [`is_polling`] has to
/// be true.
pub(crate) fn add(act: Box<dyn Act>) {
    STATE.set(State::Waiting);
    LIST.with_borrow_mut(|list| list.push(act));
}

/// Something that futures of a request wait for, which has ended.
pub(crate) trait Ended: Send + Sync {
    /// Shows the end to the futures of this request, and wakes them with [`wake`].
    fn show(&self, to: *const Request);
}

/// A request whose futures wait for something that ends on any thread.
///
/// It may end while the request is polled, and it would wake one future after the
/// other. So it tells the request, which shows it to all of its futures before it is
/// polled the next time. Otherwise a part of them would go on without the others.
pub(crate) struct Request {
    /// Which poll this is.
    polls: AtomicU16,
    state: Mutex<RequestState>,
}

struct RequestState {
    /// What brings the request back, from its last poll.
    waker: Option<Waker>,
    /// Whether it is polled now. What ends then brings it back after that.
    is_polled: bool,
    ended: Vec<Arc<dyn Ended>>,
}

thread_local! {
    /// The request that this thread polls, once one of its futures waits.
    static REQUEST: RefCell<Option<Arc<Request>>> = const { RefCell::new(None) };
    /// The waker of the request that is about to be polled, which need not be woken.
    static AWAKE: RefCell<Option<Waker>> = const { RefCell::new(None) };
}

impl Request {
    /// One that is polled now, or before anything waits in it.
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            polls: AtomicU16::new(1),
            state: Mutex::new(RequestState {
                waker: None,
                is_polled: true,
                ended: Vec::new(),
            }),
        })
    }

    fn lock(&self) -> MutexGuard<'_, RequestState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The number of this poll, which is not 0 for the first ones.
    pub(crate) fn this_poll(&self) -> u16 {
        self.polls.load(Ordering::Relaxed)
    }

    /// Tells it that something has ended. Returns whether it is polled now.
    pub(crate) fn end(&self, ended: Arc<dyn Ended>) -> bool {
        let (is_polled, waker) = {
            let mut state = self.lock();
            state.ended.push(ended);
            // Once is enough until it is polled.
            let waker = if state.is_polled || state.ended.len() > 1 {
                None
            } else {
                state.waker.clone()
            };
            (state.is_polled, waker)
        };
        if let Some(waker) = waker {
            waker.wake();
        }
        is_polled
    }

    fn before_poll(&self, waker: &Waker) {
        struct Asleep;

        impl Drop for Asleep {
            fn drop(&mut self) {
                AWAKE.take();
            }
        }

        self.polls.fetch_add(1, Ordering::Relaxed);
        let ended = {
            let mut state = self.lock();
            state.is_polled = true;
            std::mem::take(&mut state.ended)
        };
        if !ended.is_empty() {
            AWAKE.set(Some(waker.clone()));
            let _asleep = Asleep;
            for ended in ended {
                ended.show(self);
            }
        }
    }

    fn after_poll(&self, waker: &Waker) {
        let has_ended = {
            let mut state = self.lock();
            state.is_polled = false;
            match &mut state.waker {
                Some(known) => known.clone_from(waker),
                none => *none = Some(waker.clone()),
            }
            !state.ended.is_empty()
        };
        if has_ended {
            waker.wake_by_ref();
        }
    }
}

impl Drop for Request {
    fn drop(&mut self) {
        // A request that was in a resolver of this one may go on elsewhere.
        let ended = std::mem::take(&mut self.lock().ended);
        for ended in ended {
            ended.show(self);
        }
    }
}

/// Calls `run` with the request that this thread polls, if it polls one.
pub(crate) fn with_request<T>(run: impl FnOnce(Option<&Arc<Request>>) -> T) -> T {
    if !is_polling() {
        return run(None);
    }
    if REQUEST.with_borrow(Option::is_none) {
        REQUEST.set(Some(Request::new()));
    }
    REQUEST.with_borrow(|request| run(request.as_ref()))
}

/// Wakes a task, unless it is the request that is about to be polled.
pub(crate) fn wake(waker: Waker) {
    let is_awake = |awake: &Option<Waker>| awake.as_ref().is_some_and(|it| it.will_wake(&waker));
    // A thread that ends may have no such request any more.
    let is_awake = AWAKE.try_with(|awake| is_awake(&awake.borrow()));
    if !is_awake.unwrap_or(false) {
        waker.wake();
    }
}

/// Polls a request. One in a resolver of another one leaves what there is to do
/// to that. `request` belongs to it, and is `None` at first.
pub(crate) fn poll<T>(
    request: &mut Option<Arc<Request>>,
    cx: &mut Context<'_>,
    poll: impl FnOnce(&mut Context<'_>) -> T,
) -> T {
    /// Where the request is kept while it is not polled, and the one that it is in.
    type Around<'a> = (&'a mut Option<Arc<Request>>, Option<Arc<Request>>);

    struct Leave<'a> {
        before: State,
        /// None if the futures of this request belong to the other one.
        own: Option<Around<'a>>,
        waker: &'a Waker,
    }

    impl Drop for Leave<'_> {
        fn drop(&mut self) {
            if let Some((own, other)) = &mut self.own {
                **own = REQUEST.replace(other.take());
                if let Some(own) = own {
                    own.after_poll(self.waker);
                }
            }
            if self.before == State::Idle && STATE.replace(State::Idle) == State::Waiting {
                act_all();
            }
        }
    }

    let waker = cx.waker();
    let mut leave = Leave {
        before: STATE.get(),
        own: None,
        waker,
    };
    if leave.before == State::Idle {
        STATE.set(State::Polling);
    }
    // It may have been polled on its own before it was in a resolver.
    if leave.before == State::Idle || request.is_some() {
        if let Some(request) = request {
            request.before_poll(waker);
        }
        let other = REQUEST.replace(request.take());
        leave.own = Some((request, other));
    }
    poll(&mut Context::from_waker(waker))
}

#[cold]
fn act_all() {
    for act in LIST.take() {
        if std::thread::panicking() {
            // Another request may wait for it, and a second panic would end the process.
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| act.act()));
        } else {
            act.act();
        }
    }
}
