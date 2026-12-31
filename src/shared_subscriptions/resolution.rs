// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What one event comes to for a group, while its members wait for it.
//!
//! There is no task for the work. A member polls it when it asks and the work can go on, and
//! nobody polls it twice for nothing. Each time that the work can go on, two members at most
//! are woken: the one that polled it last, and another one, as nobody knows whether the task of
//! a member is polled at all. One whose client takes nothing is not, and would hold up the
//! others. All of them are woken once when the work is done.
//!
//! To drop a member that waits is cancel-safe. The work stays here for the others, and is
//! dropped with the last of them and the topic.

use std::{
    future::Future,
    mem::{replace, take},
    panic::{AssertUnwindSafe, catch_unwind},
    pin::Pin,
    sync::{Arc, Mutex, MutexGuard, PoisonError, Weak},
    task::{Context, Poll, Wake, Waker},
};

use futures_util::future::BoxFuture;

/// `None` if it cannot be resolved for all of them.
pub(crate) type Work<T> = BoxFuture<'static, Option<T>>;

pub(crate) struct Resolution<T> {
    state: Mutex<State<T>>,
    /// What the work is polled with. It does not keep the work, which may keep it.
    waker: Waker,
}

struct State<T> {
    stage: Stage<T>,
    /// Whether the work can go on since it was polled last.
    is_ready: bool,
    /// Who polled it last, if that one still waits.
    driver: Option<usize>,
    waiting: Waiting,
}

enum Stage<T> {
    Work(Work<T>),
    /// Someone polls the work now.
    Polled,
    Done(Option<Arc<T>>),
}

/// The members that wait, each at a place of its own.
#[derive(Default)]
struct Waiting {
    places: Vec<Place>,
    free: Vec<usize>,
    /// Where to look for the next one to wake, so that it is not always the same.
    next: usize,
}

enum Place {
    Free,
    /// It was woken, and has not asked since.
    Woken,
    Waits(Waker),
}

impl Waiting {
    /// Returns what was there, which is dropped once nothing is locked: a waker may be the last
    /// of its task.
    fn wait(&mut self, place: &mut Option<usize>, waker: &Waker) -> Option<Place> {
        let known = place.and_then(|at| self.places.get_mut(at));
        if let Some(known) = known {
            if matches!(known, Place::Waits(known) if known.will_wake(waker)) {
                return None;
            }
            return Some(replace(known, Place::Waits(waker.clone())));
        }
        let at = self.free.pop().unwrap_or(self.places.len());
        *place = Some(at);
        let waits = Place::Waits(waker.clone());
        match self.places.get_mut(at) {
            Some(free) => return Some(replace(free, waits)),
            None => self.places.push(waits),
        }
        None
    }

    fn leave(&mut self, at: usize) -> Option<Place> {
        let left = replace(self.places.get_mut(at)?, Place::Free);
        self.free.push(at);
        Some(left)
    }

    fn wake(&mut self, at: usize) -> Option<Waker> {
        let place = self.places.get_mut(at)?;
        match replace(place, Place::Woken) {
            Place::Waits(waker) => Some(waker),
            other => {
                *place = other;
                None
            }
        }
    }

    /// The next one that waits, if any does.
    fn wake_next(&mut self) -> Option<Waker> {
        let count = self.places.len();
        for _ in 0..count {
            let at = self.next % count;
            self.next = at + 1;
            if let Some(waker) = self.wake(at) {
                return Some(waker);
            }
        }
        None
    }

    fn wake_all(&mut self) -> Vec<Waker> {
        (0..self.places.len())
            .filter_map(|at| self.wake(at))
            .collect()
    }
}

impl<T> State<T> {
    /// Who goes on with the work.
    fn wake_some(&mut self) -> [Option<Waker>; 2] {
        let driver = self.driver.and_then(|at| self.waiting.wake(at));
        [driver, self.waiting.wake_next()]
    }
}

fn wake(wakers: impl IntoIterator<Item = Waker>) {
    wakers.into_iter().for_each(Waker::wake);
}

/// Says that the work can go on.
struct GoesOn<T>(Weak<Resolution<T>>);

impl<T: Send + Sync + 'static> Wake for GoesOn<T> {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        let Some(resolution) = self.0.upgrade() else {
            return;
        };
        let wakers = {
            let mut state = resolution.state();
            let is_known = replace(&mut state.is_ready, true);
            match state.stage {
                // Who polls it now looks at this after that.
                _ if is_known => return,
                Stage::Polled | Stage::Done(_) => return,
                Stage::Work(_) => state.wake_some(),
            }
        };
        wake(wakers.into_iter().flatten());
    }
}

impl<T: Send + Sync + 'static> Resolution<T> {
    pub(crate) fn new(work: Work<T>) -> Arc<Self> {
        Arc::new_cyclic(|this| Self {
            state: Mutex::new(State {
                stage: Stage::Work(work),
                is_ready: true,
                driver: None,
                waiting: Waiting::default(),
            }),
            waker: Arc::new(GoesOn(this.clone())).into(),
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

    /// Everyone who waits, if the work can go on and nobody has done so yet. This is for when
    /// something else has shown that time went by. `None` once it is done.
    pub(super) fn overdue(&self) -> Option<Vec<Waker>> {
        let mut state = self.state();
        match state.stage {
            Stage::Work(_) if state.is_ready => Some(state.waiting.wake_all()),
            Stage::Work(_) | Stage::Polled => Some(Vec::new()),
            Stage::Done(_) => None,
        }
    }

    /// Polls the work once, which the caller took out.
    fn go_on(&self, mut work: Work<T>) {
        let mut polled = Polled {
            resolution: self,
            work: None,
            outcome: None,
        };
        let mut cx = Context::from_waker(&self.waker);
        // Those that wait for a work that panicked would do so for good.
        let poll = catch_unwind(AssertUnwindSafe(|| work.as_mut().poll(&mut cx)));
        polled.outcome = match poll {
            Ok(Poll::Pending) => {
                polled.work = Some(work);
                return;
            }
            Ok(Poll::Ready(outcome)) => outcome.map(Arc::new),
            Err(_) => None,
        };
        // Code of the application may run in this.
        drop(work);
    }
}

/// The work while it is polled. Whatever happens, nobody waits for good after that.
struct Polled<'a, T: Send + Sync + 'static> {
    resolution: &'a Resolution<T>,
    /// If it goes on later. Without it the work is done.
    work: Option<Work<T>>,
    outcome: Option<Arc<T>>,
}

impl<T: Send + Sync + 'static> Drop for Polled<'_, T> {
    fn drop(&mut self) {
        let mut state = self.resolution.state();
        if let Some(work) = self.work.take() {
            state.stage = Stage::Work(work);
            // It could go on again before it was back.
            let wakers = state.is_ready.then(|| state.wake_some());
            drop(state);
            return wake(wakers.into_iter().flatten().flatten());
        }
        state.stage = Stage::Done(self.outcome.take());
        // This is who polled it, and it asks again at once.
        let own = state.driver.take().and_then(|at| state.waiting.wake(at));
        let wakers = state.waiting.wake_all();
        drop(state);
        drop(own);
        wake(wakers);
    }
}

/// A member that waits.
#[must_use]
pub(crate) struct Wait<T: Send + Sync + 'static> {
    resolution: Arc<Resolution<T>>,
    place: Option<usize>,
}

impl<T: Send + Sync + 'static> Future for Wait<T> {
    type Output = Option<Arc<T>>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let Self { resolution, place } = &mut *self;
        // Dropped once nothing is locked.
        let _waited;
        let work = {
            let mut state = resolution.state();
            let state = &mut *state;
            if let Stage::Done(outcome) = &state.stage {
                return Poll::Ready(outcome.clone());
            }
            _waited = state.waiting.wait(place, cx.waker());
            if !state.is_ready {
                return Poll::Pending;
            }
            match replace(&mut state.stage, Stage::Polled) {
                Stage::Work(work) => {
                    state.is_ready = false;
                    state.driver = *place;
                    work
                }
                other => {
                    state.stage = other;
                    return Poll::Pending;
                }
            }
        };
        resolution.go_on(work);
        match &resolution.state().stage {
            Stage::Done(outcome) => Poll::Ready(outcome.clone()),
            Stage::Work(_) | Stage::Polled => Poll::Pending,
        }
    }
}

impl<T: Send + Sync + 'static> Drop for Wait<T> {
    fn drop(&mut self) {
        let Some(at) = take(&mut self.place) else {
            return;
        };
        let (left, next) = {
            let mut state = self.resolution.state();
            if state.driver == Some(at) {
                state.driver = None;
            }
            let left = state.waiting.leave(at);
            // If it was to go on with the work, another one does.
            let is_left = matches!(state.stage, Stage::Work(_)) && state.is_ready;
            let next = is_left.then(|| state.waiting.wake_next()).flatten();
            (left, next)
        };
        drop(left);
        wake(next);
    }
}

#[cfg(test)]
mod tests {
    use std::{
        future::poll_fn,
        sync::atomic::{AtomicUsize, Ordering},
    };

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

        /// A work of so many steps, and how often it was polled.
        fn work(self: &Arc<Self>, count: usize) -> (Arc<Resolution<usize>>, Arc<AtomicUsize>) {
            let (steps, polls) = (self.clone(), Arc::<AtomicUsize>::default());
            let polled = polls.clone();
            let work = poll_fn(move |cx| {
                polled.fetch_add(1, Ordering::Relaxed);
                let mut steps = steps.0.lock().unwrap();
                steps.1 = Some(cx.waker().clone());
                match steps.0 == count {
                    true => Poll::Ready(Some(count)),
                    false => Poll::Pending,
                }
            });
            (Resolution::new(Box::pin(work)), polls)
        }
    }

    /// A task of its own for each member. It is asked only when it was woken.
    #[derive(Default)]
    struct Task(AtomicUsize);

    impl Wake for Task {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    struct Member {
        wait: Wait<usize>,
        task: Arc<Task>,
        seen: usize,
        outcome: Option<Option<usize>>,
    }

    impl Member {
        fn new(resolution: &Arc<Resolution<usize>>) -> Self {
            let mut member = Self {
                wait: resolution.clone().wait(),
                task: Arc::default(),
                seen: 0,
                outcome: None,
            };
            member.poll();
            member
        }

        fn wakes(&self) -> usize {
            self.task.0.load(Ordering::Relaxed)
        }

        fn poll(&mut self) {
            self.seen = self.wakes();
            let waker = Waker::from(self.task.clone());
            let wait = Pin::new(&mut self.wait);
            if let Poll::Ready(outcome) = wait.poll(&mut Context::from_waker(&waker)) {
                self.outcome = Some(outcome.map(|it| *it));
            }
        }

        fn run(&mut self) {
            if self.outcome.is_none() && self.wakes() > self.seen {
                self.poll();
            }
        }
    }

    #[test]
    fn a_step_wakes_two_and_the_end_wakes_all() {
        let steps = Arc::<Steps>::default();
        let (resolution, polls) = steps.work(10);
        let mut all: Vec<_> = (0..100).map(|_| Member::new(&resolution)).collect();
        for _ in 0..10 {
            steps.step();
            all.iter_mut().for_each(Member::run);
        }
        // The last one to step did not have to be woken for the end, but two may have been.
        all.iter_mut().for_each(Member::run);
        assert!(all.iter().all(|it| it.outcome == Some(Some(10))));
        // Each step was polled once, and the start.
        assert_eq!(polls.load(Ordering::Relaxed), 11);
        let wakes: usize = all.iter().map(Member::wakes).sum();
        assert!(wakes <= 100 + 2 * 10, "{wakes}");
        // Nobody was woken for each step.
        assert!(all.iter().skip(1).all(|it| it.wakes() <= 2));
    }

    /// Whoever polls the work leaves after each number of steps, woken for the next one or not.
    #[test]
    fn another_one_goes_on_if_one_leaves() {
        for at in 0..=3 {
            for is_woken in [false, true] {
                let steps = Arc::<Steps>::default();
                let (resolution, _) = steps.work(3);
                let mut all: Vec<_> = (0..4).map(|_| Member::new(&resolution)).collect();
                for step in 0..=3 {
                    if step == at {
                        if is_woken && step < 3 {
                            steps.step();
                        }
                        // The first one has polled it so far, as it is asked first.
                        drop(all.remove(0));
                        all.iter_mut().for_each(Member::run);
                        if is_woken {
                            continue;
                        }
                    }
                    if step < 3 {
                        steps.step();
                    }
                    all.iter_mut().for_each(Member::run);
                }
                all.iter_mut().for_each(Member::run);
                assert!(
                    all.iter().all(|it| it.outcome == Some(Some(3))),
                    "{at}, {is_woken}"
                );
            }
        }
    }

    /// The one that polled it last is there, but nothing asks it any more.
    #[test]
    fn one_that_is_not_asked_holds_up_nobody() {
        let steps = Arc::<Steps>::default();
        let (resolution, polls) = steps.work(3);
        let mut all: Vec<_> = (0..5).map(|_| Member::new(&resolution)).collect();
        let mut stuck = Vec::new();
        for step in 1..=3 {
            steps.step();
            let is_woken = |it: &Member| it.wakes() > it.seen;
            assert_eq!(all.iter().filter(|it| is_woken(it)).count(), 2);
            // Each time it is the first of those that were woken.
            let first = all.iter().position(is_woken).unwrap();
            stuck.push(all.remove(first));
            all.iter_mut().for_each(Member::run);
            assert_eq!(polls.load(Ordering::Relaxed), step + 1);
        }
        all.iter_mut().for_each(Member::run);
        assert_eq!(all.len(), 2);
        assert!(all.iter().all(|it| it.outcome == Some(Some(3))));
    }

    #[test]
    fn a_panic_is_told_to_all() {
        let work = poll_fn(|_| panic!("this is what the test is about"));
        let resolution = Resolution::<usize>::new(Box::pin(work));
        let all: Vec<_> = (0..3).map(|_| Member::new(&resolution)).collect();
        assert!(all.iter().all(|it| it.outcome == Some(None)));
    }

    /// Also if what wakes it is a part of the work.
    #[test]
    fn the_work_goes_with_the_last_who_has_it() {
        let steps = Arc::<Steps>::default();
        let (resolution, _) = steps.work(1);
        let all: Vec<_> = (0..3).map(|_| Member::new(&resolution)).collect();
        // The steps are there twice: here, and in the work.
        assert_eq!(Arc::strong_count(&steps), 2);
        drop((resolution, all));
        assert_eq!(Arc::strong_count(&steps), 1);
        steps.step();
    }
}
