// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! A spawner whose tasks run when the test says so, on the thread of the test.

use std::{
    cell::RefCell,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Wake, Waker},
};

use graphql_turbo::runtime::{FutureObj, Spawn, SpawnError};

struct Task {
    future: FutureObj<'static, ()>,
    is_woken: Arc<Woken>,
}

struct Woken(AtomicBool);

impl Wake for Woken {
    fn wake(self: Arc<Self>) {
        self.0.store(true, Ordering::SeqCst);
    }
}

thread_local! {
    static TASKS: RefCell<Vec<Task>> = const { RefCell::new(Vec::new()) };
}

/// Spawns for the thread that it is used on.
#[derive(Clone, Copy)]
pub struct Tasks;

impl Spawn for Tasks {
    fn spawn_obj(&self, future: FutureObj<'static, ()>) -> Result<(), SpawnError> {
        let is_woken = Arc::new(Woken(AtomicBool::new(true)));
        TASKS.with_borrow_mut(|tasks| tasks.push(Task { future, is_woken }));
        Ok(())
    }
}

impl Tasks {
    /// Polls each task that was woken, until none is. Returns whether there was any.
    pub fn run() -> bool {
        let mut is_any = false;
        loop {
            let tasks = TASKS.take();
            let (woken, mut rest): (Vec<_>, Vec<_>) = tasks
                .into_iter()
                .partition(|task| task.is_woken.0.swap(false, Ordering::SeqCst));
            if woken.is_empty() {
                TASKS.with_borrow_mut(|tasks| tasks.append(&mut rest));
                return is_any;
            }
            is_any = true;
            for mut task in woken {
                let waker = Waker::from(task.is_woken.clone());
                let future = Pin::new(&mut task.future);
                if future.poll(&mut Context::from_waker(&waker)).is_pending() {
                    rest.push(task);
                }
            }
            TASKS.with_borrow_mut(|tasks| tasks.append(&mut rest));
        }
    }

    pub fn count() -> usize {
        TASKS.with_borrow(Vec::len)
    }

    /// Drops all of them, as a runtime does that is shut down.
    pub fn drop_all() {
        drop(TASKS.take());
    }
}
