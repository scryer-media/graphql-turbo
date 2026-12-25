//! Memory for the futures of a request, and for what resolvers returned.
//!
//! A request makes a future for every resolver that may wait, and most of them
//! are small and gone at once. Asking the allocator for each takes longer than
//! all the rest there is to do for such a field. So a thread keeps the memory
//! of some that are gone, for the next ones of about the same size.
//!
//! Such memory came from the allocator and may go back there on any thread. A
//! future that waits for long, or moves to another thread, holds nothing but
//! itself, or a share in the [`Together`] of its object, which is there until the
//! last of them is gone. A thread keeps [`KEPT`] bytes at most.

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

use super::output::{Call, Output, Returned, Wait};
use crate::{Error, OutputType};

/// The most bytes that a thread keeps for the next futures.
const KEPT: usize = 4 * 1024;

/// Sizes are rounded up to a multiple of this.
const STEP: usize = 32;

/// What every block is aligned to: what allocators do without being asked.
const ALIGN: usize = 16;

/// How many sizes there are of blocks.
const SIZES: usize = 32;

/// Whatever is larger goes to the allocator, and back there.
const LARGEST: usize = SIZES * STEP;

/// What is in a block that is kept.
struct Free {
    /// Another one of the same size.
    next: Option<NonNull<Free>>,
}

const _: () = assert!(size_of::<Free>() <= STEP && align_of::<Free>() <= ALIGN);
const _: () = assert!(STEP.is_multiple_of(ALIGN) && LARGEST <= KEPT);

/// The blocks that a thread keeps.
struct Kept {
    /// One list for each size.
    lists: [Cell<Option<NonNull<Free>>>; SIZES],
    /// How many bytes are in all of them.
    bytes: Cell<usize>,
}

thread_local! {
    static BLOCKS: Kept = const {
        Kept {
            lists: [const { Cell::new(None) }; SIZES],
            bytes: Cell::new(0),
        }
    };
}

impl Kept {
    /// A block of this size, if there is one.
    #[inline]
    fn take(&self, size: Size) -> Option<NonNull<u8>> {
        let list = &self.lists[size.number()];
        let block = list.get()?;
        // SAFETY: a block in a list is in no other hands, and `keep` put a
        // `Free` into it.
        list.set(unsafe { block.as_ref() }.next);
        self.bytes.set(self.bytes.get() - size.bytes());
        Some(block.cast())
    }

    /// Keeps a block for later. If there are too many, the others go back to the
    /// allocator: they may be of sizes that nobody asks for any more.
    ///
    /// # Safety
    ///
    /// The block is from [`Size::allocate`] of the same size, and is not used any
    /// more.
    #[inline]
    unsafe fn keep(&self, block: NonNull<u8>, size: Size) {
        if self.bytes.get() + size.bytes() > KEPT {
            self.empty();
        }
        let list = &self.lists[size.number()];
        let next = list.get();
        let block = block.cast::<Free>();
        // SAFETY: a block has room for it and is aligned, and nobody else has
        // it.
        unsafe { block.write(Free { next }) };
        list.set(Some(block));
        self.bytes.set(self.bytes.get() + size.bytes());
    }

    /// Gives all of them back.
    #[cold]
    #[inline(never)]
    fn empty(&self) {
        for (number, list) in self.lists.iter().enumerate() {
            let mut next = list.take();
            while let Some(block) = next {
                // SAFETY: as in `take`. The list has blocks of this size, and
                // this one is not in it any more.
                unsafe {
                    next = block.as_ref().next;
                    Size(number).free(block.cast());
                }
            }
        }
        self.bytes.set(0);
    }
}

impl Drop for Kept {
    fn drop(&mut self) {
        self.empty();
    }
}

/// How large a block is: the number of its list, which is less than [`SIZES`].
#[derive(Clone, Copy)]
struct Size(usize);

impl Size {
    /// The size for a value. `None` if it is too large, or has to be aligned
    /// more than a block is.
    #[inline]
    const fn of(layout: Layout) -> Option<Self> {
        if layout.size() <= LARGEST && layout.align() <= ALIGN {
            Some(Self(layout.size().saturating_sub(1) / STEP))
        } else {
            None
        }
    }

    #[inline]
    const fn number(self) -> usize {
        // It is less already. This way the compiler knows.
        self.0 % SIZES
    }

    #[inline]
    const fn bytes(self) -> usize {
        (self.number() + 1) * STEP
    }

    const fn layout(self) -> Layout {
        match Layout::from_size_align(self.bytes(), ALIGN) {
            Ok(layout) => layout,
            Err(_) => Layout::new::<[u128; LARGEST / 16]>(),
        }
    }

    #[cold]
    #[inline(never)]
    fn allocate(self) -> NonNull<u8> {
        // SAFETY: no size is zero.
        let memory = unsafe { alloc(self.layout()) };
        NonNull::new(memory).unwrap_or_else(|| handle_alloc_error(self.layout()))
    }

    /// # Safety
    ///
    /// The block is from [`Size::allocate`] of the same size, and is not used any
    /// more.
    #[cold]
    #[inline(never)]
    unsafe fn free(self, block: NonNull<u8>) {
        // SAFETY: it was allocated with this layout.
        unsafe { dealloc(block.as_ptr(), self.layout()) };
    }
}

/// Memory for a value.
fn take(layout: Layout) -> NonNull<u8> {
    let Some(size) = Size::of(layout) else {
        return take_large(layout);
    };
    // A thread that ends has none any more.
    match BLOCKS.try_with(|blocks| blocks.take(size)) {
        Ok(Some(block)) => block,
        _ => size.allocate(),
    }
}

/// Gives the memory of a value back.
///
/// # Safety
///
/// `memory` is from [`take`] for this layout, or from [`Together::place`] for its
/// size, and is not used any more.
unsafe fn give(memory: NonNull<u8>, layout: Layout) {
    if !memory.addr().get().is_multiple_of(ALIGN) {
        // SAFETY: only what is in the memory of a `Together` is at such an address.
        // It has this before it, and was a user.
        unsafe { Shared::leave(memory.cast::<Before>().sub(1).read()) };
        return;
    }
    let Some(size) = Size::of(layout) else {
        // SAFETY: `take_large` allocated it with this layout.
        unsafe { dealloc(memory.as_ptr(), filled(layout)) };
        return;
    };
    // SAFETY: a block is from `allocate` of the size for its value, whether it
    // was in a list since or not, and this one is not used any more.
    let kept = BLOCKS.try_with(|blocks| unsafe { blocks.keep(memory, size) });
    if kept.is_err() {
        // SAFETY: the same, and nothing kept it.
        unsafe { size.free(memory) };
    }
}

#[cold]
#[inline(never)]
fn take_large(layout: Layout) -> NonNull<u8> {
    let layout = filled(layout);
    // SAFETY: the size is not zero.
    let memory = unsafe { alloc(layout) };
    NonNull::new(memory).unwrap_or_else(|| handle_alloc_error(layout))
}

/// The allocator is never asked for nothing, and all that it gives is aligned as
/// a block is.
const fn filled(layout: Layout) -> Layout {
    let align = if layout.align() < ALIGN {
        ALIGN
    } else {
        layout.align()
    };
    let size = if layout.size() == 0 {
        align
    } else {
        layout.size()
    };
    match Layout::from_size_align(size, align) {
        Ok(layout) => layout,
        // Only for a size that no value has.
        Err(_) => layout,
    }
}

/// Memory for the futures of one object, side by side.
///
/// The fields of an object that wait do so together more often than not. This is
/// one piece of memory for all of their futures, as large as what those of the
/// last such object needed. A future that does not fit stays where it was made.
///
/// An address in here is never a multiple of [`ALIGN`], as every other one is.
/// That is how a future that is dropped knows that its memory is not its own. In
/// front of each is a pointer to what counts them, and the last one frees all.
pub(super) struct Together {
    shared: Option<NonNull<Shared>>,
    /// How much there is, or will be.
    room: usize,
    used: usize,
    /// How much the futures need that wait, and how many these are.
    wanted: (usize, usize),
}

/// What comes first in that memory.
#[repr(align(16))]
struct Shared {
    /// How many use it: the futures in it, and the `Together`.
    users: AtomicUsize,
    layout: Layout,
}

/// What is in front of a future.
type Before = NonNull<Shared>;

const _: () = assert!(size_of::<Shared>().is_multiple_of(ALIGN) && align_of::<Shared>() == ALIGN);
const _: () = assert!(!size_of::<Before>().is_multiple_of(ALIGN));

/// The largest future that goes there. Its memory is not free before those of the
/// others are, so it is not to be much more than a field takes anyway.
const TOGETHER_EACH: usize = 256;

/// The most memory for those of one object.
const TOGETHER_ALL: usize = 4 * 1024;

// SAFETY: it has a share in memory that no other has the unused part of, and
// what is in the memory is `Send`.
unsafe impl Send for Together {}
// SAFETY: a shared one gives access to numbers only.
unsafe impl Sync for Together {}

impl Together {
    /// `room` is what [`Together::wanted`] said for another object. It takes no
    /// memory yet.
    pub(super) const fn new(room: usize) -> Self {
        Self {
            shared: None,
            room: if room < TOGETHER_ALL {
                room
            } else {
                TOGETHER_ALL
            },
            used: 0,
            wanted: (0, 0),
        }
    }

    /// How much room the futures need that wait. A single one needs none, as it
    /// has a place already.
    pub(super) const fn wanted(&self) -> usize {
        match self.wanted {
            (_, 0 | 1) => 0,
            (size, _) => size,
        }
    }

    /// Moves a future here, if there is room.
    pub(super) fn adopt<T: ?Sized>(&mut self, future: Fresh<T>) -> Pinned<T> {
        let future = future.stay();
        // SAFETY: the value is there as long as `future` is.
        let layout = Layout::for_value(unsafe { future.at.as_ref() });
        if layout.align() > align_of::<Before>() || layout.size() > TOGETHER_EACH {
            return future;
        }
        let Some(to) = self.place(layout.size()) else {
            return future;
        };
        let future = ManuallyDrop::new(future);
        let from = future.at.cast::<u8>();
        // SAFETY: there is room for the value at `to`, which nobody else has. It
        // may move, as it is a fresh one. After that it is only had through what
        // this returns, and where it was is not used any more.
        unsafe {
            to.copy_from_nonoverlapping(from, layout.size());
            give(from, layout);
        }
        Pinned {
            at: moved_to(future.at, to),
            owns: PhantomData,
        }
    }

    /// Room for a value of this size, with one more user.
    #[inline]
    fn place(&mut self, size: usize) -> Option<NonNull<u8>> {
        let size = (size_of::<Before>() + size).next_multiple_of(ALIGN);
        self.wanted.0 += size;
        self.wanted.1 += 1;
        if self.used + size > self.room {
            return None;
        }
        let shared = match self.shared {
            Some(shared) => shared,
            None => *self.shared.insert(Shared::new(self.room)),
        };
        // SAFETY: the memory is there for as long as this is a user of it. After
        // `Shared` it has as many bytes as there is room, so what is written here
        // is in it, and aligned, as all sizes are multiples of `ALIGN`. And no one
        // else was given this part of it.
        let at = unsafe {
            shared.as_ref().users.fetch_add(1, Ordering::Relaxed);
            let before = shared.add(1).byte_add(self.used).cast::<Before>();
            before.write(shared);
            before.add(1).cast()
        };
        self.used += size;
        Some(at)
    }
}

impl Drop for Together {
    fn drop(&mut self) {
        if let Some(shared) = self.shared {
            // SAFETY: this was a user, and is not any more.
            unsafe { Shared::leave(shared) };
        }
    }
}

impl Shared {
    /// With one user, and `room` after it.
    fn new(room: usize) -> NonNull<Self> {
        let layout = match Layout::from_size_align(size_of::<Self>() + room, ALIGN) {
            Ok(layout) => layout,
            Err(_) => Layout::new::<Self>(),
        };
        let shared = take(layout).cast::<Self>();
        // SAFETY: it is memory for this, and more.
        unsafe {
            shared.write(Self {
                users: AtomicUsize::new(1),
                layout,
            });
        }
        shared
    }

    /// # Safety
    ///
    /// The caller is one of the users, and will not use the memory after this.
    #[inline]
    unsafe fn leave(shared: NonNull<Self>) {
        // SAFETY: it is there as long as there are users.
        let (users, layout) = unsafe { (&shared.as_ref().users, shared.as_ref().layout) };
        if users.fetch_sub(1, Ordering::Release) == 1 {
            // What the others did with the memory comes before it is given away.
            fence(Ordering::Acquire);
            // SAFETY: it is from `take` for this layout, and there was no user but
            // this one.
            unsafe { give(shared.cast(), layout) };
        }
    }
}

/// The pointer to a trait object that is at `to` now.
fn moved_to<T: ?Sized>(from: NonNull<T>, to: NonNull<u8>) -> NonNull<T> {
    const { assert!(size_of::<NonNull<T>>() == 2 * size_of::<NonNull<u8>>()) };
    let mut moved = from;
    let words = (&raw mut moved).cast::<NonNull<u8>>();
    // SAFETY: such a pointer is the address of the value and that of its methods,
    // in an order that the language does not promise. Neither is null, and they are
    // not the same, as nothing else is where the value is.
    unsafe {
        let first = words.read() == from.cast();
        words.add(usize::from(!first)).write(to);
    }
    moved
}

/// A future at a place of its own, as in a `Pin<Box<T>>`.
pub(crate) struct Pinned<T: ?Sized> {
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

    pub(super) fn get(&self) -> &T {
        // SAFETY: the value is there until this is dropped, and nothing changes it
        // while this is borrowed.
        unsafe { self.at.as_ref() }
    }
}

impl<T: ?Sized> Drop for Pinned<T> {
    fn drop(&mut self) {
        /// Gives the memory back, also when dropping the value panics.
        struct Memory(NonNull<u8>, Layout);

        impl Drop for Memory {
            fn drop(&mut self) {
                // SAFETY: it is from `take` for the layout of the value, which
                // is gone, or from `Together::place` for its size.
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

/// A future that was not polled yet, so it may still move.
pub(super) struct Fresh<T: ?Sized>(Pinned<T>);

impl<T: ?Sized> Fresh<T> {
    /// Leaves it where it is.
    pub(super) fn stay(self) -> Pinned<T> {
        self.0
    }
}

/// Puts a future of the library in its place.
pub(crate) fn pin<'a, T, F>(future: F) -> Pinned<dyn Future<Output = T> + Send + 'a>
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

// These are there once per resolver, or once per type, and so is every generic
// function they call. A value that is not dropped in here needs no code for when
// something panics.

/// The resolver returned a future.
#[doc(hidden)]
pub fn later<'a, T, F>(future: F) -> Call<'a>
where
    T: OutputType + 'a,
    F: Future<Output = T> + Send + 'a,
{
    let future = ManuallyDrop::new(future);
    let from = &raw const future;
    // SAFETY: `future` is not used after this, and there is a value of its type
    // where it was moved to.
    Call::waits_sure(unsafe {
        own(moved(from as *const u8, const { Layout::new::<F>() }) as *mut F)
    })
}

/// The resolver returned a future that may fail.
#[doc(hidden)]
pub fn try_later<'a, T, E, F>(future: F) -> Call<'a>
where
    T: OutputType + 'a,
    E: Into<Error>,
    F: Future<Output = Result<T, E>> + Send + 'a,
{
    let future = ManuallyDrop::new(future);
    let from = &raw const future;
    // SAFETY: as in `later`.
    Call::waits_fallible(unsafe {
        own(moved(from as *const u8, const { Layout::new::<F>() }) as *mut F)
    })
}

/// Keeps what a resolver returned until it is in the response.
pub(super) fn keep<'a, T: Output + 'a>(value: T) -> Returned<'a> {
    let value = ManuallyDrop::new(value);
    let from = &raw const value;
    // SAFETY: as in `later`, for `value`.
    unsafe { kept(moved(from as *const u8, const { Layout::new::<T>() }) as *mut T) }
}

/// # Safety
///
/// As for [`own`].
#[inline]
unsafe fn kept<'a>(at: *mut (dyn Output + 'a)) -> Returned<'a> {
    Returned::owned(Pinned {
        // SAFETY: memory that was given is not at null.
        at: unsafe { NonNull::new_unchecked(at) },
        owns: PhantomData,
    })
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
unsafe fn own<'a, Kind>(at: *mut (dyn Wait<'a, Kind> + 'a)) -> Fresh<dyn Wait<'a, Kind> + 'a> {
    Fresh(Pinned {
        // SAFETY: memory that was given is not at null.
        at: unsafe { NonNull::new_unchecked(at) },
        owns: PhantomData,
    })
}

#[cfg(test)]
mod tests {
    use std::{
        future::{pending, ready},
        sync::{Arc, mpsc},
        task::Waker,
        thread,
    };

    use super::{
        super::output::{Kind, View},
        *,
    };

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

    /// How many bytes this thread keeps, which are as many as there are in its
    /// lists.
    fn kept() -> usize {
        BLOCKS.with(|blocks| {
            let mut bytes = 0;
            for (number, list) in blocks.lists.iter().enumerate() {
                let mut next = list.get();
                while let Some(block) = next {
                    bytes += Size(number).bytes();
                    // SAFETY: as in `Kept::take`.
                    next = unsafe { block.as_ref() }.next;
                }
            }
            assert_eq!(bytes, blocks.bytes.get());
            bytes
        })
    }

    #[test]
    fn what_is_kept_is_there_until_it_is_dropped() {
        struct Text<const SIZE: usize>(Arc<str>, [u8; SIZE]);

        impl<const SIZE: usize> Output for Text<SIZE> {
            fn view(&self) -> View<'_> {
                View::string(&self.0)
            }
        }

        /// Of no size.
        struct Nothing;

        impl Output for Nothing {
            fn view(&self) -> View<'_> {
                View::null()
            }
        }

        fn check<const SIZE: usize>() {
            let text: Arc<str> = Arc::from("kept");
            let kept = keep(Text(text.clone(), [7; SIZE]));
            let other = keep(Text(Arc::from("other"), [8; SIZE]));
            assert_eq!(Arc::strong_count(&text), 2);
            // It goes to another thread, and its memory with it.
            thread::spawn(move || {
                let view = kept.as_view();
                assert!(matches!(view.kind, Kind::Str("kept")));
            })
            .join()
            .unwrap();
            assert_eq!(Arc::strong_count(&text), 1);
            assert!(matches!(other.as_view().kind, Kind::Str("other")));
        }

        check::<0>();
        check::<100>();
        check::<5000>();
        assert!(matches!(keep(Nothing).as_view().kind, Kind::Null));
    }

    #[test]
    fn sizes_are_rounded_up() {
        let of = |size, align| {
            let layout = Layout::from_size_align(size, align).unwrap();
            Size::of(layout).map(Size::bytes)
        };
        assert_eq!(of(0, 1), Some(STEP));
        assert_eq!(of(1, 8), Some(STEP));
        assert_eq!(of(STEP, 16), Some(STEP));
        assert_eq!(of(STEP + 1, 16), Some(2 * STEP));
        assert_eq!(of(LARGEST, 8), Some(LARGEST));
        assert_eq!(of(LARGEST + 1, 8), None);
        assert_eq!(of(0, 32), None);
        for number in 0..SIZES {
            let size = Size(number);
            assert_eq!(size.bytes(), (number + 1) * STEP);
            assert_eq!(Size::of(size.layout()).unwrap().number(), number);
        }
    }

    #[test]
    fn the_memory_of_the_last_one_is_used_again() {
        thread::spawn(|| {
            assert_eq!(kept(), 0);
            let first = number::<100>(1);
            let second = number::<100>(2);
            let (one, two) = (address(&first), address(&second));
            assert_ne!(one, two);
            drop(second);
            drop(first);
            let size = kept();
            assert!(size > 200);
            let mut third = number::<100>(3);
            assert_eq!(address(&third), one);
            // It is of another size.
            let mut other = number::<900>(4);
            assert_ne!(address(&other), two);
            let mut fourth = number::<100>(5);
            assert_eq!(address(&fourth), two);
            assert_eq!(kept(), 0);
            assert_eq!(poll(&mut third) + poll(&mut other) + poll(&mut fourth), 12);
            drop((third, fourth));
            assert_eq!(kept(), size);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn a_thread_keeps_no_more_than_its_share() {
        thread::spawn(|| {
            for round in 1..4 {
                let small: Vec<Number> = (0..300).map(number::<20>).collect();
                let large: Vec<Number> = (0..50).map(number::<900>).collect();
                assert_eq!(kept(), 0);
                drop(small);
                assert!(kept() > 0 && kept() <= KEPT, "{round}");
                drop(large);
                assert!(kept() > 0 && kept() <= KEPT, "{round}");
                // Those of the other size went, so that there is room for these.
                let before = kept();
                drop(number::<900>(1));
                assert_eq!(kept(), before);
                BLOCKS.with(Kept::empty);
            }
        })
        .join()
        .unwrap();
    }

    #[test]
    fn many_of_many_sizes() {
        let mut all: Vec<Number> = (0..500)
            .map(|at| match at % 6 {
                0 => number::<0>(at),
                1 => number::<1>(at),
                2 => number::<333>(at),
                3 => number::<LARGEST>(at),
                4 => number::<3000>(at),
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

    /// The address of `value` within a future, as far as it is off, and `add`.
    fn aligned<T: Send + Sync + 'static>(value: T, add: usize) -> Number {
        pin(async move {
            let value = &value;
            ready(()).await;
            std::ptr::from_ref(value).addr() % align_of::<T>() + add
        })
    }

    #[test]
    fn large_ones_and_those_with_another_alignment() {
        #[repr(align(16))]
        struct Sixteen {
            _bytes: [u8; 40],
        }

        #[repr(align(64))]
        struct Aligned {
            _byte: u8,
        }

        #[repr(align(64))]
        struct Nothing;

        for _ in 0..2 {
            let mut all = [
                aligned(Sixteen { _bytes: [1; 40] }, 1),
                aligned(1_u128, 2),
                aligned(Aligned { _byte: 1 }, 3),
                aligned([Aligned { _byte: 1 }, Aligned { _byte: 2 }], 4),
                aligned([1_u128; 200], 5),
                aligned([1_u8; 100_000], 6),
            ];
            for (at, future) in all.iter_mut().enumerate() {
                assert_eq!(poll(future), at + 1);
            }
            assert_eq!(poll(&mut pin(poll_once(Nothing))), 0);
        }
    }

    #[test]
    fn one_without_a_size() {
        let empty = std::future::poll_fn(|_| Poll::Ready(3));
        assert_eq!(size_of_val(&empty), 0);
        let mut empty: Number = pin(empty);
        assert_eq!(poll(&mut empty), 3);
    }

    fn poll_once<T: Send>(value: T) -> impl Future<Output = usize> + Send {
        std::future::poll_fn(move |_| {
            let _ = &value;
            Poll::Ready(0)
        })
    }

    /// Futures go round in a circle of threads. Each of these makes some, polls
    /// what the one before it gave, passes on half and drops the rest.
    fn circle(threads: usize, rounds: usize, each: usize) {
        let (senders, receivers): (Vec<_>, Vec<_>) =
            (0..threads).map(|_| mpsc::channel::<Vec<Number>>()).unzip();
        thread::scope(|scope| {
            for (at, receiver) in receivers.into_iter().enumerate() {
                let next = senders[(at + 1) % threads].clone();
                scope.spawn(move || {
                    for round in 0..rounds {
                        let made = (0..each).map(|at| match at % 4 {
                            0 => number::<10>(at),
                            1 => number::<100>(at),
                            2 => number::<700>(at),
                            _ => number::<2000>(at),
                        });
                        next.send(made.collect()).unwrap();
                        let mut given = receiver.recv().unwrap();
                        // Its own are among these: some are dropped, and their
                        // memory is used again, while others are read.
                        let own: Vec<Number> = (0..each).map(number::<100>).collect();
                        for (at, future) in given.iter_mut().enumerate() {
                            assert_eq!(poll(future), at);
                        }
                        if round % 2 == 0 {
                            drop(own);
                            drop(given);
                        } else {
                            drop(given);
                            drop(own);
                        }
                        assert!(kept() <= KEPT);
                    }
                });
            }
        });
    }

    #[test]
    fn threads_drop_what_others_made() {
        circle(3, 2, 8);
    }

    #[test]
    #[cfg_attr(miri, ignore = "the same as the one before, but takes long")]
    fn many_threads_drop_what_others_made() {
        circle(8, 500, 100);
    }

    #[test]
    fn the_thread_that_made_them_may_be_gone() {
        let made = thread::spawn(|| {
            drop(number::<100>(0));
            (0..20).map(number::<100>).collect::<Vec<_>>()
        });
        let mut all = made.join().unwrap();
        let rest = all.split_off(10);
        let other = thread::spawn(move || {
            for (at, mut future) in rest.into_iter().enumerate() {
                assert_eq!(poll(&mut future), at + 10);
            }
            number::<100>(1)
        });
        for (at, mut future) in all.into_iter().enumerate() {
            assert_eq!(poll(&mut future), at);
        }
        assert_eq!(poll(&mut other.join().unwrap()), 1);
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

        // The memory of one that panics is kept as well.
        BLOCKS.with(Kept::empty);
        let panics = Panics(shared.clone());
        let future = pin(async move {
            pending::<()>().await;
            drop(panics.0.clone());
        });
        let dropped = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(future)));
        assert!(dropped.is_err());
        assert_eq!(Arc::strong_count(&shared), 1);
        assert!(kept() > 0);
    }

    /// A few futures of different sizes, moved to one place if there is room.
    fn adopted(together: &mut Together) -> Vec<Number> {
        (0..12)
            .map(|at| {
                together.adopt(Fresh(match at % 4 {
                    0 => number::<0>(at),
                    1 => number::<20>(at),
                    2 => number::<100>(at),
                    _ => number::<{ 2 * TOGETHER_EACH }>(at),
                }))
            })
            .collect()
    }

    fn is_adopted(future: &Number) -> bool {
        !address(future).is_multiple_of(ALIGN)
    }

    #[test]
    fn futures_side_by_side() {
        // The first object tells how much the next one needs.
        let mut first = Together::new(0);
        let futures = adopted(&mut first);
        assert!(!futures.iter().any(is_adopted));
        assert!(first.shared.is_none());

        let mut together = Together::new(first.wanted());
        let mut futures = adopted(&mut together);
        assert_eq!(together.used, first.wanted());
        for (at, future) in futures.iter_mut().enumerate() {
            // All but the large ones.
            assert_eq!(is_adopted(future), at % 4 != 3, "{at}");
            assert_eq!(poll(future), at);
        }
        // There is no more room, and what was made stays where it is.
        let mut late = together.adopt(Fresh(number::<0>(5)));
        assert!(!is_adopted(&late));
        assert_eq!(poll(&mut late), 5);
    }

    #[test]
    fn the_memory_is_there_until_the_last_of_them_is_gone() {
        let shared = Arc::new(());
        for first in 0..3 {
            let mut together = Together::new(1024);
            let mut futures: Vec<Number> = (0..6)
                .map(|at| {
                    let shared = shared.clone();
                    together.adopt(Fresh(pin(async move {
                        ready(()).await;
                        drop(shared);
                        at
                    })))
                })
                .collect();
            assert!(futures.iter().all(is_adopted));
            assert_eq!(Arc::strong_count(&shared), 7);
            let mut together = Some(together);
            if first == 0 {
                together = None;
            }
            assert_eq!(poll(&mut futures[4]), 4);
            drop(futures.remove(first));
            if first == 1 {
                together = None;
            }
            // The others may be on another thread by then.
            thread::spawn(move || {
                for future in &mut futures[..3] {
                    poll(future);
                }
            })
            .join()
            .unwrap();
            assert_eq!(Arc::strong_count(&shared), 1);
            drop(together);
        }
    }

    /// Each of them goes to another thread. Some are polled while others are
    /// dropped, one of these panics, and any of them may be the last.
    #[test]
    fn they_are_dropped_on_many_threads_at_once() {
        struct Dropped(Arc<AtomicUsize>, bool);

        impl Drop for Dropped {
            fn drop(&mut self) {
                self.0.fetch_add(1, Ordering::Relaxed);
                assert!(!self.1, "on purpose");
            }
        }

        let rounds = if cfg!(miri) { 4 } else { 200 };
        let dropped = Arc::new(AtomicUsize::new(0));
        for round in 0..rounds {
            let mut together = Together::new(1024);
            let futures: Vec<Number> = (0..4)
                .map(|at| {
                    let guard = Dropped(dropped.clone(), at == round % 4);
                    together.adopt(Fresh(pin(async move {
                        ready(()).await;
                        drop(guard);
                        at
                    })))
                })
                .collect();
            assert!(futures.iter().all(is_adopted));
            let start = std::sync::Barrier::new(5);
            thread::scope(|scope| {
                for (at, mut future) in futures.into_iter().enumerate() {
                    let start = &start;
                    scope.spawn(move || {
                        start.wait();
                        if at == (round + 1) % 4 {
                            assert_eq!(poll(&mut future), at);
                        }
                        let panics = at == round % 4;
                        let drop = std::panic::AssertUnwindSafe(|| drop(future));
                        assert_eq!(std::panic::catch_unwind(drop).is_err(), panics);
                    });
                }
                start.wait();
                drop(together);
            });
        }
        assert_eq!(dropped.load(Ordering::Relaxed), 4 * rounds);
    }

    #[test]
    fn futures_side_by_side_on_other_threads() {
        let shared = Arc::new(());
        let make = |together: &mut Together, at: usize| {
            let shared = shared.clone();
            let future = together.adopt(Fresh(pin(async move {
                ready(()).await;
                drop(shared);
                at
            })));
            assert!(is_adopted(&future));
            future
        };
        let mut together = Together::new(1024);
        let (first, second) = (make(&mut together, 0), make(&mut together, 1));
        thread::scope(|scope| {
            // One is dropped where it is, and one is polled first, while more go
            // to the same memory.
            scope.spawn(move || drop(first));
            scope.spawn(move || {
                let mut second = second;
                assert_eq!(poll(&mut second), 1);
            });
            let more: Vec<_> = (2..6).map(|at| make(&mut together, at)).collect();
            // It goes on elsewhere, where it may be the last that uses the memory.
            scope.spawn(move || {
                let mut last = make(&mut together, 6);
                drop(together);
                assert_eq!(poll(&mut last), 6);
            });
            for (at, mut future) in more.into_iter().enumerate() {
                scope.spawn(move || assert_eq!(poll(&mut future), at + 2));
            }
        });
        assert_eq!(Arc::strong_count(&shared), 1);
    }

    #[test]
    fn one_of_them_that_panics_leaves_the_others() {
        struct Panics(Arc<()>);

        impl Drop for Panics {
            fn drop(&mut self) {
                panic!("on purpose");
            }
        }

        let shared = Arc::new(());
        let mut together = Together::new(1024);
        let panics = Panics(shared.clone());
        let panics = together.adopt(Fresh(pin(async move {
            pending::<()>().await;
            drop(panics.0.clone());
            0
        })));
        let mut other = together.adopt(Fresh(number::<20>(1)));
        assert!(is_adopted(&panics) && is_adopted(&other));
        drop(together);
        let dropped = thread::spawn(move || drop(panics)).join();
        assert!(dropped.is_err());
        assert_eq!(Arc::strong_count(&shared), 1);
        assert_eq!(poll(&mut other), 1);
    }

    #[test]
    fn some_do_not_go_side_by_side() {
        #[repr(align(16))]
        struct Sixteen {
            _byte: u8,
        }

        let mut together = Together::new(usize::MAX);
        assert_eq!(together.room, TOGETHER_ALL);
        let mut future = together.adopt(Fresh(aligned(Sixteen { _byte: 1 }, 1)));
        assert!(!is_adopted(&future));
        assert_eq!(poll(&mut future), 1);
        let mut empty: Number = together.adopt(Fresh(pin(poll_once(()))));
        assert_eq!(poll(&mut empty), 0);
        // One alone is no reason to have room for more.
        assert_eq!(together.wanted(), 0);
        let mut all: Vec<Number> = (0..100)
            .map(|at| together.adopt(Fresh(number::<100>(at))))
            .collect();
        assert!(together.used <= TOGETHER_ALL && together.wanted() > TOGETHER_ALL);
        for (at, future) in all.iter_mut().enumerate() {
            assert_eq!(poll(future), at);
        }
    }

    #[test]
    fn a_thread_that_ends_may_still_make_and_drop_them() {
        struct Last(Cell<Option<Number>>);

        impl Drop for Last {
            fn drop(&mut self) {
                assert_eq!(poll(&mut number::<10>(9)), 9);
                assert_eq!(poll(&mut self.0.take().unwrap()), 8);
            }
        }

        thread_local! {
            static LAST: Last = const { Last(Cell::new(None)) };
        }

        // Both orders, as either may be gone first.
        thread::spawn(|| {
            drop(number::<10>(1));
            LAST.with(|last| last.0.set(Some(number::<10>(8))));
        })
        .join()
        .unwrap();
        thread::spawn(|| {
            LAST.with(|last| last.0.set(None));
            let future = number::<10>(8);
            drop(number::<10>(1));
            LAST.with(|last| last.0.set(Some(future)));
        })
        .join()
        .unwrap();
    }
}
