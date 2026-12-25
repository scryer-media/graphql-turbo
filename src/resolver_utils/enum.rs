use std::borrow::Cow;

use crate::{
    InputType, InputValueResult, Name, Value,
    error::InputErrorParts,
    registry::{EnumDesc, EnumValueDef, EnumValues, TypeKind, TypeRef, TypeTable},
};

/// A GraphQL enum: two tables, which the library reads.
///
/// An impl of it has both. The derive macro has them in one constant with what the
/// schema says of the enum.
pub trait EnumType: Sized + Eq + Send + Copy + 'static {
    #[doc(hidden)]
    const TABLE: EnumTable<Self> = EnumTable::new("", "", "", Self::NAMES, Self::VALUES, &[]);

    /// The names of the variants.
    const NAMES: &'static [&'static str] = Self::TABLE.names;

    /// The variants, in the order of [`NAMES`](Self::NAMES).
    const VALUES: &'static [Self] = Self::TABLE.values;

    /// The name of this variant.
    fn name(self) -> &'static str {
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
    values: &'static [T],
    /// What the schema has for the values.
    described: EnumValues,
    more: &'static EnumDesc,
}

impl<T> EnumTable<T> {
    /// There may be fewer `texts`, the descriptions of the values, than there are values.
    pub const fn new(
        rust_typename: &'static str,
        qualified: &'static str,
        description: &'static str,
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
                const { &TypeKind::Enum(T::TABLE.described, T::TABLE.more) },
            )
        },
    )
}

/// What the derive macro writes for an enum that has a table: the tokens it would make
/// itself, which costs several times as much as having them here. The calls in the end
/// are for what most tables have not.
#[doc(hidden)]
#[macro_export]
macro_rules! __schema_enum {
    (
        [$($numbered:ident)?] $ty:ident $name:literal $description:literal
        [$($names:literal)*] [$($values:ident)*] [$($texts:literal)*] $($more:tt)*
    ) => {
        #[allow(clippy::all, clippy::pedantic)]
        impl $crate::resolver_utils::EnumType for $ty {
            const TABLE: $crate::resolver_utils::EnumTable<Self> =
                $crate::resolver_utils::EnumTable::new(
                    $crate::__rust_name!($ty), $name, $description,
                    &[$($names),*], &[$(Self::$values),*], &[$($texts),*],
                )$($more)*;
        }
        #[allow(clippy::all, clippy::pedantic)]
        impl $crate::InputType for $ty {
            type RawValueType = Self;

            const TYPE_REF: $crate::registry::TypeRef = $crate::resolver_utils::enum_ref::<Self>();

            #[inline]
            fn to_value(&self) -> $crate::Result<$crate::Value> {
                $crate::Result::Ok($crate::resolver_utils::enum_value(*self))
            }
        }
        impl $crate::OutputType for $ty {
            const TYPE_REF: $crate::registry::TypeRef = $crate::resolver_utils::enum_ref::<Self>();
        }
        impl $crate::resolver_utils::Output for $ty {}
    };
}

/// The same for an enum that is read and written as well. `numbered` is for one whose
/// variants do not count from 0, as the names do.
#[doc(hidden)]
#[macro_export]
macro_rules! __enum {
    (
        [$($numbered:ident)?] $ty:ident $name:literal $description:literal
        [$($names:literal)*] [$($values:ident)*] [$($texts:literal)*] $($more:tt)*
    ) => {
        #[allow(clippy::all, clippy::pedantic)]
        impl $crate::resolver_utils::EnumType for $ty {
            const TABLE: $crate::resolver_utils::EnumTable<Self> =
                $crate::resolver_utils::EnumTable::new(
                    $crate::__rust_name!($ty), $name, $description,
                    &[$($names),*], &[$(Self::$values),*], &[$($texts),*],
                )$($more)*;

            fn name(self) -> &'static ::core::primitive::str {
                $crate::__enum_name!([$($numbered)?] self [$($names $values)*])
            }
        }
        #[allow(clippy::all, clippy::pedantic)]
        impl $crate::InputType for $ty {
            type RawValueType = Self;

            const TYPE_REF: $crate::registry::TypeRef = $crate::resolver_utils::enum_ref::<Self>();

            const READS: $crate::resolver_utils::Reads<Self> =
                $crate::resolver_utils::Reads::named();
        }
        impl $crate::OutputType for $ty {
            const TYPE_REF: $crate::registry::TypeRef = $crate::resolver_utils::enum_ref::<Self>();
        }
        impl $crate::resolver_utils::Output for $ty {
            #[inline]
            fn view(&self) -> $crate::resolver_utils::View<'_> {
                $crate::resolver_utils::View::enumeration(
                    $crate::resolver_utils::EnumType::name(*self),
                )
            }

            #[inline]
            fn into_returned<'__gql>(self) -> $crate::resolver_utils::Returned<'__gql> {
                $crate::resolver_utils::Returned::view($crate::resolver_utils::View::enumeration(
                    $crate::resolver_utils::EnumType::name(self),
                ))
            }
        }
        impl ::core::convert::From<$ty> for $crate::Value {
            #[inline]
            fn from(value: $ty) -> Self {
                $crate::resolver_utils::enum_value(value)
            }
        }
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! __enum_name {
    ([] $this:ident $names:tt) => {
        $crate::resolver_utils::enum_name(
            <Self as $crate::resolver_utils::EnumType>::NAMES,
            $this as ::core::primitive::usize,
        )
    };
    ([numbered] $this:ident [$($name:literal $value:ident)*]) => {
        match $this {
            $(Self::$value => $name,)*
        }
    };
}

/// Parse a value as an enum value.
///
/// This can be used to implement `InputType::parse`.
pub fn parse_enum<T: EnumType + InputType>(value: Value) -> InputValueResult<T> {
    super::from_read(read_enum(&mut Some(value)))
}

/// The same for a value that stays where it is.
#[doc(hidden)]
pub fn read_enum<T: EnumType + InputType>(
    value: &mut Option<Value>,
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
    value: &mut Option<Value>,
    names: &[&str],
    len: usize,
    type_name: &dyn Fn() -> Cow<'static, str>,
    index: &mut usize,
) -> Option<Box<InputErrorParts>> {
    let value = value.take().unwrap_or_default();
    let name = match &value {
        Value::Enum(name) => name.as_str(),
        Value::String(name) => name.as_str(),
        _ => return Some(InputErrorParts::expected(type_name(), value)),
    };
    match names.iter().take(len).position(|other| *other == name) {
        Some(found) => {
            *index = found;
            None
        }
        None => Some(InputErrorParts::about(
            type_name,
            &"Enumeration type does not contain value \"",
            &crate::echo(&name),
            &"\".",
        )),
    }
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
