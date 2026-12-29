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

mod args;
mod enums;
mod held;
mod macros;
mod options;
mod read;
#[cfg(all(test, feature = "resolvers"))]
mod tests;

#[cfg(feature = "resolvers")]
pub(crate) use args::Args;
#[cfg(feature = "resolvers")]
pub use args::{args, begin_args, some_args};
pub(super) use enums::whole_name;
pub use held::{HeldColumns, HeldObject, Shown, Shows};
#[cfg(feature = "resolvers")]
pub use held::{HeldMore, HeldTable, held, held_fields, held_table, plain, plain_coded};
#[cfg(feature = "resolvers")]
pub(super) use held::{Reader, Shape, Slice, held_view};
#[cfg(feature = "resolvers")]
pub(crate) use held::{connection_view, cursor_view, edge_view};
#[cfg(feature = "resolvers")]
pub use options::{Given, Options, Refusal, refusal};
#[cfg(feature = "resolvers")]
pub use read::{
    Dropped, NotDropped, ReadTable, read_fields, read_object, read_table, write_object,
};
pub use read::{ReadColumns, Reads, from_read, rejected};
pub(crate) use read::{read, write};

use std::marker::PhantomData;

use super::{EnumType, enum_name_value};
use crate::{InputType, OutputType, registry::TypeRef};
use held::{Look, Way, way_of};
use read::{How, Ops, made_of, ops_of};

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
