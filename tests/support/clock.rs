// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! A timer whose times are over when the test says so, on the thread of the test.

use std::{
    cell::RefCell,
    future::poll_fn,
    sync::{Arc, Mutex, Weak},
    task::{Poll, Waker},
    time::Duration,
};

use futures_util::future::BoxFuture;
use graphql_turbo::runtime::Timer;

struct Wait {
    duration: Duration,
    /// Whether it is over, and who is told of it.
    state: Mutex<(bool, Option<Waker>)>,
}

thread_local! {
    static WAITS: RefCell<Vec<Weak<Wait>>> = const { RefCell::new(Vec::new()) };
}

#[derive(Clone, Copy)]
pub struct Clock;

impl Timer for Clock {
    fn delay(&self, duration: Duration) -> BoxFuture<'static, ()> {
        let wait = Arc::new(Wait {
            duration,
            state: Mutex::default(),
        });
        WAITS.with_borrow_mut(|waits| waits.push(Arc::downgrade(&wait)));
        Box::pin(poll_fn(move |cx| {
            let mut state = wait.state.lock().unwrap();
            if state.0 {
                return Poll::Ready(());
            }
            state.1 = Some(cx.waker().clone());
            Poll::Pending
        }))
    }
}

impl Clock {
    /// For how long each is waited for that is not over and not dropped, oldest first.
    pub fn waits() -> Vec<Duration> {
        let waits = Self::all();
        waits.iter().map(|wait| wait.duration).collect()
    }

    /// The oldest one is over.
    pub fn pass() {
        let first = Self::all().into_iter().next();
        let first = first.expect("something waits");
        let waker = {
            let mut state = first.state.lock().unwrap();
            state.0 = true;
            state.1.take()
        };
        waker.expect("it was polled").wake();
    }

    fn all() -> Vec<Arc<Wait>> {
        let all: Vec<_> =
            WAITS.with_borrow(|waits| waits.iter().filter_map(Weak::upgrade).collect());
        all.into_iter()
            .filter(|wait| !wait.state.lock().unwrap().0)
            .collect()
    }
}
