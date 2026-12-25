use std::{
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Wake, Waker},
};

/// How many futures share one waker.
pub(crate) const BLOCK: usize = 64;

/// Which of many futures have to be polled again.
///
/// Futures that run side by side in one task are polled in blocks: those of a
/// block share a waker, so only the blocks in which something happened get
/// another turn. The first block uses the waker of the task itself, so a few
/// futures need nothing at all.
#[derive(Default)]
pub(crate) struct Turns(Option<Box<Blocks>>);

struct Blocks {
    task: Arc<Mutex<Waker>>,
    /// The blocks after the first one.
    blocks: Vec<Waking>,
}

struct Waking {
    block: Arc<Block>,
    waker: Waker,
}

struct Block {
    woken: AtomicBool,
    task: Arc<Mutex<Waker>>,
}

impl Wake for Block {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        // Once is enough until the block has had its turn.
        if !self.woken.swap(true, Ordering::AcqRel) {
            let task = lock(&self.task).clone();
            task.wake();
        }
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

    /// The waker for the future at `at`. Futures are asked for in order.
    #[inline]
    pub(crate) fn waker<'w>(&'w mut self, at: usize, task: &'w Waker) -> &'w Waker {
        match (at / BLOCK).checked_sub(1) {
            None => task,
            Some(block) => self.waker_of(block, task),
        }
    }

    #[inline(never)]
    fn waker_of<'w>(&'w mut self, block: usize, task: &'w Waker) -> &'w Waker {
        let blocks = self.0.get_or_insert_with(|| {
            Box::new(Blocks {
                task: Arc::new(Mutex::new(task.clone())),
                blocks: Vec::new(),
            })
        });
        while blocks.blocks.len() <= block {
            let block = Arc::new(Block {
                woken: AtomicBool::new(false),
                task: blocks.task.clone(),
            });
            blocks.blocks.push(Waking {
                waker: block.clone().into(),
                block,
            });
        }
        &blocks.blocks[block].waker
    }

    /// Whether it is the turn of the block that `at` is in.
    fn take(&self, at: usize) -> bool {
        let (Some(block), Some(blocks)) = ((at / BLOCK).checked_sub(1), &self.0) else {
            return true;
        };
        blocks
            .blocks
            .get(block)
            .is_none_or(|waking| waking.block.woken.swap(false, Ordering::AcqRel))
    }

    /// Calls `poll` with every future from `from` to `len` whose turn it is,
    /// in order, until it fails. All of them must have had their first poll
    /// with the waker from [`Turns::waker`].
    pub(crate) fn each<E>(
        &mut self,
        from: usize,
        len: usize,
        task: &Waker,
        mut poll: impl FnMut(usize, &mut Context<'_>) -> Result<(), E>,
    ) -> Result<(), E> {
        let mut at = from;
        while at < len {
            let end = (at / BLOCK * BLOCK + BLOCK).min(len);
            if self.take(at) {
                let mut cx = Context::from_waker(self.waker(at, task));
                for at in at..end {
                    poll(at, &mut cx)?;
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

    /// The futures that get a turn.
    fn turns(turns: &mut Turns, len: usize, waker: &Waker) -> Vec<usize> {
        turns.begin(waker);
        let mut polled = Vec::new();
        let all: Result<(), ()> = turns.each(0, len, waker, |at, _| {
            polled.push(at);
            Ok(())
        });
        all.unwrap();
        polled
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
}
