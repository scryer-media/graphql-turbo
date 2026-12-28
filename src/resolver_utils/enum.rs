// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{any::TypeId, borrow::Cow};

use super::Supplied;
use crate::{
    InputType, InputValueResult, Name, Value,
    error::InputErrorParts,
    registry::{EnumDesc, EnumValueDef, EnumValues, TypeKind, TypeRef, TypeTable},
    resolver_utils::layout::whole_name,
};

/// A GraphQL enum: two tables, which the library reads.
///
/// An impl of it has both. The derive macro has them in one constant with what the
/// schema says of the enum.
pub trait EnumType: Sized + Eq + Send + Copy + 'static {
    #[doc(hidden)]
    const TABLE: EnumTable<Self> = EnumTable::new([""; 3], Self::NAMES, Self::VALUES, &[]);

    /// The names of the variants.
    const NAMES: &'static [&'static str] = Self::TABLE.names;

    /// The variants, in the order of [`NAMES`](Self::NAMES).
    const VALUES: &'static [Self] = Self::TABLE.values;

    /// The name of this variant.
    fn name(self) -> &'static str {
        if const { Self::TABLE.whole } {
            return whole_name(&self);
        }
        let index = Self::VALUES.iter().position(|value| *value == self);
        enum_name(Self::NAMES, index.unwrap_or(usize::MAX))
    }
}

/// All there is to know of the enum `T`.
#[doc(hidden)]
pub struct EnumTable<T: 'static> {
    rust_typename: &'static str,
    /// The name in the schema, with a `!` at the end.
    pub(super) qualified: &'static str,
    description: &'static str,
    names: &'static [&'static str],
    pub(super) values: &'static [T],
    /// What the schema has for the values.
    described: EnumValues,
    more: &'static EnumDesc,
    /// Whether a value has at most one byte, which has been written.
    pub(super) whole: bool,
}

impl<T> EnumTable<T> {
    /// There may be fewer `texts`, the descriptions of the values, than there are values.
    #[must_use]
    pub const fn new(
        [rust_typename, qualified, description]: [&'static str; 3],
        names: &'static [&'static str],
        values: &'static [T],
        texts: &'static [&'static str],
    ) -> Self {
        Self {
            rust_typename,
            qualified,
            description,
            names,
            values,
            described: EnumValues::Named(names, texts),
            more: &EnumDesc::DEFAULT,
            whole: false,
        }
    }

    /// For values that have more than a name and a description.
    #[must_use]
    pub const fn described(self, values: &'static [EnumValueDef]) -> Self {
        Self {
            described: EnumValues::Described(values),
            ..self
        }
    }

    /// For what most enums have not.
    #[must_use]
    pub const fn with(self, more: &'static EnumDesc) -> Self {
        Self { more, ..self }
    }
}

/// What the schema has for an enum with a table.
#[doc(hidden)]
#[must_use]
pub const fn enum_ref<T: EnumType>() -> TypeRef {
    TypeRef::new(
        const {
            let EnumTable {
                rust_typename,
                qualified,
                description,
                ..
            } = T::TABLE;
            &TypeTable::of(
                rust_typename,
                qualified,
                description,
                const { &TypeKind::Enum(T::TABLE.described, T::TABLE.more, TypeId::of::<T>()) },
            )
        },
    )
}

/// What the derive macro writes for an enum that has a table: the tokens it would make
/// itself, which costs several times as much as having them here. The calls in the end
/// are for what most tables have not. With `resolvers` it says `value`, for an enum that
/// becomes a [`Value`].
///
/// It is for an enum whose variants have no fields, and does not compile for another type:
///
/// ```compile_fail,E0605
/// #[derive(Clone, Copy, PartialEq, Eq)]
/// struct Byte(std::mem::MaybeUninit<u8>);
///
/// impl Byte {
///     const ONE: Self = Self(std::mem::MaybeUninit::uninit());
/// }
///
/// graphql_turbo::__enum! { [value] Byte "Byte!" "" ["ONE"] [ONE] [] }
/// # fn main() {}
/// ```
///
/// What is written in it is no way around `unsafe`:
///
/// ```compile_fail,E0133
/// #[derive(Clone, Copy, PartialEq, Eq)]
/// enum One {
///     One,
/// }
///
/// graphql_turbo::__enum! { [value] One "One!" "" ["ONE"] [One] [] .with(std::mem::zeroed()) }
/// # fn main() {}
/// ```
#[doc(hidden)]
#[macro_export]
macro_rules! __enum {
    (
        $(#[allow($allow:ident)])?
        [$($value:ident)?] $ty:ident $name:literal $description:literal
        [$($names:literal)*] [$($values:ident)*] [$($texts:literal)*] $($more:tt)*
    ) => {
        $(#[allow($allow)])?
        impl $crate::resolver_utils::EnumType for $ty {
            const TABLE: $crate::resolver_utils::EnumTable<Self> =
                $crate::__enum_table! {
                    [$($value)?] [$ty $name $description]
                    [$($names)*] [$(Self::$values),*] [$($texts)*]
                }$($more)*;
        }
        $crate::__enum_type! { [$($value)?] $ty }
    };
}

/// The table. A schema alone has no values to look at.
#[doc(hidden)]
#[macro_export]
macro_rules! __enum_table {
    (
        [] [$ty:ident $name:literal $description:literal]
        [$($names:literal)*] $values:tt [$($texts:literal)*]
    ) => {
        $crate::resolver_utils::EnumTable::new(
            [$crate::__rust_name!($ty), $name, $description],
            &[$($names),*],
            &$values,
            &[$($texts),*],
        )
    };
    (
        [$value:ident] [$ty:ident $name:literal $description:literal]
        [$($names:literal)*] $values:tt [$($texts:literal)*]
    ) => {{
        let __gql_values: &'static [Self] = &$values;
        // Of the types that are made here, only an enum without fields can be cast.
        let _ = __gql_values[0] as ::core::primitive::isize;
        // SAFETY: as it can be cast, all bytes of a value have been written if it has
        // but one. What comes from outside is not in here, but for literals.
        unsafe {
            $crate::resolver_utils::EnumTable::whole(
                [$crate::__rust_name!($ty), $name, $description],
                &[$($names),*],
                __gql_values,
                &[$($texts),*],
            )
        }
    }};
}

/// The rest of it. A schema alone needs the types and the defaults of arguments, and what
/// there is to know of the values would be worked out for nothing.
#[doc(hidden)]
#[macro_export]
macro_rules! __enum_type {
    ([] $ty:ident) => {
        impl $crate::InputType for $ty {
            type RawValueType = Self;

            const TYPE_REF: $crate::registry::TypeRef = $crate::resolver_utils::enum_ref::<Self>();
            const READS: $crate::resolver_utils::Reads<Self> =
                $crate::resolver_utils::Reads::named();
        }
        impl $crate::OutputType for $ty {
            const TYPE_REF: $crate::registry::TypeRef = $crate::resolver_utils::enum_ref::<Self>();
        }
        impl $crate::resolver_utils::Output for $ty {}
    };
    ([$value:ident] $ty:ident) => {
        impl $crate::InputType for $ty {
            type RawValueType = Self;

            const READS: $crate::resolver_utils::Reads<Self> =
                $crate::resolver_utils::Reads::named();
        }
        impl $crate::OutputType for $ty {}
        impl $crate::resolver_utils::Output for $ty {
            const HELD: $crate::resolver_utils::Shows<Self> =
                $crate::resolver_utils::Shows::named();
        }
        impl ::core::convert::From<$ty> for $crate::Value {
            #[inline]
            fn from($value: $ty) -> Self {
                $crate::resolver_utils::enum_value($value)
            }
        }
    };
}

/// Parse a value as an enum value.
///
/// This can be used to implement `InputType::parse`.
pub fn parse_enum<T: EnumType + InputType>(value: Value) -> InputValueResult<T> {
    super::from_read(read_enum(&mut Supplied::from(Some(value))))
}

/// The same for a value that stays where it is.
#[doc(hidden)]
pub fn read_enum<T: EnumType + InputType>(
    value: &mut Supplied<'_>,
) -> Result<T, Box<InputErrorParts>> {
    let mut index = 0;
    match find_name(value, T::NAMES, T::VALUES.len(), &T::type_name, &mut index) {
        // It is less than the number of values.
        None => Ok(T::VALUES[index]),
        Some(error) => Err(error),
    }
}

/// Finds the index of the name in `value`, of the first `len` of `names`. Not
/// generic, so every enum shares it.
pub(super) fn find_name(
    value: &mut Supplied<'_>,
    names: &[&str],
    len: usize,
    type_name: &dyn Fn() -> Cow<'static, str>,
    index: &mut usize,
) -> Option<Box<InputErrorParts>> {
    let Some(name) = name_of(value.get()) else {
        return Some(value.unexpected(type_name()));
    };
    match names.iter().take(len).position(|other| *other == name) {
        Some(found) => {
            *index = found;
            None
        }
        None => Some(unknown_name(type_name, name)),
    }
}

/// The name that stands for a value of an enum. JSON has no other text for it than a string.
#[inline]
pub(crate) fn name_of(value: &Value) -> Option<&str> {
    match value {
        Value::Enum(name) => Some(name.as_str()),
        Value::String(name) => Some(name.as_str()),
        _ => None,
    }
}

/// That an enum does not have the name.
#[cold]
pub(crate) fn unknown_name(
    type_name: &dyn Fn() -> Cow<'static, str>,
    name: &str,
) -> Box<InputErrorParts> {
    InputErrorParts::about(
        type_name,
        &"Enumeration type does not contain value \"",
        &crate::echo(&name),
        &"\".",
    )
}

/// The name at `index`, which every enum shares.
#[doc(hidden)]
#[must_use]
pub fn enum_name(names: &[&'static str], index: usize) -> &'static str {
    names.get(index).copied().unwrap_or_default()
}

/// The value for an enum variant's name. Not generic, so every enum shares it.
#[doc(hidden)]
pub fn enum_name_value(name: &'static str) -> Value {
    Value::Enum(Name::new(name))
}

/// Convert the enum value into a GraphQL value.
///
/// This can be used to implement `InputType::to_value`.
pub fn enum_value<T: EnumType>(value: T) -> Value {
    enum_name_value(value.name())
}
