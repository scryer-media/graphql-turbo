//! Memory for the futures of a request.
//!
//! A request makes a future for every resolver that may wait, and most of them
//! are small and gone at once. Asking the allocator for each takes longer than
//! all the rest there is to do for such a field. So each thread has a chunk of
//! memory that futures are put into one after the other, and asks the allocator
//! only when that is full. A future that is gone gives its place to the next one
//! if it was the last, and the whole chunk is free again when none is left.
//!
//! A future may be dropped by another thread than the one that made it: a chunk
//! counts what it holds, and the last one out frees it.

use std::{
    alloc::{Layout, alloc, dealloc, handle_alloc_error},
    cell::Cell,
    future::Future,
    marker::PhantomData,
    mem::ManuallyDrop,
    pin::Pin,
    ptr::NonNull,
    sync::atomic::{AtomicUsize, Ordering, fence},
    task::{Context, Poll},
};

use super::output::Wait;

/// The bytes of a chunk. A thread that resolves something keeps one of them.
const CHUNK: usize = 16 * 1024;

/// Whatever is larger gets its own memory from the allocator.
const LARGEST: usize = 2 * 1024;

/// What is at the start of a chunk.
struct Chunk {
    /// How many of the blocks are not given back, and [`OWNED`] more as long as
    /// a thread has the chunk. The blocks which that thread took or got back
    /// are not in here until then, but in `live`.
    left: AtomicUsize,
    /// Only for the thread that has the chunk: how many blocks it took, less
    /// those it got back.
    live: Cell<usize>,
    /// Only for that thread: where the next block starts.
    top: Cell<usize>,
}

/// More than there are blocks in a chunk.
const OWNED: usize = 1 << 30;

/// What is before each block: the chunk it is in.
type Owner = NonNull<Chunk>;

const HEAD: usize = size_of::<Owner>();
const ALIGN: usize = align_of::<Owner>();
const START: usize = size_of::<Chunk>();
const LAYOUT: Layout = match Layout::from_size_align(CHUNK, align_of::<Chunk>()) {
    Ok(layout) => layout,
    Err(_) => Layout::new::<Chunk>(),
};
const _: () = assert!(LAYOUT.size() == CHUNK && START.is_multiple_of(ALIGN));
const _: () = assert!(align_of::<Chunk>() == ALIGN && START + HEAD + LARGEST <= CHUNK);

/// The chunk that a thread puts futures into.
struct Current(Cell<Option<NonNull<Chunk>>>);

thread_local! {
    static CURRENT: Current = const { Current(Cell::new(None)) };
}

impl Drop for Current {
    fn drop(&mut self) {
        if let Some(chunk) = self.0.take() {
            leave(chunk);
        }
    }
}

/// Whether something goes into a chunk.
const fn is_small(layout: Layout) -> bool {
    layout.size() <= LARGEST && layout.align() <= ALIGN
}

/// The bytes that something takes in a chunk.
const fn block_of(layout: Layout) -> usize {
    HEAD + layout.size().next_multiple_of(ALIGN)
}

/// Memory for a value.
fn take(layout: Layout) -> NonNull<u8> {
    if !is_small(layout) {
        // SAFETY: something that is not small is not empty, as nothing has a
        // larger alignment than its size but for what is empty, and that is
        // asked for as if it were not.
        let memory = unsafe { alloc(filled(layout)) };
        return NonNull::new(memory).unwrap_or_else(|| handle_alloc_error(layout));
    }
    let size = block_of(layout);
    CURRENT
        .try_with(|current| {
            let chunk = match current.0.get() {
                Some(chunk) if room(chunk, size) => chunk,
                full => {
                    let chunk = full.and_then(emptied).unwrap_or_else(make);
                    current.0.set(Some(chunk));
                    chunk
                }
            };
            block(chunk, size)
        })
        .unwrap_or_else(|_| {
            // The thread ends, and has no chunk any more.
            let chunk = make();
            let block = block(chunk, size);
            leave(chunk);
            block
        })
}

/// The allocator is never asked for nothing.
const fn filled(layout: Layout) -> Layout {
    if layout.size() == 0 {
        match Layout::from_size_align(layout.align(), layout.align()) {
            Ok(layout) => layout,
            Err(_) => layout,
        }
    } else {
        layout
    }
}

/// Whether a block of `size` fits in the chunk, which is one of this thread.
fn room(chunk: NonNull<Chunk>, size: usize) -> bool {
    // SAFETY: a chunk that a thread has is there, and the thread is the only one
    // to use `top`.
    let top = unsafe { chunk.as_ref() }.top.get();
    top + size <= CHUNK
}

/// Takes a block from the chunk of this thread, which has room for it.
fn block(chunk: NonNull<Chunk>, size: usize) -> NonNull<u8> {
    // SAFETY: a chunk that a thread has is there, and the thread is the only one
    // to use `top` and `live`. There is room, so the block is inside of the
    // chunk, behind all others, and aligned, as everything before it takes a
    // multiple of `ALIGN`.
    unsafe {
        let head = chunk.as_ref();
        let top = head.top.get();
        head.top.set(top + size);
        head.live.set(head.live.get() + 1);
        let block = chunk.cast::<u8>().add(top);
        block.cast::<Owner>().write(chunk);
        block.add(HEAD)
    }
}

/// Gives the memory of a value back.
///
/// # Safety
///
/// `memory` is from [`take`] for this layout, and is not used any more.
unsafe fn give(memory: NonNull<u8>, layout: Layout) {
    if !is_small(layout) {
        // SAFETY: it was allocated with this layout.
        unsafe { dealloc(memory.as_ptr(), filled(layout)) };
        return;
    }
    // SAFETY: every block has its chunk before it, which is there as long as a
    // block in it is.
    let (block, chunk) = unsafe {
        let block = memory.sub(HEAD);
        (block, block.cast::<Owner>().read())
    };
    let mine = CURRENT.try_with(|current| current.0.get() == Some(chunk));
    if mine != Ok(true) {
        release(chunk, 1);
        return;
    }
    // SAFETY: as in `block`. The memory is not used any more.
    let head = unsafe { chunk.as_ref() };
    let live = head.live.get() - 1;
    head.live.set(live);
    let start = block.addr().get() - chunk.addr().get();
    if live == 0 {
        head.top.set(START);
    } else if start + block_of(layout) == head.top.get() {
        head.top.set(start);
    }
}

/// A chunk of this thread with nothing in it.
fn make() -> NonNull<Chunk> {
    // SAFETY: the size is not zero.
    let memory = unsafe { alloc(LAYOUT) };
    let Some(chunk) = NonNull::new(memory.cast::<Chunk>()) else {
        handle_alloc_error(LAYOUT)
    };
    // SAFETY: it is large enough and aligned, and nobody else has it.
    unsafe {
        chunk.write(Chunk {
            left: AtomicUsize::new(OWNED),
            live: Cell::new(0),
            top: Cell::new(START),
        });
    }
    chunk
}

/// The full chunk of this thread, if other threads gave everything back that
/// was in it. If not, this thread has it no longer.
fn emptied(chunk: NonNull<Chunk>) -> Option<NonNull<Chunk>> {
    // SAFETY: the thread still has it.
    let head = unsafe { chunk.as_ref() };
    // What others did with the blocks was before they gave them back.
    let given = OWNED - head.left.load(Ordering::Acquire);
    if given != head.live.get() {
        leave(chunk);
        return None;
    }
    head.left.store(OWNED, Ordering::Relaxed);
    head.live.set(0);
    head.top.set(START);
    Some(chunk)
}

/// This thread has the chunk no longer. It is gone with the last block.
fn leave(chunk: NonNull<Chunk>) {
    // SAFETY: the thread still has it.
    let live = unsafe { chunk.as_ref() }.live.get();
    release(chunk, OWNED - live);
}

fn release(chunk: NonNull<Chunk>, count: usize) {
    // SAFETY: the chunk is there, as what is given back here is still counted.
    // Only `left` is used, which is for all threads.
    let left = unsafe { &(*chunk.as_ptr()).left };
    if left.fetch_sub(count, Ordering::Release) == count {
        // What other threads did with it comes before this.
        fence(Ordering::Acquire);
        // SAFETY: it is from `make`, and there is neither a block in it nor a
        // thread that has it.
        unsafe { dealloc(chunk.as_ptr().cast(), LAYOUT) };
    }
}

/// A future at a place of its own, as in a `Pin<Box<T>>`.
pub(super) struct Pinned<T: ?Sized> {
    at: NonNull<T>,
    owns: PhantomData<T>,
}

// SAFETY: it owns the value, and its memory can be given back anywhere.
unsafe impl<T: ?Sized + Send> Send for Pinned<T> {}
// SAFETY: a shared one gives nothing but shared access to the value.
unsafe impl<T: ?Sized + Sync> Sync for Pinned<T> {}

// The value stays where it is when this is moved.
impl<T: ?Sized> Unpin for Pinned<T> {}

impl<T: ?Sized> Pinned<T> {
    pub(super) fn as_mut(&mut self) -> Pin<&mut T> {
        // SAFETY: the value is there until this is dropped, is only had through
        // this, and does not move before it is dropped.
        unsafe { Pin::new_unchecked(self.at.as_mut()) }
    }
}

impl<T: ?Sized> Drop for Pinned<T> {
    fn drop(&mut self) {
        /// Gives the memory back, also when dropping the value panics.
        struct Memory(NonNull<u8>, Layout);

        impl Drop for Memory {
            fn drop(&mut self) {
                // SAFETY: it is from `take` for the layout of the value, which
                // is gone.
                unsafe { give(self.0, self.1) };
            }
        }

        // SAFETY: the value is there, and is not used after this.
        unsafe {
            let _memory = Memory(self.at.cast(), Layout::for_value(self.at.as_ref()));
            self.at.drop_in_place();
        }
    }
}

impl<T: ?Sized + Future> Future for Pinned<T> {
    type Output = T::Output;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<T::Output> {
        Self::as_mut(self.get_mut()).poll(cx)
    }
}

/// Puts a future of the library in its place.
pub(super) fn pin<'a, T, F>(future: F) -> Pinned<dyn Future<Output = T> + Send + 'a>
where
    F: Future<Output = T> + Send + 'a,
{
    let at = take(Layout::new::<F>()).cast::<F>();
    // SAFETY: the memory is for a value of this type.
    unsafe { at.write(future) };
    Pinned {
        at,
        owns: PhantomData,
    }
}

/// Puts the future of a resolver in its place.
// This is there once per resolver, and so is every generic function it calls. A
// future that is not dropped in here needs no code for when something panics.
pub(super) fn pin_wait<'a, Kind, F>(future: F) -> Pinned<dyn Wait<'a, Kind> + 'a>
where
    F: Wait<'a, Kind> + 'a,
{
    let future = ManuallyDrop::new(future);
    let from = &raw const future;
    // SAFETY: `future` is not used after this, and there is a value of its type
    // where it was moved to.
    unsafe { own(moved(from as *const u8, const { Layout::new::<F>() }) as *mut F) }
}

/// Moves a value to memory for it.
///
/// # Safety
///
/// There is a value with this layout at `from`, which is not used there after
/// this.
#[inline]
unsafe fn moved(from: *const u8, layout: Layout) -> *mut u8 {
    let at = take(layout).as_ptr();
    // SAFETY: both are for a value with this layout, and one is new.
    unsafe { at.copy_from_nonoverlapping(from, layout.size()) };
    at
}

/// # Safety
///
/// `at` is from [`take`] for the layout of what is there, and nobody else has it.
#[inline]
unsafe fn own<'a, Kind>(at: *mut (dyn Wait<'a, Kind> + 'a)) -> Pinned<dyn Wait<'a, Kind> + 'a> {
    Pinned {
        // SAFETY: memory that was given is not at null.
        at: unsafe { NonNull::new_unchecked(at) },
        owns: PhantomData,
    }
}

#[cfg(test)]
mod tests {
    use std::{
        future::{pending, ready},
        sync::Arc,
        task::Waker,
        thread,
    };

    use super::*;

    type Number = Pinned<dyn Future<Output = usize> + Send>;

    fn number<const SIZE: usize>(value: usize) -> Number {
        let filler = [u8::try_from(value % 256).unwrap(); SIZE];
        pin(async move {
            ready(()).await;
            value
                + filler
                    .iter()
                    .filter(|it| usize::from(**it) != value % 256)
                    .count()
        })
    }

    fn poll(future: &mut Number) -> usize {
        match future
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
        {
            Poll::Ready(value) => value,
            Poll::Pending => panic!("it does not wait"),
        }
    }

    fn address(future: &Number) -> usize {
        future.at.addr().get()
    }

    #[test]
    fn the_place_of_the_last_one_is_used_again() {
        thread::spawn(|| {
            let first = number::<10>(1);
            let second = number::<10>(2);
            let place = address(&second);
            drop(second);
            let mut third = number::<100>(3);
            assert_eq!(address(&third), place);
            let fourth = number::<10>(4);
            let start = address(&first);
            drop(first);
            assert_eq!(poll(&mut third), 3);
            drop(third);
            drop(fourth);
            assert_eq!(address(&number::<10>(5)), start);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn more_than_fits_in_a_chunk() {
        let mut all: Vec<Number> = (0..500)
            .map(|at| match at % 5 {
                0 => number::<0>(at),
                1 => number::<1>(at),
                2 => number::<333>(at),
                3 => number::<LARGEST>(at),
                _ => number::<20>(at),
            })
            .collect();
        let mut at = 0;
        all.retain_mut(|future| {
            at += 1;
            assert_eq!(poll(future), at - 1);
            at % 3 != 0
        });
        all.extend((0..100).map(number::<50>));
        for (at, future) in all.iter_mut().rev().take(100).enumerate() {
            assert_eq!(poll(future), 99 - at);
        }
    }

    #[test]
    fn large_ones_and_those_with_another_alignment() {
        #[repr(align(64))]
        struct Aligned(usize);

        #[repr(align(64))]
        struct Nothing;

        let value = Aligned(7);
        let mut aligned: Number = pin(async move {
            let value = &value;
            ready(()).await;
            std::ptr::from_ref(value).addr() % 64 + value.0
        });
        assert_eq!(poll(&mut aligned), 7);
        let nothing = Nothing;
        let mut empty: Number = pin(poll_once(nothing));
        assert_eq!(poll(&mut empty), 0);
        assert_eq!(poll(&mut number::<100_000>(8)), 8);
    }

    fn poll_once<T: Send>(value: T) -> impl Future<Output = usize> + Send {
        std::future::poll_fn(move |_| {
            let _ = &value;
            Poll::Ready(0)
        })
    }

    #[test]
    fn other_threads_give_them_back() {
        // Enough to go through several chunks, each way round.
        for _ in 0..3 {
            let all: Vec<Number> = (0..300).map(number::<100>).collect();
            let (first, second): (Vec<_>, Vec<_>) =
                all.into_iter().enumerate().partition(|(at, _)| at % 2 == 0);
            let threads: Vec<_> = [first, second]
                .into_iter()
                .map(|part| {
                    thread::spawn(move || {
                        let own = number::<100>(1);
                        for (at, mut future) in part {
                            assert_eq!(poll(&mut future), at);
                        }
                        own
                    })
                })
                .collect();
            let own: Vec<Number> = (0..300).map(number::<100>).collect();
            // These are from threads that are gone.
            for thread in threads {
                assert_eq!(poll(&mut thread.join().unwrap()), 1);
            }
            drop(own);
        }
    }

    #[test]
    fn what_is_in_them_is_dropped_once() {
        struct Panics(Arc<()>);

        impl Drop for Panics {
            fn drop(&mut self) {
                panic!("on purpose");
            }
        }

        let shared = Arc::new(());
        let waits: Vec<_> = (0..10)
            .map(|_| {
                let shared = shared.clone();
                pin(async move {
                    pending::<()>().await;
                    drop(shared);
                })
            })
            .collect();
        assert_eq!(Arc::strong_count(&shared), 11);
        drop(waits);
        assert_eq!(Arc::strong_count(&shared), 1);

        let before = address(&number::<10>(0));
        let panics = Panics(shared.clone());
        let future = pin(async move {
            pending::<()>().await;
            drop(panics.0.clone());
        });
        let dropped = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(future)));
        assert!(dropped.is_err());
        assert_eq!(Arc::strong_count(&shared), 1);
        assert_eq!(address(&number::<10>(0)), before);
    }

    #[test]
    fn a_thread_that_ends_may_still_make_them() {
        struct Last;

        impl Drop for Last {
            fn drop(&mut self) {
                assert_eq!(poll(&mut number::<10>(9)), 9);
            }
        }

        thread_local! {
            static LAST: Last = const { Last };
        }

        thread::spawn(|| {
            // Both orders, as either may be gone first.
            drop(number::<10>(1));
            LAST.with(|_| {});
        })
        .join()
        .unwrap();
        thread::spawn(|| {
            LAST.with(|_| {});
            drop(number::<10>(1));
        })
        .join()
        .unwrap();
    }
}
