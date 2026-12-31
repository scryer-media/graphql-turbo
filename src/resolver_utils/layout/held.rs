// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The fields that an object holds, and how a value is shown from where it is.

#[cfg(feature = "resolvers")]
use std::mem::offset_of;
use std::{
    marker::PhantomData,
    mem::{ManuallyDrop, MaybeUninit},
    sync::Arc,
};

#[cfg(feature = "resolvers")]
use graphql_turbo_value::__private::Spot;

#[cfg(feature = "resolvers")]
use super::super::{
    Leaf,
    output::{signed_fits, unsigned_fits},
};
use super::{AnyType, HeldFields, HeldPlaces, Known, PACKED, Placed, enums::EnumHead};
use crate::{
    ID, Output, OutputType, ScalarType,
    registry::{FieldExtra, Kept, ObjectDesc, ObjectFields, Texts, TypeKind, TypeRef, TypeTable},
    resolver_utils::{ObjectName, ObjectTable, View, output::Viewed},
};
#[cfg(feature = "resolvers")]
use crate::{
    JsonWriter, ObjectType, TypeName, Value,
    connection::{Connection, ConnectionNameType, CursorType, Edge, EdgeNameType},
    types::connection::NodesFieldSwitcherSealed,
};

/// A field that an object holds. It says nothing about any struct until it is in a
/// [`Fields`].
#[doc(hidden)]
#[derive(Clone, Copy)]
pub struct HeldField {
    look: Kept<Look>,
    offset: u32,
    /// That of the `look`, which is not loaded for most values then.
    comes: Comes,
}

impl HeldField {
    /// A field of `S` that is `offset` bytes into it.
    #[cfg(feature = "resolvers")]
    const fn within<S>(look: &'static Look, offset: usize) -> Self {
        assert!(offset <= size_of::<S>());
        Self {
            look: Kept::new(look),
            offset: offset_in::<S>(offset),
            comes: look.comes,
        }
    }
}

/// The offset of a field of `S`, in half of a word.
const fn offset_in<S>(offset: usize) -> u32 {
    assert!(
        size_of::<S>() as u64 <= u32::MAX as u64,
        "an object may not have more than 4 GB"
    );
    offset as u32
}

/// The fields that an object holds.
#[doc(hidden)]
#[derive(Clone, Copy)]
pub struct HeldColumns {
    fields: &'static [HeldField],
    /// Their names and descriptions, as in [`Columns`](crate::registry::Columns).
    texts: &'static str,
    /// What some have beside that, each with the index of the one it is for.
    more: &'static [(usize, FieldExtra)],
}

impl HeldColumns {
    pub(in crate::resolver_utils) const NONE: Self = Self::new(&[], "", &[]);

    pub const fn new(
        fields: &'static [HeldField],
        texts: &'static str,
        more: &'static [(usize, FieldExtra)],
    ) -> Self {
        Self {
            fields,
            texts,
            more,
        }
    }

    pub(crate) const fn len(&self) -> usize {
        self.fields.len()
    }

    /// The names of the fields.
    pub(in crate::resolver_utils) fn names(&self) -> impl Iterator<Item = &'static str> {
        let names = Texts(self.texts).step_by(2);
        names.zip(self.fields).map(|(name, _)| name)
    }

    /// The name and the description of each, its type, and what most do not have.
    pub(crate) fn describe(
        self,
    ) -> impl Iterator<Item = ([&'static str; 2], AnyType, Option<&'static FieldExtra>)> {
        let mut texts = Texts(self.texts);
        let mut more = self.more.iter().peekable();
        self.fields.iter().enumerate().map(move |(index, field)| {
            let texts = [(); 2].map(|()| texts.next().unwrap_or_default());
            let extra = more.next_if(|(of, _)| *of == index);
            (
                texts,
                AnyType::Shown(field.look.get().way),
                extra.map(|(_, extra)| extra),
            )
        })
    }
}

/// The fields at `places` of the struct at `object`.
///
/// It does not compile in a constant if one is in a packed struct, whose fields cannot
/// be borrowed. A struct that is packed to `n` is aligned to `n` at most, and a field in
/// it is where it should be unless its type is aligned to more than `n`. So all fields
/// are where they should be if the struct is aligned to as much as each of them.
///
/// # Safety
///
/// `P` has nothing but the places of fields of the struct at `object`, which there is
/// room for.
#[doc(hidden)]
pub const unsafe fn held_fields<S, P: HeldPlaces, const N: usize>(
    object: *const S,
    places: P,
) -> [HeldField; N] {
    assert!(size_of::<P>() == size_of::<[*const u8; N]>());
    let mut fields = [HeldField {
        look: Kept::new(Look::NONE),
        offset: offset_in::<S>(0),
        comes: Look::NONE.comes,
    }; N];
    let places = ManuallyDrop::new(places);
    // SAFETY: the size of `P` is that of as many places, and there is nothing else in it.
    let places = unsafe { &*(&raw const places as *const [*const u8; N]) };
    // SAFETY: as the caller says.
    unsafe {
        place_held(
            &mut fields,
            P::OF,
            places,
            object as *const u8,
            align_of::<S>(),
        )
    };
    fields
}

/// Not for each struct: the compiler would go through its types at each step. It has to do
/// these steps itself for every field, which take it as long as some lines of code do, and
/// a call as long as several. So there is only the one call.
///
/// # Safety
///
/// The `places` are in the struct at `object`.
const unsafe fn place_held(
    fields: &mut [HeldField],
    of: Placed<&'static Look>,
    places: &[*const u8],
    object: *const u8,
    align: usize,
) {
    let mut done = 0;
    let mut of = &of;
    loop {
        let (looks, mut index) = (of.each, 0);
        while index < looks.len() {
            let look = looks[index];
            if look.align > align {
                panic!("{}", PACKED);
            }
            fields[done].look = Kept::new(look);
            fields[done].comes = look.comes;
            // `offset_in` has looked at the size of the struct.
            // SAFETY: as above.
            fields[done].offset = unsafe { places[done].offset_from(object) } as u32;
            index += 1;
            done += 1;
        }
        of = match of.next {
            Some(next) => next,
            None => break,
        };
    }
    assert!(done == fields.len(), "there are more places than types");
}

/// How values of the type `T` are shown, for the functions here that all types
/// share. It is known only for a type with a size.
///
/// What is in it can only be made here, so it is right about `T`.
#[doc(hidden)]
pub struct Shows<T: ?Sized> {
    way: Way,
    of: PhantomData<fn(&mut T)>,
}

/// The way from the address of a value to its view.
///
/// A wrapper is a step of it. So there is no code for `Option<T>` or `Vec<T>` but the
/// function of the standard library that gives access to what is in there.
#[derive(Clone, Copy)]
pub(crate) enum Way {
    /// [`Output::view`], what the value is if it can be read without that, and what the
    /// type is in the schema.
    Code(ViewAt, Direct, TypeRef),
    /// The first two only, for a type that says so itself.
    Coded(ViewAt, Direct),
    /// A `str` itself, to which a pointer is two words.
    Str,
    /// A reference to one, as a `&str` is, and what the type is in the schema.
    Text(TypeRef),
    /// The type says nothing, so [`Output::view`] is to be asked.
    Unknown,
    /// An object that only holds its fields.
    Object(Table),
    /// An enum with a table.
    Enum(Kept<EnumHead>),
    /// `Option::as_ref`, and the way of what may be in there.
    Nullable(Step, Kept<Way>),
    /// `Arc::deref`, or another function from a reference to one, and the way from
    /// there.
    Through(Step, Kept<Way>),
    /// A reference or a `Box` is there, whose layout is that of a pointer.
    Behind(Kept<Way>),
    /// `Vec::as_slice`, and what the items are.
    List(SliceAt, Kept<Item>),
}

/// What a value is, for those that are read from where they are without a view. The type
/// says it in [`ScalarType::SHOWN`], where it cannot say what is not so.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Direct {
    Bool,
    I8,
    I16,
    I32,
    I64,
    Isize,
    U8,
    U16,
    U32,
    U64,
    Usize,
    F32,
    F64,
    String,
    Id,
    /// It is none of these, so there is no more than its view.
    ByView,
}

/// What a value of the type `T` is, if the library can read it without code for `T`.
///
/// It is made here for each type that it is known of, and for no other.
#[doc(hidden)]
pub struct Shown<T: ?Sized> {
    direct: Direct,
    of: PhantomData<fn(&mut T)>,
}

impl<T: ?Sized> Shown<T> {
    /// It has a view, as any type does.
    pub const BY_VIEW: Self = Self {
        direct: Direct::ByView,
        of: PhantomData,
    };
}

macro_rules! shown {
    ($($ty:ty => $direct:expr;)*) => {$(
        impl Shown<$ty> {
            pub(crate) const DIRECT: Self = Self {
                direct: $direct,
                of: PhantomData,
            };
        }
    )*};
}

shown! {
    bool => Direct::Bool;
    i8 => Direct::I8;
    i16 => Direct::I16;
    i32 => Direct::I32;
    i64 => Direct::I64;
    isize => Direct::Isize;
    u8 => Direct::U8;
    u16 => Direct::U16;
    u32 => Direct::U32;
    u64 => Direct::U64;
    usize => Direct::Usize;
    f32 => Direct::F32;
    f64 => Direct::F64;
    String => Direct::String;
    ID => Direct::Id;
}

/// What a [`Way`] comes to, so that it is not gone through for the usual ones.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Comes {
    /// What is there. [`Direct::ByView`] if the way is to be gone.
    direct: Direct,
    /// The way is a [`Way::Nullable`], and the `direct` is what may be in there.
    in_option: bool,
    shape: Shape,
}

impl Comes {
    const fn of(way: &Way) -> Self {
        let shape = Shape::of(way);
        if let Way::Nullable(_, inner) = *way {
            let direct = Direct::of(inner.get());
            if !matches!(direct, Direct::ByView) {
                return Self {
                    direct,
                    in_option: true,
                    shape,
                };
            }
        }
        Self {
            direct: Direct::of(way),
            in_option: false,
            shape,
        }
    }
}

/// What the text of a value is like, for who wants to write many at once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::resolver_utils) enum Shape {
    /// A number, a boolean or `null`.
    Number,
    /// A string or `null`.
    Text,
    /// Only the view of it tells.
    Other,
}

impl Shape {
    const fn of(way: &Way) -> Self {
        match *way {
            Way::Code(_, direct, _) | Way::Coded(_, direct) => direct.shape(),
            Way::Enum(_) | Way::Text(_) => Self::Text,
            Way::Nullable(_, inner) | Way::Through(_, inner) | Way::Behind(inner) => {
                Self::of(inner.get())
            }
            Way::Str | Way::Unknown | Way::Object(_) | Way::List(..) => Self::Other,
        }
    }
}

impl Direct {
    /// What is where the `way` starts.
    const fn of(way: &Way) -> Self {
        match *way {
            Way::Code(_, direct, _) | Way::Coded(_, direct) => direct,
            Way::Str
            | Way::Text(_)
            | Way::Enum(_)
            | Way::Unknown
            | Way::Object(_)
            | Way::Nullable(..)
            | Way::Through(..)
            | Way::Behind(_)
            | Way::List(..) => Self::ByView,
        }
    }

    const fn shape(self) -> Shape {
        match self {
            Self::Bool
            | Self::I8
            | Self::I16
            | Self::I32
            | Self::I64
            | Self::Isize
            | Self::U8
            | Self::U16
            | Self::U32
            | Self::U64
            | Self::Usize
            | Self::F32
            | Self::F64 => Shape::Number,
            Self::String | Self::Id => Shape::Text,
            Self::ByView => Shape::Other,
        }
    }

    /// Writes the value at `at`. There is none if it is [`Direct::ByView`], or if an `Int`
    /// or a `Float` cannot be it, where `long` is whether an `Int` may have 64 bits.
    ///
    /// All integers come together at the end, and so do floats and both kinds of text, as the
    /// code to write one is not to be there for each type.
    ///
    /// # Safety
    ///
    /// There is a value of the type that this names, and it does not change meanwhile.
    #[cfg(feature = "resolvers")]
    #[inline(always)]
    unsafe fn write<S: Spot>(self, at: *const u8, long: bool, spot: S) -> S::Put {
        let text = 'text: {
            let value: f64 = 'float: {
                let value: u64 = 'unsigned: {
                    // SAFETY: as above, and a value is aligned as its type is. The numbers are
                    // copied, and the text is not kept.
                    let value: i64 = unsafe {
                        match self {
                            Self::Bool => return spot.bool(at.cast::<bool>().read()),
                            Self::I8 => at.cast::<i8>().read().into(),
                            Self::I16 => at.cast::<i16>().read().into(),
                            Self::I32 => at.cast::<i32>().read().into(),
                            Self::I64 => {
                                let value = at.cast::<i64>().read();
                                if !long && !signed_fits(value) {
                                    return spot.none();
                                }
                                value
                            }
                            Self::Isize => {
                                let value = at.cast::<isize>().read() as i64;
                                if !long && !signed_fits(value) {
                                    return spot.none();
                                }
                                value
                            }
                            Self::U8 => break 'unsigned at.cast::<u8>().read().into(),
                            Self::U16 => break 'unsigned at.cast::<u16>().read().into(),
                            Self::U32 => {
                                let value = at.cast::<u32>().read().into();
                                if !long && !unsigned_fits(value) {
                                    return spot.none();
                                }
                                break 'unsigned value;
                            }
                            Self::U64 => {
                                let value = at.cast::<u64>().read();
                                if !long && !unsigned_fits(value) {
                                    return spot.none();
                                }
                                break 'unsigned value;
                            }
                            Self::Usize => {
                                let value = at.cast::<usize>().read() as u64;
                                if !long && !unsigned_fits(value) {
                                    return spot.none();
                                }
                                break 'unsigned value;
                            }
                            Self::F32 => break 'float at.cast::<f32>().read().into(),
                            Self::F64 => break 'float at.cast::<f64>().read(),
                            Self::String => break 'text string_at(at),
                            Self::Id => break 'text id_at(at),
                            Self::ByView => return spot.none(),
                        }
                    };
                    match u64::try_from(value) {
                        Ok(value) => value,
                        Err(_) => return spot.int(value),
                    }
                };
                return spot.uint(value);
            };
            return spot.float(value);
        };
        spot.string(text)
    }
}

/// The text of the `String` at `at`.
///
/// # Safety
///
/// There is one, for `'a`, and it does not change.
#[cfg(feature = "resolvers")]
#[inline(always)]
unsafe fn string_at<'a>(at: *const u8) -> &'a str {
    // SAFETY: as above.
    unsafe { (*at.cast::<String>()).as_str() }
}

/// The same for an [`ID`].
///
/// # Safety
///
/// As above.
#[cfg(feature = "resolvers")]
#[inline(always)]
unsafe fn id_at<'a>(at: *const u8) -> &'a str {
    // SAFETY: as above.
    unsafe { (*at.cast::<ID>()).0.as_str() }
}

/// Writes the value that is at the end of `way`, from `at` on. There is none if it has to
/// be asked for its view.
///
/// # Safety
///
/// As for [`view_at`], for the way of the type of the value.
#[cfg(feature = "resolvers")]
#[inline(never)]
unsafe fn write_through<S: Spot>(
    mut at: *const u8,
    mut way: &'static Way,
    long: bool,
    spot: S,
) -> S::Put {
    loop {
        // SAFETY: as in `view_through`: `at` is where a value of the type of `way` is, and
        // all of it is there for as long as the first one is.
        way = unsafe {
            match way {
                Way::Nullable(step, inner) => {
                    at = step(at);
                    if at.is_null() {
                        return spot.null();
                    }
                    inner.get()
                }
                Way::Through(step, inner) => {
                    at = step(at);
                    inner.get()
                }
                Way::Behind(inner) => {
                    at = at.cast::<*const u8>().read();
                    inner.get()
                }
                Way::Code(_, direct, _) | Way::Coded(_, direct) => {
                    return direct.write(at, long, spot);
                }
                Way::Enum(head) => return spot.string(head.get().name_at(at)),
                Way::Text(_) => return spot.string(at.cast::<&str>().read()),
                Way::Str | Way::Unknown | Way::Object(_) | Way::List(..) => {
                    return spot.none();
                }
            }
        };
    }
}

/// A `fn(&A) -> &B` or a `fn(&A) -> Option<&B>`.
pub(super) type Step = unsafe fn(*const u8) -> *const u8;
/// A `fn(&A) -> &[B]`. The length is that of the items, not of bytes.
pub(super) type SliceAt = unsafe fn(*const u8) -> *const [u8];

impl<T: ?Sized> Shows<T> {
    pub const UNKNOWN: Self = Self::by(Way::Unknown);

    pub(super) const fn by(way: Way) -> Self {
        Self {
            way,
            of: PhantomData,
        }
    }

    /// A step before `way`, unless that is `Unknown`, or of a type without a size: then
    /// the pointer to it is another one.
    const fn before(way: &'static Way, step: Option<Step>) -> Self {
        Self::by(match (way, step) {
            (Way::Unknown | Way::Str, _) => Way::Unknown,
            (way, Some(step)) => Way::Through(step, Kept::new(way)),
            (way, None) => Way::Behind(Kept::new(way)),
        })
    }
}

impl<T: Output> Shows<T> {
    /// By its `view`.
    #[must_use]
    pub const fn coded() -> Self {
        Self::by(Way::Coded(ViewOf::<T>::AT, Direct::ByView))
    }
}

impl<T: Output + ScalarType> Shows<T> {
    /// The same for a scalar, which may be read without that.
    #[must_use]
    pub const fn scalar() -> Self {
        Self::by(Way::Coded(ViewOf::<T>::AT, T::SHOWN.direct))
    }
}

impl Shows<str> {
    pub(crate) const fn text() -> Self {
        Self::by(Way::Str)
    }
}

/// The way of a type that may have no size, and is not known then.
const fn any_way_of<T: OutputType + ?Sized>() -> Way {
    match T::SHOWS.way {
        Way::Coded(view, direct) => with_ref::<T>(view, direct),
        way => way,
    }
}

/// A function, as the compiler makes the constants of a branch that it does not take, but
/// not those of a function that is not called.
const fn with_ref<T: OutputType + ?Sized>(view: ViewAt, direct: Direct) -> Way {
    Way::Code(view, direct, T::TYPE_REF)
}

const fn text_ref<T: OutputType + ?Sized>() -> Way {
    Way::Text(T::TYPE_REF)
}

const fn asked<T: OutputType>() -> Way {
    Way::Code(ViewOf::<T>::AT, Direct::ByView, T::TYPE_REF)
}

/// The way of a type with a size, which is always known.
pub(super) const fn way_of<T: OutputType>() -> Way {
    match T::SHOWS.way {
        Way::Coded(view, direct) => with_ref::<T>(view, direct),
        Way::Unknown => asked::<T>(),
        way => way,
    }
}

/// A [`HeldHead`], which may lead to a type that leads to it again. See
/// [`TypeRef`].
#[derive(Clone, Copy)]
pub(crate) struct Table(Kept<HeldHead>);

impl Table {
    pub(super) const fn get(self) -> &'static HeldHead {
        self.0.get()
    }
}

/// Everything there is to know of an object type that only holds its fields: one table
/// for its values and for the schema.
///
/// It is for a `static`, which gives the address of itself. The object is not in the type
/// of it: the compiler goes through all parts of every type that a `static` has.
#[doc(hidden)]
pub struct HeldTable<const N: usize> {
    pub(super) head: Sealed<HeldHead, { words::<HeldHead>() }, { align_of::<HeldHead>() }>,
    pub(super) fields: [HeldField; N],
}

/// A `T` in as many words as it has.
///
/// The compiler asks of the type of each constant and static whether something in it can
/// change after all. It goes through all parts of the type for that, and does so again
/// each time, since it does not keep the answer for a type with a `&'static` in it. That
/// was a fifth of what a small type of the derive macros took. Here it finds nothing to
/// go through.
///
/// `ALIGN` is the alignment of `T`, which can be more than that of a word: a `u64` has 8
/// on ARM with 32 bits.
#[repr(C)]
pub(super) struct Sealed<T, const WORDS: usize, const ALIGN: usize>
where
    Align<ALIGN>: Aligned,
{
    align: [<Align<ALIGN> as Aligned>::Unit; 0],
    words: [MaybeUninit<*const u8>; WORDS],
    of: PhantomData<fn() -> T>,
}

/// How many words a `T` has. [`Sealed`] does not compile if there is something left over.
pub(super) const fn words<T>() -> usize {
    size_of::<T>() / size_of::<*const u8>()
}

/// An alignment that a [`Sealed`] can have.
pub(super) struct Align<const ALIGN: usize>;

/// No `[T; 0]` in its place: the compiler would go through all parts of `T`.
pub(super) trait Aligned {
    type Unit: Copy;
}

/// Not a `u32` or a `u64`, whose alignment is another one on some targets.
#[derive(Clone, Copy)]
#[repr(align(4))]
pub(super) struct By4;

/// See [`By4`].
#[derive(Clone, Copy)]
#[repr(align(8))]
pub(super) struct By8;

impl Aligned for Align<4> {
    type Unit = By4;
}

impl Aligned for Align<8> {
    type Unit = By8;
}

impl<T, const WORDS: usize, const ALIGN: usize> Sealed<T, WORDS, ALIGN>
where
    Align<ALIGN>: Aligned,
{
    const FITS: () = {
        // The words alone, so that none of the bytes of a `T` is where `Self` has none.
        assert!(size_of::<T>() == WORDS * size_of::<*const u8>());
        assert!(size_of::<T>() == size_of::<Self>());
        assert!(align_of::<T>() == align_of::<Self>());
        assert!(!std::mem::needs_drop::<T>());
    };

    pub(super) const fn new(value: T) -> Self {
        // Not `transmute_copy`, which takes the compiler many more steps.
        union Both<T, U: Copy> {
            value: ManuallyDrop<T>,
            words: U,
        }
        const { Self::FITS };
        let both = Both {
            value: ManuallyDrop::new(value),
        };
        // SAFETY: the words are as large as the `T`, and any bytes are words that may have no
        // value. They keep what a pointer in them may be used for, which starts where a word
        // does.
        let words = unsafe { both.words };
        Self {
            align: [],
            words,
            of: PhantomData,
        }
    }

    /// For a `Sealed` that is not there yet, whose address is known.
    pub(super) const fn get(&self) -> &T {
        const { Self::FITS };
        // SAFETY: there is a `T` in the words, which are all of `self`, and `self` has the
        // alignment of a `T`.
        unsafe { &*(&raw const *self as *const T) }
    }

    pub(super) const fn all(of: &[Self]) -> &[T] {
        const { Self::FITS };
        // SAFETY: as above, for each of them. They have the size of a `T`, so each is where
        // the slice has it.
        unsafe { std::slice::from_raw_parts(of.as_ptr().cast::<T>(), of.len()) }
    }
}

impl<T: Copy, const WORDS: usize, const ALIGN: usize> Clone for Sealed<T, WORDS, ALIGN>
where
    Align<ALIGN>: Aligned,
{
    fn clone(&self) -> Self {
        *self
    }
}

impl<T: Copy, const WORDS: usize, const ALIGN: usize> Copy for Sealed<T, WORDS, ALIGN> where
    Align<ALIGN>: Aligned
{
}

// SAFETY: it is a `T`, and gives access to nothing else.
unsafe impl<T: Send, const WORDS: usize, const ALIGN: usize> Send for Sealed<T, WORDS, ALIGN> where
    Align<ALIGN>: Aligned
{
}
// SAFETY: as above.
unsafe impl<T: Sync, const WORDS: usize, const ALIGN: usize> Sync for Sealed<T, WORDS, ALIGN> where
    Align<ALIGN>: Aligned
{
}

/// What there is of a [`HeldTable`] without its type.
pub(super) struct HeldHead {
    table: ObjectTable,
    pub(super) ty: TypeTable,
    kind: TypeKind,
}

// SAFETY: the parts of it can all be shared, as a test says. The compiler would go through
// all of them for each type.
unsafe impl<const N: usize> Sync for HeldTable<N> {}

/// What most objects have not.
#[doc(hidden)]
pub struct HeldMore(pub &'static [(usize, FieldExtra)], pub ObjectDesc);

/// The table of an object. `texts` are as in [`HeldColumns`].
///
/// # Safety
///
/// As for [`held_fields`], and `this` is the table that this becomes.
#[doc(hidden)]
pub const unsafe fn held_table<const N: usize, S, P: HeldPlaces, const M: usize>(
    this: &'static HeldTable<N>,
    [rust_typename, listed, description, texts]: [&'static str; 4],
    more: [&'static HeldMore; M],
    object: *const S,
    places: P,
) -> HeldTable<N> {
    let (more, desc) = match more.as_slice() {
        [HeldMore(more, desc), ..] => (*more, desc),
        [] => (&[] as &[_], &ObjectDesc::DEFAULT),
    };
    let fields = HeldColumns::new(&this.fields, texts, more);
    HeldTable {
        head: Sealed::new(HeldHead {
            table: ObjectTable {
                name: ObjectName::Listed(listed),
                fields,
                ..ObjectTable::EMPTY
            },
            ty: TypeTable::of(rust_typename, listed, description, &this.head.get().kind),
            kind: TypeKind::ObjectOf(ObjectFields::Held(fields), desc),
        }),
        // SAFETY: as the caller says.
        fields: unsafe { held_fields(object, places) },
    }
}

impl<S> Shows<S> {
    /// # Safety
    ///
    /// The table is that of `S`.
    #[must_use]
    pub const unsafe fn object<const N: usize>(table: &'static HeldTable<N>) -> Self {
        Self::by(Way::Object(Table(Kept::new(table.head.get()))))
    }
}

impl<T: ?Sized> Shows<T> {
    #[expect(
        clippy::wrong_self_convention,
        reason = "it is a small value that is passed whole"
    )]
    pub(in crate::resolver_utils) const fn is_enum(self) -> bool {
        matches!(self.way, Way::Enum(_))
    }

    /// What the schema has for an object with a table.
    pub(crate) const fn type_ref(self) -> Option<TypeRef> {
        match self.way {
            Way::Object(table) => Some(TypeRef::new(&table.get().ty)),
            Way::Enum(head) => Some(head.get().ty),
            _ => None,
        }
    }
}

/// The view of a value whose type says in [`Output::HELD`] how to get to it. Without
/// `resolvers` a type need not say it, and then there is nothing to see.
#[inline]
pub(in crate::resolver_utils) fn held_view<T: Output + ?Sized>(value: &T) -> View<'_> {
    let way = const {
        assert!(
            cfg!(not(feature = "resolvers")) || !matches!(T::HELD.way, Way::Unknown),
            "an impl of `Output` has to have `view`"
        );
        &T::HELD.way
    };
    // SAFETY: it is the way of `T`, which has a size as there is one. The view is borrowed
    // from the value by the lifetime that this function returns it with.
    unsafe { view_by(std::ptr::from_ref(value).cast(), way) }
}

pub(super) const fn step_into_option<T>() -> Step {
    let step: for<'a> fn(&'a Option<T>) -> Option<&'a T> = Option::as_ref;
    // SAFETY: a reference is passed and returned as a pointer is, and so is an
    // `Option` of one, where nothing is the null pointer.
    unsafe { std::mem::transmute::<for<'a> fn(&'a Option<T>) -> Option<&'a T>, Step>(step) }
}

/// Not to be used if `T` has no size, for a reference to it is not one pointer.
pub(super) const fn step_into_arc<T: ?Sized>() -> Step {
    let step: for<'a> fn(&'a Arc<T>) -> &'a T = std::ops::Deref::deref;
    // SAFETY: a reference is passed and returned as a pointer is.
    unsafe { std::mem::transmute::<for<'a> fn(&'a Arc<T>) -> &'a T, Step>(step) }
}

pub(super) const fn slice_of_vec<T>() -> SliceAt {
    let step: for<'a> fn(&'a Vec<T>) -> &'a [T] = Vec::as_slice;
    // SAFETY: a reference to a slice is returned as a pointer to one is, whatever the
    // items are.
    unsafe { std::mem::transmute::<for<'a> fn(&'a Vec<T>) -> &'a [T], SliceAt>(step) }
}

/// The items of a `Vec`, by a pointer that is good for all of its memory, which the slice
/// of them is not if there is room for more.
pub(super) const fn start_of_vec<T>() -> unsafe fn(*mut u8) -> *mut u8 {
    let start: for<'a> fn(&'a mut Vec<T>) -> *mut T = Vec::as_mut_ptr;
    // SAFETY: a reference is passed as a pointer is, and it is the same for one to any
    // type that has a size.
    unsafe {
        std::mem::transmute::<for<'a> fn(&'a mut Vec<T>) -> *mut T, unsafe fn(*mut u8) -> *mut u8>(
            start,
        )
    }
}

pub(super) const fn room_of_vec<T>() -> unsafe fn(*const u8) -> usize {
    let room: for<'a> fn(&'a Vec<T>) -> usize = Vec::capacity;
    // SAFETY: a reference is passed as a pointer is.
    unsafe {
        std::mem::transmute::<for<'a> fn(&'a Vec<T>) -> usize, unsafe fn(*const u8) -> usize>(room)
    }
}

impl<T: OutputType> Shows<Option<T>> {
    pub(crate) const fn option() -> Self {
        Self::by(Way::Nullable(
            step_into_option::<T>(),
            Kept::new(const { &way_of::<T>() }),
        ))
    }
}

impl<T: OutputType> Shows<Vec<T>> {
    pub(crate) const fn vec() -> Self {
        Self::by(Way::List(
            slice_of_vec::<T>(),
            Kept::new(const { &Item::of::<T>() }),
        ))
    }
}

impl<T: OutputType + ?Sized> Shows<Box<T>> {
    pub(crate) const fn boxed() -> Self {
        // What is known has a size, so the `Box` is one pointer.
        Self::before(const { &any_way_of::<T>() }, None)
    }
}

impl<T: OutputType + ?Sized> Shows<&T> {
    pub(crate) const fn reference() -> Self {
        match T::SHOWS.way {
            // Only `str` has this one, so it is a `&str`.
            Way::Str => Self::by(text_ref::<T>()),
            _ => Self::before(const { &any_way_of::<T>() }, None),
        }
    }
}

impl<T: OutputType + ?Sized> Shows<Arc<T>> {
    pub(crate) const fn shared() -> Self {
        // No way of a type without a size is known, so `before` does not use the step.
        Self::before(const { &any_way_of::<T>() }, Some(step_into_arc::<T>()))
    }
}

/// [`Output::view`], for a value there is only the address of.
///
/// # Safety
///
/// There is one of the right type at the address, and the view is gone before it is.
type ViewAt = unsafe fn(*const u8) -> View<'static>;

struct ViewOf<T>(PhantomData<T>);

impl<T: Output> ViewOf<T> {
    const AT: ViewAt = {
        let view: for<'a> fn(&'a T) -> View<'a> = T::view;
        // SAFETY: a reference is passed as a pointer is, and the two results only
        // differ in their lifetime. Who calls it knows that there is a `T`.
        unsafe { std::mem::transmute::<for<'a> fn(&'a T) -> View<'a>, ViewAt>(view) }
    };
}

/// A [`Way`], and the function in it if there is nothing but that: nearly every value
/// is a scalar.
#[doc(hidden)]
#[derive(Clone, Copy)]
pub struct Look {
    view: Option<ViewAt>,
    pub(super) way: Way,
    /// The alignment of the type.
    align: usize,
    /// What the way comes to.
    comes: Comes,
}

impl Look {
    const NONE: &'static Self = &Self::by::<()>(Way::Unknown);

    pub(super) const fn by<T>(way: Way) -> Self {
        Self {
            view: match way {
                Way::Coded(view, _) | Way::Code(view, ..) => Some(view),
                _ => None,
            },
            comes: Comes::of(&way),
            way,
            align: align_of::<T>(),
        }
    }
}

/// The view of a value.
///
/// # Safety
///
/// `look` is that of the type of the value at `at`, which is there for `'a`.
#[cfg(feature = "resolvers")]
#[inline]
unsafe fn view_at<'a>(at: *const u8, look: &'static Look) -> View<'a> {
    if let Some(view) = look.view {
        // SAFETY: as above.
        return unsafe { view(at) };
    }
    // SAFETY: as above.
    unsafe { view_by(at, &look.way) }
}

/// The same for a value whose type has the way itself.
///
/// # Safety
///
/// As for [`view_at`].
#[cfg(feature = "resolvers")]
#[inline]
unsafe fn view_by<'a>(at: *const u8, way: &'static Way) -> View<'a> {
    match way {
        Way::Object(table) => View::plain(HeldObject {
            start: at,
            table: &table.get().table,
            of: PhantomData,
        }),
        // SAFETY: as above, and `step` is for the type that `look` is of.
        Way::Nullable(step, inner) => unsafe { view_nullable(step(at), inner.get()) },
        // An enum as well: what it takes would have to be made room for in every call.
        // SAFETY: as above.
        way => unsafe { view_through(at, way) },
    }
}

/// Nobody looks at a value without the feature `resolvers`.
///
/// # Safety
///
/// There is nothing to be careful about.
#[cfg(not(feature = "resolvers"))]
unsafe fn view_at<'a>(_at: *const u8, _look: &'static Look) -> View<'a> {
    View::null()
}

/// As the other one.
///
/// # Safety
///
/// There is nothing to be careful about.
#[cfg(not(feature = "resolvers"))]
unsafe fn view_by<'a>(_at: *const u8, _way: &'static Way) -> View<'a> {
    View::null()
}

/// The view of what is in an `Option`, where `at` is that or null.
///
/// # Safety
///
/// `inner` is that of the type of the value at `at`, which is there for `'a` if `at`
/// is not null.
#[cfg(feature = "resolvers")]
#[inline(never)]
unsafe fn view_nullable<'a>(at: *const u8, inner: &'static Way) -> View<'a> {
    if at.is_null() {
        return View::null();
    }
    if let Way::Coded(view, _) | Way::Code(view, ..) = inner {
        // SAFETY: as above.
        let mut view = unsafe { view(at) };
        view.nullable = true;
        return view;
    }
    // SAFETY: as above.
    let mut view = unsafe { view_through(at, inner) };
    view.nullable = true;
    view
}

/// # Safety
///
/// As for [`view_at`].
#[cfg(feature = "resolvers")]
#[inline(never)]
unsafe fn view_through<'a>(mut at: *const u8, mut way: &'static Way) -> View<'a> {
    let mut nullable = false;
    // SAFETY: `at` is where a value of the type of `way` is. Each step gets the
    // address of what is in that value, and goes on with the way of it. All of it is
    // there for as long as the value is.
    let mut view = loop {
        way = match way {
            // There is no pointer of one word to a `str`, so nothing leads to one.
            Way::Unknown | Way::Str => break View::null(),
            Way::Coded(view, _) | Way::Code(view, ..) => break unsafe { view(at) },
            Way::Text(_) => break View::string(unsafe { at.cast::<&'a str>().read() }),
            Way::Object(table) => {
                break View::plain(HeldObject {
                    start: at,
                    table: &table.get().table,
                    of: PhantomData,
                });
            }
            Way::Enum(head) => {
                break View::enumeration(unsafe { head.get().name_at(at) });
            }
            Way::Nullable(step, inner) => {
                at = unsafe { step(at) };
                if at.is_null() {
                    return View::null();
                }
                nullable = true;
                inner.get()
            }
            Way::Through(step, inner) => {
                at = unsafe { step(at) };
                inner.get()
            }
            Way::Behind(inner) => {
                at = unsafe { at.cast::<*const u8>().read() };
                inner.get()
            }
            Way::List(items, item) => {
                let items = unsafe { items(at) };
                break View::items_at(Slice {
                    start: items.cast(),
                    len: items.len(),
                    item: item.get(),
                    of: PhantomData,
                });
            }
        };
    };
    view.nullable |= nullable;
    view
}

/// An edge without additional fields, as an object that only holds its fields. So there is
/// no code for each type of a node.
#[cfg(feature = "resolvers")]
pub(crate) fn edge_view<C, T, F, N>(edge: &Edge<C, T, F, N>) -> View<'_>
where
    C: CursorType + Send + Sync,
    T: OutputType,
    F: ObjectType,
    N: EdgeNameType,
{
    View::plain(HeldObject {
        start: std::ptr::from_ref(edge).cast(),
        table: const {
            &ObjectTable {
                name: ObjectName::Code(<Edge<C, T, F, N> as TypeName>::type_name),
                fields: HeldColumns::new(
                    const {
                        &[
                            HeldField::within::<Edge<C, T, F, N>>(
                                Known::<T>::LOOK,
                                offset_of!(Edge<C, T, F, N>, node),
                            ),
                            HeldField::within::<Edge<C, T, F, N>>(
                                const { &Look::by::<C>(Way::Coded(cursor_at::<C>(), Direct::ByView)) },
                                offset_of!(Edge<C, T, F, N>, cursor),
                            ),
                        ]
                    },
                    "$node &cursor ",
                    &[],
                ),
                ..ObjectTable::EMPTY
            }
        },
        of: PhantomData,
    })
}

/// The same for a connection. `page_info` is given all of it.
#[cfg(feature = "resolvers")]
pub(crate) fn connection_view<C, T, F, E, N, M, S>(
    connection: &Connection<C, T, F, E, N, M, S>,
) -> View<'_>
where
    C: CursorType + Send + Sync,
    T: OutputType,
    F: ObjectType,
    E: ObjectType,
    N: ConnectionNameType,
    M: EdgeNameType,
    S: NodesFieldSwitcherSealed,
{
    View::plain(HeldObject {
        start: std::ptr::from_ref(connection).cast(),
        table: const {
            #[expect(
                clippy::type_complexity,
                reason = "the type of a function is written out"
            )]
            let fields: &'static [HeldField; 3] = const {
                &[
                    HeldField::within::<Connection<C, T, F, E, N, M, S>>(
                        const {
                            let view: for<'a> fn(&'a Connection<C, T, F, E, N, M, S>) -> View<'a> =
                                Connection::page_info;
                            // SAFETY: as in `ViewOf`.
                            let view = unsafe {
                                std::mem::transmute::<
                                    for<'a> fn(&'a Connection<C, T, F, E, N, M, S>) -> View<'a>,
                                    ViewAt,
                                >(view)
                            };
                            &Look::by::<Connection<C, T, F, E, N, M, S>>(Way::Coded(
                                view,
                                Direct::ByView,
                            ))
                        },
                        0,
                    ),
                    HeldField::within::<Connection<C, T, F, E, N, M, S>>(
                        Known::<Vec<Edge<C, T, E, M>>>::LOOK,
                        offset_of!(Connection<C, T, F, E, N, M, S>, edges),
                    ),
                    HeldField::within::<Connection<C, T, F, E, N, M, S>>(
                        const {
                            &Look::by::<Vec<Edge<C, T, E, M>>>(Way::List(
                                slice_of_vec::<Edge<C, T, E, M>>(),
                                Kept::new(
                                    const {
                                        // From the node of one edge to that of the next.
                                        &Item {
                                            size: size_of::<Edge<C, T, E, M>>(),
                                            offset: offset_of!(Edge<C, T, E, M>, node),
                                            look: Known::<T>::LOOK,
                                        }
                                    },
                                ),
                            ))
                        },
                        offset_of!(Connection<C, T, F, E, N, M, S>, edges),
                    ),
                ]
            };
            let (fields, _) = fields.split_at(if S::NODES { 3 } else { 2 });
            &ObjectTable {
                name: ObjectName::Code(<Connection<C, T, F, E, N, M, S> as TypeName>::type_name),
                fields: HeldColumns::new(fields, "(pageInfo %edges %nodes ", &[]),
                ..ObjectTable::EMPTY
            }
        },
        of: PhantomData,
    })
}

/// A cursor as it is in a response, by code for the type of the cursor alone.
#[cfg(feature = "resolvers")]
pub(crate) fn cursor_view<C: CursorType + Send + Sync>(cursor: &C) -> View<'_> {
    #[repr(transparent)]
    struct Written<C>(C);

    impl<C: CursorType + Send + Sync> Leaf for Written<C> {
        fn write(&self, out: &mut JsonWriter) -> bool {
            self.0.write_cursor(out).is_ok()
        }

        fn value(&self) -> crate::Result<Value> {
            self.0.encode_cursor().map(Value::String)
        }
    }

    // SAFETY: it is nothing but a `C`.
    View::scalar(unsafe { &*std::ptr::from_ref(cursor).cast::<Written<C>>() })
}

#[cfg(feature = "resolvers")]
const fn cursor_at<C: CursorType + Send + Sync>() -> ViewAt {
    let view: for<'a> fn(&'a C) -> View<'a> = cursor_view::<C>;
    // SAFETY: as in `ViewOf`.
    unsafe { std::mem::transmute::<for<'a> fn(&'a C) -> View<'a>, ViewAt>(view) }
}

/// How to get to the view of a value whose type may have code for it.
const fn held_way<T: Output>() -> Way {
    match T::HELD.way {
        Way::Unknown => Way::Coded(ViewOf::<T>::AT, Direct::ByView),
        way => way,
    }
}

/// The items of a list that are next to each other, without their type.
#[derive(Clone, Copy)]
pub(in crate::resolver_utils) struct Slice<'a> {
    start: *const u8,
    len: usize,
    item: &'static Item,
    of: PhantomData<&'a dyn Viewed>,
}

pub(crate) struct Item {
    /// From one to the next.
    size: usize,
    /// Where in that it is.
    offset: usize,
    pub(super) look: &'static Look,
}

impl Item {
    const fn of<T: OutputType>() -> Self {
        Self {
            size: size_of::<T>(),
            offset: 0,
            look: Known::<T>::LOOK,
        }
    }
}

// SAFETY: it is a reference to items that can be shared with other threads and sent
// to them, as anything that is `Output` can.
unsafe impl Send for Slice<'_> {}
// SAFETY: as above.
unsafe impl Sync for Slice<'_> {}

impl<'a> Slice<'a> {
    pub(in crate::resolver_utils) fn new<T: Output>(items: &'a [T]) -> Self {
        Self {
            start: items.as_ptr().cast(),
            len: items.len(),
            item: const {
                &Item {
                    size: size_of::<T>(),
                    offset: 0,
                    look: const { &Look::by::<T>(held_way::<T>()) },
                }
            },
            of: PhantomData,
        }
    }

    pub(in crate::resolver_utils) const fn len(self) -> usize {
        self.len
    }

    /// No more than the first `len` of them.
    #[cfg(feature = "incremental-delivery")]
    pub(in crate::resolver_utils) fn first(self, len: usize) -> Self {
        Self {
            len: self.len.min(len),
            ..self
        }
    }

    /// The item at `index`, or `null` if there are not that many.
    #[inline]
    pub(in crate::resolver_utils) fn at(self, index: usize) -> View<'a> {
        if index >= self.len {
            return View::null();
        }
        let place = index * self.item.size + self.item.offset;
        // SAFETY: there are `len` items of this size from `start` on, and `look` is for
        // what is at the offset in each. They are there for `'a`.
        unsafe { view_at(self.start.add(place), self.item.look) }
    }

    /// What the items are.
    #[cfg(feature = "resolvers")]
    pub(in crate::resolver_utils) const fn shape(self) -> Shape {
        self.item.look.comes.shape
    }

    /// Writes the item at `index`. There is none if it does not go to this spot, or has to
    /// be asked for its view. `long` is as in [`HeldObject::reader`].
    #[cfg(feature = "resolvers")]
    #[inline(always)]
    pub(in crate::resolver_utils) fn write<S: Spot>(
        self,
        index: usize,
        long: bool,
        spot: S,
    ) -> S::Put {
        if index >= self.len {
            return spot.none();
        }
        let place = index * self.item.size + self.item.offset;
        let look = self.item.look;
        // SAFETY: as in `at`.
        unsafe { write_at(self.start.add(place), &look.comes, look, long, spot) }
    }
}

/// What is in the `Option` at `at`, if there is something in it.
///
/// # Safety
///
/// As for [`view_at`]. The way of the `look` is a [`Way::Nullable`], or there is nothing.
#[cfg(feature = "resolvers")]
#[inline(always)]
unsafe fn in_option(at: *const u8, look: &'static Look) -> Option<*const u8> {
    match look.way {
        Way::Nullable(step, _) => {
            // SAFETY: the step is for what is at `at`.
            let inside = unsafe { step(at) };
            (!inside.is_null()).then_some(inside)
        }
        _ => None,
    }
}

/// Writes the value at `at`. There is none if it does not go to this spot, or has to be
/// asked for its view.
///
/// # Safety
///
/// As for [`view_at`], and `comes` is that of `look`.
#[cfg(feature = "resolvers")]
#[inline(always)]
unsafe fn write_at<S: Spot>(
    mut at: *const u8,
    comes: &Comes,
    look: &'static Look,
    long: bool,
    spot: S,
) -> S::Put {
    if comes.in_option {
        // SAFETY: as above.
        at = match unsafe { in_option(at, look) } {
            Some(inside) => inside,
            None => return spot.null(),
        };
    }
    match comes.direct {
        // SAFETY: as above. It is not in an option then, so `at` is still where the way
        // starts.
        Direct::ByView => unsafe { write_through(at, &look.way, long, spot) },
        // SAFETY: the type has said that it is this one, or that of what is in the option.
        direct => unsafe { direct.write(at, long, spot) },
    }
}

/// The value of a field that an object holds.
#[doc(hidden)]
#[inline]
pub fn held<S: HeldFields>(object: &S, slot: u16) -> View<'_> {
    let fields = const { S::FIELDS.entries().fields };
    // SAFETY: `S::FIELDS` is right about `S`. The view is borrowed from the object
    // by the lifetime that this function returns it with.
    unsafe { view_of(std::ptr::from_ref(object).cast(), fields, slot) }
}

/// An object that only holds its fields, without its type.
#[doc(hidden)]
#[derive(Clone, Copy)]
pub struct HeldObject<'a> {
    start: *const u8,
    table: &'static ObjectTable,
    of: PhantomData<&'a dyn Viewed>,
}

// SAFETY: it is a reference to an object that can be shared with other threads,
// since `new` only takes those.
unsafe impl Send for HeldObject<'_> {}
// SAFETY: as above.
unsafe impl Sync for HeldObject<'_> {}

impl<'a> HeldObject<'a> {
    /// The table has the fields that `S` has, and no others.
    const fn table_of<S: HeldFields>(name: ObjectName) -> ObjectTable {
        ObjectTable {
            name,
            fields: S::FIELDS.entries(),
            ..ObjectTable::EMPTY
        }
    }

    #[inline]
    pub(in crate::resolver_utils) const fn table(self) -> &'static ObjectTable {
        self.table
    }

    /// Two of one type at the same place are the same, even without a size: all
    /// there is to an object like this is what is there.
    pub(in crate::resolver_utils) fn address(self) -> usize {
        self.start as usize
    }

    #[inline]
    pub(in crate::resolver_utils) fn held(self, slot: u16) -> View<'a> {
        // SAFETY: the table is from `table_of` for the type of the object, which is
        // there for `'a`.
        unsafe { view_of(self.start, self.table.fields.fields, slot) }
    }

    /// What the value of a field is.
    #[cfg(feature = "resolvers")]
    pub(in crate::resolver_utils) fn shape(self, slot: u16) -> Shape {
        match self.table.fields.fields.get(usize::from(slot)) {
            Some(field) => field.comes.shape,
            None => Shape::Other,
        }
    }

    /// To read its fields without views, where `long` is whether an `Int` may have 64
    /// bits.
    #[cfg(feature = "resolvers")]
    #[inline]
    pub(in crate::resolver_utils) fn reader(self, long: bool) -> Reader<'a> {
        Reader {
            start: self.start,
            fields: self.table.fields.fields,
            long,
            of: PhantomData,
        }
    }
}

/// The fields of an object that holds them, which are read from where they are. It is only
/// made from the object, whose own table says where that is and what is there: no one else
/// has to be right about it.
#[cfg(feature = "resolvers")]
#[derive(Clone, Copy)]
pub(in crate::resolver_utils) struct Reader<'a> {
    start: *const u8,
    /// Those of the object at `start`.
    fields: &'static [HeldField],
    long: bool,
    of: PhantomData<&'a dyn Viewed>,
}

#[cfg(feature = "resolvers")]
impl<'a> Reader<'a> {
    /// Writes the field at `slot`. There is none if it does not go to this spot, if it has
    /// to be asked for its view, or if an `Int` or a `Float` cannot be it.
    #[inline(always)]
    pub(in crate::resolver_utils) fn write<S: Spot>(self, slot: u16, spot: S) -> S::Put {
        let Some(field) = self.fields.get(usize::from(slot)) else {
            return spot.none();
        };
        // SAFETY: the fields are those of the object, which is there for `'a`. So the place
        // is in it, and there is a value of the type of the `look`, which the `comes` is of.
        unsafe {
            let at = self.start.add(field.offset as usize);
            write_at(at, &field.comes, field.look.get(), self.long, spot)
        }
    }
}

/// An object whose type has a table with its name.
#[doc(hidden)]
#[inline]
pub fn plain<S: HeldFields + OutputType + Send + Sync>(object: &S) -> HeldObject<'_> {
    HeldObject {
        start: std::ptr::from_ref(object).cast(),
        table: const { &HeldObject::table_of::<S>(ObjectName::Static(S::TYPE_REF.table_name())) },
        of: PhantomData,
    }
}

/// The same for a type that registers itself in code.
#[doc(hidden)]
#[inline]
pub fn plain_coded<S: HeldFields + OutputType + Send + Sync>(object: &S) -> HeldObject<'_> {
    HeldObject {
        start: std::ptr::from_ref(object).cast(),
        table: const { &HeldObject::table_of::<S>(ObjectName::Code(S::type_name)) },
        of: PhantomData,
    }
}

/// # Safety
///
/// `fields` is right about what is at `object`, which is there for `'a`.
unsafe fn view_of<'a>(object: *const u8, fields: &'static [HeldField], slot: u16) -> View<'a> {
    match fields.get(usize::from(slot)) {
        // SAFETY: as above, so the place is in the object.
        Some(field) => unsafe { view_at(object.add(field.offset as usize), field.look.get()) },
        None => View::null(),
    }
}
