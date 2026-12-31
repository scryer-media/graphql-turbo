// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Runtime abstraction traits

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

#[cfg(feature = "tokio")]
mod tokio {
    use std::time::Duration;

    use futures_util::{
        FutureExt,
        future::BoxFuture,
        task::{FutureObj, Spawn, SpawnError},
    };
    use tokio::runtime::Handle;

    use crate::runtime::Timer;

    /// A Tokio-backed implementation of [`Spawn`]
    ///
    /// We use this abstraction across the crate for spawning tasks onto the
    /// runtime
    ///
    /// The default one has no runtime of its own. It takes the one that it is called in.
    #[derive(Default)]
    pub struct TokioSpawner {
        handle: Option<Handle>,
    }

    impl TokioSpawner {
        /// Construct a spawner that obtains a handle of the current runtime
        ///
        /// # Panics
        ///
        /// Panics when used outside of the context of a Tokio runtime
        pub fn current() -> Self {
            Self::with_handle(Handle::current())
        }

        /// Construct a spawner with a handle of a specific runtime
        pub fn with_handle(handle: Handle) -> Self {
            Self {
                handle: Some(handle),
            }
        }
    }

    impl Spawn for TokioSpawner {
        fn spawn_obj(&self, future: FutureObj<'static, ()>) -> Result<(), SpawnError> {
            let handle = match &self.handle {
                Some(handle) => handle,
                None => &Handle::try_current().map_err(|_| SpawnError::shutdown())?,
            };
            handle.spawn(future);
            Ok(())
        }
    }

    /// A Tokio-backed implementation of the [`Timer`] trait
    #[derive(Default)]
    pub struct TokioTimer {
        _priv: (),
    }

    impl Timer for TokioTimer {
        fn delay(&self, duration: Duration) -> BoxFuture<'static, ()> {
            tokio::time::sleep(duration).boxed()
        }

        /// That of Tokio, which a test can pause.
        fn now(&self) -> std::time::Instant {
            tokio::time::Instant::now().into_std()
        }
    }
}
use futures_util::future::BoxFuture;
/// What a `DataLoader` starts its batches with.
#[doc(no_inline)]
pub use futures_util::task::{FutureObj, Spawn, SpawnError};

#[cfg(feature = "tokio")]
pub use self::tokio::{TokioSpawner, TokioTimer};

/// Timing facilities required by parts of the crate
///
/// The purpose is to make graphql-turbo integrate nicely with whatever
/// runtime you use, be it Tokio, smol or another.
pub trait Timer: Send + Sync + 'static {
    /// Returns a future that resolves after the specified duration
    fn delay(&self, duration: Duration) -> BoxFuture<'static, ()>;

    /// The time by the clock that this waits with. By default it is that of the system. If a
    /// test has a clock of its own, this has to be the same one.
    ///
    /// The [interval](crate::SharedOptions::min_interval) of a hub is by this clock, so an event
    /// that is held does not go out because a delay was over too early. **A timer with a clock of
    /// its own that does not have this method** is asked for another delay each time that one is
    /// over, until the interval has passed by the clock of the system. The event goes out only
    /// then, whatever the other clock says.
    fn now(&self) -> Instant {
        Instant::now()
    }
}

/// What the tasks and the times of a web server run on: a [`Spawn`] and a [`Timer`]. An
/// integration has one, and gives it to each request and to each WebSocket.
///
/// A copy shares both.
#[derive(Clone)]
pub struct Runtime {
    pub(crate) spawner: Arc<dyn Spawn + Send + Sync>,
    pub(crate) timer: Arc<dyn Timer>,
}

impl Runtime {
    /// Has this spawner and this timer.
    pub fn new(spawner: impl Spawn + Send + Sync + 'static, timer: impl Timer) -> Self {
        Self {
            spawner: Arc::new(spawner),
            timer: Arc::new(timer),
        }
    }

    /// The one of Tokio. It spawns on the runtime that it is used in.
    #[cfg(feature = "tokio")]
    #[must_use]
    pub fn tokio() -> Self {
        static TOKIO: std::sync::LazyLock<Runtime> = std::sync::LazyLock::new(|| {
            Runtime::new(TokioSpawner::default(), TokioTimer::default())
        });
        TOKIO.clone()
    }

    /// Runs this in a task of its own.
    ///
    /// # Errors
    ///
    /// If the runtime takes no more tasks, or is not there.
    pub fn spawn(&self, task: BoxFuture<'static, ()>) -> Result<(), SpawnError> {
        self.spawner.spawn_obj(task.into())
    }
}
