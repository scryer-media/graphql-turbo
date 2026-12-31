// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What waits for the interval of a topic, see [`Pace`].
//!
//! It is one task for a topic, and only while an event is held. The first event that is held
//! starts it, with the spawner of the hub, and it ends when it finds that nothing is held.
//!
//! No event is in the task, so it can be dropped at any time. It says so then: what is held goes
//! out at once, and the next event that is held starts another task. A spawner that refuses the
//! task drops it, which is the same. The topic does not live for longer because of the task.

use std::{
    future::Future,
    panic::{AssertUnwindSafe, catch_unwind},
    pin::Pin,
    sync::{Arc, Weak},
    task::{Context, Poll, Waker},
    time::{Duration, Instant},
};

use futures_util::{future::BoxFuture, task::FutureObj};

use super::{
    AnyEvent,
    pace::{ConflationKey, Due, Offered, Pace},
    resolution::Spawner,
    topic::{After, Refused, Topic, Unsent},
};
use crate::runtime::Timer;

/// The [`Pace`] of a topic, with what the task and the topic know of each other.
pub(super) struct Pacing {
    pace: Pace,
    /// The time is how long ago this was.
    started: Instant,
    /// There is a task, or one is about to be spawned.
    has_task: bool,
    /// Of the task.
    waker: Option<Waker>,
    /// How many events were replaced while they were held.
    replaced: u64,
}

/// When the task is to look again.
pub(super) struct Wake {
    now: Duration,
    at: Duration,
}

impl Pacing {
    pub(super) fn new(interval: Duration, max_keys: usize) -> Self {
        Self {
            pace: Pace::new(interval, max_keys),
            started: Instant::now(),
            has_task: false,
            waker: None,
            replaced: 0,
        }
    }

    /// The time, which is at least what the timer waited for: if that is not the clock of the
    /// system, nothing waits twice.
    fn now(&self, told: Duration) -> Duration {
        self.started.elapsed().max(told).max(self.pace.now())
    }

    pub(super) const fn replaced(&self) -> u64 {
        self.replaced
    }

    /// Whether an event is held.
    pub(super) fn holds(&self) -> bool {
        self.pace.has_any()
    }

    /// What goes out before the next event.
    pub(super) fn due(&mut self) -> Due {
        let now = self.now(Duration::ZERO);
        self.pace.due(now)
    }

    /// Gives the event if it goes out now.
    pub(super) fn offer(
        &mut self,
        key: &ConflationKey,
        event: &mut dyn Unsent,
        after: &mut After,
    ) -> Result<Option<AnyEvent>, Refused> {
        // Of `due`, just before this.
        let now = self.pace.now();
        let room = self.pace.turn(now, key).ok_or(Refused::TooManyKeys)?;
        let Some(event) = event.take() else {
            return Ok(None);
        };
        match self.pace.offer(&room, key, event) {
            Offered::Send(event) => return Ok(Some(event)),
            Offered::Replaced(event) => {
                self.replaced += 1;
                after.replaced = Some(event);
            }
            Offered::Held { wake } => {
                if !self.has_task {
                    self.has_task = true;
                    after.starts_drive = true;
                } else if wake.is_some() {
                    after.drive = self.waker.take();
                }
            }
        }
        Ok(None)
    }

    /// What the task finds after it waited until `told`, and when it is to look again. `None`
    /// if there is nothing to wait for, and the task ends.
    pub(super) fn drive(
        &mut self,
        told: Duration,
        waker: &Waker,
        after: &mut After,
    ) -> (Due, Option<Wake>) {
        let now = self.now(told);
        let due = self.pace.due(now);
        let wake = due.next.map(|at| Wake { now, at });
        after.drive_waker = self.waker.take();
        self.has_task = wake.is_some();
        self.waker = wake.is_some().then(|| waker.clone());
        (due, wake)
    }

    /// The task is gone. This is what was held.
    pub(super) fn ended(&mut self, after: &mut After) -> Due {
        self.has_task = false;
        after.drive_waker = self.waker.take();
        self.pace.flush()
    }

    /// Nothing is held any more, so a task that waits ends. This is what was held.
    pub(super) fn flush(&mut self, after: &mut After) -> Due {
        after.drive = self.waker.take();
        self.pace.flush()
    }
}

impl Drop for Pacing {
    /// Ends the task with the topic.
    fn drop(&mut self) {
        if let Some(waker) = self.waker.take() {
            waker.wake();
        }
    }
}

/// The task.
pub(super) struct Drive {
    topic: Weak<Topic>,
    timer: Arc<dyn Timer>,
    delay: Option<Delay>,
    has_ended: bool,
}

struct Delay {
    until: Duration,
    waits: BoxFuture<'static, ()>,
}

impl Drive {
    /// Nothing may be locked: the spawner, and the topic if the task is refused, are used here.
    pub(super) fn spawn(topic: &Arc<Topic>, spawner: &Spawner, timer: &Arc<dyn Timer>) {
        let drive = Self {
            topic: Arc::downgrade(topic),
            timer: timer.clone(),
            delay: None,
            has_ended: false,
        };
        // One that is refused is dropped, which says so.
        let _ = spawner.spawn_obj(FutureObj::new(Box::pin(drive)));
    }
}

impl Future for Drive {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let this = &mut *self;
        loop {
            let mut told = Duration::ZERO;
            if let Some(delay) = &mut this.delay
                && delay.waits.as_mut().poll(cx).is_ready()
            {
                told = delay.until;
                this.delay = None;
            }
            // All of it is in one step, without waiting for anything while an event is neither
            // held nor sent.
            let topic = this.topic.upgrade();
            let Some(wake) = topic.and_then(|topic| topic.drive(told, cx.waker())) else {
                this.has_ended = true;
                this.delay = None;
                return Poll::Ready(());
            };
            if this.delay.as_ref().is_some_and(|it| it.until == wake.at) {
                return Poll::Pending;
            }
            this.delay = Some(Delay {
                until: wake.at,
                waits: this.timer.delay(wake.at.saturating_sub(wake.now)),
            });
        }
    }
}

impl Drop for Drive {
    fn drop(&mut self) {
        if self.has_ended {
            return;
        }
        if let Some(topic) = self.topic.upgrade() {
            // It may be dropped because of a panic, and code of the application runs in this.
            let _ = catch_unwind(AssertUnwindSafe(|| topic.drive_ended()));
        }
    }
}
