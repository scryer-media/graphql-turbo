// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Wake, Waker},
};

/// How many futures share one waker, to begin with.
pub(crate) const BLOCK: usize = 64;

/// How many share one after most of a block were polled for nothing.
const PART: usize = 8;

/// How many of a block have to be polled for nothing for that, which is more than are in
/// a part.
const MANY: usize = BLOCK / 2;

/// Which of many futures have to be polled again.
///
/// Futures that run side by side in one task are polled in blocks: those of a
/// block share a waker, so only the blocks in which something happened get
/// another turn. The first block uses the waker of the task itself, so a few
/// futures need nothing at all.
///
/// Most often all of a block go on together, as when they wait for one load, or for a
/// second one after that. When they turn out to do so one by one, a block gets a waker
/// for every [`PART`].
#[derive(Default)]
pub(crate) struct Turns(Option<Box<Blocks>>);

struct Blocks {
    task: Arc<Mutex<Waker>>,
    /// `None` for the first one, and for others that nobody asked for yet.
    blocks: Vec<Option<Waking>>,
    /// Whether most of a block were polled for nothing before.
    again: bool,
}

enum Waking {
    Whole(Shared),
    Parts(Vec<Shared>),
}

/// The waker of some futures.
struct Shared {
    woken: Arc<Woken>,
    waker: Waker,
}

struct Woken {
    woken: AtomicBool,
    task: Arc<Mutex<Waker>>,
}

impl Wake for Woken {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        // Once is enough until they have had their turn.
        if !self.woken.swap(true, Ordering::AcqRel) {
            let task = lock(&self.task).clone();
            #[cfg(feature = "dataloader")]
            crate::after_poll::wake(task);
            #[cfg(not(feature = "dataloader"))]
            task.wake();
        }
    }
}

impl Shared {
    fn new(task: &Arc<Mutex<Waker>>, woken: bool) -> Self {
        let woken = Arc::new(Woken {
            woken: AtomicBool::new(woken),
            task: task.clone(),
        });
        Self {
            waker: woken.clone().into(),
            woken,
        }
    }

    /// Whether it is their turn.
    fn take(&self) -> bool {
        self.woken.woken.swap(false, Ordering::AcqRel)
    }
}

fn lock(task: &Mutex<Waker>) -> std::sync::MutexGuard<'_, Waker> {
    task.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Turns {
    pub(crate) const fn new() -> Self {
        Self(None)
    }

    /// Call at the start of every poll of the task, before any `take`: from
    /// then on this is the waker that brings the task back.
    pub(crate) fn begin(&self, task: &Waker) {
        if let Some(blocks) = &self.0 {
            lock(&blocks.task).clone_from(task);
        }
    }

    /// Whether the waker of the task is that of the first futures, so that they may be
    /// polled at any time.
    pub(crate) fn is_task(&self) -> bool {
        self.0
            .as_ref()
            .is_none_or(|blocks| matches!(blocks.blocks.first(), None | Some(None)))
    }

    /// The waker for the future at `at`. Futures are asked for in order.
    #[inline]
    pub(crate) fn waker<'w>(&'w mut self, at: usize, task: &'w Waker) -> &'w Waker {
        if self.0.is_none() && at < BLOCK {
            task
        } else {
            self.waker_of(at, task)
        }
    }

    #[inline(never)]
    fn waker_of<'w>(&'w mut self, at: usize, task: &'w Waker) -> &'w Waker {
        let block = at / BLOCK;
        let blocks = self.blocks(block, task);
        let shared = &blocks.task;
        let waking = match &mut blocks.blocks[block] {
            None if block == 0 => return task,
            waking => waking.get_or_insert_with(|| Waking::Whole(Shared::new(shared, false))),
        };
        match waking {
            Waking::Whole(all) => &all.waker,
            Waking::Parts(parts) => &parts[at % BLOCK / PART].waker,
        }
    }

    /// The blocks, with room for this one.
    fn blocks(&mut self, block: usize, task: &Waker) -> &mut Blocks {
        let blocks = self.0.get_or_insert_with(|| {
            Box::new(Blocks {
                task: Arc::new(Mutex::new(task.clone())),
                blocks: Vec::new(),
                again: false,
            })
        });
        if blocks.blocks.len() <= block {
            blocks.blocks.resize_with(block + 1, || None);
        }
        blocks
    }

    /// Where those end that share the waker of the future at `at`, and whether it is
    /// their turn.
    #[inline]
    fn next(&self, at: usize) -> (usize, bool) {
        if self.0.is_none() {
            ((at / BLOCK + 1) * BLOCK, true)
        } else {
            self.next_of(at)
        }
    }

    #[inline(never)]
    fn next_of(&self, at: usize) -> (usize, bool) {
        let blocks = self.0.as_ref().map_or(&[][..], |blocks| &blocks.blocks);
        let end = (at / BLOCK + 1) * BLOCK;
        match blocks.get(at / BLOCK) {
            Some(Some(Waking::Whole(all))) => (end, all.take()),
            Some(Some(Waking::Parts(parts))) => {
                let end = (at / PART + 1) * PART;
                (end, parts[at % BLOCK / PART].take())
            }
            None | Some(None) => (end, true),
        }
    }

    /// Gives each part of a block its own waker, but not the first time. All of them have
    /// a turn at first, which tells their futures of it. Until then the one they have
    /// brings the task back.
    #[cold]
    #[inline(never)]
    fn split(&mut self, block: usize, task: &Waker) {
        let blocks = self.blocks(block, task);
        if !std::mem::replace(&mut blocks.again, true) {
            return;
        }
        let parts = (0..BLOCK / PART).map(|_| Shared::new(&blocks.task, true));
        blocks.blocks[block] = Some(Waking::Parts(parts.collect()));
    }

    /// Calls `poll` with every future from `from` to `len` whose turn it is,
    /// in order, until it fails. It says whether the future still waits. All of them
    /// must have had their first poll with the waker from [`Turns::waker`].
    pub(crate) fn each<E>(
        &mut self,
        from: usize,
        len: usize,
        task: &Waker,
        mut poll: impl FnMut(usize, &mut Context<'_>) -> Result<bool, E>,
    ) -> Result<(), E> {
        let mut at = from;
        while at < len {
            let (end, is_turn) = self.next(at);
            let end = end.min(len);
            if is_turn {
                let mut cx = Context::from_waker(self.waker(at, task));
                let mut wait = 0;
                for at in at..end {
                    wait += usize::from(poll(at, &mut cx)?);
                }
                if wait > MANY {
                    self.split(at / BLOCK, task);
                }
            }
            at = end;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use super::*;

    #[derive(Default)]
    struct Count(AtomicUsize);

    impl Wake for Count {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// The futures that get a turn, of which those in `waits` still wait after it.
    fn turns_of(
        turns: &mut Turns,
        len: usize,
        waker: &Waker,
        waits: impl Fn(usize) -> bool,
    ) -> Vec<(usize, Waker)> {
        turns.begin(waker);
        let mut polled = Vec::new();
        let all: Result<(), ()> = turns.each(0, len, waker, |at, cx| {
            polled.push((at, cx.waker().clone()));
            Ok(waits(at))
        });
        all.unwrap();
        polled
    }

    /// The futures that get a turn, after which nothing waits.
    fn turns(turns: &mut Turns, len: usize, waker: &Waker) -> Vec<usize> {
        let all = turns_of(turns, len, waker, |_| false);
        all.into_iter().map(|(at, _)| at).collect()
    }

    #[test]
    fn only_woken_blocks_get_a_turn() {
        let (first, second) = (Arc::new(Count::default()), Arc::new(Count::default()));
        let (one, two) = (Waker::from(first.clone()), Waker::from(second.clone()));
        let mut set = Turns::default();
        let len = 3 * BLOCK + 5;
        let wakers: Vec<Waker> = (0..len).map(|at| set.waker(at, &one).clone()).collect();
        let head: Vec<usize> = (0..BLOCK).collect();
        assert_eq!(turns(&mut set, len, &one), head);

        wakers[2 * BLOCK].wake_by_ref();
        wakers[2 * BLOCK + 1].wake_by_ref();
        assert_eq!(first.0.load(Ordering::Relaxed), 1);
        let mut expected = head.clone();
        expected.extend(2 * BLOCK..3 * BLOCK);
        // The task has moved to another waker.
        assert_eq!(turns(&mut set, len, &two), expected);
        assert_eq!(turns(&mut set, len, &two), head);

        wakers[len - 1].wake_by_ref();
        assert_eq!(first.0.load(Ordering::Relaxed), 1);
        assert_eq!(second.0.load(Ordering::Relaxed), 1);
        expected = head;
        expected.extend(3 * BLOCK..len);
        assert_eq!(turns(&mut set, len, &two), expected);
    }

    #[test]
    fn those_that_go_on_one_by_one_get_a_waker_for_a_few() {
        let count = Arc::new(Count::default());
        let task = Waker::from(count.clone());
        let mut set = Turns::default();
        let len = BLOCK + 20;
        for at in 0..len {
            set.waker(at, &task);
        }
        assert!(set.is_task());
        // Nearly all are polled for nothing. That may happen once, so all of them still
        // have the waker of the task.
        let first = turns_of(&mut set, BLOCK, &task, |at| at > 0);
        assert_eq!(first.len(), BLOCK);
        assert!(set.is_task());
        // After the second time each part has a turn, with a waker of its own.
        turns_of(&mut set, BLOCK, &task, |at| at > 1);
        assert!(!set.is_task());
        let all = turns_of(&mut set, BLOCK, &task, |at| at > 1);
        assert_eq!(all.len(), BLOCK);
        assert!(turns(&mut set, BLOCK, &task).is_empty());

        let woken = count.0.load(Ordering::Relaxed);
        all[PART + 1].1.wake_by_ref();
        all[PART].1.wake_by_ref();
        all[BLOCK - 1].1.wake_by_ref();
        assert_eq!(count.0.load(Ordering::Relaxed), woken + 2);
        let expected: Vec<usize> = (PART..2 * PART).chain(BLOCK - PART..BLOCK).collect();
        assert_eq!(turns(&mut set, BLOCK, &task), expected);

        // The next block is told apart from it, and its last part is not a whole one.
        let next = set.waker(BLOCK, &task).clone();
        for _ in 0..2 {
            next.wake_by_ref();
            let polled = turns_of(&mut set, len, &task, |_| true);
            assert_eq!(polled.len(), 20);
        }
    }

    #[test]
    fn a_failure_is_the_end_of_the_turns() {
        let mut set = Turns::default();
        let mut polled = Vec::new();
        let result = set.each(3, 10, Waker::noop(), |at, _| {
            polled.push(at);
            if at == 5 { Err("over") } else { Ok(true) }
        });
        assert_eq!(result, Err("over"));
        assert_eq!(polled, [3, 4, 5]);
    }
}
