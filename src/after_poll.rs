// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What has to happen once a request has been polled, and so once the resolvers of
//! all fields that are there have been called.

use std::cell::{Cell, RefCell};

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

/// Polls a request. One in a resolver of another one leaves what there is to do
/// to that.
pub(crate) fn poll<T>(poll: impl FnOnce() -> T) -> T {
    struct Leave(State);

    impl Drop for Leave {
        fn drop(&mut self) {
            if self.0 == State::Idle && STATE.replace(State::Idle) == State::Waiting {
                act_all();
            }
        }
    }

    let _leave = Leave(STATE.get());
    if !is_polling() {
        STATE.set(State::Polling);
    }
    poll()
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
