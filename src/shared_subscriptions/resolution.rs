// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What one event comes to for a group, while its members wait for it.
//!
//! The work runs on a task of its own, which the first member that waits spawns. The members
//! never poll it. Each of them is woken once, when it is done.
//!
//! The members own the work: the task has a weak link to where the outcome goes. Once nobody
//! waits for that any more, the task is woken, drops the work and ends. A task that is refused,
//! or dropped before it is done, tells the members so. To drop a member that waits is
//! cancel-safe.

use std::{
    future::Future,
    mem::{replace, take},
    num::NonZeroUsize,
    panic::{AssertUnwindSafe, catch_unwind},
    pin::Pin,
    sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak},
    task::{Context, Poll, Waker},
};

use futures_util::{
    future::BoxFuture,
    task::{AtomicWaker, FutureObj, Spawn},
};

/// `None` if there is no answer.
pub(crate) type Work<T> = BoxFuture<'static, Option<T>>;

/// What the tasks are spawned with.
pub(crate) type Spawner = Arc<dyn Spawn + Send + Sync>;

pub(crate) struct Resolution<T> {
    /// `None` if the work panicked, was dropped or could not be spawned. It is set while the
    /// state is locked, and then nobody waits any more. To read it takes no lock.
    outcome: OnceLock<Option<Arc<T>>>,
    state: Mutex<State<T>>,
    /// Of the task, which has nothing to do once nobody waits.
    task: AtomicWaker,
}

struct State<T> {
    stage: Stage<T>,
    /// Those that wait, each at a place of its own.
    waiting: Vec<Option<Waker>>,
    free: Vec<usize>,
}

enum Stage<T> {
    /// Nobody has waited for it yet.
    New(Work<T>, Spawner),
    /// It was spawned, or needs not be.
    Begun,
}

impl<T: Send + Sync + 'static> Resolution<T> {
    pub(crate) fn new(work: Work<T>, spawner: Spawner) -> Arc<Self> {
        Arc::new(Self {
            outcome: OnceLock::new(),
            state: Mutex::new(State {
                stage: Stage::New(work, spawner),
                waiting: Vec::new(),
                free: Vec::new(),
            }),
            task: AtomicWaker::new(),
        })
    }

    /// One that has no answer.
    pub(crate) fn failed() -> Arc<Self> {
        Arc::new(Self {
            outcome: OnceLock::from(None),
            state: Mutex::new(State {
                stage: Stage::Begun,
                waiting: Vec::new(),
                free: Vec::new(),
            }),
            task: AtomicWaker::new(),
        })
    }

    /// Nothing panics while it is locked but what has no memory left.
    fn state(&self) -> MutexGuard<'_, State<T>> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits for what it comes to.
    pub(crate) fn wait(self: Arc<Self>) -> Wait<T> {
        Wait {
            resolution: self,
            place: None,
        }
    }

    /// Tells all who wait. The first outcome counts.
    fn finish(&self, outcome: Option<T>) {
        let waiting = {
            let mut state = self.state();
            if self.outcome.set(outcome.map(Arc::new)).is_err() {
                return;
            }
            state.free = Vec::new();
            take(&mut state.waiting)
        };
        waiting.into_iter().flatten().for_each(Waker::wake);
    }
}

impl<T> Drop for Resolution<T> {
    fn drop(&mut self) {
        self.task.wake();
    }
}

/// What is spawned.
struct Task<T: Send + Sync + 'static> {
    work: Option<Work<T>>,
    resolution: Weak<Resolution<T>>,
}

impl<T: Send + Sync + 'static> Future for Task<T> {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let Self { work, resolution } = &mut *self;
        let Some(resolution) = resolution.upgrade() else {
            *work = None;
            return Poll::Ready(());
        };
        // Before the work is polled: if the last member leaves meanwhile, the resolution is
        // dropped at the end of this, which wakes the task.
        resolution.task.register(cx.waker());
        // The members are told of a panic. It is not one of whoever runs the task.
        let poll = catch_unwind(AssertUnwindSafe(|| {
            let poll = work.as_mut().map(|work| work.as_mut().poll(cx));
            if !matches!(poll, Some(Poll::Pending)) {
                *work = None;
            }
            poll
        }));
        match poll {
            Ok(Some(Poll::Pending)) => return Poll::Pending,
            Ok(Some(Poll::Ready(outcome))) => resolution.finish(outcome),
            Ok(None) | Err(_) => resolution.finish(None),
        }
        Poll::Ready(())
    }
}

impl<T: Send + Sync + 'static> Drop for Task<T> {
    fn drop(&mut self) {
        // Code of the application may run in this, and must not keep the members waiting.
        let work = self.work.take();
        let _ = catch_unwind(AssertUnwindSafe(|| drop(work)));
        if let Some(resolution) = self.resolution.upgrade() {
            resolution.finish(None);
        }
    }
}

/// A member that waits. Once there is an outcome, it has that whenever it is asked again.
#[must_use]
pub(crate) struct Wait<T: Send + Sync + 'static> {
    resolution: Arc<Resolution<T>>,
    place: Option<Place>,
}

/// Where its waker is, as the number after that, so that one without a place needs no room to
/// say so.
#[derive(Clone, Copy)]
struct Place(NonZeroUsize);

impl Place {
    const fn new(at: usize) -> Self {
        Self(NonZeroUsize::MIN.saturating_add(at))
    }

    const fn at(self) -> usize {
        self.0.get() - 1
    }
}

impl<T: Send + Sync + 'static> Future for Wait<T> {
    type Output = Option<Arc<T>>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let Self { resolution, place } = &mut *self;
        if let Some(outcome) = resolution.outcome.get() {
            // Nobody has a place any more.
            *place = None;
            return Poll::Ready(outcome.clone());
        }
        // A waker may be the last of its task, so it is dropped once nothing is locked.
        let _waited;
        let new = {
            let mut state = resolution.state();
            let state = &mut *state;
            if let Some(outcome) = resolution.outcome.get() {
                return Poll::Ready(outcome.clone());
            }
            _waited = state.wait(place, cx.waker());
            match replace(&mut state.stage, Stage::Begun) {
                Stage::New(work, spawner) => Some((work, spawner)),
                Stage::Begun => None,
            }
        };
        let Some((work, spawner)) = new else {
            return Poll::Pending;
        };
        let task = Task {
            work: Some(work),
            resolution: Arc::downgrade(resolution),
        };
        // A task that is refused is dropped, which says so.
        let _ = spawner.spawn_obj(FutureObj::new(Box::pin(task)));
        match resolution.outcome.get() {
            Some(outcome) => Poll::Ready(outcome.clone()),
            None => Poll::Pending,
        }
    }
}

impl<T> State<T> {
    /// Returns the waker that was there.
    fn wait(&mut self, place: &mut Option<Place>, waker: &Waker) -> Option<Waker> {
        let known = place.and_then(|place| self.waiting.get_mut(place.at()));
        if let Some(known) = known {
            let is_same = known.as_ref().is_some_and(|known| known.will_wake(waker));
            return if is_same {
                None
            } else {
                known.replace(waker.clone())
            };
        }
        let at = self.free.pop().unwrap_or(self.waiting.len());
        *place = Some(Place::new(at));
        match self.waiting.get_mut(at) {
            Some(free) => return free.replace(waker.clone()),
            None => self.waiting.push(Some(waker.clone())),
        }
        None
    }
}

impl<T: Send + Sync + 'static> Drop for Wait<T> {
    fn drop(&mut self) {
        let Some(at) = self.place.take().map(Place::at) else {
            return;
        };
        let left = {
            let mut state = self.resolution.state();
            let left = state.waiting.get_mut(at).and_then(Option::take);
            if left.is_some() {
                state.free.push(at);
            }
            left
        };
        drop(left);
    }
}

#[cfg(test)]
mod tests {
    use std::{
        future::poll_fn,
        sync::atomic::{AtomicUsize, Ordering},
        task::Wake,
    };

    use futures_util::task::SpawnError;

    use super::*;

    /// What brings a work on, one step at a time.
    #[derive(Default)]
    struct Steps(Mutex<(usize, Option<Waker>)>);

    impl Steps {
        fn step(&self) {
            let waker = {
                let mut steps = self.0.lock().unwrap();
                steps.0 += 1;
                steps.1.take()
            };
            waker.expect("the work waits").wake();
        }

        /// A work of so many steps.
        fn work(self: &Arc<Self>, count: usize, tasks: &Tasks) -> Arc<Resolution<usize>> {
            let steps = self.clone();
            let work = poll_fn(move |cx| {
                let mut steps = steps.0.lock().unwrap();
                steps.1 = Some(cx.waker().clone());
                match steps.0 == count {
                    true => Poll::Ready(Some(count)),
                    false => Poll::Pending,
                }
            });
            Resolution::new(Box::pin(work), Arc::new(tasks.clone()))
        }
    }

    /// Counts how often it was woken.
    #[derive(Default)]
    struct Wakes(AtomicUsize);

    impl Wakes {
        fn count(&self) -> usize {
            self.0.load(Ordering::Relaxed)
        }
    }

    impl Wake for Wakes {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    type Spawned = (FutureObj<'static, ()>, Arc<Wakes>);

    /// Keeps the tasks, which the test runs.
    #[derive(Clone, Default)]
    struct Tasks(Arc<Mutex<Vec<Spawned>>>);

    impl Spawn for Tasks {
        fn spawn_obj(&self, future: FutureObj<'static, ()>) -> Result<(), SpawnError> {
            self.0.lock().unwrap().push((future, Arc::default()));
            Ok(())
        }
    }

    impl Tasks {
        /// Polls all of them.
        fn run(&self) {
            let mut tasks = take(&mut *self.0.lock().unwrap());
            tasks.retain_mut(|(future, wakes)| {
                let waker = Waker::from(wakes.clone());
                Pin::new(future)
                    .poll(&mut Context::from_waker(&waker))
                    .is_pending()
            });
            self.0.lock().unwrap().extend(tasks);
        }

        fn count(&self) -> usize {
            self.0.lock().unwrap().len()
        }
    }

    struct Member {
        wait: Wait<usize>,
        wakes: Arc<Wakes>,
        outcome: Option<Option<usize>>,
    }

    impl Member {
        fn new(resolution: &Arc<Resolution<usize>>) -> Self {
            let mut member = Self {
                wait: resolution.clone().wait(),
                wakes: Arc::default(),
                outcome: None,
            };
            member.poll();
            member
        }

        fn poll(&mut self) {
            let waker = Waker::from(self.wakes.clone());
            let wait = Pin::new(&mut self.wait);
            if let Poll::Ready(outcome) = wait.poll(&mut Context::from_waker(&waker)) {
                self.outcome = Some(outcome.map(|it| *it));
            }
        }
    }

    #[test]
    fn each_is_woken_once() {
        let (steps, tasks) = (Arc::<Steps>::default(), Tasks::default());
        let resolution = steps.work(10, &tasks);
        let mut all: Vec<_> = (0..100).map(|_| Member::new(&resolution)).collect();
        assert_eq!(tasks.count(), 1);
        tasks.run();
        for _ in 0..10 {
            // One that asks for no reason, and one that leaves and gives its place to another.
            all[0].poll();
            all.pop();
            all.push(Member::new(&resolution));
            assert!(all.iter().all(|it| it.wakes.count() == 0));
            steps.step();
            tasks.run();
        }
        assert_eq!(tasks.count(), 0);
        for member in &mut all {
            assert_eq!(member.wakes.count(), 1);
            member.poll();
            assert_eq!(member.outcome, Some(Some(10)));
        }
        // One that comes later need not wait.
        assert_eq!(Member::new(&resolution).outcome, Some(Some(10)));
    }

    #[test]
    fn a_task_that_is_gone_is_told_to_all() {
        let (steps, tasks) = (Arc::<Steps>::default(), Tasks::default());
        let resolution = steps.work(1, &tasks);
        let mut all: Vec<_> = (0..3).map(|_| Member::new(&resolution)).collect();
        tasks.run();
        let dropped = take(&mut *tasks.0.lock().unwrap());
        drop(dropped);
        for member in &mut all {
            assert_eq!(member.wakes.count(), 1);
            // It is the same when it is asked again.
            for _ in 0..2 {
                member.outcome = None;
                member.poll();
                assert_eq!(member.outcome, Some(None));
            }
        }
    }

    struct Refuses;

    impl Spawn for Refuses {
        fn spawn_obj(&self, _: FutureObj<'static, ()>) -> Result<(), SpawnError> {
            Err(SpawnError::shutdown())
        }
    }

    #[test]
    fn a_task_that_is_refused_is_told_to_all() {
        let work = poll_fn(|_| Poll::Ready(Some(1)));
        let resolution = Resolution::new(Box::pin(work), Arc::new(Refuses));
        let all: Vec<_> = (0..3).map(|_| Member::new(&resolution)).collect();
        assert!(all.iter().all(|it| it.outcome == Some(None)));
    }

    /// Whoever runs the tasks does not see it.
    #[test]
    fn a_panic_is_told_to_all() {
        let tasks = Tasks::default();
        let work = poll_fn(|_| panic!("this is what the test is about"));
        let resolution = Resolution::<usize>::new(Box::pin(work), Arc::new(tasks.clone()));
        let mut all: Vec<_> = (0..3).map(|_| Member::new(&resolution)).collect();
        tasks.run();
        assert_eq!(tasks.count(), 0);
        all.iter_mut().for_each(Member::poll);
        assert!(all.iter().all(|it| it.outcome == Some(None)));
    }

    /// The last one that leaves wakes the task, which drops the work and ends.
    #[test]
    fn the_work_goes_with_the_last_who_waits() {
        let (steps, tasks) = (Arc::<Steps>::default(), Tasks::default());
        let resolution = steps.work(1, &tasks);
        let mut all: Vec<_> = (0..3).map(|_| Member::new(&resolution)).collect();
        drop(resolution);
        tasks.run();
        let wakes = tasks.0.lock().unwrap()[0].1.clone();
        drop(all.split_off(1));
        assert_eq!(wakes.count(), 0);
        // The steps are there twice: here, and in the work.
        assert_eq!(Arc::strong_count(&steps), 2);
        drop(all);
        assert_eq!(wakes.count(), 1);
        tasks.run();
        assert_eq!((tasks.count(), Arc::strong_count(&steps)), (0, 1));
    }

    /// The same if the last one leaves while the work is polled.
    #[test]
    fn the_last_can_leave_while_the_work_runs() {
        let tasks = Tasks::default();
        let last = Arc::<Mutex<Option<Member>>>::default();
        let leaves = last.clone();
        let work = poll_fn(move |_| {
            drop(leaves.lock().unwrap().take());
            Poll::Pending
        });
        let resolution = Resolution::<usize>::new(Box::pin(work), Arc::new(tasks.clone()));
        *last.lock().unwrap() = Some(Member::new(&resolution));
        drop(resolution);
        tasks.run();
        assert_eq!(tasks.0.lock().unwrap()[0].1.count(), 1);
        tasks.run();
        assert_eq!((tasks.count(), Arc::strong_count(&last)), (0, 1));
    }
}
