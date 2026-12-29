// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The fields of a struct as data: where each one is, and what is done with its
//! type. An object hands out a field and an input object is read without any code
//! for the type itself, by the functions here that all types share.
//!
//! [`Fields<S, _>`](Fields) is the proof that a table is right about `S`. Only the
//! two macros here make one, and they take the place of a field from the struct
//! itself. Their `unsafe` stays in here: a crate that forbids `unsafe` code can use
//! the derive macros, which only call them.

use std::{
    alloc::{self, Layout},
    borrow::Cow,
    marker::PhantomData,
    mem::{ManuallyDrop, MaybeUninit},
    sync::Arc,
};

#[cfg(feature = "resolvers")]
use graphql_turbo_value::__private::Spot;

#[cfg(feature = "resolvers")]
use super::{
    Leaf,
    output::{signed_fits, unsigned_fits},
};
#[cfg(feature = "resolvers")]
use crate::{
    Context, JsonWriter, ObjectType, ServerError, TypeName,
    connection::{Connection, ConnectionNameType, CursorType, Edge, EdgeNameType},
    context::Argument,
    types::connection::NodesFieldSwitcherSealed,
};
use crate::{
    ID, InputType, InputValueError, InputValueResult, Name, Output, OutputType, ScalarType, Value,
    budget::{SMALL_ROOM, room_weight, text_weight, weight},
    error::InputErrorParts,
    hash::IndexMap,
    registry::{
        DefaultValue, FieldExtra, InputFields, InputMore, InputObjectDesc, InputValueExtra, Kept,
        ObjectDesc, ObjectFields, Text, Texts, TypeKind, TypeRef, TypeTable,
    },
    resolver_utils::{
        ObjectName, ObjectTable, Source, Supplied, View,
        r#enum::{EnumTable, enum_name, enum_ref, find_name},
        output::Viewed,
    },
    types::plain_whole,
    validators::limits::{self, Limit},
};
#[cfg(feature = "resolvers")]
use std::mem::offset_of;

/// A table that is right about the struct `S`: each entry with a place is about a
/// field of `S` that is there and has the type of the entry.
#[doc(hidden)]
pub struct Fields<S, D> {
    entries: D,
    of: PhantomData<fn(&mut S)>,
}

impl<S, D: Copy> Fields<S, D> {
    /// # Safety
    ///
    /// The entries have the places and the types of fields of `S`, no two have the
    /// same one, and those of an input object have all of them.
    pub const unsafe fn new(entries: D) -> Self {
        Self {
            entries,
            of: PhantomData,
        }
    }

    /// The entries, for those who only want to know the names and the types.
    pub const fn entries(&self) -> D {
        self.entries
    }
}

/// An object whose fields are in a table.
#[doc(hidden)]
pub trait HeldFields: Sized {
    const FIELDS: Fields<Self, HeldColumns>;
}

/// An input object whose fields are in a table.
#[doc(hidden)]
pub trait ReadFields: Sized {
    const FIELDS: Fields<Self, ReadColumns>;
}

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
    pub(super) const NONE: Self = Self::new(&[], "", &[]);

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
    pub(super) fn names(&self) -> impl Iterator<Item = &'static str> {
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

/// The places of fields of a struct, each with the type that the field has there. A
/// `*mut` is for no other type, however related.
///
/// The compiler looks at one type and one call for all fields of a struct, and not at
/// one for each.
#[cfg(feature = "resolvers")]
macro_rules! places {
    () => {
        #[doc(hidden)]
        #[repr(C)]
        pub struct Places0();

        impl ReadPlaces for Places0 {
            const OF: Placed<Ops> = Placed::NONE;
        }

        impl MadePlaces for Places0 {
            const OF: Placed<Ops> = Placed::NONE;
        }
    };
    ($($name:ident $($type:ident)*;)*) => {$(
        impl<$($type: Default),*> MadePlaces for $name<$($type),*> {
            const OF: Placed<Ops> = Placed::new(&[$(Known::<$type>::MADE),*]);
        }
    )*};
    ($name:ident $first:ident $($names:ident $rest:ident)*) => {
        #[doc(hidden)]
        #[repr(C)]
        pub struct $name<$first, $($rest),*>(pub *mut $first, $(pub *mut $rest),*);

        impl<$first: OutputType, $($rest: OutputType),*> HeldPlaces for $name<$first, $($rest),*> {
            const OF: Placed<&'static Look> =
                Placed::new(&[Known::<$first>::LOOK, $(Known::<$rest>::LOOK),*]);
        }

        impl<$first: InputType, $($rest: InputType),*> ReadPlaces for $name<$first, $($rest),*> {
            const OF: Placed<Ops> =
                Placed::new(&[Known::<$first>::OPS, $(Known::<$rest>::OPS),*]);
        }

        places!($($names $rest)*);
    };
}

// The macros know how many there are at most, and use them with `resolvers` only.
#[cfg(feature = "resolvers")]
places!(
    Places16 A Places15 B Places14 C Places13 D Places12 E Places11 F Places10 G Places9 H
    Places8 I Places7 J Places6 K Places5 L Places4 M Places3 N Places2 O Places1 P
);
// Few structs have as many fields that are not in the schema.
#[cfg(feature = "resolvers")]
places!(Places1 A; Places2 A B; Places3 A B C; Places4 A B C D;);

/// More places than there are in the largest of these: `A` is a full one.
#[doc(hidden)]
#[repr(C)]
pub struct PlacesThen<A, B>(pub A, pub B);

/// What is known of the types of some fields, in the order of their places.
#[doc(hidden)]
#[derive(Clone, Copy)]
pub struct Placed<D: 'static> {
    each: &'static [D],
    next: Option<&'static Placed<D>>,
}

impl<D> Placed<D> {
    const NONE: Self = Self::new(&[]);

    const fn new(each: &'static [D]) -> Self {
        Self { each, next: None }
    }
}

/// What is known of a type. It is made once for each: in a function or in a block with
/// other type parameters the compiler would make it for each set of these.
struct Known<T>(PhantomData<T>);

impl<T: OutputType> Known<T> {
    const LOOK: &'static Look = &Look::by::<T>(way_of::<T>());
}

impl<T: InputType> Known<T> {
    const OPS: Ops = ops_of::<T>();
}

impl<T: Default> Known<T> {
    const MADE: Ops = Ops::new(const { &made_of::<T>() });
}

/// The places of fields of output types.
#[doc(hidden)]
#[diagnostic::on_unimplemented(message = "the types of these fields are not all output types")]
pub trait HeldPlaces {
    const OF: Placed<&'static Look>;
}

/// The places of fields of input types.
#[doc(hidden)]
#[diagnostic::on_unimplemented(message = "the types of these fields are not all input types")]
pub trait ReadPlaces {
    const OF: Placed<Ops>;
}

/// The places in `P`, and what is known of the types there. It is only made by
/// [`readable`].
#[doc(hidden)]
pub struct Readable<P>(pub P, Placed<Ops>);

/// The one step that asks whether they are input types, so that the compiler says it once.
#[doc(hidden)]
pub const fn readable<P: ReadPlaces>(places: P) -> Readable<P> {
    Readable(places, P::OF)
}

/// The places of fields that are not in the schema, and are always their default.
#[doc(hidden)]
#[diagnostic::on_unimplemented(message = "the types of these fields are not all `Default`")]
pub trait MadePlaces {
    const OF: Placed<Ops>;
}

impl<A: HeldPlaces, B: HeldPlaces> HeldPlaces for PlacesThen<A, B> {
    const OF: Placed<&'static Look> = Placed {
        each: A::OF.each,
        next: Some(&B::OF),
    };
}

impl<A: ReadPlaces, B: ReadPlaces> ReadPlaces for PlacesThen<A, B> {
    const OF: Placed<Ops> = Placed {
        each: A::OF.each,
        next: Some(&B::OF),
    };
}

impl<A: MadePlaces, B: MadePlaces> MadePlaces for PlacesThen<A, B> {
    const OF: Placed<Ops> = Placed {
        each: A::OF.each,
        next: Some(&B::OF),
    };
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

const PACKED: &str = "a field of a packed struct cannot be borrowed";

/// A type in one of the tables that are here, or in one of the registry.
#[derive(Clone, Copy)]
pub(crate) enum AnyType {
    Ref(TypeRef),
    Shown(Way),
    Read(Ops),
}

/// What there is around a type.
pub(crate) enum Around {
    Nullable(AnyType),
    List(AnyType),
    Nothing(TypeRef),
}

impl AnyType {
    pub(crate) fn around(self) -> Around {
        match self {
            Self::Ref(ty) => Around::Nothing(ty),
            Self::Shown(mut way) => loop {
                way = match way {
                    // The first three are not in a table.
                    Way::Unknown | Way::Coded(..) | Way::Str => {
                        return Around::Nothing(TypeRef::UNSET);
                    }
                    Way::Code(_, _, ty) | Way::Text(ty) => {
                        return Around::Nothing(ty);
                    }
                    Way::Enum(head) => return Around::Nothing(head.get().ty),
                    Way::Object(table) => {
                        return Around::Nothing(TypeRef::new(&table.get().ty));
                    }
                    Way::Nullable(_, inner) => return Around::Nullable(Self::Shown(*inner.get())),
                    Way::List(_, item) => return Around::List(Self::Shown(item.get().look.way)),
                    Way::Through(_, inner) | Way::Behind(inner) => *inner.get(),
                }
            },
            Self::Read(mut ops) => loop {
                ops = match ops.get().how {
                    How::Code { ty, .. } | How::Object { ty, .. } => return Around::Nothing(ty),
                    How::Enum(head) => return Around::Nothing(head.get().ty),
                    How::Nullable { inner, .. } => return Around::Nullable(Self::Read(inner)),
                    How::List { inner, .. } => return Around::List(Self::Read(inner)),
                    How::Boxed(inner) | How::Shared { inner, .. } => inner,
                }
            },
        }
    }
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
pub(super) enum Shape {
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
type Step = unsafe fn(*const u8) -> *const u8;
/// A `fn(&A) -> &[B]`. The length is that of the items, not of bytes.
type SliceAt = unsafe fn(*const u8) -> *const [u8];

impl<T: ?Sized> Shows<T> {
    pub const UNKNOWN: Self = Self::by(Way::Unknown);

    const fn by(way: Way) -> Self {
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
const fn way_of<T: OutputType>() -> Way {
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
    const fn get(self) -> &'static HeldHead {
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
    head: Sealed<HeldHead, { words::<HeldHead>() }>,
    fields: [HeldField; N],
}

/// A `T` in as many words as it has.
///
/// The compiler asks of the type of each constant and static whether something in it can
/// change after all. It goes through all parts of the type for that, and does so again
/// each time, since it does not keep the answer for a type with a `&'static` in it. That
/// was a fifth of what a small type of the derive macros took. Here it finds nothing to
/// go through.
#[repr(transparent)]
struct Sealed<T, const WORDS: usize> {
    words: [MaybeUninit<*const u8>; WORDS],
    of: PhantomData<fn() -> T>,
}

const fn words<T>() -> usize {
    size_of::<T>() / size_of::<*const u8>()
}

impl<T, const WORDS: usize> Sealed<T, WORDS> {
    const FITS: () = {
        assert!(size_of::<T>() == size_of::<Self>());
        assert!(align_of::<T>() <= align_of::<Self>());
        assert!(!std::mem::needs_drop::<T>());
    };

    const fn new(value: T) -> Self {
        // Not `transmute_copy`, which takes the compiler many more steps.
        union Both<T, U: Copy> {
            value: ManuallyDrop<T>,
            words: U,
        }
        const { Self::FITS };
        let both = Both {
            value: ManuallyDrop::new(value),
        };
        // SAFETY: it is as large, and any bytes are words that may have no value. They keep
        // what a pointer in them may be used for, which starts where a word does.
        let words = unsafe { both.words };
        Self {
            words,
            of: PhantomData,
        }
    }

    /// For a `Sealed` that is not there yet, whose address is known.
    const fn get(&self) -> &T {
        const { Self::FITS };
        // SAFETY: there is a `T` in there, and it is aligned as one.
        unsafe { &*(&raw const *self as *const T) }
    }

    const fn all(of: &[Self]) -> &[T] {
        const { Self::FITS };
        // SAFETY: as above, for each of them.
        unsafe { std::slice::from_raw_parts(of.as_ptr().cast::<T>(), of.len()) }
    }
}

impl<T: Copy, const WORDS: usize> Clone for Sealed<T, WORDS> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T: Copy, const WORDS: usize> Copy for Sealed<T, WORDS> {}

// SAFETY: it is a `T`, and gives access to nothing else.
unsafe impl<T: Send, const WORDS: usize> Send for Sealed<T, WORDS> {}
// SAFETY: as above.
unsafe impl<T: Sync, const WORDS: usize> Sync for Sealed<T, WORDS> {}

/// What there is of a [`HeldTable`] without its type.
struct HeldHead {
    table: ObjectTable,
    ty: TypeTable,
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
    pub(super) const fn is_enum(self) -> bool {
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
pub(super) fn held_view<T: Output + ?Sized>(value: &T) -> View<'_> {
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

const fn step_into_option<T>() -> Step {
    let step: for<'a> fn(&'a Option<T>) -> Option<&'a T> = Option::as_ref;
    // SAFETY: a reference is passed and returned as a pointer is, and so is an
    // `Option` of one, where nothing is the null pointer.
    unsafe { std::mem::transmute::<for<'a> fn(&'a Option<T>) -> Option<&'a T>, Step>(step) }
}

/// Not to be used if `T` has no size, for a reference to it is not one pointer.
const fn step_into_arc<T: ?Sized>() -> Step {
    let step: for<'a> fn(&'a Arc<T>) -> &'a T = std::ops::Deref::deref;
    // SAFETY: a reference is passed and returned as a pointer is.
    unsafe { std::mem::transmute::<for<'a> fn(&'a Arc<T>) -> &'a T, Step>(step) }
}

const fn slice_of_vec<T>() -> SliceAt {
    let step: for<'a> fn(&'a Vec<T>) -> &'a [T] = Vec::as_slice;
    // SAFETY: a reference to a slice is returned as a pointer to one is, whatever the
    // items are.
    unsafe { std::mem::transmute::<for<'a> fn(&'a Vec<T>) -> &'a [T], SliceAt>(step) }
}

/// The items of a `Vec`, by a pointer that is good for all of its memory, which the slice
/// of them is not if there is room for more.
const fn start_of_vec<T>() -> unsafe fn(*mut u8) -> *mut u8 {
    let start: for<'a> fn(&'a mut Vec<T>) -> *mut T = Vec::as_mut_ptr;
    // SAFETY: a reference is passed as a pointer is, and it is the same for one to any
    // type that has a size.
    unsafe {
        std::mem::transmute::<for<'a> fn(&'a mut Vec<T>) -> *mut T, unsafe fn(*mut u8) -> *mut u8>(
            start,
        )
    }
}

const fn room_of_vec<T>() -> unsafe fn(*const u8) -> usize {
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
    way: Way,
    /// The alignment of the type.
    align: usize,
    /// What the way comes to.
    comes: Comes,
}

impl Look {
    const NONE: &'static Self = &Self::by::<()>(Way::Unknown);

    const fn by<T>(way: Way) -> Self {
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
pub(super) struct Slice<'a> {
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
    look: &'static Look,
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
    pub(super) fn new<T: Output>(items: &'a [T]) -> Self {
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

    pub(super) const fn len(self) -> usize {
        self.len
    }

    /// No more than the first `len` of them.
    #[cfg(feature = "incremental-delivery")]
    pub(super) fn first(self, len: usize) -> Self {
        Self {
            len: self.len.min(len),
            ..self
        }
    }

    /// The item at `index`, or `null` if there are not that many.
    #[inline]
    pub(super) fn at(self, index: usize) -> View<'a> {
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
    pub(super) const fn shape(self) -> Shape {
        self.item.look.comes.shape
    }

    /// Writes the item at `index`. There is none if it does not go to this spot, or has to
    /// be asked for its view. `long` is as in [`HeldObject::reader`].
    #[cfg(feature = "resolvers")]
    #[inline(always)]
    pub(super) fn write<S: Spot>(self, index: usize, long: bool, spot: S) -> S::Put {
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
    pub(super) const fn table(self) -> &'static ObjectTable {
        self.table
    }

    /// Two of one type at the same place are the same, even without a size: all
    /// there is to an object like this is what is there.
    pub(super) fn address(self) -> usize {
        self.start as usize
    }

    #[inline]
    pub(super) fn held(self, slot: u16) -> View<'a> {
        // SAFETY: the table is from `table_of` for the type of the object, which is
        // there for `'a`.
        unsafe { view_of(self.start, self.table.fields.fields, slot) }
    }

    /// What the value of a field is.
    #[cfg(feature = "resolvers")]
    pub(super) fn shape(self, slot: u16) -> Shape {
        match self.table.fields.fields.get(usize::from(slot)) {
            Some(field) => field.comes.shape,
            None => Shape::Other,
        }
    }

    /// To read its fields without views, where `long` is whether an `Int` may have 64
    /// bits.
    #[cfg(feature = "resolvers")]
    #[inline]
    pub(super) fn reader(self, long: bool) -> Reader<'a> {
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
pub(super) struct Reader<'a> {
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
    pub(super) fn write<S: Spot>(self, slot: u16, spot: S) -> S::Put {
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

/// The options of the field that has its place at `slot` of the places of a struct. They
/// are for the type that is there.
#[doc(hidden)]
#[derive(Clone, Copy)]
pub struct Given {
    slot: *const u8,
    options: ReadOptions,
}

impl Given {
    #[must_use]
    pub const fn new<T>(slot: &*mut T, options: Options<T>) -> Self {
        Self {
            slot: std::ptr::from_ref(slot).cast(),
            options: options.all,
        }
    }
}

macro_rules! given_one {
    ($($name:ident $([$kind:ident])? ($($arg:ident: $ty:ty),*) $([$($bounds:tt)+])?;)*) => {
        /// Each with one of the calls on [`Options`], see `__given!`.
        impl Given {$(
            #[must_use]
            pub const fn $name<T $(, $kind)?>(slot: &*mut T $(, $arg: $ty)*) -> Self
            $(where $($bounds)+)?
            {
                Self::new(slot, Options::NONE.$name($($arg),*))
            }
        )*}
    };
}

given_one! {
    flattened();
    or(text: Option<DefaultValue>, default: fn() -> T);
    is(text: &'static str, default: &'static T) [T: Copy + Send + Sync];
    check(check: fn(&mut T, bool) -> Option<Refusal>);
    text[Kind](limits: &'static [Limit])
        [T: InputType, T::RawValueType: crate::validators::Text<Kind>];
    number(limits: &'static [Limit])
        [T: InputType, T::RawValueType: crate::validators::Number + InputType];
    items[E](limits: &'static [Limit])
        [T: InputType, T::RawValueType: std::ops::Deref<Target = [E]> + InputType];
    secret();
    extra(extra: &'static InputValueExtra);
}

/// A [`Given`] of the calls on [`Options`]. Most fields that have any have one, and then
/// the compiler has one function to look at and not three.
#[doc(hidden)]
#[macro_export]
macro_rules! __given {
    ([$($slot:tt)+] $given:tt .$name:tt($($of:tt)*)) => {{
        // An error about the type of the field is where these names are.
        use $crate::__private::$given;
        $given::$name($($slot)+, $($of)*)
    }};
    ([$($slot:tt)+] $given:tt $($options:tt)+) => {
        $crate::__private::Given::new(
            $($slot)+,
            $crate::__private::Options::NONE $($options)+,
        )
    };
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

/// What few fields of an input object have.
#[doc(hidden)]
#[derive(Clone, Copy)]
pub struct ReadOptions {
    role: Role,
    default: Option<Preset>,
    default_value: Option<DefaultValue>,
    check: Option<Check>,
    /// Whether errors are not to say what the value was.
    secret: bool,
    extra: Option<&'static InputValueExtra>,
}

impl ReadOptions {
    const NONE: Self = Self {
        role: Role::Named,
        default: None,
        default_value: None,
        check: None,
        secret: false,
        extra: None,
    };

    /// How many values the default counts for, if the schema has it as text.
    const fn weight(&self) -> Option<usize> {
        match self.default_value {
            Some(DefaultValue::Text(text)) => Some(text_weight(text)),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    /// It is read from the value of its name.
    Named,
    /// It is read from the whole object.
    Flattened,
    /// It is not in the schema, and always has its default.
    Skipped,
}

/// A `fn() -> T`, where `T` is the type of the field.
type Fill = unsafe fn();
/// What a field is when it is not given.
#[derive(Clone, Copy)]
enum Preset {
    Made(FillAt, Fill),
    /// A copy of the value there, whose type can be copied.
    Copied(*const u8),
}

impl Preset {
    /// Puts the value at `to`.
    ///
    /// # Safety
    ///
    /// It is for a type of this size, and there is room for one at `to`.
    #[inline]
    unsafe fn write(self, to: *mut u8, size: usize) {
        // SAFETY: as above.
        unsafe {
            match self {
                Self::Made(fill, default) => fill(to, default),
                Self::Copied(value) => to.copy_from_nonoverlapping(value, size),
            }
        }
    }
}

// SAFETY: the only pointer is to a value that is there for good and that any thread may
// read, as `Options::is` only takes those.
unsafe impl Send for Preset {}
// SAFETY: as above.
unsafe impl Sync for Preset {}

/// What puts what it returns at an address.
type FillAt = unsafe fn(*mut u8, Fill);
/// What looks at a field that is read.
#[derive(Clone, Copy)]
enum Check {
    Code(CheckAt),
    /// What it has to be within.
    Limits(&'static [Limit], WithinAt),
}

/// A `fn(&mut T, bool) -> Option<Refusal>`.
type CheckAt = unsafe fn(*mut u8, bool) -> Option<Refusal>;
type WithinAt = unsafe fn(*const u8, &[Limit]) -> Option<Refusal>;

impl Check {
    /// # Safety
    ///
    /// There is a value of the type that it is for at `at`, and nothing else uses it.
    unsafe fn of(self, at: *mut u8, given: bool) -> Option<Refusal> {
        // SAFETY: as above.
        unsafe {
            match self {
                Self::Code(check) => check(at, given),
                Self::Limits(limits, within) => within(at, limits),
            }
        }
    }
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
    const fn new(ops: &'static ReadOps) -> Self {
        Self(Kept::new(ops))
    }

    const fn get(self) -> &'static ReadOps {
        self.0.get()
    }
}

/// What is known of a type that values are read of.
struct ReadOps {
    size: usize,
    align: usize,
    gone: Gone,
    how: How,
}

/// How a value is dropped that was read in vain, since there was an error after it.
///
/// Only the values that are in no other are dropped by code for their type. The rest is
/// done with the tables: the compiler has nothing to make for it.
#[derive(Clone, Copy)]
enum Gone {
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
enum How {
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
    unsafe fn drop_at(&self, at: *mut u8) {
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
fn each_dropped(len: usize, drop: &dyn Fn(usize)) {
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
const fn made_of<T: Default>() -> ReadOps {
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

const fn ops_of<T: InputType>() -> Ops {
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

    const fn known(ops: Option<Ops>, ty: Option<TypeRef>, itself: bool) -> Self {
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

impl<T: super::EnumType + InputType<RawValueType = T>> Reads<T> {
    /// An enum that registers itself in code. It is one of its values.
    #[must_use]
    pub const fn enumeration() -> Self {
        let ops = Ops::new(
            const {
                &enum_of::<T>(
                    const {
                        &EnumHead::of::<T>(
                            TypeRef::new(
                                const { &TypeTable::code(<T as InputType>::create_type_info) },
                            ),
                            ObjectName::Code(<T as InputType>::type_name),
                        )
                    },
                )
            },
        );
        Self::known(Some(ops), None, true)
    }

    /// An enum with a table, in which its name is.
    #[must_use]
    pub const fn named() -> Self {
        let ops = Ops::new(const { &enum_of::<T>(HeadOf::<T>::HEAD) });
        Self::known(Some(ops), Some(HeadOf::<T>::HEAD.ty), true)
    }
}

impl<T: super::EnumType> Shows<T> {
    /// The same for the values of one.
    #[must_use]
    pub const fn named() -> Self {
        Self::by(Way::Enum(Kept::new(HeadOf::<T>::HEAD)))
    }
}

/// What there is to know of an enum without its type.
pub(crate) struct EnumHead {
    ty: TypeRef,
    name: ObjectName,
    names: &'static [&'static str],
    /// The first of `len` values of `size` bytes in a row, one for each of these names.
    values: *const u8,
    len: usize,
    size: usize,
    /// The name of a value, or `None` if it is found by the byte of it.
    shown: Option<unsafe fn(*const u8) -> &'static str>,
}

// SAFETY: the only pointer is to values that are there for good, and `EnumType` is `Send`
// and `Copy`: another thread copies them, and does nothing else with them.
unsafe impl Send for EnumHead {}
// SAFETY: as above.
unsafe impl Sync for EnumHead {}

impl EnumHead {
    const fn of<T: super::EnumType>(ty: TypeRef, name: ObjectName) -> Self {
        assert!(
            T::NAMES.len() == T::VALUES.len(),
            "an enum has to have a name for each value, and a value for each name"
        );
        Self {
            ty,
            name,
            names: T::NAMES,
            values: T::VALUES.as_ptr().cast(),
            len: T::VALUES.len(),
            size: size_of::<T>(),
            shown: if T::TABLE.whole {
                None
            } else {
                Some(name_at::<T>())
            },
        }
    }

    /// # Safety
    ///
    /// There is a value of the enum at `at`.
    #[inline]
    unsafe fn name_at(&self, at: *const u8) -> &'static str {
        // SAFETY: as above. Without a function for it, the enum is a whole one, and so are
        // its values.
        unsafe {
            match self.shown {
                None => name_of_bytes(self.names, self.values, self.len, self.size, at),
                Some(name) => name(at),
            }
        }
    }
}

impl<T> EnumTable<T> {
    /// The same for an enum, so that the library finds the names without code for it.
    ///
    /// # Safety
    ///
    /// If a `T` has the size of one byte, that has been written in all there are.
    pub const unsafe fn whole(
        texts: [&'static str; 3],
        names: &'static [&'static str],
        values: &'static [T],
        descriptions: &'static [&'static str],
    ) -> Self {
        let mut table = Self::new(texts, names, values, descriptions);
        table.whole = size_of::<T>() <= 1;
        table
    }
}

/// The name of a value of an enum whose table is a `whole` one.
pub(super) fn whole_name<T: super::EnumType>(value: &T) -> &'static str {
    assert!(T::TABLE.whole);
    // SAFETY: so all bytes of this and of the others have been written, which have the
    // same size.
    unsafe {
        name_of_bytes(
            T::NAMES,
            T::VALUES.as_ptr().cast(),
            T::VALUES.len(),
            size_of::<T>(),
            std::ptr::from_ref(value).cast(),
        )
    }
}

/// The name of the value at `at`, which is the one of `len` from `values` on that has the
/// same byte. Every enum shares it.
///
/// # Safety
///
/// All of these are there, and have `size` bytes, at most one, which have been written.
#[inline]
unsafe fn name_of_bytes(
    names: &[&'static str],
    values: *const u8,
    len: usize,
    size: usize,
    at: *const u8,
) -> &'static str {
    if size == 0 {
        return enum_name(names, 0);
    }
    // SAFETY: as the caller says.
    let (value, values) = unsafe { (at.read(), std::slice::from_raw_parts(values, len)) };
    // Most count from 0, as the names do.
    let index = usize::from(value);
    if values.get(index) == Some(&value) {
        return enum_name(names, index);
    }
    let index = values.iter().position(|other| *other == value);
    enum_name(names, index.unwrap_or(usize::MAX))
}

/// See [`with_ref`].
const fn name_at<T: super::EnumType>() -> unsafe fn(*const u8) -> &'static str {
    // SAFETY: who calls it knows that there is a `T`, which can be copied.
    |at| unsafe { at.cast::<T>().read() }.name()
}

/// The one of an enum with a table.
struct HeadOf<T>(PhantomData<T>);

impl<T: super::EnumType> HeadOf<T> {
    const HEAD: &'static EnumHead =
        &EnumHead::of::<T>(enum_ref::<T>(), ObjectName::Listed(T::TABLE.listed));
}

/// Not one more function for each step: the compiler goes through them for each enum.
#[inline]
const fn enum_of<T: super::EnumType>(head: &'static EnumHead) -> ReadOps {
    ReadOps {
        size: size_of::<T>(),
        align: align_of::<T>(),
        // It can be copied.
        gone: Gone::Nothing,
        how: How::Enum(Kept::new(head)),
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
    head: Sealed<ReadHead, { words::<ReadHead>() }>,
    fields: [Sealed<ReadField, { words::<ReadField>() }>; N],
}

/// What there is of a [`ReadTable`] without its type.
struct ReadHead {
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
        // SAFETY: each `Sealed` is what is in it.
        fields: unsafe { *(&raw const fields as *const [Sealed<ReadField, _>; N]) },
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
enum Alignment {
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

/// # Safety
///
/// There is room for a `T` at `to`, and `default` is a `fn() -> T`.
unsafe fn default_at<T>(to: *mut u8, default: Fill) {
    // SAFETY: as above.
    unsafe {
        let default = std::mem::transmute::<Fill, fn() -> T>(default);
        to.cast::<T>().write(default());
    }
}

/// The options of a field of the type `T`.
#[doc(hidden)]
pub struct Options<T> {
    all: ReadOptions,
    /// It both takes and makes a `T`, so it is for no other type, however related.
    of: PhantomData<fn(T) -> T>,
}

impl<T> Options<T> {
    pub const NONE: Self = Self::new(ReadOptions::NONE);

    const fn new(all: ReadOptions) -> Self {
        Self {
            all,
            of: PhantomData,
        }
    }

    /// The field reads the whole object.
    #[must_use]
    pub const fn flattened(self) -> Self {
        Self::new(ReadOptions {
            role: Role::Flattened,
            ..self.all
        })
    }

    /// What the field is when it is not given.
    #[must_use]
    pub const fn or(self, text: Option<DefaultValue>, default: fn() -> T) -> Self {
        Self::new(ReadOptions {
            // SAFETY: it is only called as what it is, by the `default_at` with it.
            default: Some(Preset::Made(default_at::<T>, unsafe {
                std::mem::transmute::<fn() -> T, Fill>(default)
            })),
            default_value: text,
            ..self.all
        })
    }

    /// The same for one that can be copied, such as a number, with its text.
    #[must_use]
    pub const fn is(self, text: &'static str, default: &'static T) -> Self
    where
        T: Copy + Send + Sync,
    {
        Self::new(ReadOptions {
            default: Some(Preset::Copied(std::ptr::from_ref(default).cast())),
            default_value: Some(DefaultValue::Text(text)),
            ..self.all
        })
    }

    /// What looks at the field once it is read, and is told whether it was given.
    #[must_use]
    pub const fn check(self, check: fn(&mut T, bool) -> Option<Refusal>) -> Self {
        Self::new(ReadOptions {
            // SAFETY: a reference is passed as a pointer is, and who calls it knows
            // that there is a `T`.
            check: Some(Check::Code(unsafe {
                std::mem::transmute::<fn(&mut T, bool) -> Option<Refusal>, CheckAt>(check)
            })),
            ..self.all
        })
    }

    /// The limits of a text, which are checked once it is read.
    #[must_use]
    pub const fn text<Kind>(self, limits: &'static [Limit]) -> Self
    where
        T: InputType,
        T::RawValueType: crate::validators::Text<Kind>,
    {
        self.limits(limits, text_at::<T, Kind>)
    }

    /// The same for a number.
    #[must_use]
    pub const fn number(self, limits: &'static [Limit]) -> Self
    where
        T: InputType,
        T::RawValueType: crate::validators::Number + InputType,
    {
        self.limits(limits, number_at::<T>)
    }

    /// The same for how many items a list has.
    #[must_use]
    pub const fn items<E>(self, limits: &'static [Limit]) -> Self
    where
        T: InputType,
        T::RawValueType: std::ops::Deref<Target = [E]> + InputType,
    {
        self.limits(limits, items_at::<T, E>)
    }

    const fn limits(self, limits: &'static [Limit], within: WithinAt) -> Self {
        Self::new(ReadOptions {
            check: Some(Check::Limits(limits, within)),
            ..self.all
        })
    }

    /// The errors do not say what the value was.
    #[must_use]
    pub const fn secret(self) -> Self {
        Self::new(ReadOptions {
            secret: true,
            ..self.all
        })
    }

    #[must_use]
    pub const fn extra(self, extra: &'static InputValueExtra) -> Self {
        Self::new(ReadOptions {
            extra: Some(extra),
            ..self.all
        })
    }
}

/// # Safety
///
/// There is a `T` at `at`.
unsafe fn text_at<T: InputType, Kind>(at: *const u8, limits: &[Limit]) -> Option<Refusal>
where
    T::RawValueType: crate::validators::Text<Kind>,
{
    // SAFETY: as above.
    within(unsafe { &*at.cast::<T>() }, limits, limits::text)
}

/// # Safety
///
/// As for [`text_at`].
unsafe fn number_at<T: InputType>(at: *const u8, limits: &[Limit]) -> Option<Refusal>
where
    T::RawValueType: crate::validators::Number + InputType,
{
    // SAFETY: as above.
    within(unsafe { &*at.cast::<T>() }, limits, limits::number)
}

/// # Safety
///
/// As for [`text_at`].
unsafe fn items_at<T: InputType, E>(at: *const u8, limits: &[Limit]) -> Option<Refusal>
where
    T::RawValueType: std::ops::Deref<Target = [E]> + InputType,
{
    // SAFETY: as above.
    within(unsafe { &*at.cast::<T>() }, limits, limits::items)
}

fn within<T: InputType>(value: &T, limits: &[Limit], within: limits::Within<T>) -> Option<Refusal>
where
    T::RawValueType: InputType,
{
    let mut error = within(value, limits)?;
    if T::TYPE_REF.is_secret() {
        error.hide_value();
    }
    Some(Refusal {
        error,
        from: T::RawValueType::type_name(),
    })
}

/// What a validator says of a field.
#[doc(hidden)]
pub struct Refusal {
    error: Box<InputErrorParts>,
    from: Cow<'static, str>,
}

/// What a validator says of a field.
#[doc(hidden)]
pub fn refusal<T: InputType>(error: InputValueError<T>) -> Option<Refusal> {
    Some(Refusal {
        error: error.parts,
        from: T::type_name(),
    })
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
    let mut filled = Filled {
        object,
        fields: &[],
    };
    for (index, field) in fields.iter().enumerate() {
        let options = &field.options;
        let mut value = field.value(value);
        let given = !matches!(value.from, Source::Absent) || options.default.is_none();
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
    /// The value of this field in `object`.
    #[cfg_attr(not(unoptimized), inline(always))]
    fn value<'a>(&self, object: &'a mut Supplied<'_>) -> Supplied<'a> {
        match self.options.role {
            Role::Named => object.field_in_loop(self.name),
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
unsafe fn read_one(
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

/// Reads an enum.
///
/// # Safety
///
/// There is room for a value of the type that `head` is for.
#[inline(never)]
unsafe fn read_enum(
    head: &'static EnumHead,
    to: *mut u8,
    value: &mut Supplied<'_>,
) -> Option<Box<InputErrorParts>> {
    let EnumHead {
        name,
        names,
        values,
        len,
        size,
        ..
    } = head;
    let mut index = 0;
    if let Some(error) = find_name(value, names, *len, &|| name.get(), &mut index) {
        return Some(error);
    }
    if index >= *len {
        return Some(value.unexpected(name.get()));
    }
    // SAFETY: `index` is less than `len`, and `EnumHead::of` has `values` from a slice of so
    // many values of the enum, which have `size` bytes and can be copied. There is room for
    // one at `to`.
    // It is not read as a number: nobody says that all of it was written.
    unsafe {
        match *size {
            // As nearly every enum is, and there is no call for it then.
            1 => values.add(index).copy_to_nonoverlapping(to, 1),
            size => values.add(index * size).copy_to_nonoverlapping(to, size),
        }
    };
    None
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

/// The types of the arguments of a field, as a tuple of them.
///
/// # Safety
///
/// `OF` has what is known of each type, and where it is in the tuple.
#[doc(hidden)]
#[diagnostic::on_unimplemented(message = "the types of these arguments are not all input types")]
pub unsafe trait Args: Sized {
    const OF: &'static [ArgPlace];
    /// What reads them, if they are all arguments of the field.
    #[cfg(feature = "resolvers")]
    const READ: ReadArgs;
    /// The same for some of them.
    #[cfg(feature = "resolvers")]
    const READ_SOME: ReadArgs;
}

/// Reads arguments of these names into the room for a tuple of them. Without an error all of
/// them are there, and with one none is.
///
/// Whoever calls it says that there is the room, and that the places are right about it.
#[cfg(feature = "resolvers")]
#[doc(hidden)]
pub type ReadArgs =
    unsafe fn(&Context<'_>, &[&str], &'static [ArgPlace], *mut u8) -> Option<Box<ServerError>>;

/// Where an argument is in the tuple of all of them.
#[doc(hidden)]
#[derive(Clone, Copy)]
pub struct ArgPlace(Ops, usize);

#[cfg(feature = "resolvers")]
macro_rules! args {
    ($($name:ident $index:tt)*) => {
        args!(@ [] $($name $index)*);
    };
    (@ [$($done:tt)*]) => {};
    (@ [$($done:ident $at:tt)*] $name:ident $index:tt $($rest:tt)*) => {
        // SAFETY: these are the types, and the compiler says where each one is.
        unsafe impl<$($done: InputType,)* $name: InputType> Args for ($($done,)* $name,) {
            const OF: &'static [ArgPlace] = &[
                $(ArgPlace(Known::<$done>::OPS, offset_of!(Self, $at)),)*
                ArgPlace(Known::<$name>::OPS, offset_of!(Self, $index)),
            ];
            const READ: ReadArgs = if $(size_of::<$done>() > SMALL_ROOM ||)*
                size_of::<$name>() > SMALL_ROOM
            {
                read_large_args::<true>
            } else {
                read_small_args::<true>
            };
            const READ_SOME: ReadArgs = if $(size_of::<$done>() > SMALL_ROOM ||)*
                size_of::<$name>() > SMALL_ROOM
            {
                read_large_args::<false>
            } else {
                read_small_args::<false>
            };
        }
        args!(@ [$($done $at)* $name $index] $($rest)*);
    };
}
#[cfg(feature = "resolvers")]
args!(A 0 B 1 C 2 D 3 E 4 F 5 G 6 H 7 I 8 J 9 K 10 L 11);

#[cfg(feature = "resolvers")]
/// All arguments of a field, up to the first one that is wrong.
#[doc(hidden)]
pub fn args<T: Args>(ctx: &Context<'_>, names: &[&str]) -> Result<T, Box<ServerError>> {
    let mut all = MaybeUninit::<T>::uninit();
    // SAFETY: `T::OF` is right about `T`, and there is room for one.
    match unsafe { T::READ(ctx, names, T::OF, all.as_mut_ptr().cast()) } {
        // SAFETY: there was no error, so all of them are there.
        None => Ok(unsafe { all.assume_init() }),
        Some(err) => Err(err),
    }
}

/// Says that nothing is read yet of the arguments of a field. What was read for another one
/// is counted no more, unless its resolver waits.
#[cfg(feature = "resolvers")]
#[doc(hidden)]
#[inline]
pub fn begin_args(ctx: &Context<'_>) {
    ctx.query_env.begin_values();
}

#[cfg(feature = "resolvers")]
/// The same as [`args`] for some of the arguments, after [`begin_args`].
#[doc(hidden)]
pub fn some_args<T: Args>(ctx: &Context<'_>, names: &[&str]) -> Result<T, Box<ServerError>> {
    let mut all = MaybeUninit::<T>::uninit();
    // SAFETY: `T::OF` is right about `T`, and there is room for one.
    match unsafe { T::READ_SOME(ctx, names, T::OF, all.as_mut_ptr().cast()) } {
        // SAFETY: there was no error, so all of them are there.
        None => Ok(unsafe { all.assume_init() }),
        Some(err) => Err(err),
    }
}

/// The one for arguments that take no more than the values that they are read from, as nearly
/// all do: there is nothing to look at for each of them.
///
/// # Safety
///
/// As [`ReadArgs`] says.
#[cfg(feature = "resolvers")]
unsafe fn read_small_args<const ALL: bool>(
    ctx: &Context<'_>,
    names: &[&str],
    of: &'static [ArgPlace],
    to: *mut u8,
) -> Option<Box<ServerError>> {
    // SAFETY: as above.
    unsafe { read_args::<ALL>(ctx, names, of, to, false) }
}

/// The one for arguments of which one takes more, which counts.
///
/// # Safety
///
/// As [`ReadArgs`] says.
#[cfg(feature = "resolvers")]
unsafe fn read_large_args<const ALL: bool>(
    ctx: &Context<'_>,
    names: &[&str],
    of: &'static [ArgPlace],
    to: *mut u8,
) -> Option<Box<ServerError>> {
    // SAFETY: as above.
    unsafe { read_args::<ALL>(ctx, names, of, to, true) }
}

/// Reads the arguments into `to`, of which one is `large` or not. `ALL` is whether there are no
/// others of the field, so that nothing is held yet.
///
/// # Safety
///
/// As [`ReadArgs`] says.
#[cfg(feature = "resolvers")]
#[inline(always)]
unsafe fn read_args<const ALL: bool>(
    ctx: &Context<'_>,
    names: &[&str],
    of: &'static [ArgPlace],
    to: *mut u8,
    large: bool,
) -> Option<Box<ServerError>> {
    /// Those that are read already.
    struct Read {
        of: &'static [ArgPlace],
        at: *mut u8,
    }

    impl Drop for Read {
        fn drop(&mut self) {
            each_dropped(self.of.len(), &|index| {
                if let Some(ArgPlace(ops, offset)) = self.of.get(index) {
                    // SAFETY: only those that are there are put in here, and they are
                    // forgotten when all of them are.
                    unsafe { ops.get().drop_at(self.at.add(*offset)) };
                }
            });
        }
    }

    let values = ctx.values();
    if ALL {
        values.begin();
    }
    let mut read = Read { of: &[], at: to };
    let mut argument = Argument::new(ctx.item.pos);
    argument.enter(ctx.input_rules());
    for (index, ArgPlace(ops, offset)) in of.iter().enumerate() {
        let name = names.get(index).copied().unwrap_or_default();
        let mut value = Supplied::absent(&values);
        let err = match ctx.argument_into(name, &mut argument, &mut value) {
            None if large && let Some(error) = value.spend_argument(ops.get().size) => {
                Some(argument.refused(error))
            }
            None => {
                // SAFETY: `of` is right, so there is room for it.
                let error = unsafe { read_one(ops.get(), to.add(*offset), &mut value) };
                value.discard();
                error.map(|error| argument.refused(error))
            }
            err => err,
        };
        if err.is_some() {
            // Before the error is returned: it would stay in memory if one of them panics
            // after that.
            drop(read);
            return err;
        }
        read.of = &of[..=index];
    }
    std::mem::forget(read);
    None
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

/// The places of these fields of the struct that the pointer `$object` is for. It is for
/// an `unsafe` block with a `use` for the names that are called, out of [`places`], where
/// there is nothing that is `unsafe`. That is what makes them those of the library: what
/// else has such a name where the macro is used is not called. It takes nothing but names,
/// those of fields with a `&` after each: nothing but a `&` can be before `raw mut`, and
/// nothing but a name after the `.` of a struct.
///
/// An error about a field is where its `&` is and up to its name, for these are the ends of
/// the expression. That is so with a `tt` only, for an `ident` is where the macro has it,
/// and if the names of the calls come from the same macro outside as these.
#[doc(hidden)]
#[macro_export]
macro_rules! __places {
    ($object:ident [$($then:tt)?] {$places:tt [$($field:tt $and:tt)*]}) => {
        $places($($and raw mut (*$object).$field),*)
    };
    ($object:ident [$then:tt] {$places:tt [$($field:tt $and:tt)*]} $($rest:tt)+) => {
        $then(
            $places($($and raw mut (*$object).$field),*),
            $crate::__places!($object [$then] $($rest)+),
        )
    };
    (
        $object:ident [$then:tt] {$places:tt [$($field:tt $and:tt)*] $($same:tt)+} $($rest:tt)*
    ) => {
        $then(
            $places($($and raw mut (*$object).$field),*),
            $crate::__places!($object [$then] {$places $($same)+} $($rest)*),
        )
    };
}

/// The same for the places of fields that are not in the schema, with a `;` between groups.
#[doc(hidden)]
#[macro_export]
macro_rules! __made_places {
    ($object:ident $places:ident $($field:ident)*) => {
        $crate::__private::places::$places($(&raw mut (*$object).$field),*)
    };
    ($object:ident $places:ident $($field:ident)*; $($rest:tt)+) => {
        $crate::__private::places::__PlacesThen(
            $crate::__private::places::$places($(&raw mut (*$object).$field),*),
            $crate::__made_places!($object $($rest)+),
        )
    };
}

/// The [`Fields`] of an object, `Self`: how many there are, the fields of the struct, the
/// texts and the rest that are in the [`HeldColumns`]. No more than 16 fields are after
/// the name of what has the places of so many, in braces.
///
/// ```
/// use graphql_turbo::__private::{Fields, HeldColumns};
///
/// struct Size {
///     width: i32,
///     height: i32,
/// }
///
/// impl Size {
///     const FIELDS: Fields<Self, HeldColumns> = graphql_turbo::__held_fields!(
///         2 [] [{__Places2 [width & height &]}] "%width &height " []
///     );
/// }
/// # fn main() {
/// Size::FIELDS.entries();
/// # }
/// ```
///
/// A field of a packed struct cannot be borrowed:
///
/// ```compile_fail,E0080
/// #[derive(graphql_turbo::SimpleObject)]
/// #[repr(packed)]
/// struct Packed {
///     small: bool,
///     wide: f64,
/// }
/// # fn main() {
/// graphql_turbo::__private::plain(&Packed { small: true, wide: 0.5 });
/// # }
/// ```
///
/// The fields are those of no other struct:
///
/// ```compile_fail,E0308
/// # use graphql_turbo::__private::{Fields, HeldColumns};
/// struct Small {
///     value: bool,
/// }
/// struct Large {
///     value: String,
/// }
///
/// impl Small {
///     const FIELDS: Fields<Large, HeldColumns> =
///         graphql_turbo::__held_fields!(1 [] [{__Places1 [value &]}] "%value " []);
/// }
/// ```
///
/// Nor are they those of a union:
///
/// ```compile_fail
/// # use graphql_turbo::__private::{Fields, HeldColumns};
/// union Either {
///     number: u64,
///     text: &'static str,
/// }
///
/// impl Either {
///     const FIELDS: Fields<Self, HeldColumns> =
///         graphql_turbo::__held_fields!(1 [] [{__Places1 [text &]}] "$text " []);
/// }
/// ```
///
/// There are as many as it says:
///
/// ```compile_fail,E0080
/// # use graphql_turbo::__private::{Fields, HeldColumns};
/// struct Small {
///     value: bool,
/// }
///
/// impl Small {
///     const FIELDS: Fields<Self, HeldColumns> =
///         graphql_turbo::__held_fields!(2 [] [{__Places1 [value &]}] "%value " []);
/// }
/// # fn main() {
/// Small::FIELDS.entries();
/// # }
/// ```
///
/// A call of the functions that this is made of is no way around `unsafe`:
///
/// ```compile_fail,E0133
/// use graphql_turbo::__private::{held_fields, places::__Places1};
///
/// let (one, mut two) = (1_u8, true);
/// let _: [_; 1] = held_fields(&raw const one, __Places1(&raw mut two));
/// ```
#[doc(hidden)]
#[macro_export]
macro_rules! __held_fields {
    (
        $count:literal
        [$($then:tt)?] [$({$places:tt $([$($field:tt $and:tt)*])+})+] $texts:literal $more:expr
    ) => {{
        // What comes from outside is not in the `unsafe` block.
        let __gql_more = const { &$more };
        let __gql_fields: &'static [_; $count] = &const {
            let mut __gql_object = $crate::__private::mem::MaybeUninit::<Self>::uninit();
            let __gql_object = &raw mut __gql_object as *mut Self;
            // SAFETY: as in `__held_object`.
            unsafe {
                let Self { .. } = *__gql_object;
                use $crate::__private::places::{$($then,)? $($places),*};
                $crate::__private::held_fields(
                    __gql_object,
                    $crate::__places!(__gql_object [$($then)?] $({$places $([$($field $and)*])+})+),
                )
            }
        };
        // SAFETY: the places are those of fields of an object of this type.
        unsafe {
            $crate::__private::Fields::<Self, _>::new(
                $crate::__private::HeldColumns::new(__gql_fields, $texts, __gql_more),
            )
        }
    }};
}

/// All that an object needs that only holds its fields: how many there are, its name and
/// its description in the schema, the texts and the fields as for [`__held_fields!`], and
/// a [`HeldMore`] if there is more to it.
///
/// One static has all of it, so that the compiler checks and evaluates one.
///
/// What is written in it is no way around `unsafe`:
///
/// ```compile_fail,E0133
/// struct Small {
///     value: bool,
/// }
/// graphql_turbo::__held_object! {
///     Small 1 "[Small!]!" "" "%value " [] [{__Places1 [value &]}] std::mem::zeroed()
/// }
/// # fn main() {}
/// ```
///
/// Nor is a function of the user called in the macro's own `unsafe` block:
///
/// ```compile_fail,E0432
/// use graphql_turbo::__private::places::__Places1;
///
/// struct Small {
///     value: bool,
/// }
/// const unsafe fn odd(at: *mut bool) -> __Places1<bool> {
///     __Places1(at)
/// }
/// graphql_turbo::__held_object! { Small 1 "[Small!]!" "" "%value " [] [{odd [value &]}] }
/// # fn main() {}
/// ```
///
/// Nor can it be used for a union:
///
/// ```compile_fail
/// union Either {
///     number: u64,
///     text: &'static str,
/// }
/// graphql_turbo::__held_object! { Either 1 "[Either!]!" "" "$text " [] [{__Places1 [text &]}] }
/// # fn main() {}
/// ```
#[doc(hidden)]
#[macro_export]
macro_rules! __held_object {
    (
        $ty:tt $(#[allow($allow:ident)])? $count:literal $name:literal $description:literal $texts:literal
        [$($then:tt)?] [$({$places:tt $([$($field:tt $and:tt)*])+})+] $($more:expr)?
    ) => {
        impl $crate::ObjectType for $ty {}
        impl $crate::OutputType for $ty {}
        $(#[allow($allow)])?
        impl $crate::__private::Output for $ty {
            const HELD: $crate::__private::Shows<Self> = {
                static __GQL_TABLE: $crate::__private::HeldTable<$count> = {
                    // What comes from outside is not in the `unsafe` block.
                    let __gql_more = [$(const { &$more })?];
                    let mut __gql_object =
                        $crate::__private::mem::MaybeUninit::<$ty>::uninit();
                    let __gql_object = &raw mut __gql_object as *mut $ty;
                    // SAFETY: only places are taken, and nothing of the object is read, for
                    // the pattern takes nothing of it. It does not compile for a union,
                    // whose patterns have no `..`, and a constant does not compile if the
                    // field is one of what the type is a `Deref` to. So the places are those
                    // of fields of an object of this type, and it is this static that the
                    // table is for.
                    unsafe {
                        let $ty { .. } = *__gql_object;
                        use $crate::__private::places::{$($then,)? $($places),*};
                        $crate::__private::held_table(
                            &__GQL_TABLE,
                            [$crate::__rust_name!($ty), $name, $description, $texts],
                            __gql_more,
                            __gql_object,
                            $crate::__places!(__gql_object [$($then)?] $({$places $([$($field $and)*])+})+),
                        )
                    }
                };
                // SAFETY: it is the table of this type.
                unsafe { $crate::__private::Shows::object(&__GQL_TABLE) }
            };
        }
    };
}

/// The same for an input object, which has to have every field of the struct: how many
/// there are, the names in the schema, their descriptions, the fields, the calls on
/// [`Options`] for some, and the fields that are not in the schema. Before such calls is a
/// name for all the places, and before each where in them its field is. An error about the
/// type of the field is where the tokens of that are.
///
/// ```
/// use graphql_turbo::__private::{Fields, ReadColumns};
///
/// struct Size {
///     width: i32,
///     height: i32,
/// }
///
/// impl Size {
///     const FIELDS: Fields<Self, ReadColumns> = graphql_turbo::__read_fields!(
///         2 ["width" "height"] "" [] [{__Places2 [width & height &]}] [all [& Given all.1](.or(None, || 2))] [__Places0]
///     );
/// }
/// # fn main() {
/// Size::FIELDS.entries();
/// # }
/// ```
///
/// One is missing here:
///
/// ```compile_fail
/// # use graphql_turbo::__private::{Fields, ReadColumns};
/// # struct Size {
/// #     width: i32,
/// #     height: i32,
/// # }
/// # impl Size {
/// const FIELDS: Fields<Self, ReadColumns> = graphql_turbo::__read_fields!(
///     1 ["width"] "" [] [{__Places1 [width &]}] [] [__Places0]
/// );
/// # }
/// ```
///
/// And there twice here:
///
/// ```compile_fail,E0025
/// # use graphql_turbo::__private::{Fields, ReadColumns};
/// # struct Size {
/// #     width: i32,
/// #     height: i32,
/// # }
/// # impl Size {
/// const FIELDS: Fields<Self, ReadColumns> = graphql_turbo::__read_fields!(
///     3 ["width" "height"] "" [] [{__Places2 [width & height &]}] [] [__Places1 width]
/// );
/// # }
/// ```
///
/// A default is not in an `unsafe` block, nor may it be of another type:
///
/// ```compile_fail,E0133
/// # use graphql_turbo::__private::{Fields, ReadColumns};
/// # struct Size {
/// #     width: i32,
/// # }
/// unsafe fn width() -> i32 {
///     1
/// }
/// # impl Size {
/// const FIELDS: Fields<Self, ReadColumns> = graphql_turbo::__read_fields!(
///     1 ["width"] "" [] [{__Places1 [width &]}] [all [& Given all.0](.or(None, || width()))] [__Places0]
/// );
/// # }
/// ```
///
/// ```compile_fail,E0308
/// # use graphql_turbo::__private::{Fields, ReadColumns};
/// # struct Size {
/// #     width: i32,
/// # }
/// # impl Size {
/// const FIELDS: Fields<Self, ReadColumns> = graphql_turbo::__read_fields!(
///     1 ["width"] "" [] [{__Places1 [width &]}] [all [& Given all.0](.or(None, || 1_i64))] [__Places0]
/// );
/// # }
/// ```
///
/// ```compile_fail,E0308
/// # use graphql_turbo::__private::{Fields, ReadColumns};
/// # struct Size {
/// #     width: i32,
/// # }
/// # impl Size {
/// const FIELDS: Fields<Self, ReadColumns> = graphql_turbo::__read_fields!(
///     1 ["width"] "" [] [{__Places1 [width &]}] [all [& Given all.0](.is("1", &1_i64))] [__Places0]
/// );
/// # }
/// ```
///
/// Options are for no place but one of these:
///
/// ```compile_fail,E0080
/// # use graphql_turbo::__private::{Fields, ReadColumns};
/// # struct Size {
/// #     width: i32,
/// # }
/// # impl Size {
/// const FIELDS: Fields<Self, ReadColumns> = graphql_turbo::__read_fields!(
///     1 ["width"] "" [] [{__Places1 [width &]}]
///     [all [& Given (std::ptr::null_mut::<i64>())](.or(None, || 1))] [__Places0]
/// );
/// # }
/// # fn main() {
/// Size::FIELDS.entries();
/// # }
/// ```
///
/// The fields are those of no other struct, nor of a union:
///
/// ```compile_fail,E0308
/// # use graphql_turbo::__private::{Fields, ReadColumns};
/// # struct Size {
/// #     width: i32,
/// # }
/// struct Large {
///     width: String,
/// }
/// # impl Size {
/// const FIELDS: Fields<Large, ReadColumns> =
///     graphql_turbo::__read_fields!(1 ["width"] "" [] [{__Places1 [width &]}] [] [__Places0]);
/// # }
/// ```
///
/// ```compile_fail
/// # use graphql_turbo::__private::{Fields, ReadColumns};
/// union Either {
///     width: i32,
/// }
/// impl Either {
///     const FIELDS: Fields<Self, ReadColumns> =
///         graphql_turbo::__read_fields!(1 ["width"] "" [] [{__Places1 [width &]}] [] [__Places0]);
/// }
/// ```
///
/// A field that is a `fn(&'a str)` is not one that is only for a `&'static str`, although
/// that is a supertype of it. It would keep the text of a caller for good:
///
/// ```compile_fail
/// use std::borrow::Cow;
///
/// use graphql_turbo::{registry::*, *};
///
/// struct Keep<'a>(fn(&'a str));
///
/// impl InputType for Keep<'static> {
///     type RawValueType = Self;
///
///     fn type_name() -> Cow<'static, str> {
///         "Keep".into()
///     }
///
///     fn create_type_info(registry: &mut Registry) -> Text {
///         <bool as InputType>::create_type_info(registry)
///     }
///
///     fn parse(_: Option<Value>) -> InputValueResult<Self> {
///         Ok(Keep(|_| {}))
///     }
///
///     fn to_value(&self) -> Result<Value> {
///         Ok(Value::Null)
///     }
///
///     fn as_raw_value(&self) -> Option<&Self> {
///         Some(self)
///     }
/// }
///
/// #[derive(InputObject)]
/// struct Holder<'a> {
///     keep: Keep<'a>,
/// }
/// # fn main() {}
/// ```
///
/// What is written in it is no way around `unsafe`:
///
/// ```compile_fail,E0133
/// # use graphql_turbo::__private::{Fields, ReadColumns};
/// # const unsafe fn seven() -> fn() -> u8 {
/// #     || 7
/// # }
/// struct Small {
///     value: u8,
/// }
/// impl Small {
///     const FIELDS: Fields<Self, ReadColumns> = graphql_turbo::__read_fields!(
///         1 ["value"] "" [] [{__Places1 [value &]}] [all [& Given all.0](.or(None, seven()))] [__Places0]
///     );
/// }
/// ```
///
/// ```compile_fail,E0133
/// use graphql_turbo::__private::{places::{__Places0, __Places1}, read_fields, readable};
///
/// let (one, mut two) = (1_u8, true);
/// let places = readable(__Places1(&raw mut two));
/// let _: [_; 1] = read_fields(&raw const one, &[""], &places, [], __Places0());
/// ```
#[doc(hidden)]
#[macro_export]
macro_rules! __read_fields {
    (
        $count:literal [$($name:literal)*] $descriptions:literal
        [$($then:tt)?] [$({$places:tt $([$($field:tt $and:tt)*])+})+] [$($all:ident $([$at:tt $given:tt $($slot:tt)+]($($options:tt)+))+)?]
        [$($more_places:ident $($skipped:ident)*);+]
    ) => {{
        let __gql_fields: &'static [_; $count] = &const {
            let mut __gql_object = $crate::__private::mem::MaybeUninit::<Self>::uninit();
            let __gql_object = &raw mut __gql_object as *mut Self;
            // SAFETY: as in `__read_object`.
            let mut __gql_places = unsafe {
                let Self { $($($($field: _,)*)+)+ $($($skipped: _,)*)+ } = *__gql_object;
                let Self { .. } = *__gql_object;
                use $crate::__private::places::{$($then,)? $($places),*};
                $crate::__private::readable($crate::__places!(__gql_object [$($then)?] $({$places $([$($field $and)*])+})+))
            };
            // What comes from outside is not in the `unsafe` block.
            $(let $all = &__gql_places.0;)?
            let __gql_given = [$($($crate::__given!([$at $($slot)+] $given $($options)+)),+)?];
            // SAFETY: as above.
            unsafe {
                $crate::__private::read_fields(
                    __gql_object,
                    &[$($name),*],
                    &raw mut __gql_places,
                    __gql_given,
                    $crate::__made_places!(__gql_object $($more_places $($skipped)*);+),
                )
            }
        };
        // SAFETY: the places are those of fields of an object of this type, and there is
        // one for each of these.
        unsafe {
            $crate::__private::Fields::<Self, _>::new(
                $crate::__private::ReadColumns::new(__gql_fields, $descriptions),
            )
        }
    }};
}

/// All that an input object needs whose fields are read without any code for it: its name
/// and its description in the schema, the same as for [`__read_fields!`], and an
/// [`InputObjectDesc`] if there is more to it.
///
/// ```compile_fail,E0133
/// struct Small {
///     value: u8,
/// }
/// graphql_turbo::__read_object! {
///     Small "[Small!]!" "" 1 ["value"] "" [] [{__Places1 [value &]}] [] [__Places0] std::mem::zeroed()
/// }
/// # fn main() {}
/// ```
///
/// ```compile_fail
/// struct Small {
///     value: u8,
///     other: u8,
/// }
/// graphql_turbo::__read_object! {
///     Small "[Small!]!" "" 1 ["value"] "" [] [{__Places1 [value &]}] [] [__Places0]
/// }
/// # fn main() {}
/// ```
#[doc(hidden)]
#[macro_export]
macro_rules! __read_object {
    (
        $ty:tt $(#[allow($allow:ident)])? $listed:literal $description:literal
        $count:literal [$($name:literal)*] $descriptions:literal
        [$($then:tt)?] [$({$places:tt $([$($field:tt $and:tt)*])+})+] [$($all:ident $([$at:tt $given:tt $($slot:tt)+]($($options:tt)+))+)?]
        [$($more_places:ident $($skipped:ident)*);+] $($more:expr)?
    ) => {
        $(#[allow($allow)])?
        impl $crate::InputType for $ty {
            type RawValueType = Self;

            const READS: $crate::__private::Reads<Self> = {
                static __GQL_TABLE: $crate::__private::ReadTable<$count> = {
                    use $crate::__private::NotDropped as _;

                    let mut __gql_object =
                        $crate::__private::mem::MaybeUninit::<$ty>::uninit();
                    let __gql_object = &raw mut __gql_object as *mut $ty;
                    // SAFETY: only places are taken, and nothing of the object is read, for
                    // the patterns take nothing of it. The first one does not compile if a
                    // field is missing or there twice, nor if one is no field of the type
                    // itself. The second one does not for a union.
                    let mut __gql_places = unsafe {
                        let $ty { $($($($field: _,)*)+)+ $($($skipped: _,)*)+ } = *__gql_object;
                        let $ty { .. } = *__gql_object;
                        use $crate::__private::places::{$($then,)? $($places),*};
                        $crate::__private::readable($crate::__places!(__gql_object [$($then)?] $({$places $([$($field $and)*])+})+))
                    };
                    // What comes from outside is not in the `unsafe` block.
                    $(let $all = &__gql_places.0;)?
                    let __gql_given = [$($($crate::__given!([$at $($slot)+] $given $($options)+)),+)?];
                    let __gql_more = [$(const { &$more })?];
                    // SAFETY: as above, so the places are those of the fields of an object
                    // of this type, and there is one for each of these. The options are for
                    // some that are in there: a constant does not compile that measures how
                    // far apart the places of two variables are. It is this static that the
                    // table is for.
                    unsafe {
                        $crate::__private::read_table(
                            &__GQL_TABLE,
                            [$crate::__rust_name!($ty), $listed, $description, $descriptions],
                            __gql_more,
                            $crate::__private::Dropped::<$ty>::BY_ITSELF,
                            __gql_object,
                            &[$($name),*],
                            &raw mut __gql_places,
                            __gql_given,
                            $crate::__made_places!(__gql_object $($more_places $($skipped)*);+),
                        )
                    }
                };
                // SAFETY: it is the table of this type.
                unsafe { $crate::__private::Reads::object(&__GQL_TABLE) }
            };
        }
        impl $crate::InputObjectType for $ty {}
    };
}

#[cfg(all(test, feature = "resolvers"))]
mod tests {
    use std::{
        panic::{AssertUnwindSafe, catch_unwind},
        sync::{
            Mutex,
            atomic::{AtomicUsize, Ordering},
        },
    };

    use super::{super::output::Kind, *};
    use crate::{
        Enum, InputObject, SimpleObject,
        resolver_utils::{ObjectRef, container::RustObject},
        value,
    };

    #[derive(Enum, Copy, Clone, Debug, Eq, PartialEq)]
    #[graphql(internal)]
    enum Color {
        Red,
        Green,
    }

    /// Nobody's word is taken for the parts of the tables, and none is left out.
    #[test]
    fn tables_can_be_shared() {
        fn is_sync<T: Sync>(_: &T) {}
        fn held<const N: usize>(table: &HeldTable<N>) {
            let HeldTable { head, fields } = table;
            is_sync(head);
            is_sync(fields);
        }
        fn read<const N: usize>(table: &ReadTable<N>) {
            let ReadTable { head, fields } = table;
            is_sync(head);
            is_sync(fields);
        }
        let _ = (held::<1>, read::<1>);
    }

    fn size(value: &mut u8) {
        *value *= 2;
    }

    /// Fields of many sizes, in an order that the compiler changes.
    #[derive(InputObject, SimpleObject, Debug, PartialEq)]
    #[graphql(internal, input_name = "MixedInput")]
    struct Mixed {
        small: bool,
        text: String,
        #[graphql(default = 3, process_with = "size")]
        byte: u8,
        next: Option<Box<Mixed>>,
        #[graphql(default)]
        numbers: Vec<i64>,
        color: Option<Color>,
        #[graphql(skip)]
        hidden: u16,
        wide: f64,
    }

    fn mixed() -> Mixed {
        Mixed {
            small: true,
            text: "outer".to_owned(),
            byte: 6,
            next: Some(Box::new(Mixed {
                small: false,
                text: "inner".to_owned(),
                byte: 3,
                next: None,
                numbers: vec![],
                color: None,
                hidden: 0,
                wide: -0.5,
            })),
            numbers: vec![1, 2],
            color: Some(Color::Green),
            hidden: 0,
            wide: 2.5,
        }
    }

    fn mixed_value() -> Value {
        value!({
            "wide": 2.5,
            "color": "GREEN",
            "small": true,
            "text": "outer",
            "byte": 3,
            "next": { "small": false, "text": "inner", "wide": -0.5 },
            "numbers": [1, 2],
        })
    }

    #[test]
    fn an_object_is_read_and_written() {
        let object = Mixed::read_value(&mut Supplied::from(Some(mixed_value()))).unwrap();
        assert_eq!(object, mixed());
        assert_eq!(
            object.to_value().unwrap().to_string(),
            "{small: true, text: \"outer\", byte: 6, next: {small: false, text: \"inner\", \
             byte: 3, next: null, numbers: [], color: null, wide: -0.5}, numbers: [1, 2], \
             color: GREEN, wide: 2.5}"
        );
    }

    /// A row reads the fields of each type from where they are.
    #[test]
    fn fields_are_read_without_views() {
        use graphql_turbo_value::{__private::TextRow, JsonWriter};

        struct One<'a> {
            reader: Reader<'a>,
            slot: u16,
        }

        impl TextRow<'static, 1> for One<'_> {
            type Value = u16;

            fn next(&mut self) -> Option<(&'static [u8; 1], usize, u16)> {
                Some((b":", 1, self.slot))
            }

            fn write<S: Spot>(&self, slot: u16, spot: S) -> S::Put {
                self.reader.write(slot, spot)
            }
        }

        #[derive(SimpleObject)]
        #[graphql(internal)]
        struct Each {
            yes: bool,
            a: i8,
            b: i16,
            c: i32,
            d: i64,
            e: isize,
            f: u8,
            g: u16,
            h: u32,
            i: u64,
            j: usize,
            k: f32,
            l: f64,
            text: String,
            lent: &'static str,
            id: ID,
            color: Color,
            some: Option<i32>,
            none: Option<String>,
            boxed: Box<String>,
            shared: Option<Arc<Option<u8>>>,
            list: Vec<i32>,
            shared_str: Arc<str>,
        }

        let each = Each {
            yes: true,
            a: -1,
            b: -2,
            c: -3,
            d: 1 << 40,
            e: -5,
            f: 6,
            g: 7,
            h: u32::MAX,
            i: 9,
            j: 10,
            k: 0.5,
            l: f64::NAN,
            text: "text".to_owned(),
            lent: "lent",
            id: ID::from("id"),
            color: Color::Green,
            some: Some(11),
            none: None,
            boxed: Box::new("boxed".to_owned()),
            shared: Some(Arc::new(Some(12))),
            list: vec![1],
            shared_str: "shared".into(),
        };
        let view = each.view();
        let Kind::Object(ObjectRef::Rust(RustObject::Plain(object))) = view.kind else {
            panic!("no object");
        };
        let texts = |long| {
            let reader = object.reader(long);
            // One more than there are.
            let texts = (0..24).map(|slot| {
                let wrote = |mut out: JsonWriter, wrote: usize| {
                    let text = std::mem::take(out.text_mut());
                    let text = String::from_utf8(text).unwrap();
                    assert_eq!(text.starts_with(':'), wrote == 1);
                    (wrote == 1).then(|| text[1..].to_owned())
                };
                let mut row = One { reader, slot };
                let mut out = JsonWriter::with_capacity(256);
                let count = out.narrow(1, &mut row);
                let number = wrote(out, count);
                let mut out = JsonWriter::with_capacity(256);
                let count = out.mixed(1, &mut row);
                let text = wrote(out, count);
                match object.shape(slot) {
                    Shape::Number => assert_eq!(number, text),
                    Shape::Text => assert!(number.is_none_or(|text| text == "null")),
                    Shape::Other => assert!(number.is_none() && text.is_none()),
                }
                text.unwrap_or_default()
            });
            texts.collect::<Vec<_>>().join(" ")
        };
        assert_eq!(
            texts(true),
            "true -1 -2 -3 1099511627776 -5 6 7 4294967295 9 10 0.5  \"text\" \"lent\" \"id\" \
             \"GREEN\" 11 null \"boxed\" 12   "
        );
        assert_eq!(
            texts(false),
            "true -1 -2 -3  -5 6 7  9 10 0.5  \"text\" \"lent\" \"id\" \"GREEN\" 11 null \"boxed\" 12   "
        );

        struct Items<'a>(Slice<'a>, usize);

        impl TextRow<'static, 1> for Items<'_> {
            type Value = usize;

            fn next(&mut self) -> Option<(&'static [u8; 1], usize, usize)> {
                self.1 += 1;
                Some((b",", 1, self.1 - 1))
            }

            fn write<S: Spot>(&self, index: usize, spot: S) -> S::Put {
                self.0.write(index, true, spot)
            }
        }

        let list = Slice::new(&[1_i16, 30, -2]);
        assert_eq!(list.shape(), Shape::Number);
        let mut out = JsonWriter::with_capacity(256);
        // It ends where the list does.
        assert_eq!(out.narrow(4, &mut Items(list, 0)), 3);
        assert_eq!(std::mem::take(out.text_mut()), b",1,30,-2");
    }

    fn text(view: &View<'_>) -> String {
        match &view.kind {
            Kind::Str(text) => (*text).to_owned(),
            _ => panic!("no text"),
        }
    }

    #[test]
    fn an_object_shows_its_fields() {
        let objects = vec![mixed(), mixed()];
        let list = Slice::new(&objects);
        assert_eq!(list.len(), 2);
        for index in 0..2 {
            let view = list.at(index);
            let Kind::Object(ObjectRef::Rust(RustObject::Plain(object))) = view.kind else {
                panic!("no object");
            };
            let names: Vec<_> = object.table().fields.names().collect();
            assert_eq!(
                names,
                ["small", "text", "byte", "next", "numbers", "color", "wide"]
            );
            assert_eq!(text(&object.held(1)), "outer");
            assert!(matches!(object.held(0).kind, Kind::Bool(true)));
            let next = object.held(3);
            let Kind::Object(ObjectRef::Rust(RustObject::Plain(next))) = next.kind else {
                panic!("no object");
            };
            assert_eq!(text(&next.held(1)), "inner");
            assert!(matches!(next.held(3).kind, Kind::Null));
            // There is no such field.
            assert!(matches!(object.held(7).kind, Kind::Null));
            assert!(matches!(object.held(u16::MAX).kind, Kind::Null));
        }
        assert!(matches!(list.at(2).kind, Kind::Null));
        assert!(matches!(list.at(usize::MAX).kind, Kind::Null));
        assert_eq!(Slice::new::<Mixed>(&[]).len(), 0);
    }

    /// Held by who counts.
    static ALL: Mutex<()> = Mutex::new(());
    static LIVE: AtomicUsize = AtomicUsize::new(0);
    static MADE: AtomicUsize = AtomicUsize::new(0);

    #[derive(Debug)]
    struct Tracked(#[allow(dead_code)] String);

    impl Tracked {
        fn new(text: &str) -> Self {
            LIVE.fetch_add(1, Ordering::Relaxed);
            MADE.fetch_add(1, Ordering::Relaxed);
            Self(text.to_owned())
        }
    }

    impl Drop for Tracked {
        fn drop(&mut self) {
            LIVE.fetch_sub(1, Ordering::Relaxed);
        }
    }

    /// The same without a size, but with an alignment.
    #[derive(Debug)]
    struct Nothing(#[allow(dead_code)] [u64; 0]);

    impl Nothing {
        fn new(_: &str) -> Self {
            LIVE.fetch_add(1, Ordering::Relaxed);
            MADE.fetch_add(1, Ordering::Relaxed);
            Self([])
        }
    }

    impl Drop for Nothing {
        fn drop(&mut self) {
            LIVE.fetch_sub(1, Ordering::Relaxed);
        }
    }

    macro_rules! tracked {
        ($($ty:ident)*) => {$(
            impl InputType for $ty {
                type RawValueType = Self;

                fn type_name() -> Cow<'static, str> {
                    stringify!($ty).into()
                }

                fn create_type_info(_: &mut crate::registry::Registry) -> crate::registry::Text {
                    concat!(stringify!($ty), "!").into()
                }

                fn parse(value: Option<Value>) -> InputValueResult<Self> {
                    match value {
                        Some(Value::String(text)) if text == "panic" => panic!("asked for"),
                        Some(Value::String(text)) => Ok(Self::new(&text)),
                        value => Err(InputValueError::expected_type(value.unwrap_or_default())),
                    }
                }

                fn to_value(&self) -> crate::Result<Value> {
                    Ok(Value::Null)
                }

                fn as_raw_value(&self) -> Option<&Self> {
                    Some(self)
                }
            }
        )*};
    }

    /// The drop of it panics if it says so.
    #[derive(Debug)]
    struct Panicky(bool);

    impl Panicky {
        fn new(text: &str) -> Self {
            LIVE.fetch_add(1, Ordering::Relaxed);
            MADE.fetch_add(1, Ordering::Relaxed);
            Self(text == "panic later")
        }
    }

    impl Drop for Panicky {
        fn drop(&mut self) {
            LIVE.fetch_sub(1, Ordering::Relaxed);
            assert!(!self.0, "asked for");
        }
    }

    tracked!(Tracked Nothing Panicky);

    /// Reads `value`, of which `made` parts are made, and all are dropped if it is not there.
    fn check_drops<T: InputType>(value: Value, made: usize, is_there: bool) {
        MADE.store(0, Ordering::Relaxed);
        let said = value.to_string();
        let read = catch_unwind(AssertUnwindSafe(|| {
            T::read_value(&mut Supplied::from(Some(value))).ok()
        }));
        assert_eq!(matches!(read, Ok(Some(_))), is_there, "{said}");
        assert_eq!(MADE.load(Ordering::Relaxed), made, "{said}");
        let left = if is_there { made } else { 0 };
        assert_eq!(LIVE.load(Ordering::Relaxed), left, "{said}");
        drop(read);
        assert_eq!(LIVE.load(Ordering::Relaxed), 0, "{said}");
    }

    /// The same for the value by itself, as what is in another one, and after `first`, which
    /// is right and has `parts`.
    fn check_drops_in_all<T: InputType>(
        value: &Value,
        made: usize,
        is_there: bool,
        (first, parts): (&Value, usize),
    ) {
        check_drops::<T>(value.clone(), made, is_there);
        check_drops::<Option<Box<T>>>(value.clone(), made, is_there);
        check_drops::<Arc<T>>(value.clone(), made, is_there);
        let list = Value::List(vec![first.clone(), value.clone()]);
        check_drops::<Vec<T>>(list, parts + made, is_there);
    }

    fn refuse(value: &mut Tracked) {
        assert!(value.0 != "refused", "asked for");
    }

    #[derive(InputObject, Debug)]
    #[graphql(internal)]
    struct Three {
        #[allow(dead_code)]
        one: Tracked,
        #[graphql(default_with = "Tracked::new(\"two\")", process_with = "refuse")]
        #[allow(dead_code)]
        two: Tracked,
        #[allow(dead_code)]
        three: Tracked,
    }

    /// Every field that was read is dropped once, and no other is.
    #[test]
    fn what_was_read_is_dropped() {
        let _all = ALL.lock().unwrap();
        for (value, made, is_there) in [
            (value!({"one": "1", "two": "2", "three": "3"}), 3, true),
            (value!({"one": "1", "three": "3"}), 3, true),
            (value!({"one": "1", "two": "2", "three": 3}), 2, false),
            (value!({"one": "1", "two": 2, "three": "3"}), 1, false),
            (value!({"one": 1}), 0, false),
            (value!({}), 0, false),
            (value!([]), 0, false),
            (value!({"one": "1", "two": "refused"}), 2, false),
            (value!({"one": "1", "two": "2", "three": "panic"}), 2, false),
            (value!({"one": "panic"}), 0, false),
        ] {
            MADE.store(0, Ordering::Relaxed);
            let said = value.to_string();
            let read = catch_unwind(AssertUnwindSafe(|| {
                Three::read_value(&mut Supplied::from(Some(value))).ok()
            }));
            assert_eq!(matches!(read, Ok(Some(_))), is_there, "{said}");
            assert_eq!(MADE.load(Ordering::Relaxed), made, "{said}");
            let left = if is_there { 3 } else { 0 };
            assert_eq!(LIVE.load(Ordering::Relaxed), left, "{said}");
            drop(read);
            assert_eq!(LIVE.load(Ordering::Relaxed), 0, "{said}");
        }
    }

    fn refuse_whole(object: &Checked) -> Result<(), &'static str> {
        assert!(object.one.0 != "panic whole", "asked for");
        if object.one.0 == "refused whole" {
            return Err("not this one");
        }
        Ok(())
    }

    #[derive(InputObject, Debug)]
    #[graphql(internal, validator = "refuse_whole")]
    struct Checked {
        one: Tracked,
        #[allow(dead_code)]
        two: Tracked,
    }

    /// The same for an object that is looked at once it is complete, by itself and as what
    /// is in another value.
    #[test]
    fn what_a_validator_refuses_is_dropped() {
        let _all = ALL.lock().unwrap();
        for (value, made, is_there) in [
            (value!({"one": "1", "two": "2"}), 2, true),
            (value!({"one": "1", "two": 2}), 1, false),
            (value!({"one": "refused whole", "two": "2"}), 2, false),
            (value!({"one": "panic whole", "two": "2"}), 2, false),
        ] {
            let first = value!({"one": "1", "two": "2"});
            check_drops_in_all::<Checked>(&value, made, is_there, (&first, 2));
        }
    }

    #[derive(InputObject)]
    #[graphql(
        internal,
        concrete(name = "EachTracked", params(Tracked)),
        concrete(name = "EachNothing", params(Nothing))
    )]
    #[allow(dead_code)]
    struct Each<T: InputType> {
        first: Nothing,
        one: T,
        two: Nothing,
        three: T,
        last: Nothing,
    }

    fn refuse_each<T: InputType>(object: &EachChecked<T>) -> Result<(), &'static str> {
        match object.refuse {
            Some(1) => Err("not this one"),
            Some(_) => panic!("asked for"),
            None => Ok(()),
        }
    }

    #[derive(InputObject)]
    #[graphql(
        internal,
        validator = "refuse_each",
        concrete(name = "EachTrackedChecked", params(Tracked)),
        concrete(name = "EachNothingChecked", params(Nothing))
    )]
    #[allow(dead_code)]
    struct EachChecked<T: InputType> {
        refuse: Option<i32>,
        first: Nothing,
        one: T,
        two: Nothing,
        three: T,
        last: Nothing,
    }

    /// A struct that is written up to any of its fields when that one is wrong or panics,
    /// with fields that take no room, and of a type with a parameter.
    #[test]
    fn what_is_before_any_field_is_dropped() {
        let _all = ALL.lock().unwrap();
        let right = value!({"first": "", "one": "1", "two": "", "three": "3", "last": ""});
        let first = (&right, 5);
        check_drops_in_all::<Each<Tracked>>(&right, 5, true, first);
        check_drops_in_all::<Each<Nothing>>(&right, 5, true, first);
        check_drops_in_all::<EachChecked<Tracked>>(&right, 5, true, first);
        check_drops_in_all::<EachChecked<Nothing>>(&right, 5, true, first);

        let with = |name: &str, field: Value| {
            let Value::Object(mut fields) = right.clone() else {
                panic!("it is one");
            };
            fields.insert(Name::new(name), field);
            Value::Object(fields)
        };
        for (made, name) in ["first", "one", "two", "three", "last"].iter().enumerate() {
            for wrong in [value!(1), value!("panic")] {
                let value = with(name, wrong);
                check_drops_in_all::<Each<Tracked>>(&value, made, false, first);
                check_drops_in_all::<Each<Nothing>>(&value, made, false, first);
                check_drops_in_all::<EachChecked<Tracked>>(&value, made, false, first);
                check_drops_in_all::<EachChecked<Nothing>>(&value, made, false, first);
            }
        }
        for refuse in [1, 2] {
            let value = with("refuse", value!(refuse));
            check_drops_in_all::<EachChecked<Tracked>>(&value, 5, false, first);
            check_drops_in_all::<EachChecked<Nothing>>(&value, 5, false, first);
        }
        check_drops::<Vec<Nothing>>(value!(["", "", ""]), 3, true);
        check_drops::<Vec<Nothing>>(value!(["", "", 1]), 2, false);
        check_drops::<Vec<Nothing>>(value!(["", "", "panic"]), 2, false);
    }

    #[derive(InputObject)]
    #[graphql(internal)]
    #[allow(dead_code)]
    struct Outer {
        one: Tracked,
        #[graphql(flatten)]
        inner: Inner,
        three: Tracked,
    }

    #[derive(InputObject)]
    #[graphql(internal)]
    struct Inner {
        one: Tracked,
        #[allow(dead_code)]
        two: Tracked,
    }

    /// A key that two objects read, as one is flattened into the other.
    #[test]
    fn a_field_of_two_objects() {
        let _all = ALL.lock().unwrap();
        let right = value!({"one": "1", "two": "2", "three": "3"});
        let first = (&right, 4);
        check_drops_in_all::<Outer>(&right, 4, true, first);
        for (value, made) in [
            (value!({"one": "1", "two": 2, "three": "3"}), 2),
            (value!({"one": "1", "two": "panic", "three": "3"}), 2),
            (value!({"one": "1", "two": "2", "three": 3}), 3),
            (value!({"one": "1", "two": "2", "three": "panic"}), 3),
        ] {
            check_drops_in_all::<Outer>(&value, made, false, first);
            // Larger than a value, so the list grows on the way, with those in it.
            assert!(size_of::<Outer>() > size_of::<Value>());
            let mut list = vec![right.clone(); 30];
            check_drops::<Vec<Outer>>(Value::List(list.clone()), 120, true);
            list.push(value);
            check_drops::<Vec<Outer>>(Value::List(list), 120 + made, false);
        }
    }

    /// JSON can have a key twice. The last one counts, and is read once.
    #[test]
    fn a_key_that_is_there_twice() {
        let _all = ALL.lock().unwrap();
        let json = r#"{"one": "1", "two": "2", "one": "3"}"#;
        let value: Value = graphql_turbo_value::json::from_str(json).unwrap();
        let read = Inner::read_value(&mut Supplied::from(Some(value.clone())));
        assert_eq!(read.ok().unwrap().one.0, "3");
        check_drops::<Inner>(value, 2, true);
    }

    /// It takes no room.
    #[derive(Enum, Copy, Clone, Debug, Eq, PartialEq)]
    #[graphql(internal)]
    enum Only {
        One,
    }

    /// Of more than one byte, most of which `One` leaves zero.
    #[derive(Enum, Copy, Clone, Debug, Eq, PartialEq)]
    #[graphql(internal)]
    #[repr(u32)]
    enum Large {
        One = 1,
        Most = u32::MAX,
    }

    #[test]
    fn enums_of_other_sizes() {
        assert_eq!((size_of::<Only>(), size_of::<Large>()), (0, 4));
        let names = Value::List(vec![Value::Enum(Name::new("ONE")), Value::Null]);
        assert_eq!(list_of(&names).ok(), Some(vec![Some(Only::One), None]));
        assert_eq!(list_of(&names).ok(), Some(vec![Some(Large::One), None]));
        assert!(list_of::<Only>(&names).is_err());
        let names = Value::List(
            ["ONE", "MOST"]
                .map(|name| Value::Enum(Name::new(name)))
                .into(),
        );
        assert_eq!(list_of(&names).ok(), Some(vec![Large::One, Large::Most]));
        assert!(list_of::<Only>(&names).is_err());
    }

    #[expect(clippy::unnecessary_wraps, reason = "it is a validator")]
    fn refuse_all(object: &DropPanics) -> Result<(), &'static str> {
        if object.refuse.is_some() {
            return Err("not this one");
        }
        Ok(())
    }

    #[derive(InputObject)]
    #[graphql(internal, validator = "refuse_all")]
    #[allow(dead_code)]
    struct DropPanics {
        refuse: Option<i32>,
        a: Panicky,
        b: Panicky,
        c: Panicky,
    }

    /// The others are dropped all the same, and so is the error.
    #[test]
    fn a_refused_object_whose_drop_panics() {
        let _all = ALL.lock().unwrap();
        let right = value!({"a": "", "b": "", "c": ""});
        for (value, made) in [
            (
                value!({"refuse": 1, "a": "panic later", "b": "", "c": ""}),
                3,
            ),
            (
                value!({"refuse": 1, "a": "", "b": "panic later", "c": ""}),
                3,
            ),
            // Before there is an object to refuse.
            (value!({"a": "panic later", "b": "", "c": 1}), 2),
            (value!({"a": "", "b": "panic later", "c": 1}), 2),
        ] {
            check_drops_in_all::<DropPanics>(&value, made, false, (&right, 3));
        }
    }

    /// An enum by hand. With another number of names than of values it would not compile.
    #[derive(Copy, Clone, Debug, Eq, PartialEq)]
    struct Odd(u8);

    impl crate::resolver_utils::EnumType for Odd {
        const NAMES: &'static [&'static str] = &["ONE", "THREE"];
        const VALUES: &'static [Self] = &[Self(1), Self(3)];
    }

    impl InputType for Odd {
        type RawValueType = Self;
        const READS: Reads<Self> = Reads::enumeration();

        fn type_name() -> Cow<'static, str> {
            "Odd".into()
        }

        fn create_type_info(_: &mut crate::registry::Registry) -> crate::registry::Text {
            "Odd!".into()
        }
    }

    #[test]
    fn an_enum_by_hand() {
        let names = |names: &[&str]| {
            let names = names.iter().map(|name| Value::Enum(Name::new(name)));
            Value::List(names.collect())
        };
        let read = list_of::<Odd>(&names(&["THREE", "ONE"]));
        assert_eq!(read.ok(), Some(vec![Odd(3), Odd(1)]));
        assert!(list_of::<Odd>(&names(&["ONE", "FIVE"])).is_err());
    }

    fn refuse_aligned(object: &AlignedChecked) -> Result<(), &'static str> {
        assert!(std::ptr::from_ref(object).addr().is_multiple_of(64));
        match object.number {
            1 => Err("not this one"),
            2 => panic!("asked for"),
            _ => Ok(()),
        }
    }

    #[derive(InputObject)]
    #[graphql(internal, validator = "refuse_aligned")]
    #[repr(align(64))]
    struct AlignedChecked {
        #[allow(dead_code)]
        text: Tracked,
        number: i64,
    }

    #[test]
    fn an_aligned_validated_object_in_an_arc() {
        let _all = ALL.lock().unwrap();
        let right = value!({"text": "", "number": 3});
        for (number, is_there) in [(3, true), (1, false), (2, false)] {
            let value = value!({"text": "", "number": number});
            check_drops_in_all::<AlignedChecked>(&value, 1, is_there, (&right, 1));
            check_drops::<Option<AlignedChecked>>(value, 1, is_there);
        }
        let read = Arc::<AlignedChecked>::read_value(&mut Supplied::from(Some(right)));
        let read = read.ok().unwrap();
        assert!(Arc::as_ptr(&read).addr().is_multiple_of(64));
        assert_eq!(read.number, 3);
    }

    static OWN: AtomicUsize = AtomicUsize::new(0);

    fn refuse_own(object: &Own) -> Result<(), &'static str> {
        match object.a.0.as_str() {
            "refused" => Err("not this one"),
            "panic later" => panic!("asked for"),
            _ => Ok(()),
        }
    }

    #[derive(InputObject)]
    #[graphql(internal, validator = "refuse_own")]
    struct Own {
        a: Tracked,
        #[allow(dead_code)]
        b: Tracked,
    }

    impl Drop for Own {
        fn drop(&mut self) {
            OWN.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Its own drop runs for an object that was complete, and for no other.
    #[test]
    fn a_validated_object_with_its_own_drop() {
        fn check<T: InputType>(value: &Value, made: usize, is_there: bool, dropped: usize) {
            OWN.store(0, Ordering::Relaxed);
            check_drops::<T>(value.clone(), made, is_there);
            assert_eq!(OWN.load(Ordering::Relaxed), dropped, "{value}");
        }

        let _all = ALL.lock().unwrap();
        let right = value!({"a": "", "b": ""});
        for (value, made, is_there, dropped) in [
            (right.clone(), 2, true, 1),
            (value!({"a": "", "b": 1}), 1, false, 0),
            (value!({"a": "", "b": "panic"}), 1, false, 0),
            (value!({"a": "refused", "b": ""}), 2, false, 1),
            (value!({"a": "panic later", "b": ""}), 2, false, 1),
        ] {
            check::<Own>(&value, made, is_there, dropped);
            check::<Option<Box<Own>>>(&value, made, is_there, dropped);
            check::<Arc<Own>>(&value, made, is_there, dropped);
            let list = Value::List(vec![right.clone(), value]);
            check::<Vec<Own>>(&list, 2 + made, is_there, 1 + dropped);
        }
    }

    #[derive(InputObject)]
    #[graphql(internal)]
    #[allow(dead_code)]
    struct OuterChecked {
        one: Tracked,
        #[graphql(flatten)]
        inner: Checked,
        last: Tracked,
    }

    #[test]
    fn a_flattened_object_with_a_validator() {
        let _all = ALL.lock().unwrap();
        let right = value!({"one": "", "two": "", "last": ""});
        for (value, made, is_there) in [
            (right.clone(), 4, true),
            (
                value!({"one": "refused whole", "two": "", "last": ""}),
                3,
                false,
            ),
            (
                value!({"one": "panic whole", "two": "", "last": ""}),
                3,
                false,
            ),
            (value!({"one": "", "two": "", "last": 1}), 3, false),
            (value!({"one": "", "two": "", "last": "panic"}), 3, false),
        ] {
            check_drops_in_all::<OuterChecked>(&value, made, is_there, (&right, 4));
        }
    }

    fn refuse_one(object: &Defaults) -> Result<(), &'static str> {
        if object.c == 1 {
            return Err("not this one");
        }
        Ok(())
    }

    #[derive(InputObject)]
    #[graphql(internal, validator = "refuse_one")]
    #[allow(dead_code)]
    struct Defaults {
        a: Tracked,
        #[graphql(default_with = "vec![Tracked::new(\"\"), Tracked::new(\"\")]")]
        b: Vec<Tracked>,
        c: i32,
    }

    #[test]
    fn a_validated_object_with_defaults() {
        use crate::{
            Variables,
            budget::{Counters, Requested, ValueMeter},
        };

        let _all = ALL.lock().unwrap();
        let right = value!({"a": "", "c": 2});
        let first = (&right, 3);
        check_drops_in_all::<Defaults>(&right, 3, true, first);
        check_drops_in_all::<Defaults>(&value!({"a": "", "c": "x"}), 3, false, first);
        check_drops_in_all::<Defaults>(&value!({"a": "", "c": 1}), 3, false, first);

        // The default counts for three: one before it is made, and the rest once it is there.
        for (limit, made, is_there) in [(0, 1, false), (1, 3, false), (2, 3, false), (3, 3, true)] {
            MADE.store(0, Ordering::Relaxed);
            let (counters, requested) = (Counters::default(), Requested::default());
            let variables = Variables::default();
            let values = ValueMeter::new(&counters, &requested).values(limit, &variables);
            let mut value = Supplied::absent(&values);
            value.from = Source::Lent(&right);
            let read = Defaults::read_value(&mut value).ok();
            assert_eq!(read.is_some(), is_there, "{limit}");
            assert_eq!(MADE.load(Ordering::Relaxed), made, "{limit}");
            drop(read);
            assert_eq!(LIVE.load(Ordering::Relaxed), 0, "{limit}");
        }
    }

    #[test]
    fn an_owned_list_that_leaves_the_quick_way() {
        fn read<T: InputType>(value: Value) -> Option<T> {
            T::read_value(&mut Supplied::from(Some(value))).ok()
        }

        assert_eq!(read(value!([1, 2, 255])), Some(vec![1_u8, 2, 255]));
        let most = 1_i64 << 40;
        assert_eq!(read::<Vec<u64>>(value!([1, 2, most])), None);
        for wrong in [value!([1, 2, 256]), value!([1, 2, "x"]), value!([1, null])] {
            assert_eq!(read::<Vec<u8>>(wrong), None);
        }
        let some = Some(vec![Some(1_u8), None, Some(255)]);
        assert_eq!(read(value!([1, null, 255])), some);
        for wrong in [value!([1, 2, 256]), value!([1, 2, "x"])] {
            assert_eq!(read::<Vec<Option<u8>>>(wrong), None);
        }
    }

    // Miri takes minutes for the sizes that fill a stack, and has no use for them: what it
    // looks for is a write beyond a place or to one that is not there. For that, a field
    // that is larger than any register and a list and a box in each other a few times do.
    const WIDTH: usize = if cfg!(miri) { 8 } else { 1024 };

    /// Several values of the stack would be needed to have it there for each step.
    #[derive(Clone)]
    struct Wide([u64; WIDTH]);

    impl Default for Wide {
        fn default() -> Self {
            Self([7; WIDTH])
        }
    }

    #[derive(InputObject)]
    #[graphql(internal)]
    struct Deep {
        #[graphql(skip)]
        wide: Wide,
        next: Option<Box<Deep>>,
        #[graphql(default)]
        list: Vec<Deep>,
    }

    #[expect(clippy::unnecessary_wraps, reason = "it is a validator")]
    fn any(_: &DeepChecked) -> Result<(), &'static str> {
        Ok(())
    }

    /// The same, which is asked to read itself.
    #[derive(InputObject)]
    #[graphql(internal, validator = "any")]
    struct DeepChecked {
        #[graphql(skip)]
        wide: Wide,
        next: Option<Box<DeepChecked>>,
        #[graphql(default)]
        list: Vec<DeepChecked>,
    }

    trait IsDeep: InputType {
        fn parts(&self) -> (&Wide, Option<&Self>);
    }

    macro_rules! deep {
        ($($ty:ident)*) => {$(
            impl IsDeep for $ty {
                fn parts(&self) -> (&Wide, Option<&Self>) {
                    (&self.wide, self.next.as_deref().or(self.list.first()))
                }
            }
        )*};
    }

    deep!(Deep DeepChecked);

    /// What is in each other at most is read on half of a thread's stack, however large the
    /// objects are: they are not on it.
    #[test]
    fn large_objects_in_each_other() {
        fn check<T: IsDeep>(list: bool, depth: usize) {
            let mut value = value!({});
            for _ in 1..depth {
                value = if list {
                    value!({ "list": [value] })
                } else {
                    value!({ "next": value })
                };
            }
            let read = || {
                let object = Box::<T>::read_value(&mut Supplied::uncounted(Source::Lent(&value)));
                let object = object.unwrap_or_else(|_| panic!("it is right"));
                let mut next = Some(&*object);
                let mut count = 0;
                while let Some((wide, more)) = next.map(T::parts) {
                    assert_eq!(wide.0[WIDTH - 1], 7);
                    next = more;
                    count += 1;
                }
                assert_eq!(count, depth);
            };
            std::thread::scope(|scope| {
                let thread = std::thread::Builder::new().stack_size(1 << 20);
                thread.spawn_scoped(scope, read).unwrap().join().unwrap();
            });
        }

        const MOST: usize = if cfg!(miri) {
            6
        } else {
            graphql_turbo_value::json::MAX_DEPTH
        };
        check::<Deep>(false, MOST);
        check::<Deep>(true, MOST / 2);
        check::<DeepChecked>(false, MOST);
        check::<DeepChecked>(true, MOST / 2);
    }

    /// Reads a list and says what is there, or where the first item is that is wrong.
    fn list_of<T: InputType>(value: &Value) -> Result<Vec<T>, Box<InputErrorParts>> {
        Vec::<T>::read_value(&mut Supplied::uncounted(Source::Lent(value)))
    }

    /// The numbers that are read in one go, and those that are not.
    #[test]
    fn lists_of_numbers() {
        let most = if cfg!(miri) { 257 } else { 5000 };
        for len in [0, 1, 2, 255, 256, 257, most] {
            let numbers: Vec<i32> = (0..len).map(|number| number - 100).collect();
            let value = Value::from(numbers.clone());
            assert_eq!(list_of::<i32>(&value).ok(), Some(numbers.clone()));
            let long: Vec<i64> = numbers.into_iter().map(i64::from).collect();
            assert_eq!(list_of::<i64>(&value).ok(), Some(long.clone()));
            // It is not left out where the quick way ends.
            assert_eq!(
                list_of::<Option<i64>>(&value).ok(),
                Some(long.into_iter().map(Some).collect())
            );
        }
        let mixed = value!([1, 255, 0, 256, 4, "5"]);
        assert!(list_of::<u8>(&mixed).is_err());
        assert_eq!(
            list_of::<u8>(&value!([1, 255, 0])).ok(),
            Some(vec![1, 255, 0])
        );
        assert!(list_of::<u32>(&value!([1, (-1)])).is_err());
        // An `Int` is within 32 bits unless the schema says otherwise.
        assert!(list_of::<i64>(&value!([1, 2147483648_i64])).is_err());
    }

    #[derive(SimpleObject, Clone)]
    #[graphql(internal)]
    struct Borrowed<'a> {
        text: &'a str,
        more: Vec<&'a str>,
    }

    /// The view may be there longer than the object, if what it shows is.
    #[test]
    fn a_borrowed_text() {
        let owned = "text".to_owned();
        let object = Borrowed {
            text: &owned,
            more: vec![&owned; 2],
        };
        let plain = plain_coded(&object);
        assert_eq!(text(&plain.held(0)), "text");
        let more = plain.held(1);
        let Kind::Slice(more) = more.kind else {
            panic!("no slice");
        };
        assert_eq!(text(&more.at(1)), "text");
    }

    struct Pages;

    #[crate::Object(internal)]
    impl Pages {
        async fn page(&self) -> Connection<String, Borrowed<'static>> {
            let mut page = Connection::new(false, true);
            for text in ["one", "two"] {
                let node = Borrowed {
                    text,
                    more: vec![text],
                };
                page.edges.push(Edge::new(format!("at {text}"), node));
            }
            page
        }
    }

    /// The edges, the nodes in them and the cursors are looked at where they are.
    #[test]
    fn a_connection_in_a_response() {
        use futures_util::FutureExt;

        let schema = crate::Schema::new(Pages, crate::EmptyMutation, crate::EmptySubscription);
        let query = "{ page { pageInfo { hasNextPage startCursor endCursor } \
                     edges { cursor node { text more } } nodes { text } } }";
        let response = schema.unwrap().execute(query).now_or_never().unwrap();
        assert_eq!(
            response.into_result().unwrap().data,
            value!({ "page": {
                "pageInfo": { "hasNextPage": true, "startCursor": "at one", "endCursor": "at two" },
                "edges": [
                    { "cursor": "at one", "node": { "text": "one", "more": ["one"] } },
                    { "cursor": "at two", "node": { "text": "two", "more": ["two"] } },
                ],
                "nodes": [{ "text": "one" }, { "text": "two" }],
            } })
        );
    }

    struct Unit;

    impl Output for Unit {
        fn view(&self) -> View<'_> {
            true.into_returned().0
        }
    }

    impl OutputType for Unit {
        fn type_name() -> Cow<'static, str> {
            "Unit".into()
        }

        fn create_type_info(_: &mut crate::registry::Registry) -> crate::registry::Text {
            "Unit!".into()
        }
    }

    #[test]
    fn items_without_a_size() {
        let items = Slice::new(&[Unit, Unit, Unit]);
        assert!(matches!(items.at(2).kind, Kind::Bool(true)));
        assert!(matches!(items.at(3).kind, Kind::Null));
    }
}
