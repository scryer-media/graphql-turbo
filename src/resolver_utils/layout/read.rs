// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The fields of an input object, and how a value is read into where it is to be.

use std::{
    alloc::{self, Layout},
    borrow::Cow,
    marker::PhantomData,
    mem::{ManuallyDrop, MaybeUninit},
    sync::Arc,
};

use super::{
    AnyType, Known, MadePlaces, PACKED, Placed, ReadFields, Readable,
    enums::{EnumHead, read_enum},
    held::{
        Sealed, SliceAt, Step, room_of_vec, slice_of_vec, start_of_vec, step_into_arc,
        step_into_option, words,
    },
    options::{Check, Given, Preset, ReadOptions, Refusal, Role},
};
use crate::{
    InputType, InputValueError, InputValueResult, Name, Value,
    budget::{SMALL_ROOM, room_weight, weight},
    error::InputErrorParts,
    hash::IndexMap,
    registry::{
        InputFields, InputMore, InputObjectDesc, Kept, Text, Texts, TypeKind, TypeRef, TypeTable,
    },
    resolver_utils::{ObjectName, Source, Supplied, supplied::InOrder},
    types::plain_whole,
};

/// The same for a field of an input object.
#[doc(hidden)]
#[derive(Clone, Copy)]
pub struct ReadField {
    name: &'static str,
    ops: Ops,
    offset: usize,
    options: ReadOptions,
}

/// The fields of an input object.
#[doc(hidden)]
#[derive(Clone, Copy)]
pub struct ReadColumns {
    fields: &'static [ReadField],
    /// Their descriptions, as in [`Columns`](crate::registry::Columns). Nothing if none has
    /// one.
    descriptions: &'static str,
}

impl ReadColumns {
    pub const fn new(fields: &'static [ReadField], descriptions: &'static str) -> Self {
        Self {
            fields,
            descriptions,
        }
    }

    pub(crate) const fn len(&self) -> usize {
        self.fields.len()
    }

    /// The name and the description of each field in the schema, its type, and what most
    /// do not have.
    pub(crate) fn describe(self) -> impl Iterator<Item = ([&'static str; 2], AnyType, InputMore)> {
        let mut descriptions = Texts(self.descriptions);
        self.fields.iter().filter_map(move |field| {
            let ReadOptions {
                role,
                default_value,
                extra,
                ..
            } = field.options;
            let more = InputMore {
                default_value,
                extra,
            };
            let texts = [field.name, descriptions.next().unwrap_or_default()];
            (role != Role::Skipped).then_some((texts, AnyType::Read(field.ops), more))
        })
    }
}

/// The fields at `places` of the struct at `object`, and after these the ones at
/// `skipped`, which are not in the schema.
///
/// It does not compile in a constant if one is in a packed struct, as [`held_fields`].
///
/// # Safety
///
/// `P` and `Q` have nothing but the places of fields of the struct at `object`, which
/// there is room for. Each of `given` is for a place that is in `places`, where a `P` is.
#[doc(hidden)]
pub const unsafe fn read_fields<
    S,
    P,
    Q: MadePlaces,
    const N: usize,
    const K: usize,
    const G: usize,
>(
    object: *const S,
    names: &[&'static str; K],
    places: *const Readable<P>,
    given: [Given; G],
    skipped: Q,
) -> [ReadField; N] {
    let mut fields = [ReadField {
        name: "",
        ops: Known::<()>::MADE,
        offset: 0,
        options: ReadOptions::NONE,
    }; N];
    let place = size_of::<*const u8>();
    assert!(size_of::<P>() == K * place);
    assert!(size_of::<P>() + size_of::<Q>() == N * place);
    // SAFETY: as the caller says, and the sizes of `P` and `Q` are those of as many places.
    unsafe {
        let named = &*(&raw const (*places).0).cast::<[*const u8; K]>();
        let object = object as *const u8;
        place_read(
            &mut fields,
            0,
            (*places).1,
            named,
            names,
            object,
            align_of::<S>(),
        );
        if K < N {
            let skipped = std::ptr::from_ref(&skipped).cast();
            let skipped = std::slice::from_raw_parts(skipped, N - K);
            place_read(&mut fields, K, Q::OF, skipped, &[], object, align_of::<S>());
        }
    }
    std::mem::forget(skipped);
    let mut index = 0;
    while index < G {
        let Given { slot, options } = given[index];
        // SAFETY: as the caller says, so this is the index of the place, and the options
        // are for the type of it.
        let slot = unsafe { slot.offset_from((&raw const (*places).0).cast()) };
        fields[slot.cast_unsigned() / place].options = options;
        index += 1;
    }
    fields
}

/// As [`place_held`], for fields that have `names`, or for some that are not in the schema
/// if there are none. The first is the one at `start`.
///
/// # Safety
///
/// The `places` are in the struct at `object`.
const unsafe fn place_read(
    fields: &mut [ReadField],
    start: usize,
    of: Placed<Ops>,
    places: &[*const u8],
    names: &[&'static str],
    object: *const u8,
    align: usize,
) {
    let mut done = 0;
    let mut of = &of;
    loop {
        let (each, mut index) = (of.each, 0);
        while index < each.len() {
            let ops = each[index];
            if ops.get().align > align {
                panic!("{}", PACKED);
            }
            fields[start + done].ops = ops;
            // SAFETY: as above.
            fields[start + done].offset = unsafe { places[done].offset_from(object) } as usize;
            if names.is_empty() {
                fields[start + done].options.role = Role::Skipped;
            } else {
                fields[start + done].name = names[done];
            }
            index += 1;
            done += 1;
        }
        of = match of.next {
            Some(next) => next,
            None => break,
        };
    }
    assert!(done == places.len(), "there are more places than types");
}

/// How a value of the type `T` is read, for the functions here that all types share.
///
/// What is in it can only be made here, so it is right about `T`.
#[doc(hidden)]
pub struct Reads<T: InputType> {
    known: ReadBy<T>,
    /// What looks at an input object once all fields of it are there.
    check: Option<CheckObject<T>>,
    of: PhantomData<fn(&mut T)>,
}

/// Says what is wrong with an input object as a whole, if anything is.
type CheckObject<T> = fn(&T) -> Option<Box<InputErrorParts>>;

/// What a [`Reads`] has.
struct ReadBy<T> {
    ops: Option<Ops>,
    /// What the schema has for it, if that is in the same table. It is here as well,
    /// as the table cannot be looked into while it is made, and it may lead back here.
    ty: Option<TypeRef>,
    /// Whether the type is its own raw value. The function for it is not here: the
    /// compiler would look at its type for each constant.
    itself: bool,
    /// What there is for a type that has no `ops`.
    coded: CodedBy<T>,
}

/// How a type that is asked to read itself does it without handing the value over, which
/// would be on the stack once more for each step.
///
/// The functions are for a `T`, which only [`coded_of`] leaves out, next to the size of it:
/// what a type has cannot be handed on as that of one around it.
struct CodedBy<T> {
    read: Option<ReadAt>,
    run: Option<ReadRun>,
    of: PhantomData<fn(&mut T)>,
}

impl<T> CodedBy<T> {
    const NONE: Self = Self {
        read: None,
        run: None,
        of: PhantomData,
    };
}

/// Reads a value into the room for it that there is at the address. It is there unless
/// an error is returned.
///
/// Whoever calls it says that there is the room.
type ReadAt = unsafe fn(*mut u8, &mut Supplied<'_>) -> Option<Box<InputErrorParts>>;

/// Reads the first of these values into the room for all of them that there is at the
/// address, up to one that it leaves to a [`ReadAt`]. Says how many are there.
///
/// Whoever makes one says that this is no more than there are values, and that so many
/// places from the first on have been written. Whoever calls it says that there is the room.
type ReadRun = unsafe fn(*mut u8, &[Value]) -> usize;

/// A [`ReadOps`], which may lead to a type that leads to it again. See [`TypeRef`].
#[doc(hidden)]
#[derive(Clone, Copy)]
pub struct Ops(Kept<ReadOps>);

impl Ops {
    pub(super) const fn new(ops: &'static ReadOps) -> Self {
        Self(Kept::new(ops))
    }

    pub(super) const fn get(self) -> &'static ReadOps {
        self.0.get()
    }
}

/// What is known of a type that values are read of.
pub(super) struct ReadOps {
    pub(super) size: usize,
    pub(super) align: usize,
    pub(super) gone: Gone,
    pub(super) how: How,
}

/// How a value is dropped that was read in vain, since there was an error after it.
///
/// Only the values that are in no other are dropped by code for their type. The rest is
/// done with the tables: the compiler has nothing to make for it.
#[derive(Clone, Copy)]
pub(super) enum Gone {
    /// There is nothing to drop.
    Nothing,
    /// By `drop_in_place`.
    By(unsafe fn(*mut u8)),
    /// What is in it is dropped, and then the memory that it has of its own.
    Within,
}

const fn dropped_by<T>() -> Gone {
    if !std::mem::needs_drop::<T>() {
        return Gone::Nothing;
    }
    // SAFETY: the two only differ in what the pointer is to, and who calls it knows that
    // there is a `T`.
    Gone::By(unsafe {
        std::mem::transmute::<unsafe fn(*mut T), unsafe fn(*mut u8)>(std::ptr::drop_in_place::<T>)
    })
}

/// How it is read, into room that there is for it.
///
/// A wrapper is a step around what it is of. So there is no code for `Option<T>` or
/// `Vec<T>` but what puts one together, whose layout only the compiler knows.
pub(super) enum How {
    /// It is asked to.
    Code {
        ty: TypeRef,
        qualified: fn() -> Text,
        read: ReadAt,
        /// For the items of a list, if there is a quicker way for most of them.
        run: Option<ReadRun>,
        write: unsafe fn(*const u8) -> crate::Result<Value>,
    },
    Object {
        ty: TypeRef,
        name: ObjectName,
        fields: &'static [ReadField],
        /// Whether one of the fields is flattened.
        flattened: bool,
    },
    Enum(Kept<EnumHead>),
    Nullable {
        inner: Ops,
        /// A `None`.
        none: *const u8,
        /// Turns the `T` at an address into an `Option<T>` there. Nothing if it is one
        /// already.
        some: Option<unsafe fn(*mut u8)>,
        step: Step,
    },
    Boxed(Ops),
    Shared {
        inner: Ops,
        /// Makes an `Arc` at the first address of the second, which is from
        /// `Arc::into_raw`.
        make: unsafe fn(*mut u8, *const u8),
        /// That of what is in it.
        align: Alignment,
        step: Step,
    },
    List {
        inner: Ops,
        /// Makes a `Vec` at the first address of the items at the second, of which
        /// there are as many as the first number says, in room for the second.
        make: unsafe fn(*mut u8, *mut u8, usize, usize),
        items: SliceAt,
        /// `Vec::as_mut_ptr`, to drop them.
        start: unsafe fn(*mut u8) -> *mut u8,
        /// `Vec::capacity`
        room: unsafe fn(*const u8) -> usize,
    },
}

// SAFETY: the pointers in there are to values that never change. Those of an enum are
// `Send`, and there is nothing in a `None`.
unsafe impl Sync for ReadOps {}

impl ReadOps {
    /// Nothing but what is in it has to be dropped, as `how` says.
    const fn of<T>(how: How) -> Self {
        Self {
            size: size_of::<T>(),
            align: align_of::<T>(),
            gone: if std::mem::needs_drop::<T>() {
                Gone::Within
            } else {
                Gone::Nothing
            },
            how,
        }
    }

    /// The type drops it, whatever that does.
    const fn coded<T>(how: How) -> Self {
        Self {
            gone: dropped_by::<T>(),
            ..Self::of::<T>(how)
        }
    }

    /// How many bytes there are from one value to the next, and how they are aligned.
    /// `None` if that is more than there can be.
    fn layout(&self, len: usize) -> Option<Layout> {
        let size = self.size.checked_mul(len)?;
        Layout::from_size_align(size, self.align).ok()
    }

    /// Gives back memory that has room for `len` values, which are gone.
    ///
    /// # Safety
    ///
    /// It was allocated as a `Vec` does it, and is not used again.
    unsafe fn free(&self, start: *mut u8, len: usize) {
        if let Some(layout) = self.layout(len).filter(|layout| layout.size() > 0) {
            // SAFETY: that is what it was allocated with.
            unsafe { alloc::dealloc(start, layout) };
        }
    }

    /// Drops the value at `at`.
    ///
    /// # Safety
    ///
    /// There is one, and it is not used again.
    pub(super) unsafe fn drop_at(&self, at: *mut u8) {
        // SAFETY: each step gets the address of what is in the value, which is there, and
        // goes on with the type of it. It is not used again, as the value is not.
        unsafe {
            match (self.gone, &self.how) {
                (Gone::Nothing, _) => {}
                (Gone::By(drop), _) => drop(at),
                (Gone::Within, How::Object { fields, .. }) => drop_fields(fields, at),
                (Gone::Within, How::Nullable { inner, step, .. }) => {
                    // The address is in the value that `at` may be used to change.
                    let inside = step(at);
                    if !inside.is_null() {
                        let offset = inside.offset_from_unsigned(at);
                        inner.get().drop_at(at.add(offset));
                    }
                }
                (Gone::Within, How::Boxed(inner)) => {
                    let inner = inner.get();
                    let memory = Memory {
                        of: inner,
                        start: at.cast::<*mut u8>().read(),
                        room: 1,
                    };
                    inner.drop_at(memory.start);
                }
                (
                    Gone::Within,
                    How::List {
                        inner,
                        items,
                        start,
                        room,
                        ..
                    },
                ) => {
                    let inner = inner.get();
                    let (len, room) = (items(at).len(), room(at));
                    let start = start(at);
                    let _memory = Memory {
                        of: inner,
                        start,
                        room,
                    };
                    inner.drop_all(start, len);
                }
                // These are dropped by code.
                (Gone::Within, How::Shared { .. } | How::Code { .. } | How::Enum(_)) => {}
            }
        }
    }

    /// The same for `len` values from `start` on.
    ///
    /// # Safety
    ///
    /// As for [`drop_at`](Self::drop_at).
    unsafe fn drop_all(&self, start: *mut u8, len: usize) {
        if matches!(self.gone, Gone::Nothing) {
            return;
        }
        // SAFETY: as above.
        each_dropped(len, &|index| unsafe {
            self.drop_at(start.add(index * self.size));
        });
    }
}

/// Memory without the values that were in it. It is given back, also if one of them
/// panics when it is dropped.
struct Memory<'a> {
    of: &'a ReadOps,
    start: *mut u8,
    room: usize,
}

impl Drop for Memory<'_> {
    fn drop(&mut self) {
        // SAFETY: whoever makes one says that it was allocated for `room` of them, and that
        // this is the last use of it.
        unsafe { self.of.free(self.start, self.room) };
    }
}

/// Calls `drop` for every number below `len`. If one of them panics the others are
/// dropped all the same, as everywhere in Rust.
pub(super) fn each_dropped(len: usize, drop: &dyn Fn(usize)) {
    struct Rest<'a> {
        next: usize,
        len: usize,
        drop: &'a dyn Fn(usize),
    }

    impl Rest<'_> {
        fn run(&mut self) {
            while self.next < self.len {
                self.next += 1;
                (self.drop)(self.next - 1);
            }
        }
    }

    impl Drop for Rest<'_> {
        fn drop(&mut self) {
            self.run();
        }
    }

    Rest { next: 0, len, drop }.run();
}

/// Drops these fields of the object at `object`.
///
/// # Safety
///
/// They are there, and not used again.
unsafe fn drop_fields(fields: &[ReadField], object: *mut u8) {
    each_dropped(fields.len(), &|index| {
        if let Some(field) = fields.get(index) {
            // SAFETY: as above, so the place is in the object.
            unsafe { field.ops.get().drop_at(object.add(field.offset)) };
        }
    });
}

/// A `T` that is asked to read itself.
const fn coded_of<T: InputType>() -> ReadOps {
    let write: for<'a> fn(&'a T) -> crate::Result<Value> = T::to_value;
    let coded: CodedBy<T> = T::READS.known.coded;
    ReadOps::coded::<T>(How::Code {
        ty: T::TYPE_REF,
        qualified: T::qualified_type_name,
        read: match coded.read {
            Some(read) => read,
            None => read_at::<T>,
        },
        run: coded.run,
        // SAFETY: a reference is passed as a pointer is, and who calls it knows that
        // there is a `T`.
        write: unsafe {
            std::mem::transmute::<
                for<'a> fn(&'a T) -> crate::Result<Value>,
                unsafe fn(*const u8) -> crate::Result<Value>,
            >(write)
        },
    })
}

/// The same for a field that is not in the schema, so `T` need not be a type of it.
pub(super) const fn made_of<T: Default>() -> ReadOps {
    ReadOps::coded::<T>(How::Code {
        ty: TypeRef::UNSET,
        qualified: || Text::Borrowed(""),
        read: made_at::<T>,
        run: None,
        // It is not written.
        write: nothing_at,
    })
}

/// # Safety
///
/// There is nothing to it: it reads nothing.
unsafe fn nothing_at(_: *const u8) -> crate::Result<Value> {
    Ok(Value::Null)
}

pub(super) const fn ops_of<T: InputType>() -> Ops {
    match T::READS.known.ops {
        Some(ops) => ops,
        None => coded_ops::<T>(),
    }
}

/// See [`with_ref`].
const fn coded_ops<T: InputType>() -> Ops {
    Ops::new(const { &coded_of::<T>() })
}

impl<T: InputType> Reads<T> {
    pub const UNKNOWN: Self = Self::known(None, None, false);

    pub(super) const fn known(ops: Option<Ops>, ty: Option<TypeRef>, itself: bool) -> Self {
        Self {
            known: ReadBy {
                ops,
                ty,
                itself,
                coded: CodedBy::NONE,
            },
            check: None,
            of: PhantomData,
        }
    }

    const fn by(ops: Ops) -> Self {
        Self::known(Some(ops), None, false)
    }

    /// An integer, whose code is only asked for what is not within an `i32`.
    ///
    /// As it is `Copy`, there is nothing to drop of those before one whose `try_from` panics.
    #[must_use]
    pub const fn whole() -> Self
    where
        T: TryFrom<i32> + Copy,
    {
        let mut reads = Self::UNKNOWN;
        reads.known.coded.run = Some(run_at::<T>);
        reads
    }

    /// Whether it is, for the defaults of `InputType`.
    ///
    /// # Panics
    ///
    /// If it is not, which makes it an error of the compiler: it is for constants.
    pub(crate) const fn expect(self) {
        assert!(
            self.known.ops.is_some(),
            "an impl of `InputType` has to have `parse`, `to_value` and `as_raw_value`"
        );
    }

    #[expect(
        clippy::wrong_self_convention,
        reason = "it is a small value that is passed whole"
    )]
    pub(crate) const fn is_known(self) -> bool {
        self.known.ops.is_some()
    }

    /// What the schema has for a type with a table.
    pub(crate) const fn type_ref(self) -> Option<TypeRef> {
        self.known.ty
    }

    #[inline]
    pub(crate) fn raw(self, value: &T) -> Option<&T::RawValueType> {
        // SAFETY: it is only set where the two types are the same.
        self.known
            .itself
            .then(|| unsafe { std::mem::transmute_copy::<&T, &T::RawValueType>(&value) })
    }
}

impl<S: ReadFields + InputType> Reads<S> {
    /// An input object that has no table of its own, such as a generic one.
    #[must_use]
    pub const fn fields(check: Option<CheckObject<S>>) -> Self {
        let mut reads = Self::UNKNOWN;
        reads.known.coded.read = Some(read_object_at::<S>);
        reads.check = check;
        reads
    }
}

impl<T: InputType> Reads<Option<T>> {
    pub(crate) const fn option() -> Self {
        Self::by(Ops::new(
            const {
                assert!(size_of::<T>() <= size_of::<Option<T>>());
                assert!(align_of::<T>() <= align_of::<Option<T>>());
                &ReadOps::of::<Option<T>>(How::Nullable {
                    inner: ops_of::<T>(),
                    none: std::ptr::from_ref(const { &None::<T> }).cast(),
                    // Without room for anything else, all of a `Some` is the `T` in it,
                    // to which `Option::as_mut` gives access: whatever `T` is written
                    // there, it stays a `Some`. So a `T` is one from the start on.
                    some: if size_of::<T>() == size_of::<Option<T>>() {
                        None
                    } else {
                        Some(some_at::<T>)
                    },
                    step: step_into_option::<T>(),
                })
            },
        ))
    }
}

impl<T: InputType> Reads<Vec<T>> {
    pub(crate) const fn vec() -> Self {
        Self::by(Ops::new(
            const {
                &ReadOps::of::<Vec<T>>(How::List {
                    inner: ops_of::<T>(),
                    make: vec_at::<T>,
                    items: slice_of_vec::<T>(),
                    start: start_of_vec::<T>(),
                    room: room_of_vec::<T>(),
                })
            },
        ))
    }
}

impl<T: InputType> Reads<Box<T>> {
    pub(crate) const fn boxed() -> Self {
        Self::by(Ops::new(
            const { &ReadOps::of::<Box<T>>(How::Boxed(ops_of::<T>())) },
        ))
    }
}

impl<T: InputType> Reads<Arc<T>> {
    pub(crate) const fn shared() -> Self {
        Self::by(Ops::new(
            const {
                &ReadOps {
                    gone: Gone::By(drop_arc_at::<T>),
                    ..ReadOps::of::<Arc<T>>(How::Shared {
                        inner: ops_of::<T>(),
                        make: arc_at::<T>,
                        align: Alignment::of::<T>(),
                        step: step_into_arc::<T>(),
                    })
                }
            },
        ))
    }
}

/// `Dropped::<T>::BY_ITSELF` is whether there is an `impl Drop for T`, for a type without
/// parameters: the constant of the type is found before the one of the trait, but only for
/// what it is there for.
#[doc(hidden)]
pub struct Dropped<T>(PhantomData<T>);

#[allow(drop_bounds)]
impl<T: Drop> Dropped<T> {
    pub const BY_ITSELF: bool = true;
}

/// See [`Dropped`].
#[doc(hidden)]
pub trait NotDropped {
    const BY_ITSELF: bool = false;
}

impl<T> NotDropped for Dropped<T> {}

/// Everything there is to know of an input object, as [`HeldTable`] is for an object.
#[doc(hidden)]
pub struct ReadTable<const N: usize> {
    pub(super) head: Sealed<ReadHead, { words::<ReadHead>() }, { align_of::<ReadHead>() }>,
    pub(super) fields:
        [Sealed<ReadField, { words::<ReadField>() }, { align_of::<ReadField>() }>; N],
}

/// What there is of a [`ReadTable`] without its type.
pub(super) struct ReadHead {
    ty: TypeTable,
    kind: TypeKind,
    ops: ReadOps,
}

// SAFETY: as for `HeldTable`.
unsafe impl<const N: usize> Sync for ReadTable<N> {}

/// The table of an input object. `has_drop` is whether `S` itself is [`Drop`], see [`Dropped`].
///
/// # Safety
///
/// As for [`read_fields`], with all fields of `S`, each one once, and `this` is the
/// table that this becomes.
#[expect(
    clippy::too_many_arguments,
    reason = "only the macros of the library call it"
)]
#[doc(hidden)]
pub const unsafe fn read_table<
    const N: usize,
    S,
    P,
    Q: MadePlaces,
    const M: usize,
    const K: usize,
    const G: usize,
>(
    this: &'static ReadTable<N>,
    [rust_typename, listed, description, descriptions]: [&'static str; 4],
    more: [&'static InputObjectDesc; M],
    has_drop: bool,
    object: *mut S,
    names: &[&'static str; K],
    places: *const Readable<P>,
    given: [Given; G],
    skipped: Q,
) -> ReadTable<N> {
    // SAFETY: as the caller says.
    let fields: [ReadField; N] = unsafe { read_fields(object, names, places, given, skipped) };
    let how = How::Object {
        ty: TypeRef::new(&this.head.get().ty),
        name: ObjectName::Listed(listed),
        fields: Sealed::all(&this.fields),
        flattened: gives_flattened(&given),
    };
    let head = ReadHead {
        ops: if has_drop {
            ReadOps::coded::<S>(how)
        } else {
            ReadOps::of::<S>(how)
        },
        ty: TypeTable::of(rust_typename, listed, description, &this.head.get().kind),
        kind: TypeKind::InputObjectOf(
            InputFields::Read(ReadColumns::new(Sealed::all(&this.fields), descriptions)),
            match more.as_slice() {
                [more, ..] => more,
                [] => &InputObjectDesc::DEFAULT,
            },
        ),
    };
    ReadTable {
        head: Sealed::new(head),
        // SAFETY: each `Sealed` has the size and the alignment of what is in it, which `all`
        // above does not compile without, and any bytes are one.
        fields: unsafe { *(&raw const fields as *const [Sealed<ReadField, _, _>; N]) },
    }
}

impl<S: InputType<RawValueType = S>> Reads<S> {
    /// # Safety
    ///
    /// The table is that of `S`.
    #[must_use]
    pub const unsafe fn object<const N: usize>(table: &'static ReadTable<N>) -> Self {
        let head = table.head.get();
        Self::known(
            Some(Ops::new(&head.ops)),
            Some(TypeRef::new(&head.ty)),
            true,
        )
    }
}

/// # Safety
///
/// There is room for an `Option<T>` at `to`, and there is a `T`.
unsafe fn some_at<T>(to: *mut u8) {
    // SAFETY: as above. The `T` is moved out before the `Option` is put there.
    unsafe { std::ptr::write(to as *mut Option<T>, Some(std::ptr::read(to as *const T))) };
}

/// # Safety
///
/// There is room for a `Vec<T>` at `to`, and `len` items at `items` in memory of the
/// global allocator for `room` of them.
unsafe fn vec_at<T>(to: *mut u8, items: *mut u8, len: usize, room: usize) {
    // SAFETY: as above.
    unsafe {
        std::ptr::write(
            to as *mut Vec<T>,
            Vec::from_raw_parts(items as *mut T, len, room),
        )
    };
}

/// # Safety
///
/// There is room for an `Arc<T>` at `to`, and `value` is what `Arc::from_raw` asks for.
unsafe fn arc_at<T>(to: *mut u8, value: *const u8) {
    // SAFETY: as above.
    unsafe { std::ptr::write(to as *mut Arc<T>, Arc::from_raw(value as *const T)) };
}

/// The memory of an `Arc` for a value of this size and alignment that is moved there from
/// `value`, as from `Arc::into_raw`.
///
/// # Safety
///
/// There is one at `value`, and it is not used again. `align` is that of its type.
unsafe fn into_arc(value: *const u8, size: usize, align: Alignment) -> *const u8 {
    /// # Safety
    ///
    /// As above, for a value aligned like `U`, and `size` is a multiple of that of a `U`.
    unsafe fn by<U>(value: *const u8, size: usize) -> *const u8 {
        let mut room = Arc::<[U]>::new_uninit_slice(size / size_of::<U>());
        if let Some(room) = Arc::get_mut(&mut room) {
            // SAFETY: as above, so there are `size` bytes in both.
            unsafe { value.copy_to_nonoverlapping(room.as_mut_ptr().cast(), size) };
        }
        Arc::into_raw(room).cast()
    }

    // SAFETY: as above. The size of every type is a multiple of its alignment.
    unsafe {
        match align {
            Alignment::Of1 => by::<Aligned1>(value, size),
            Alignment::Of2 => by::<Aligned2>(value, size),
            Alignment::Of4 => by::<Aligned4>(value, size),
            Alignment::Of8 => by::<Aligned8>(value, size),
            Alignment::Of16 => by::<Aligned16>(value, size),
            Alignment::Of32 => by::<Aligned32>(value, size),
            Alignment::Of64 => by::<Aligned64>(value, size),
            Alignment::Of128 => by::<Aligned128>(value, size),
        }
    }
}

/// The alignment of a type that there is an [`Arc`] of. There is code for each.
#[derive(Clone, Copy)]
pub(super) enum Alignment {
    Of1,
    Of2,
    Of4,
    Of8,
    Of16,
    Of32,
    Of64,
    Of128,
}

impl Alignment {
    /// # Panics
    ///
    /// If there is no code for it, which makes it an error of the compiler: it is for
    /// constants.
    const fn of<T>() -> Self {
        match align_of::<T>() {
            1 => Self::Of1,
            2 => Self::Of2,
            4 => Self::Of4,
            8 => Self::Of8,
            16 => Self::Of16,
            32 => Self::Of32,
            64 => Self::Of64,
            128 => Self::Of128,
            _ => panic!("there is no input type in an `Arc` with an alignment of more than 128"),
        }
    }
}

macro_rules! aligned {
    ($($name:ident $align:literal)*) => {$(
        /// Room that is aligned as its name says.
        #[repr(C, align($align))]
        struct $name([u8; $align]);
    )*};
}

aligned!(Aligned1 1 Aligned2 2 Aligned4 4 Aligned8 8 Aligned16 16 Aligned32 32 Aligned64 64 Aligned128 128);

/// Any value, to be dropped by what an `Arc` of it knows.
trait Shared {}

impl<T> Shared for T {}

/// # Safety
///
/// There is an `Arc<T>` at `at`, which is not used again.
unsafe fn drop_arc_at<T>(at: *mut u8) {
    // SAFETY: as above.
    let value = unsafe { std::ptr::read(at as *const Arc<T>) };
    drop_shared(value);
}

/// Code for this is here, and not once for each type.
fn drop_shared(value: Arc<dyn Shared + '_>) {
    drop(value);
}

/// # Safety
///
/// There is room for a `T` at `to`.
unsafe fn made_at<T: Default>(
    to: *mut u8,
    _value: &mut Supplied<'_>,
) -> Option<Box<InputErrorParts>> {
    // SAFETY: as above.
    unsafe { to.cast::<T>().write(T::default()) };
    None
}

/// # Safety
///
/// There is room for a `T` at `to`. It is there unless an error is returned.
unsafe fn read_at<T: InputType>(
    to: *mut u8,
    value: &mut Supplied<'_>,
) -> Option<Box<InputErrorParts>> {
    // It is moved out by hand, for otherwise there is code for every type that drops
    // it if there is a panic in here, and there is nothing that could.
    let read = ManuallyDrop::new(T::read_value(value));
    match &*read {
        // SAFETY: as above, and what is copied is not used again.
        Ok(value) => unsafe {
            std::ptr::copy_nonoverlapping(value, to.cast(), 1);
            None
        },
        // SAFETY: as above.
        Err(error) => Some(unsafe { std::ptr::read(error) }),
    }
}

/// It is a [`ReadRun`]: a place is written for each that it counts, from the first on.
///
/// # Safety
///
/// There is room for as many `T` as there are values at `to`.
unsafe fn run_at<T: TryFrom<i32> + Copy>(to: *mut u8, values: &[Value]) -> usize {
    // SAFETY: there is room for so many, of which nothing says that they are written.
    let room = unsafe { std::slice::from_raw_parts_mut(to.cast::<MaybeUninit<T>>(), values.len()) };
    let mut len = 0;
    for (place, value) in room.iter_mut().zip(values) {
        let Some(number) = plain_whole(value) else {
            break;
        };
        place.write(number);
        len += 1;
    }
    len
}

const fn any_flattened(fields: &[ReadField]) -> bool {
    let mut index = 0;
    while index < fields.len() {
        if matches!(fields[index].options.role, Role::Flattened) {
            return true;
        }
        index += 1;
    }
    false
}

/// The same of what they are given, which is less to go through.
const fn gives_flattened(given: &[Given]) -> bool {
    let mut index = 0;
    while index < given.len() {
        if matches!(given[index].options.role, Role::Flattened) {
            return true;
        }
        index += 1;
    }
    false
}

/// The function of a [`CheckObject`], for the object at an address. Whoever calls it says that
/// there is one, of the type that the function is for.
type CheckObjectAt = unsafe fn(*const u8) -> Option<Box<InputErrorParts>>;

/// What is known of an input object that is asked to read itself.
struct CodedObject {
    name: ObjectName,
    fields: &'static [ReadField],
    flattened: bool,
    check: Option<CheckObjectAt>,
    gone: Gone,
}

impl CodedObject {
    /// It is right about `S`: a [`Fields`] of `S` is only made by who says that it has all
    /// fields of `S`, each one once, with its place and its type.
    const fn of<S: ReadFields + InputType>() -> Self {
        let fields = S::FIELDS.entries().fields;
        Self {
            name: ObjectName::Code(S::type_name),
            fields,
            flattened: any_flattened(fields),
            check: match S::READS.check {
                // SAFETY: a reference is passed as a pointer is, the rest of the two types is
                // the same, and who calls it knows that there is an `S`.
                Some(check) => {
                    Some(unsafe { std::mem::transmute::<CheckObject<S>, CheckObjectAt>(check) })
                }
                None => None,
            },
            gone: dropped_by::<S>(),
        }
    }

    /// Reads the object into `to`. It is there unless an error is returned.
    ///
    /// # Safety
    ///
    /// It is right about a struct that there is room for at `to`.
    unsafe fn read(&self, to: *mut u8, value: &mut Supplied<'_>) -> Option<Box<InputErrorParts>> {
        // SAFETY: there is room for the struct that the fields are right about.
        let error = unsafe { read_whole(value, self.fields, self.flattened, self.name, to) };
        match self.check {
            // SAFETY: there was no error, so the object is there. Nobody has it yet, and the
            // two were made for the same type.
            Some(check) if error.is_none() => unsafe { self.checked(check, to) },
            _ => error,
        }
    }

    /// Says what is wrong with the object at `at`, which is gone then.
    ///
    /// # Safety
    ///
    /// There is one, nothing else uses it, and `check` is for its type.
    #[inline(never)]
    unsafe fn checked(&self, check: CheckObjectAt, at: *mut u8) -> Option<Box<InputErrorParts>> {
        /// An object that is dropped with it, also if there is a panic.
        struct Placed(*mut u8, Gone);

        impl Drop for Placed {
            fn drop(&mut self) {
                if let Gone::By(drop) = self.1 {
                    // SAFETY: the object is there, and `checked` forgets this if it is
                    // to stay.
                    unsafe { drop(self.0) };
                }
            }
        }

        let object = Placed(at, self.gone);
        // SAFETY: the object is there, and `check` is for its type.
        let error = unsafe { check(at) };
        if error.is_none() {
            std::mem::forget(object);
        } else {
            // As in `read_all`: before the error is returned.
            drop(object);
        }
        error
    }
}

/// # Safety
///
/// There is room for an `S` at `to`. It is there unless an error is returned.
unsafe fn read_object_at<S: ReadFields + InputType>(
    to: *mut u8,
    value: &mut Supplied<'_>,
) -> Option<Box<InputErrorParts>> {
    // SAFETY: there is room for an `S`, and `CodedObject::of` is right about it.
    unsafe { const { &CodedObject::of::<S>() }.read(to, value) }
}

/// Reads an input object.
#[doc(hidden)]
pub fn read_object<S: ReadFields + InputType>(
    value: &mut Supplied<'_>,
) -> Result<S, Box<InputErrorParts>> {
    let mut object = MaybeUninit::<S>::uninit();
    // SAFETY: there is room for one.
    match unsafe { read_object_at::<S>(object.as_mut_ptr().cast(), value) } {
        // SAFETY: there was no error, so it is there.
        None => Ok(unsafe { object.assume_init() }),
        Some(error) => Err(error),
    }
}

/// The fields that are read already. They are dropped with it.
struct Filled {
    object: *mut u8,
    fields: &'static [ReadField],
}

impl Drop for Filled {
    fn drop(&mut self) {
        // SAFETY: only fields that are there are put in here, and `read_all` forgets them
        // when the object is complete.
        unsafe { drop_fields(self.fields, self.object) };
    }
}

/// Reads the fields of an input object into `object`, of which one is `flattened` or not.
/// All of them are there unless an error is returned, and none is with one.
///
/// # Safety
///
/// `fields` is right about a struct that there is room for at `object`.
#[inline(always)]
unsafe fn read_whole(
    value: &mut Supplied<'_>,
    fields: &'static [ReadField],
    flattened: bool,
    type_name: ObjectName,
    object: *mut u8,
) -> Option<Box<InputErrorParts>> {
    if flattened {
        // SAFETY: as above.
        return unsafe { read_lent(value, fields, type_name, object) };
    }
    // SAFETY: as above.
    unsafe { read_all(value, fields, type_name, object) }
}

/// The same for an object with a flattened field. That one reads the whole object, so the
/// others leave their values in it.
///
/// # Safety
///
/// As above.
#[inline(never)]
unsafe fn read_lent(
    value: &Supplied<'_>,
    fields: &'static [ReadField],
    type_name: ObjectName,
    object: *mut u8,
) -> Option<Box<InputErrorParts>> {
    // SAFETY: as above.
    unsafe { read_all(&mut value.lend(), fields, type_name, object) }
}

/// Reads the fields into `object`, up to the first error. Without one all of them are
/// there, and with one none is.
///
/// This is on the stack once for each object in another one. So are [`read_into`],
/// [`read_behind`] and [`read_list`]: what only an error or few fields need is in
/// functions of its own, whose variables are not there while a field is read.
///
/// # Safety
///
/// `fields` is right about a struct that there is room for at `object`.
unsafe fn read_all(
    value: &mut Supplied<'_>,
    fields: &'static [ReadField],
    type_name: ObjectName,
    object: *mut u8,
) -> Option<Box<InputErrorParts>> {
    if !value.is_object() {
        return Some(value.unexpected(type_name.get()));
    }
    let mut order = InOrder::of(&value.from);
    let mut filled = Filled {
        object,
        fields: &[],
    };
    for (index, field) in fields.iter().enumerate() {
        let options = &field.options;
        let mut value = field.value(value, &mut order);
        let given = !matches!(value.from, Source::Absent);
        // SAFETY: `fields` is right, so there is room for the field, and nothing is
        // there yet, since each one is in there once.
        let at = unsafe { object.add(field.offset) };
        let read = match options.default {
            // SAFETY: as above, and the options are for the type of the field.
            Some(preset) if !given => unsafe {
                put_default(preset, &value, &fields[..=index], field, at, &mut filled)
            },
            // SAFETY: as above.
            _ => unsafe { read_one(field.ops.get(), at, &mut value) },
        };
        let error = match read {
            Some(error) => Some(field.wrong(error, type_name)),
            None => {
                filled.fields = &fields[..=index];
                match options.check {
                    // SAFETY: the field is there now, and nothing else uses it.
                    Some(check) => unsafe { field.checked(check, at, given, type_name) },
                    None => None,
                }
            }
        };
        if error.is_some() {
            // Before the error is returned: it would stay in memory if one of them panics
            // after that.
            drop(filled);
            return error;
        }
    }
    std::mem::forget(filled);
    None
}

impl ReadField {
    /// The value of this field in `object`, which `order` was made of.
    #[cfg_attr(not(unoptimized), inline(always))]
    fn value<'a, 'v>(&self, object: &'a mut Supplied<'v>, order: &mut InOrder<'v>) -> Supplied<'a> {
        match self.options.role {
            Role::Named => object.field_in_loop(self.name, order),
            Role::Flattened => object.lend(),
            Role::Skipped => object.part(Source::Absent),
        }
    }

    /// The error of the value of this field, as that of the object.
    #[cold]
    #[inline(never)]
    fn wrong(&self, error: Box<InputErrorParts>, object: ObjectName) -> Box<InputErrorParts> {
        let from = self.ops.get().name();
        self.refused(Refusal { error, from }, object)
    }

    /// The error of `check`, if there is one.
    ///
    /// # Safety
    ///
    /// The field is at `at`, `check` is for it, and nothing else uses it.
    #[inline(never)]
    unsafe fn checked(
        &self,
        check: Check,
        at: *mut u8,
        given: bool,
        object: ObjectName,
    ) -> Option<Box<InputErrorParts>> {
        // SAFETY: as above.
        let refusal = unsafe { check.of(at, given) }?;
        Some(self.refused(refusal, object))
    }

    #[cold]
    fn refused(&self, refusal: Refusal, object: ObjectName) -> Box<InputErrorParts> {
        let Refusal { error, from } = refusal;
        let name = (self.options.role == Role::Named).then_some(self.name);
        let mut error = error.in_object(name, from, object.get());
        if self.options.secret {
            error.hide_value();
        }
        error
    }
}

/// Puts the default of a field at `at`, and counts it. `value` is that of the field, which
/// is left out. Once the default is there, `filled` has `with_it`: the fields up to this one.
///
/// It is a function of its own to keep it out of the way of the fields that are given.
///
/// # Safety
///
/// `field` is right about its type, for which there is room at `at`, and it is the last one
/// of `with_it`, of which the others are there.
#[inline(never)]
unsafe fn put_default(
    preset: Preset,
    value: &Supplied<'_>,
    with_it: &'static [ReadField],
    field: &ReadField,
    at: *mut u8,
    filled: &mut Filled,
) -> Option<Box<InputErrorParts>> {
    let (ops, options) = (field.ops.get(), &field.options);
    let known = match options.role {
        // What is skipped is no input value.
        Role::Skipped => Some(0),
        _ => options.weight(),
    };
    // The only place that puts a default there, so this is where they all count.
    if known != Some(0)
        && let Err(error) = value.spend(known.unwrap_or(1))
    {
        return Some(error);
    }
    // SAFETY: as for this.
    unsafe { preset.write(at, ops.size) };
    filled.fields = with_it;
    if known.is_some() {
        return None;
    }
    // It took one that the default is there, and the rest is known now.
    // SAFETY: the field is there now, and nothing else uses it.
    let weight = unsafe { weight_at(ops, at) };
    value.spend(weight.saturating_sub(1)).err()
}

/// Room for values of one type, which are in there from the start on.
struct Room {
    start: *mut u8,
    /// How many are there. They are dropped with it.
    len: usize,
    /// For how many there is room.
    room: usize,
    ops: &'static ReadOps,
}

impl Room {
    const fn new(ops: &'static ReadOps) -> Self {
        Self {
            start: std::ptr::without_provenance_mut(ops.align),
            len: 0,
            room: 0,
            ops,
        }
    }

    /// Makes room for one more, and more than that if there are to be `all` of them.
    /// `false` if there cannot be.
    #[inline(never)]
    fn grow(&mut self, all: usize) -> bool {
        /// A list that takes no more than this many bytes gets them at once. For a
        /// longer one, whoever sent it has to send what is right first.
        const FIRST: usize = 1024;

        // Then they take no more than the values that they are read from, which are there. The
        // others have counted before, see `Supplied::spend_room`.
        let small = self.ops.size <= size_of::<Value>();
        let room = self
            .room
            .saturating_mul(2)
            .max(FIRST / self.ops.size.clamp(1, FIRST / 4))
            .max(if small { all } else { 0 })
            .min(all)
            .max(self.len + 1);
        let (Some(old), Some(new)) = (self.ops.layout(self.room), self.ops.layout(room)) else {
            return false;
        };
        if new.size() > 0 {
            // SAFETY: `new` does not have the size 0. If `old` has not either, there is
            // memory, which was allocated here with that layout, and the alignment of the
            // two is the same.
            let start = unsafe {
                if old.size() == 0 {
                    alloc::alloc(new)
                } else {
                    alloc::realloc(self.start, old, new.size())
                }
            };
            if start.is_null() {
                alloc::handle_alloc_error(new);
            }
            self.start = start;
        }
        self.room = room;
        true
    }

    /// Reads one more. It has counted with the list it is in, or as the list that is made
    /// around it, so the room for it has as well.
    // Always, as it is called for what is in another value: it would be on the stack once
    // more for each of them.
    #[inline(always)]
    fn read(&mut self, all: usize, value: &mut Supplied<'_>) -> Option<Box<InputErrorParts>> {
        if self.len == self.room && !self.grow(all) {
            return Some(too_many_items());
        }
        // SAFETY: there is room for one more after the `len` that are there, of the type
        // that `ops` is for.
        let error = unsafe {
            let at = self.start.add(self.len * self.ops.size);
            read_one(self.ops, at, value)
        };
        if error.is_none() {
            self.len += 1;
        }
        error
    }

    /// Reads the first of `values`, up to one that `read` leaves to [`read`](Self::read).
    /// Those that are in here are the first of them already.
    ///
    /// # Safety
    ///
    /// `read` is for the type of the values in here, and does what [`ReadRun`] says.
    #[inline(never)]
    unsafe fn read_run(&mut self, read: ReadRun, values: &[Value]) {
        while let Some(rest) = values.get(self.len..).filter(|rest| !rest.is_empty()) {
            if self.len == self.room && !self.grow(values.len()) {
                return;
            }
            let rest = rest.get(..self.room - self.len).unwrap_or(rest);
            // SAFETY: there is room for `rest` after the `len` that are there.
            let len = unsafe { read(self.start.add(self.len * self.ops.size), rest) };
            debug_assert!(len <= rest.len(), "it says that more are there than can be");
            // So many are there, as `read` says.
            self.len += len;
            if len < rest.len() {
                return;
            }
        }
    }

    /// Reads the first items of a list if there is a quicker way for them, and says how
    /// many there are to be.
    #[inline]
    fn start_with(&mut self, values: &[Value]) -> usize {
        if let How::Code { run: Some(run), .. } = self.ops.how {
            // SAFETY: `ops` is what `coded_of` made for the type of the values in here, with
            // the function that the `Reads` of the same type has.
            unsafe { self.read_run(run, values) };
        }
        values.len()
    }

    /// Makes an `Arc` of the only value at `to`.
    ///
    /// # Safety
    ///
    /// It is there, `make` is for an `Arc` of its type, `align` is that of its type, and
    /// there is room for the `Arc`.
    #[inline(never)]
    unsafe fn into_shared(
        mut self,
        make: unsafe fn(*mut u8, *const u8),
        align: Alignment,
        to: *mut u8,
    ) {
        self.len = 0;
        // SAFETY: the value is there, and this does not drop it any more. There is an
        // `Arc` of just that size and alignment around it then: `Alignment` has no value for
        // one that `into_arc` cannot do.
        unsafe { make(to, into_arc(self.start, self.ops.size, align)) };
    }

    /// The first of them, all of which are someone else's from now on, as is the
    /// memory.
    fn into_start(self) -> *mut u8 {
        ManuallyDrop::new(self).start
    }
}

#[cold]
#[inline(never)]
fn too_many_items() -> Box<InputErrorParts> {
    InputErrorParts::new("There are too many items.".to_owned(), None)
}

impl Drop for Room {
    fn drop(&mut self) {
        // SAFETY: there are `len` of them in memory that was allocated here for `room`, and
        // neither is used again.
        unsafe {
            let _memory = Memory {
                of: self.ops,
                start: self.start,
                room: self.room,
            };
            self.ops.drop_all(self.start, self.len);
        }
    }
}

impl ReadOps {
    /// The name of the type.
    fn name(&'static self) -> Cow<'static, str> {
        match self.how {
            How::Code { qualified, .. } => match qualified() {
                Cow::Borrowed(name) => Cow::Borrowed(name.strip_suffix('!').unwrap_or(name)),
                Cow::Owned(mut name) => {
                    if name.ends_with('!') {
                        name.pop();
                    }
                    Cow::Owned(name)
                }
            },
            How::Object { name, .. } => name.get(),
            How::Enum(head) => head.get().name.get(),
            How::Nullable { inner, .. } | How::Boxed(inner) | How::Shared { inner, .. } => {
                inner.get().name()
            }
            How::List { inner, .. } => Cow::Owned(format!("[{}]", inner.get().qualified())),
        }
    }

    /// The same, with a `!` at the end if it is not nullable.
    fn qualified(&'static self) -> Text {
        match self.how {
            How::Code { qualified, .. } => qualified(),
            How::Nullable { inner, .. } => inner.get().name(),
            How::Boxed(inner) | How::Shared { inner, .. } => inner.get().qualified(),
            How::Object { .. } | How::Enum(_) | How::List { .. } => {
                Cow::Owned(format!("{}!", self.name()))
            }
        }
    }
}

/// [`read_into`], without a call of it for a scalar, as nearly every value is.
///
/// # Safety
///
/// As for [`read_into`].
// Always, as for `Room::read`.
#[inline(always)]
pub(super) unsafe fn read_one(
    ops: &'static ReadOps,
    to: *mut u8,
    value: &mut Supplied<'_>,
) -> Option<Box<InputErrorParts>> {
    if let How::Code { read, .. } = ops.how {
        // SAFETY: as above, and `coded_of` has the function from the type of `ops`.
        return unsafe { read(to, value) };
    }
    // SAFETY: as above.
    unsafe { read_into(ops, to, value) }
}

/// Reads a value into `to`. It is there unless an error is returned.
///
/// # Safety
///
/// There is room for a value of the type of `ops`.
unsafe fn read_into(
    ops: &'static ReadOps,
    to: *mut u8,
    value: &mut Supplied<'_>,
) -> Option<Box<InputErrorParts>> {
    // An `Option` has room for what it is of. That is there then, and `some` turns it into
    // the `Option`.
    let (ops, some) = match &ops.how {
        How::Nullable {
            inner, none, some, ..
        } => {
            if value.is_null() {
                // SAFETY: as above. A `None` has nothing in it that cannot be copied.
                unsafe { none.copy_to_nonoverlapping(to, ops.size) };
                return None;
            }
            (inner.get(), *some)
        }
        _ => (ops, None),
    };
    // SAFETY: there is room for a value of the type of these `ops`, also if they are of
    // what is in an `Option`, and what is in them was made for that type.
    let error = unsafe {
        match &ops.how {
            How::Code { read, .. } => read(to, value),
            // The fields are those of the type, as `ReadTable` says.
            How::Object {
                fields,
                flattened,
                name,
                ..
            } => read_whole(value, fields, *flattened, *name, to),
            How::Enum(head) => read_enum(head.get(), to, value),
            // An `Option` in another one.
            How::Nullable { .. } => read_into(ops, to, value),
            How::Boxed(_) | How::Shared { .. } => read_behind(ops, to, value),
            How::List { .. } => read_list(ops, to, value),
        }
    };
    if let Some(some) = some
        && error.is_none()
    {
        // SAFETY: the value is there.
        unsafe { some(to) };
    }
    error
}

/// Reads what a `Box` or an `Arc` is of, and nothing for any other type.
///
/// # Safety
///
/// As for [`read_into`].
#[inline(never)]
unsafe fn read_behind(
    ops: &'static ReadOps,
    to: *mut u8,
    value: &mut Supplied<'_>,
) -> Option<Box<InputErrorParts>> {
    let (inner, make) = match ops.how {
        How::Boxed(inner) => (inner, None),
        How::Shared {
            inner, make, align, ..
        } => (inner, Some((make, align))),
        _ => return Some(value.unexpected(ops.name())),
    };
    let mut room = Room::new(inner.get());
    let error = match value.spend_room(room.ops.size, 1) {
        None => room.read(1, value),
        refused => refused,
    };
    if error.is_some() {
        // As in `read_all`.
        drop(room);
        return error;
    }
    match make {
        // SAFETY: a `Box` is a pointer to a value in memory of the global allocator
        // with the layout of the value, which is what is in `room`.
        None => unsafe { to.cast::<*mut u8>().write(room.into_start()) },
        // SAFETY: the value is there, `to` has room for the `Arc`, and `make` and `align` are
        // for the type of it.
        Some((make, align)) => unsafe { room.into_shared(make, align, to) },
    }
    None
}

/// Reads a list, and nothing for any other type. A value that is neither a list nor null
/// stands for a list of one.
///
/// # Safety
///
/// As for [`read_into`].
#[inline(never)]
unsafe fn read_list(
    ops: &'static ReadOps,
    to: *mut u8,
    value: &mut Supplied<'_>,
) -> Option<Box<InputErrorParts>> {
    let How::List { inner, make, .. } = ops.how else {
        return Some(value.unexpected(ops.name()));
    };
    let mut items = Room::new(inner.get());
    // For all of them at once, as they may take a lot more than what they are read from.
    if items.ops.size > SMALL_ROOM
        && let Some(error) = value.spend_room(items.ops.size, value.items())
    {
        return Some(error);
    }
    let all = match &value.from {
        Source::Lent(Value::List(values)) => Some(items.start_with(values)),
        Source::Owned(Value::List(values)) => Some(items.start_with(values)),
        Source::WrittenList(values, _) => Some(values.len()),
        Source::Json(node) if node.is_list() => {
            // Each item is taken from these, and not from the list again.
            let list = node.items();
            let len = list.len();
            value.from = Source::JsonItems(list);
            Some(len)
        }
        _ if value.is_null() => return Some(value.unexpected(ops.name())),
        _ => None,
    };
    let error = match all {
        None => match value.spend_list_of_one() {
            Ok(_) => {
                let error = items.read(1, value);
                error.map(|error| wrong_item(error, None, ops))
            }
            Err(error) => Some(error),
        },
        Some(all) => loop {
            // Each one is there after a round.
            let index = items.len;
            let Some(mut item) = item_of(value, index) else {
                break None;
            };
            if let Some(error) = items.read(all, &mut item) {
                break Some(wrong_item(error, Some(index), ops));
            }
        },
    };
    if error.is_some() {
        // As in `read_all`.
        drop(items);
        return error;
    }
    let (len, room) = (items.len, items.room);
    // SAFETY: `len` items are there, in memory for `room` of them, and `make` is for
    // their type.
    unsafe { make(to, items.into_start(), len, room) };
    None
}

/// The item of a list that is to be read next. What was owned is taken out of the list.
#[inline]
fn item_of<'a>(list: &'a mut Supplied<'_>, index: usize) -> Option<Supplied<'a>> {
    let (values, charged) = (list.values(), list.charged());
    let from = match &mut list.from {
        Source::Lent(Value::List(values)) => Source::Lent(values.get(index)?),
        Source::Owned(Value::List(values)) => Source::Owned(std::mem::take(values.get_mut(index)?)),
        Source::WrittenList(values, env) => Source::written_item(values.get(index)?, env),
        Source::JsonItems(items) => Source::Json(items.next()?),
        _ => return None,
    };
    Some(Supplied::new(from, values, charged))
}

/// The error of an item, as that of the list with the type of `ops`.
#[cold]
#[inline(never)]
fn wrong_item(
    error: Box<InputErrorParts>,
    index: Option<usize>,
    ops: &'static ReadOps,
) -> Box<InputErrorParts> {
    let item = match ops.how {
        How::List { inner, .. } => inner.get().name(),
        _ => Cow::Borrowed(""),
    };
    error.in_list(index, item, ops.name())
}

/// The value of what is at `at`, or the first error.
///
/// # Safety
///
/// A value of the type of `ops` is there.
unsafe fn write_from(ops: &'static ReadOps, at: *const u8) -> crate::Result<Value> {
    // SAFETY: each step gets the address of what is in the value that is there, and
    // goes on with the type of it.
    unsafe {
        match ops.how {
            How::Code { write, .. } => write(at),
            How::Object { fields, .. } => write_all(at, fields),
            How::Enum(head) => Ok(super::enum_name_value(head.get().name_at(at))),
            How::Nullable { inner, step, .. } => {
                let at = step(at);
                if at.is_null() {
                    return Ok(Value::Null);
                }
                write_from(inner.get(), at)
            }
            How::Boxed(inner) => write_from(inner.get(), at.cast::<*const u8>().read()),
            How::Shared { inner, step, .. } => write_from(inner.get(), step(at)),
            How::List { inner, items, .. } => {
                let (inner, items) = (inner.get(), items(at));
                (0..items.len())
                    .map(|index| write_from(inner, items.cast::<u8>().add(index * inner.size)))
                    .collect::<crate::Result<_>>()
                    .map(Value::List)
            }
        }
    }
}

/// How many input values the value at `at` counts for, as the same one from a request does.
/// It is not made for this, unless a type with code of its own has memory of its own.
///
/// # Safety
///
/// As for [`write_from`].
unsafe fn weight_at(ops: &'static ReadOps, at: *const u8) -> usize {
    // SAFETY: as in `write_from`.
    unsafe {
        match ops.how {
            How::Code { write, .. } => match ops.gone {
                Gone::Nothing => 1,
                Gone::By(_) | Gone::Within => write(at).map_or(1, |value| weight(&value)),
            },
            How::Enum(_) => 1,
            How::Object { fields, .. } => {
                let of_field = |field: &'static ReadField| {
                    let at = at.add(field.offset);
                    match field.options.role {
                        // The name counts as well.
                        Role::Named => 1 + weight_at(field.ops.get(), at),
                        Role::Flattened => weight_at(field.ops.get(), at).saturating_sub(1),
                        Role::Skipped => 0,
                    }
                };
                1 + fields.iter().map(of_field).sum::<usize>()
            }
            How::Nullable { inner, step, .. } => {
                let at = step(at);
                if at.is_null() {
                    return 1;
                }
                weight_at(inner.get(), at)
            }
            How::Boxed(inner) => weight_behind(inner.get(), at.cast::<*const u8>().read()),
            How::Shared { inner, step, .. } => weight_behind(inner.get(), step(at)),
            How::List { inner, items, .. } => {
                let (inner, items) = (inner.get(), items(at));
                let of_item =
                    |index| weight_behind(inner, items.cast::<u8>().add(index * inner.size));
                1 + (0..items.len()).map(of_item).sum::<usize>()
            }
        }
    }
}

/// The same for one that has memory of its own: no less than that takes, as all fields of it
/// have counted already.
///
/// # Safety
///
/// As for [`write_from`].
unsafe fn weight_behind(ops: &'static ReadOps, at: *const u8) -> usize {
    // SAFETY: as above.
    unsafe { weight_at(ops, at) }.max(1 + room_weight(ops.size, 1))
}

/// Reads a value whose type has a [`Reads`].
#[inline]
pub(crate) fn read<T: InputType>(value: &mut Supplied<'_>) -> Result<T, Box<InputErrorParts>> {
    let mut room = MaybeUninit::<T>::uninit();
    // SAFETY: there is room for a `T`.
    match unsafe { read_into(ops_of::<T>().get(), room.as_mut_ptr().cast(), value) } {
        // SAFETY: there was no error, so it is there.
        None => Ok(unsafe { room.assume_init() }),
        Some(error) => Err(error),
    }
}

/// The value of one whose type has a [`Reads`].
#[inline]
pub(crate) fn write<T: InputType>(value: &T) -> crate::Result<Value> {
    // SAFETY: a `T` is there.
    unsafe { write_from(ops_of::<T>().get(), std::ptr::from_ref(value).cast()) }
}

/// The value of an input object, or the first error.
#[doc(hidden)]
pub fn write_object<S: ReadFields>(object: &S) -> crate::Result<Value> {
    let fields = const { S::FIELDS.entries().fields };
    // SAFETY: `S::FIELDS` is right about `S`.
    unsafe { write_all(std::ptr::from_ref(object).cast(), fields) }
}

/// # Safety
///
/// `fields` is right about what is at `object`.
unsafe fn write_all(object: *const u8, fields: &'static [ReadField]) -> crate::Result<Value> {
    let mut values = IndexMap::with_capacity_and_hasher(fields.len(), Default::default());
    for field in fields {
        let role = field.options.role;
        if role == Role::Skipped {
            continue;
        }
        // SAFETY: as above, so the field is there.
        let value = unsafe { write_from(field.ops.get(), object.add(field.offset)) }?;
        match (role, value) {
            (Role::Flattened, Value::Object(more)) => values.extend(more),
            (Role::Flattened, _) => {}
            (_, value) => {
                values.insert(Name::new(field.name), value);
            }
        }
    }
    Ok(Value::Object(values))
}

/// What `InputType::parse` returns for what `InputType::read_value` does.
#[doc(hidden)]
#[inline]
pub fn from_read<T>(value: Result<T, Box<InputErrorParts>>) -> InputValueResult<T> {
    value.map_err(InputValueError::from_parts)
}

/// What the validator of an input object says.
#[doc(hidden)]
pub fn rejected<T>(result: Result<(), InputValueError<T>>) -> Option<Box<InputErrorParts>> {
    result.err().map(|error| error.parts)
}
