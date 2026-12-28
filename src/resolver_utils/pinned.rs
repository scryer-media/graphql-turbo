// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Memory for the futures of a request, and for what resolvers returned.
//!
//! A request makes a future for every resolver that may wait, and most of them
//! are small and gone at once. Asking the allocator for each takes longer than
//! all the rest there is to do for such a field. So a thread keeps the memory
//! of some that are gone, for the next ones of about the same size.
//!
//! Such memory came from the allocator and may go back there on any thread. A
//! future that waits for long, or moves to another thread, holds nothing but
//! itself, or a share in the [`Together`] of its object or the [`Batch`] of its list,
//! which is there until the last of them is gone. A thread keeps [`KEPT`] bytes at most.

use std::{
    alloc::{Layout, alloc, dealloc, handle_alloc_error},
    cell::Cell,
    future::Future,
    marker::PhantomData,
    mem::ManuallyDrop,
    ops::{Deref, DerefMut},
    pin::Pin,
    ptr::NonNull,
    slice,
    sync::atomic::{AtomicU32, Ordering, fence},
    task::{Context, Poll},
};

#[cfg(feature = "dynamic-schema")]
use super::output::Fallible;
use super::{
    output::{Call, Output, Returned, Viewed, Wait, Waiter},
    sent::Sent,
};
use crate::{OutputType, base::ResolverError, budget::Ahead};

/// The most bytes that a thread keeps for the next futures.
const KEPT: usize = 128 * 1024;

/// Sizes are rounded up to a multiple of this.
const STEP: usize = 32;

/// What every block is aligned to: what allocators do without being asked.
const ALIGN: usize = 16;

/// How many sizes there are of blocks.
const SIZES: usize = 128;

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
    /// Where the next future of a resolver goes. See [`Together::lend`].
    lent: Cell<Option<NonNull<Together>>>,
    /// Where the memory of the next object goes. See [`Batch::poll`].
    batch: Cell<Option<NonNull<Batch>>>,
}

thread_local! {
    static BLOCKS: Kept = const {
        Kept {
            lists: [const { Cell::new(None) }; SIZES],
            bytes: Cell::new(0),
            lent: Cell::new(None),
            batch: Cell::new(None),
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
/// `memory` is from [`take`], [`take_beside`] or [`Batch::place`] for this layout, or
/// from [`Together::place`] for its size, and is not used any more.
unsafe fn give(memory: NonNull<u8>, layout: Layout) {
    if !memory.addr().get().is_multiple_of(ALIGN) {
        // SAFETY: only what is in the memory of a `Shared` is at such an address:
        // `take` aligns all it gives, and `place` never does. It has this before it,
        // written once and never changed, and was a user until here. No reference to
        // the value is left, which would not cover this in any case.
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
    room: u32,
    used: u32,
    /// How much the futures need that wait.
    wanted: u32,
}

/// What comes first in that memory.
#[repr(align(16))]
struct Shared {
    /// How many use it: the futures in it, and the `Together`. Each has some of the memory
    /// or is the one who made it, and there are less than 4 GiB of it.
    users: AtomicU32,
    /// How much memory it is with this. It is from [`take`] if there is no `other`.
    size: u32,
    /// If this is a part of the memory of another one: that one, of which it is a user.
    other: Option<NonNull<Shared>>,
}

// There are up to three for an object that waits.
const _: () = assert!(size_of::<Shared>() == ALIGN);

/// What is in front of a future.
type Before = NonNull<Shared>;

const _: () = assert!(size_of::<Shared>().is_multiple_of(ALIGN) && align_of::<Shared>() == ALIGN);
const _: () = assert!(!size_of::<Before>().is_multiple_of(ALIGN));

/// The largest future that goes there. Its memory is not free before those of the
/// others are, so it is not to be much more than a field takes anyway.
const TOGETHER_EACH: usize = 256;

/// The most memory for those of one object.
pub(super) const TOGETHER_ALL: usize = 4 * 1024;

// SAFETY: it has a share in memory that no other has the unused part of, which came
// from the allocator and may go back there on any thread. It never touches what it
// gave away, each of which is `Send` or not by the `Pinned` that has it. The users
// are counted by an atomic. The thread has a pointer to it only during `lend`, which
// borrows it, so it does not move to another thread meanwhile.
unsafe impl Send for Together {}
// SAFETY: a shared one gives access to its own numbers only, which nothing changes
// without a unique one.
unsafe impl Sync for Together {}

impl Together {
    /// `room` is what [`Together::wanted`] said for another object. It takes no
    /// memory yet.
    #[cfg(test)]
    const fn new(room: usize) -> Self {
        Self::beside(0, Ahead::of(room))
    }

    /// The same with room for `rows` bytes of [`Together::row`] before the futures.
    pub(super) const fn beside(rows: usize, room: Ahead) -> Self {
        let room = room.size();
        let room = if room < TOGETHER_ALL {
            room
        } else {
            TOGETHER_ALL
        };
        Self {
            shared: None,
            // Nobody asks for so much, and then the lists have memory of their own.
            room: if rows < (u32::MAX / 2) as usize {
                (rows + room) as u32
            } else {
                room as u32
            },
            used: 0,
            wanted: 0,
        }
    }

    /// An empty list with room for this many values. It is in the memory of this one
    /// if that was made with the room for it, and has its own if not.
    pub(super) fn row<T>(&mut self, room: usize) -> Row<T> {
        const { assert!(align_of::<T>() <= ALIGN) };
        let size = Row::<T>::bytes(room);
        if room >= Row::<T>::MOST || size > (self.room - self.used) as usize {
            return Row::alone(room);
        }
        let shared = self.shared();
        // SAFETY: the memory is there for as long as this is a user of it. After
        // `Shared` it has `room` bytes, and `used` and `size` are within them. Nobody
        // else was given this part, since `used` only grows and `self` is unique. It is
        // aligned, as the size of `Shared`, `used` and `size` are multiples of `ALIGN`.
        // One more user needs no order, see `place`.
        let at = unsafe {
            shared.as_ref().users.fetch_add(1, Ordering::Relaxed);
            shared.add(1).byte_add(self.used as usize).cast()
        };
        self.used += size as u32;
        Row {
            at,
            len: 0,
            room: room as u32,
            shared: Some(shared),
            owns: PhantomData,
        }
    }

    #[inline]
    fn shared(&mut self) -> NonNull<Shared> {
        match self.shared {
            Some(shared) => shared,
            None => *self.shared.insert(Batch::shared(self.room as usize)),
        }
    }

    /// How much room the futures need that wait.
    pub(super) const fn wanted(&self) -> usize {
        self.wanted as usize
    }

    /// Calls a resolver. The future it returns goes here, if there is room.
    #[inline]
    pub(super) fn lend<T>(&mut self, lender: Lender<'_>, call: impl FnOnce() -> T) -> T {
        /// Puts back what was there before, also when the resolver panics.
        struct Lent<'t>(&'t Kept, Option<NonNull<Together>>);

        impl Drop for Lent<'_> {
            #[inline]
            fn drop(&mut self) {
                self.0.lent.set(self.1);
            }
        }

        // A thread that ends has no memory of its own, and nothing is lent on it.
        let Some(blocks) = lender.0 else {
            return call();
        };
        // `self` is not used from here on but through this, and is borrowed until
        // `_lent` took this back. Whatever the resolver calls does so before it
        // returns, so nested ones put back what they found.
        let before = blocks.lent.replace(Some(NonNull::from(self)));
        let _lent = Lent(blocks, before);
        call()
    }

    /// Room for a value of this size, which is not more than [`TOGETHER_EACH`], with
    /// one more user.
    #[inline]
    fn place(&mut self, size: usize) -> Option<NonNull<u8>> {
        let size = (size_of::<Before>() + size).next_multiple_of(ALIGN) as u32;
        self.wanted = self.wanted.saturating_add(size);
        if size > self.room - self.used {
            return None;
        }
        let shared = self.shared();
        // SAFETY: the memory is there for as long as this is a user of it, which it
        // is until it is dropped. After `Shared` it has `room` bytes, and `used` and
        // `size` are within them, so what is written here is in it. It is aligned, as
        // the size of `Shared`, `used` and `size` are multiples of `ALIGN`. No one
        // else was given this part of it, since `used` only grows and `self` is
        // unique. The pointer is that of the allocation, not of a reference to a part
        // of it, so `give` may go back from it to what is before.
        //
        // One more user needs no order: whoever drops the last one has to have got it
        // from here, by some means that has one.
        let at = unsafe {
            shared.as_ref().users.fetch_add(1, Ordering::Relaxed);
            let before = shared.add(1).byte_add(self.used as usize).cast::<Before>();
            before.write(shared);
            before.add(1).cast()
        };
        self.used += size;
        Some(at)
    }
}

/// The memory of the thread, to lend a [`Together`] with.
#[derive(Clone, Copy)]
pub(super) struct Lender<'t>(Option<&'t Kept>);

impl Lender<'_> {
    /// Asks for it once, for as many resolvers as are called in there.
    #[inline]
    pub(super) fn with<T>(mut call: impl FnMut(Lender<'_>) -> T) -> T {
        match BLOCKS.try_with(|blocks| call(Lender(Some(blocks)))) {
            Ok(value) => value,
            // The thread ends, and nothing was called yet.
            Err(_) => call(Lender(None)),
        }
    }
}

/// A list of an object, in the memory of its futures, or in one of its own.
pub(super) struct Row<T> {
    at: NonNull<T>,
    len: u32,
    room: u32,
    /// `None` if there is no room, and so no memory.
    shared: Option<NonNull<Shared>>,
    owns: PhantomData<T>,
}

// SAFETY: it owns its values, and its memory can be given back anywhere. The users of
// that are counted by an atomic.
unsafe impl<T: Send> Send for Row<T> {}
// SAFETY: a shared one gives nothing but shared access to the values.
unsafe impl<T: Sync> Sync for Row<T> {}

impl<T> Row<T> {
    /// How many values may be asked for. Neither they nor their bytes are more than a
    /// `u32` counts, or a `Layout` has.
    const MOST: usize = match size_of::<T>() {
        0 => u32::MAX as usize,
        size => (u32::MAX / 4) as usize / size,
    };

    /// Without memory.
    pub(super) const fn new() -> Self {
        Self {
            at: NonNull::dangling(),
            len: 0,
            room: 0,
            shared: None,
            owns: PhantomData,
        }
    }

    /// In memory of its own.
    #[cold]
    #[inline(never)]
    fn alone(room: usize) -> Self {
        let shared = Shared::new(Self::bytes(room));
        let room = if room < Self::MOST { room } else { Self::MOST };
        Self {
            // SAFETY: after `Shared` there is room for that many bytes, and it is
            // aligned to `ALIGN`, which `T` is not aligned more than.
            at: unsafe { shared.add(1).cast() },
            len: 0,
            room: room as u32,
            shared: Some(shared),
            owns: PhantomData,
        }
    }

    /// How many bytes it takes: a multiple of [`ALIGN`].
    pub(super) const fn bytes(room: usize) -> usize {
        let room = if room < Self::MOST { room } else { Self::MOST };
        (room * size_of::<T>()).next_multiple_of(ALIGN)
    }

    #[inline]
    pub(super) fn push(&mut self, value: T) {
        if self.len == self.room {
            self.grow();
        }
        // SAFETY: there is room for `room` values, of which `len` are there, and that is
        // less now.
        unsafe { self.at.add(self.len as usize).write(value) };
        self.len += 1;
    }

    /// Goes to memory of its own, with more room.
    #[cold]
    #[inline(never)]
    fn grow(&mut self) {
        const { assert!(align_of::<T>() <= ALIGN) };
        let mut more = Self::alone((self.room as usize).saturating_mul(2).max(4));
        assert!(more.room > self.len, "capacity overflow");
        // SAFETY: `len` values are at `at`, and there is room for more than that in the
        // new memory, which nobody else has. They are those of the new list from here on:
        // the old one has none that it could drop.
        unsafe { more.at.copy_from_nonoverlapping(self.at, self.len as usize) };
        more.len = std::mem::take(&mut self.len);
        *self = more;
    }
}

impl<T> Deref for Row<T> {
    type Target = [T];

    #[inline]
    fn deref(&self) -> &[T] {
        // SAFETY: there are `len` values at `at`, which only change through a unique
        // reference to this.
        unsafe { slice::from_raw_parts(self.at.as_ptr(), self.len as usize) }
    }
}

impl<T> DerefMut for Row<T> {
    #[inline]
    fn deref_mut(&mut self) -> &mut [T] {
        // SAFETY: as in `deref`, and nobody else has a reference to them.
        unsafe { slice::from_raw_parts_mut(self.at.as_ptr(), self.len as usize) }
    }
}

impl<T> Drop for Row<T> {
    #[inline]
    fn drop(&mut self) {
        /// Leaves the memory, also when dropping a value panics.
        struct Memory(Option<NonNull<Shared>>);

        impl Drop for Memory {
            #[inline]
            fn drop(&mut self) {
                if let Some(shared) = self.0 {
                    // SAFETY: the list was a user until now, and its values are gone.
                    unsafe { Shared::leave(shared) };
                }
            }
        }

        let _memory = Memory(self.shared.take());
        // SAFETY: the values are there, and are not used after this.
        unsafe { NonNull::slice_from_raw_parts(self.at, self.len as usize).drop_in_place() };
    }
}

impl Drop for Together {
    fn drop(&mut self) {
        if let Some(shared) = self.shared {
            // SAFETY: `Shared::new` counted this as a user, and this is the only time
            // that it leaves. Those in the memory have a share each.
            unsafe { Shared::leave(shared) };
        }
    }
}

impl Shared {
    /// With one user, and `room` after it.
    fn new(room: usize) -> NonNull<Self> {
        // Nobody asks for so much, and no allocator would give it on every target.
        let size = Self::with(room).unwrap_or_else(|| handle_alloc_error(Layout::new::<Self>()));
        // SAFETY: it is memory for this, and more, which is aligned to `ALIGN` as all
        // that `take` gives. Nobody else has it yet.
        unsafe { Self::begin(take(Self::layout(size)), size, None) }
    }

    /// How much memory this takes with `room` after it, if that is less than 2 GiB.
    const fn with(room: usize) -> Option<u32> {
        const MOST: usize = 1 << 30;
        if room <= MOST {
            Some((size_of::<Self>() + room) as u32)
        } else {
            None
        }
    }

    /// For a size from [`Self::with`], which there is a layout for on every target.
    const fn layout(size: u32) -> Layout {
        match Layout::from_size_align(size as usize, ALIGN) {
            Ok(layout) => layout,
            Err(_) => Layout::new::<Self>(),
        }
    }

    /// # Safety
    ///
    /// There is room for it at `at`, which is aligned to [`ALIGN`], and nobody else has
    /// that. Without an `other`, it is from [`take`] for the [`Self::layout`] of the size.
    #[inline]
    unsafe fn begin(at: NonNull<u8>, size: u32, other: Option<NonNull<Self>>) -> NonNull<Self> {
        let shared = at.cast::<Self>();
        let users = AtomicU32::new(1);
        // SAFETY: as the caller says.
        unsafe { shared.write(Self { users, size, other }) };
        shared
    }

    /// # Safety
    ///
    /// The caller is one of the users, and will not use the memory after this.
    #[inline]
    unsafe fn leave(mut shared: NonNull<Self>) {
        loop {
            // SAFETY: it is there as long as there are users, and this is one until the
            // next line. Where it is from is copied before that, and never changes.
            let Self { users, size, other } = unsafe { shared.as_ref() };
            let (size, other) = (*size, *other);
            if users.fetch_sub(1, Ordering::Release) != 1 {
                return;
            }
            // What the others did with the memory comes before it is given away.
            fence(Ordering::Acquire);
            let Some(other) = other else {
                // SAFETY: it is from `take` for this layout, whose address is a multiple
                // of `ALIGN`. There was no user but this one, so none can come, and the
                // fence has everything they did before.
                return unsafe { give(shared.cast(), Self::layout(size)) };
            };
            // All of its users together were one there, which is now this.
            shared = other;
        }
    }
}

/// Memory for the futures of the items of a list, and of the objects that these are.
///
/// Items that wait mostly do so together, and until the list is there. How much one
/// takes is known from the one before it, so there is memory for some of them at once,
/// for more each time, and for [`BATCH_ALL`] bytes at most. It is free when the last
/// of those in it is gone. Only an item after one that waits goes there, so no more of
/// it is for items that turn out not to wait than for others.
///
/// As to who uses it, and to addresses, it is like a [`Together`].
#[derive(Default)]
pub(super) struct Batch {
    shared: Option<NonNull<Shared>>,
    room: usize,
    used: usize,
    /// How many items it was made for.
    items: usize,
    /// How much the last item needed, with the memory of its object.
    each: usize,
    /// Whether the last item waits.
    waits: bool,
}

/// The most memory for some of the items of a list.
const BATCH_ALL: usize = 32 * 1024;

/// The most for one future, or for one object. Larger ones have memory of their own.
const BATCH_EACH: usize = 8 * 1024;

impl Batch {
    /// Puts the future of an item in its place, like [`pin`]. `left` is how many items
    /// there may be from this one on.
    pub(super) fn pin<'a, T, F>(
        &mut self,
        left: usize,
        future: F,
    ) -> Pinned<dyn Future<Output = T> + Send + 'a>
    where
        F: Future<Output = T> + Send + 'a,
    {
        let layout = Layout::new::<F>();
        let at = if self.waits {
            self.place(layout, left)
        } else {
            take(layout)
        };
        let at = at.cast::<F>();
        // SAFETY: the memory is for a value of this type.
        unsafe { at.write(future) };
        Pinned {
            at,
            owns: PhantomData,
        }
    }

    /// Whether the last item waits, after its first poll.
    #[inline]
    pub(super) const fn waits(&self) -> bool {
        self.waits
    }

    /// Polls what [`Batch::pin`] gave last for the first time. The memory of the first
    /// object that is resolved in it goes here, if there is room.
    pub(super) fn poll<T: ?Sized + Future>(
        &mut self,
        lender: Lender<'_>,
        future: &mut Pinned<T>,
        cx: &mut Context<'_>,
    ) -> Poll<T::Output> {
        /// Puts back what was there before, also when the future panics.
        struct Lent<'t>(&'t Kept, Option<NonNull<Batch>>);

        impl Drop for Lent<'_> {
            #[inline]
            fn drop(&mut self) {
                self.0.batch.set(self.1);
            }
        }

        // Unless the item before it waits, nothing goes here.
        let (Some(blocks), true) = (lender.0, self.waits) else {
            let polled = future.as_mut().poll(cx);
            self.waits = polled.is_pending();
            return polled;
        };
        // As in `Together::lend`: `self` is only used through this until `lent` took it
        // back.
        let before = blocks.batch.replace(Some(NonNull::from(&mut *self)));
        let lent = Lent(blocks, before);
        let polled = future.as_mut().poll(cx);
        drop(lent);
        self.waits = polled.is_pending();
        polled
    }

    /// Memory for the future of an item.
    #[inline(never)]
    fn place(&mut self, layout: Layout, left: usize) -> NonNull<u8> {
        let size = (size_of::<Before>() + layout.size()).next_multiple_of(ALIGN);
        let each = std::mem::replace(&mut self.each, size);
        if size > BATCH_EACH || layout.align() > align_of::<Before>() {
            return take(layout);
        }
        let each = each.max(size);
        if each > self.room - self.used {
            self.next(each, left);
        }
        let used = self.used;
        let Some(shared) = self.part(size) else {
            return take(layout);
        };
        // SAFETY: as in `Together::place`: this part of the memory is nobody else's, is
        // large enough for both, and aligned to `ALIGN`. There is one more user for it.
        unsafe {
            let before = shared.add(1).byte_add(used).cast::<Before>();
            before.write(shared);
            before.add(1).cast()
        }
    }

    /// Takes memory for the next items, and leaves what there was to those in it.
    fn next(&mut self, each: usize, left: usize) {
        self.items = (self.items * 2).max(4).min(left.max(1));
        let room = self.items.saturating_mul(each).min(BATCH_ALL).max(each);
        let shared = Shared::new(room);
        self.room = room;
        self.used = 0;
        if let Some(shared) = self.shared.replace(shared) {
            // SAFETY: this was a user of it, and has another one now.
            unsafe { Shared::leave(shared) };
        }
    }

    /// Uses the next `size` bytes, a multiple of [`ALIGN`], for a new user.
    fn part(&mut self, size: usize) -> Option<NonNull<Shared>> {
        if size > self.room - self.used {
            return None;
        }
        let shared = self.shared?;
        // SAFETY: it is there, as this uses it. One more needs no order, see
        // `Together::place`.
        unsafe { shared.as_ref() }
            .users
            .fetch_add(1, Ordering::Relaxed);
        self.used += size;
        Some(shared)
    }

    /// The memory of an object, with `room` for its lists and futures. It is in that of
    /// the list that the object is in, if that is polled for the first time.
    fn shared(room: usize) -> NonNull<Shared> {
        let shared = BLOCKS.try_with(|blocks| {
            if let Some(mut batch) = blocks.batch.take() {
                // SAFETY: as in `take_beside`: `poll` has the only reference to it, which
                // it does not use before the future returned or panicked, and then it is
                // not there any more. `take` left nothing, so it is not found a second
                // time.
                return unsafe { batch.as_mut() }.object(room);
            }
            // As in `Shared::new`, without looking for the blocks of the thread again.
            let size = Shared::with(room)?;
            let block = blocks.take(Size::of(Shared::layout(size))?)?;
            // SAFETY: as there.
            Some(unsafe { Shared::begin(block, size, None) })
        });
        shared.ok().flatten().unwrap_or_else(|| Shared::new(room))
    }

    #[inline(never)]
    fn object(&mut self, room: usize) -> Option<NonNull<Shared>> {
        let size = size_of::<Shared>()
            .checked_add(room)?
            .checked_next_multiple_of(ALIGN)?;
        if size > BATCH_EACH {
            return None;
        }
        self.each += size;
        let used = self.used;
        let other = self.part(size)?;
        // SAFETY: as in `place`.
        let shared = unsafe {
            let at = other.add(1).byte_add(used).cast();
            Shared::begin(at, size as u32, Some(other))
        };
        Some(shared)
    }
}

impl Drop for Batch {
    fn drop(&mut self) {
        if let Some(shared) = self.shared {
            // SAFETY: `Shared::new` counted this as a user, and it leaves once.
            unsafe { Shared::leave(shared) };
        }
    }
}

/// Memory for the future of a resolver: in the [`Together`] that is lent, if there
/// is one with room.
fn take_beside(layout: Layout) -> NonNull<u8> {
    let fits = layout.align() <= align_of::<Before>() && layout.size() <= TOGETHER_EACH;
    let lent = BLOCKS.try_with(|blocks| blocks.lent.take());
    if let Ok(Some(mut together)) = lent
        && fits
    {
        // SAFETY: `lend` has the only reference to it, which it does not use before
        // the resolver returned or panicked, and then it is not lent any more. So this
        // is within that call, on the same thread. `take` left nothing, so what is
        // called from here on does not find it a second time.
        let place = unsafe { together.as_mut() }.place(layout.size());
        if let Some(place) = place {
            return place;
        }
    }
    take(layout)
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
                // SAFETY: it is from one of the first two for the layout of the
                // value, which is gone, or from `Together::place` for its size.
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
pub(crate) fn pin<'a, T, F>(future: F) -> Pinned<dyn Future<Output = T> + Send + 'a>
where
    F: Future<Output = T> + Send + 'a,
{
    Pinned {
        at: put(future),
        owns: PhantomData,
    }
}

/// The same for one whose result is made into what is in the response.
#[cfg(feature = "dynamic-schema")]
pub(crate) fn pin_waiter<'a>(
    future: impl Wait<'a, Fallible> + Send + 'a,
) -> Pinned<Waiter<'a, Fallible>> {
    Pinned {
        at: put(future),
        owns: PhantomData,
    }
}

/// Puts a future where it stays.
fn put<F>(future: F) -> NonNull<F> {
    let at = take(Layout::new::<F>()).cast::<F>();
    // SAFETY: the memory is for a value of this type.
    unsafe { at.write(future) };
    at
}

// These are there once per resolver, or once per type, and so is every generic
// function they call. A value that is not dropped in here needs no code for when
// something panics.

/// The resolver returned a future. It is `Send`, or that is an error here, where
/// the compiler says what in the resolver is not.
///
/// ```
/// use std::sync::Arc;
///
/// use graphql_turbo::*;
///
/// struct Query;
///
/// #[Object]
/// impl Query {
///     async fn number(&self) -> i32 {
///         let number = Arc::new(1);
///         std::future::ready(()).await;
///         *number
///     }
/// }
/// ```
///
/// ```compile_fail
/// use std::rc::Rc;
///
/// use graphql_turbo::*;
///
/// struct Query;
///
/// #[Object]
/// impl Query {
///     async fn number(&self) -> i32 {
///         let number = Rc::new(1);
///         std::future::ready(()).await;
///         *number
///     }
/// }
/// ```
#[doc(hidden)]
pub fn later<'a, T, F>(_: Sent<F>, future: F) -> Call<'a>
where
    T: OutputType + 'a,
    F: Future<Output = T> + 'a,
{
    let future = ManuallyDrop::new(future);
    let from = &raw const future;
    // SAFETY: `future` is not used after this, and there is a value of its type
    // where it was moved to. There is a `Sent` of that type, so it is `Send`.
    Call::waits_sure(unsafe {
        own(moved_beside(from as *const u8, const { Layout::new::<F>() }) as *mut F)
    })
}

/// The same for a future that may fail.
///
/// ```
/// use std::sync::Arc;
///
/// use graphql_turbo::*;
///
/// struct Query;
///
/// #[Object]
/// impl Query {
///     async fn number(&self) -> Result<i32> {
///         let number = Arc::new(1);
///         std::future::ready(()).await;
///         Ok(*number)
///     }
/// }
/// ```
///
/// ```compile_fail
/// use std::rc::Rc;
///
/// use graphql_turbo::*;
///
/// struct Query;
///
/// #[Object]
/// impl Query {
///     async fn number(&self) -> Result<i32> {
///         let number = Rc::new(1);
///         std::future::ready(()).await;
///         Ok(*number)
///     }
/// }
/// ```
///
/// And for a resolver with a guard, which is one of these.
///
/// ```
/// use std::sync::Arc;
///
/// use graphql_turbo::*;
///
/// struct Free;
///
/// impl Guard for Free {
///     async fn check(&self, _: &Context<'_>) -> Result<()> {
///         Ok(())
///     }
/// }
///
/// struct Query;
///
/// #[Object]
/// impl Query {
///     #[graphql(guard = "Free")]
///     async fn number(&self) -> i32 {
///         let number = Arc::new(1);
///         std::future::ready(()).await;
///         *number
///     }
/// }
/// ```
///
/// ```compile_fail
/// use std::rc::Rc;
///
/// use graphql_turbo::*;
///
/// struct Free;
///
/// impl Guard for Free {
///     async fn check(&self, _: &Context<'_>) -> Result<()> {
///         Ok(())
///     }
/// }
///
/// struct Query;
///
/// #[Object]
/// impl Query {
///     #[graphql(guard = "Free")]
///     async fn number(&self) -> i32 {
///         let number = Rc::new(1);
///         std::future::ready(()).await;
///         *number
///     }
/// }
/// ```
#[doc(hidden)]
pub fn try_later<'a, T, E, F>(_: Sent<F>, future: F) -> Call<'a>
where
    T: OutputType + 'a,
    E: ResolverError,
    F: Future<Output = Result<T, E>> + 'a,
{
    let future = ManuallyDrop::new(future);
    let from = &raw const future;
    // SAFETY: as in `later`.
    Call::waits_fallible(unsafe {
        own(moved_beside(from as *const u8, const { Layout::new::<F>() }) as *mut F)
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
unsafe fn kept<'a>(at: *mut (dyn Viewed + 'a)) -> Returned<'a> {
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

/// The same for a future that a resolver returned.
///
/// # Safety
///
/// As for [`moved`].
#[inline]
pub(super) unsafe fn moved_beside(from: *const u8, layout: Layout) -> *mut u8 {
    let at = take_beside(layout).as_ptr();
    // SAFETY: as in `moved`.
    unsafe { at.copy_from_nonoverlapping(from, layout.size()) };
    at
}

/// # Safety
///
/// `at` is from [`take_beside`] for the layout of what is there, and nobody else
/// has it. It is `Send`.
#[inline]
pub(super) unsafe fn own<'a, Kind>(at: *mut (dyn Wait<'a, Kind> + 'a)) -> Pinned<Waiter<'a, Kind>> {
    // SAFETY: the types only differ in that one says that it is `Send`, which it is.
    let at =
        unsafe { std::mem::transmute::<*mut (dyn Wait<'a, Kind> + 'a), *mut Waiter<'a, Kind>>(at) };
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
        sync::{Arc, atomic::AtomicUsize, mpsc},
        task::Waker,
        thread,
    };

    use super::{
        super::output::{Kind, View},
        *,
    };

    type Number = Pinned<dyn Future<Output = usize> + Send>;

    fn number<const SIZE: usize>(value: usize) -> Number {
        pin(count::<SIZE>(value))
    }

    fn count<const SIZE: usize>(value: usize) -> impl Future<Output = usize> + Send {
        let filler = [u8::try_from(value % 256).unwrap(); SIZE];
        async move {
            ready(()).await;
            value
                + filler
                    .iter()
                    .filter(|it| usize::from(**it) != value % 256)
                    .count()
        }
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

    impl Together {
        /// Lends it for a single call.
        fn lend_to<T>(&mut self, call: impl FnOnce() -> T) -> T {
            let mut call = Some(call);
            Lender::with(|lender| self.lend(lender, call.take().unwrap()))
        }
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
    #[cfg_attr(miri, ignore = "it runs no unsafe code")]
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
        // Miri takes long for the bytes of the large ones. It has ten of each size.
        const MANY: usize = if cfg!(miri) { 60 } else { 500 };
        const MORE: usize = if cfg!(miri) { 20 } else { 100 };

        let mut all: Vec<Number> = (0..MANY)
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
        all.extend((0..MORE).map(number::<50>));
        for (at, future) in all.iter_mut().rev().take(MORE).enumerate() {
            assert_eq!(poll(future), MORE - 1 - at);
        }
    }

    /// The address of `value` within a future, as far as it is off, and `add`.
    async fn count_aligned<T: Send + Sync + 'static>(value: T, add: usize) -> usize {
        let value = &value;
        ready(()).await;
        std::ptr::from_ref(value).addr() % align_of::<T>() + add
    }

    fn aligned<T: Send + Sync + 'static>(value: T, add: usize) -> Number {
        pin(count_aligned(value, add))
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

    /// What a resolver does that returns this future.
    fn call<F: Future<Output = usize> + Send + 'static>(future: F) -> Number {
        let future = ManuallyDrop::new(future);
        let from = &raw const future;
        // SAFETY: as in `later`.
        let at = unsafe { moved_beside(from as *const u8, Layout::new::<F>()) };
        Pinned {
            at: NonNull::new(at.cast::<F>()).unwrap(),
            owns: PhantomData,
        }
    }

    /// A few futures of different sizes, in one place if there is room.
    fn side_by_side(together: &mut Together) -> Vec<Number> {
        (0..12)
            .map(|at| {
                together.lend_to(|| match at % 4 {
                    0 => call(count::<0>(at)),
                    1 => call(count::<20>(at)),
                    2 => call(count::<100>(at)),
                    _ => call(count::<{ 2 * TOGETHER_EACH }>(at)),
                })
            })
            .collect()
    }

    fn is_beside(future: &Number) -> bool {
        !address(future).is_multiple_of(ALIGN)
    }

    #[test]
    fn futures_side_by_side() {
        // The first object tells how much the next one needs.
        let mut first = Together::new(0);
        let futures = side_by_side(&mut first);
        assert!(!futures.iter().any(is_beside));
        assert!(first.shared.is_none());

        let mut together = Together::new(first.wanted());
        let mut futures = side_by_side(&mut together);
        assert_eq!(together.used as usize, first.wanted());
        for (at, future) in futures.iter_mut().enumerate() {
            // All but the large ones.
            assert_eq!(is_beside(future), at % 4 != 3, "{at}");
            assert_eq!(poll(future), at);
        }
        // There is no more room, and what was made stays where it is.
        let mut late = together.lend_to(|| call(count::<0>(5)));
        assert!(!is_beside(&late));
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
                    together.lend_to(|| {
                        call(async move {
                            ready(()).await;
                            drop(shared);
                            at
                        })
                    })
                })
                .collect();
            assert!(futures.iter().all(is_beside));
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
                    together.lend_to(|| {
                        call(async move {
                            ready(()).await;
                            drop(guard);
                            at
                        })
                    })
                })
                .collect();
            assert!(futures.iter().all(is_beside));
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
            let future = together.lend_to(|| {
                call(async move {
                    ready(()).await;
                    drop(shared);
                    at
                })
            });
            assert!(is_beside(&future));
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
        let panics = together.lend_to(|| {
            call(async move {
                pending::<()>().await;
                drop(panics.0.clone());
                0
            })
        });
        let mut other = together.lend_to(|| call(count::<20>(1)));
        assert!(is_beside(&panics) && is_beside(&other));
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
        assert_eq!(together.room as usize, TOGETHER_ALL);
        let mut future = together.lend_to(|| call(count_aligned(Sixteen { _byte: 1 }, 1)));
        assert!(!is_beside(&future));
        assert_eq!(poll(&mut future), 1);
        let mut empty: Number = together.lend_to(|| call(poll_once(())));
        assert_eq!(poll(&mut empty), 0);
        // One alone is reason enough to have room for it the next time.
        assert_eq!(together.wanted(), ALIGN);
        let mut all: Vec<Number> = (0..100)
            .map(|at| together.lend_to(|| call(count::<100>(at))))
            .collect();
        assert!(together.used as usize <= TOGETHER_ALL && together.wanted() > TOGETHER_ALL);
        for (at, future) in all.iter_mut().enumerate() {
            assert_eq!(poll(future), at);
        }
    }

    #[test]
    fn it_is_lent_for_one_future_and_one_call() {
        let (mut first, mut second) = (Together::new(1024), Together::new(1024));
        let mut made = first.lend_to(|| {
            let inner = second.lend_to(|| [call(count::<20>(0)), call(count::<20>(1))]);
            assert!(is_beside(&inner[0]) && !is_beside(&inner[1]));
            let mut made = Vec::from(inner);
            made.extend((2..4).map(|at| call(count::<20>(at))));
            made
        });
        assert!(is_beside(&made[2]) && !is_beside(&made[3]));
        assert!(!is_beside(&call(count::<20>(4))));
        drop((first, second));
        for (at, future) in made.iter_mut().enumerate() {
            assert_eq!(poll(future), at);
        }

        // Nor is it after a resolver panicked.
        let mut together = Together::new(1024);
        let called = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            together.lend_to(|| panic!("on purpose"));
        }));
        assert!(called.is_err());
        assert!(!is_beside(&call(count::<20>(5))));
    }

    #[test]
    fn a_resolver_that_panics_leaves_what_it_made() {
        let shared = Arc::new(());
        let mut together = Together::new(1024);
        let make = |at| {
            let shared = shared.clone();
            call(async move {
                ready(()).await;
                drop(shared);
                at
            })
        };
        let mut first = together.lend_to(|| make(0));
        let mut stays = None;
        for keeps in [false, true] {
            let called = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                together.lend_to(|| {
                    let made = make(1);
                    assert!(is_beside(&made));
                    if keeps {
                        stays = Some(made);
                    }
                    panic!("on purpose");
                });
            }));
            assert!(called.is_err());
        }
        assert_eq!(Arc::strong_count(&shared), 3);
        // The memory is lent again, and what was in it is as it was.
        let mut last = together.lend_to(|| make(2));
        drop(together);
        assert!(is_beside(&first) && is_beside(&last));
        assert_eq!(poll(&mut last), 2);
        assert_eq!(poll(&mut stays.unwrap()), 1);
        assert_eq!(poll(&mut first), 0);
        assert_eq!(Arc::strong_count(&shared), 1);
    }

    #[test]
    fn others_use_them_while_the_memory_is_lent() {
        let shared = Arc::new(());
        let mut together = Together::new(TOGETHER_ALL);
        let mut made = Vec::new();
        thread::scope(|scope| {
            for at in 0..4 {
                let (tell, told) = mpsc::channel::<Number>();
                let (done, is_done) = mpsc::channel();
                let user = scope.spawn(move || {
                    let mut future = told.recv().unwrap();
                    if at % 2 == 0 {
                        assert_eq!(poll(&mut future), at);
                    }
                    drop(future);
                    done.send(()).unwrap();
                });
                let first = together.lend_to(|| call(owns(shared.clone(), at)));
                assert!(is_beside(&first));
                made.push(together.lend_to(|| {
                    // It is gone before the next one is made, or at the same time.
                    tell.send(first).unwrap();
                    if at < 2 {
                        is_done.recv().unwrap();
                    }
                    call(owns(shared.clone(), at + 10))
                }));
                user.join().unwrap();
            }
            // The last user of the memory is another thread, while a resolver has
            // the memory of another object.
            let mut other = Together::new(1024);
            drop(together);
            let last = other.lend_to(|| {
                let made = std::mem::take(&mut made);
                scope
                    .spawn(move || {
                        for (at, mut future) in made.into_iter().enumerate() {
                            assert_eq!(poll(&mut future), at + 10);
                        }
                    })
                    .join()
                    .unwrap();
                call(owns(shared.clone(), 20))
            });
            made.push(last);
        });
        assert!(is_beside(&made[0]));
        assert_eq!(poll(&mut made[0]), 20);
        assert_eq!(Arc::strong_count(&shared), 1);
    }

    async fn owns(shared: Arc<()>, value: usize) -> usize {
        ready(()).await;
        drop(shared);
        value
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

    /// Counts how many are gone.
    struct Gone(Arc<AtomicUsize>, usize);

    impl Drop for Gone {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    #[test]
    fn lists_are_in_the_memory_of_the_futures() {
        let gone = Arc::new(AtomicUsize::new(0));
        let rows = Row::<Gone>::bytes(3) + Row::<u8>::bytes(5);
        let mut together = Together::beside(rows, Ahead::of(64));
        let mut first = together.row::<Gone>(3);
        let mut second = together.row::<u8>(5);
        let mut future = together.lend_to(|| call(count::<20>(1)));
        for number in 0..3 {
            first.push(Gone(gone.clone(), number));
            second.push(number as u8);
        }
        assert_eq!(first.shared, together.shared);
        assert_eq!(second.shared, together.shared);
        assert!(!future.at.addr().get().is_multiple_of(ALIGN));
        assert!(first.at.addr().get().is_multiple_of(ALIGN));
        assert!(second.at.addr().get().is_multiple_of(ALIGN));
        first[1].1 = 7;
        assert_eq!(first.iter().map(|at| at.1).collect::<Vec<_>>(), [0, 7, 2]);
        assert_eq!(*second, [0, 1, 2]);

        // Each may be the last one that needs the memory.
        drop(together);
        drop(first);
        assert_eq!(gone.load(Ordering::Relaxed), 3);
        assert_eq!(poll(&mut future), 1);
        drop(future);
        second.push(3);
        assert_eq!(*second, [0, 1, 2, 3]);
    }

    #[test]
    fn a_list_without_room_has_memory_of_its_own() {
        let gone = Arc::new(AtomicUsize::new(0));
        let mut together = Together::new(0);
        let mut list = together.row::<Gone>(2);
        assert!(together.shared.is_none());
        for number in 0..40 {
            list.push(Gone(gone.clone(), number));
        }
        assert!(list.iter().map(|at| at.1).eq(0..40));
        assert_eq!(gone.load(Ordering::Relaxed), 0);
        let list = thread::spawn(move || list).join().unwrap();
        drop(list);
        assert_eq!(gone.load(Ordering::Relaxed), 40);

        let mut none = Row::<Gone>::new();
        assert!(none.is_empty() && none.shared.is_none());
        none.push(Gone(gone.clone(), 0));
        assert_eq!(none.len(), 1);
        let mut empty = Row::<()>::new();
        (0..9).for_each(|_| empty.push(()));
        assert_eq!(empty.len(), 9);
        assert!(Row::<u64>::bytes(usize::MAX) <= u32::MAX as usize / 2);
    }

    #[test]
    fn a_list_that_grows_leaves_the_memory_to_the_others() {
        let mut together = Together::beside(Row::<u32>::bytes(4) * 2, Ahead::NONE);
        let mut first = together.row::<u32>(4);
        let mut second = together.row::<u32>(4);
        second.push(9);
        (0..5).for_each(|at| first.push(at));
        assert_ne!(first.shared, together.shared);
        assert_eq!(second.shared, together.shared);
        assert_eq!(*first, [0, 1, 2, 3, 4]);
        assert_eq!(*second, [9]);
    }

    #[test]
    fn a_panic_of_a_value_leaves_the_memory() {
        struct Panics;

        impl Drop for Panics {
            fn drop(&mut self) {
                panic!("on purpose");
            }
        }

        let mut together = Together::beside(Row::<Box<u8>>::bytes(2), Ahead::NONE);
        let mut list = together.row::<Option<Panics>>(1);
        list.push(Some(Panics));
        let users = |together: &Together| {
            // SAFETY: `together` is a user of it.
            unsafe { together.shared.unwrap().as_ref() }
                .users
                .load(Ordering::Relaxed)
        };
        assert_eq!(users(&together), 2);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(list)));
        assert!(result.is_err());
        assert_eq!(users(&together), 1);
    }

    /// Waits for as long as it is there.
    fn waiting<const SIZE: usize>() -> impl Future<Output = usize> + Send {
        let filler = [1_u8; SIZE];
        async move {
            pending::<()>().await;
            filler.len()
        }
    }

    /// Puts it in its place and polls it once.
    fn begin(
        batch: &mut Batch,
        left: usize,
        future: impl Future<Output = usize> + Send + 'static,
    ) -> (Number, Poll<usize>) {
        let mut future = batch.pin(left, future);
        let mut cx = Context::from_waker(Waker::noop());
        let polled = Lender::with(|lender| batch.poll(lender, &mut future, &mut cx));
        (future, polled)
    }

    #[test]
    fn items_after_one_that_waits_share_memory() {
        thread::spawn(|| {
            let mut batch = Batch::default();
            let mut items = Vec::new();
            for at in 0..20 {
                let (item, polled) = begin(&mut batch, 20 - at, waiting::<100>());
                assert!(polled.is_pending() && batch.waits());
                items.push(item);
            }
            let at: Vec<_> = items.iter().map(address).collect();
            // The first one is alone. After it there is memory for 4, for 8, and for the
            // 7 that are left.
            let step = at[2] - at[1];
            assert!(step < 200, "{step}");
            for (from, len) in [(1, 4), (5, 8), (13, 7)] {
                for index in from..from + len {
                    assert_eq!(at[index], at[from] + (index - from) * step);
                }
            }
            assert_eq!(kept(), 0);
            // It is there until all in it are gone.
            drop(batch);
            for mut item in items.drain(1..) {
                let mut cx = Context::from_waker(Waker::noop());
                assert!(item.as_mut().poll(&mut cx).is_pending());
            }
        })
        .join()
        .unwrap();
    }

    #[test]
    fn items_that_do_not_wait_are_not_together() {
        let mut batch = Batch::default();
        for value in 0..5 {
            let (_item, polled) = begin(&mut batch, 5, count::<100>(value));
            assert_eq!(polled, Poll::Ready(value));
            assert!(!batch.waits() && batch.shared.is_none());
        }
        let (_one, _) = begin(&mut batch, 5, waiting::<100>());
        assert!(batch.shared.is_none());
        let (_two, _) = begin(&mut batch, 4, count::<100>(6));
        assert!(batch.shared.is_some());
        assert!(!batch.waits());
    }

    #[test]
    fn a_large_item_has_memory_of_its_own() {
        #[repr(align(64))]
        struct Aligned(u8);

        let mut batch = Batch::default();
        let (_first, _) = begin(&mut batch, 9, waiting::<10>());
        let (_large, _) = begin(&mut batch, 8, waiting::<{ BATCH_EACH + 1 }>());
        assert!(batch.shared.is_none());
        let aligned = Aligned(5);
        let (aligned, _) = begin(&mut batch, 7, async move {
            pending::<()>().await;
            let all = &aligned;
            all.0.into()
        });
        assert!(batch.shared.is_none());
        assert!(address(&aligned).is_multiple_of(64));
        // No more than this is taken at once, however many there are.
        let (_other, _) = begin(&mut batch, 1000, waiting::<{ BATCH_EACH / 2 }>());
        assert!(batch.shared.is_some());
        for _ in 0..20 {
            let (_other, _) = begin(&mut batch, 1000, waiting::<{ BATCH_EACH / 2 }>());
            assert!(batch.room <= BATCH_ALL);
        }
    }

    /// An object with room for one future.
    async fn object(value: usize) -> usize {
        let mut together = Together::new(200);
        let mut inner = together.lend_to(|| call(count::<50>(value)));
        assert!(together.shared.is_some());
        pending_once().await;
        drop(together);
        poll(&mut inner)
    }

    /// Waits once.
    async fn pending_once() {
        let mut is_over = false;
        std::future::poll_fn(|_| {
            if std::mem::replace(&mut is_over, true) {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        })
        .await;
    }

    #[test]
    fn an_object_is_in_the_memory_of_the_list() {
        let mut batch = Batch::default();
        let mut items = Vec::new();
        for value in 0..8 {
            let (item, polled) = begin(&mut batch, 8 - value, object(value));
            assert!(polled.is_pending());
            items.push(item);
        }
        // From the third one on, there is room for the object as well.
        let step = address(&items[7]) - address(&items[6]);
        assert!(step > size_of::<Shared>() + 200);
        assert_eq!(batch.items, 6);
        BLOCKS.with(|blocks| assert!(blocks.batch.get().is_none()));
        drop(batch);
        // They go on and end elsewhere, the last ones first.
        thread::spawn(move || {
            for (value, item) in items.iter_mut().enumerate().rev() {
                assert_eq!(poll(item), value);
            }
            drop(items.remove(3));
            drop(items);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn an_item_that_panics_leaves_nothing_lent() {
        let mut batch = Batch::default();
        let (_one, _) = begin(&mut batch, 3, waiting::<10>());
        let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            begin(&mut batch, 2, async { panic!("on purpose") })
        }));
        assert!(failed.is_err());
        BLOCKS.with(|blocks| assert!(blocks.batch.get().is_none()));
        let (_two, polled) = begin(&mut batch, 1, count::<10>(3));
        assert_eq!(polled, Poll::Ready(3));
    }
}
