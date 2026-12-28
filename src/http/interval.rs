// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The timer that says whether a client or a server is still there.

use std::{
    sync::Arc,
    task::{Context, Poll},
    time::Duration,
};

use futures_util::{FutureExt, future::BoxFuture};

use crate::runtime::Timer;

/// Is ready each time this much time has passed since it was started.
pub(super) struct Interval {
    timer: Arc<dyn Timer>,
    interval: Duration,
    /// Made when it is first asked, as a timer can need its runtime for that.
    delay: Option<BoxFuture<'static, ()>>,
}

impl Interval {
    pub(super) fn new(timer: Arc<dyn Timer>, interval: Duration) -> Self {
        Self {
            timer,
            interval,
            delay: None,
        }
    }

    /// Starts it, again if it runs already.
    pub(super) fn start(&mut self) {
        self.delay = Some(self.timer.delay(self.interval));
    }

    pub(super) fn stop(&mut self) {
        self.delay = None;
    }

    pub(super) const fn is_running(&self) -> bool {
        self.delay.is_some()
    }

    /// Starts it if it does not run, and again each time it is ready. Nothing is lost if
    /// this is not asked for a while: it is ready then the next time.
    pub(super) fn poll(&mut self, cx: &mut Context<'_>) -> Poll<()> {
        let (timer, interval) = (&self.timer, self.interval);
        let delay = self.delay.get_or_insert_with(|| timer.delay(interval));
        let ready = delay.poll_unpin(cx);
        if ready.is_ready() {
            self.start();
        }
        ready
    }
}
