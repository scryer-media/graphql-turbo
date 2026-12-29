// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What the scalars that several Rust types stand for have in common.

use std::{any::type_name, borrow::Cow, fmt::Display};

#[cfg(feature = "resolvers")]
use crate::resolver_utils::{Leaf, Supplied};
use crate::{
    InputType, InputValueError, InputValueResult, OutputType, ScalarType, Value,
    error::InputErrorParts,
    registry::{MetaType, MetaTypeId, Registry, ScalarBuilder, Text, scalar_check},
};

/// A scalar of the library. A type of another crate that is the same scalar is
/// registered as this one, so that a schema can have both.
pub(crate) trait NativeScalar: ScalarType + InputType + OutputType + 'static {
    const NAME: &'static str;
    const QUALIFIED_NAME: &'static str;
    const DESCRIPTION: &'static str;
    const SPECIFIED_BY_URL: Option<&'static str>;
    /// What is said to be expected, for a value that cannot be read.
    const EXPECTED: &'static str;

    /// Which Rust type the scalar is known by. Another type of the same name may only be
    /// in the schema with it if it says the same.
    fn known_as() -> &'static str {
        type_name::<Self>()
    }

    /// Counts what is made of the value beyond what it has itself, before it is made.
    #[cfg(feature = "resolvers")]
    #[inline]
    fn count_more(_value: &mut Supplied<'_>) -> Option<Box<InputErrorParts>> {
        None
    }
}

pub(crate) fn meta_type<N: NativeScalar>() -> MetaType {
    ScalarBuilder::new(Cow::Borrowed(N::NAME))
        .description(Some(Cow::Borrowed(N::DESCRIPTION)))
        .check(scalar_check::<N>())
        .specified_by_url(N::SPECIFIED_BY_URL.map(Cow::Borrowed))
        .rust_typename(N::known_as())
        .build()
}

pub(crate) fn create_input<N: NativeScalar>(registry: &mut Registry) -> Text {
    create::<N>(registry)
}

pub(crate) fn create_output<N: NativeScalar>(registry: &mut Registry) -> Text {
    create::<N>(registry)
}

fn create<N: NativeScalar>(registry: &mut Registry) -> Text {
    registry.create_named(
        &mut |_| meta_type::<N>(),
        MetaTypeId::Scalar,
        N::known_as(),
        <N as InputType>::type_name,
        <N as InputType>::qualified_type_name,
    )
}

/// Reads a scalar that is text, as `N` does, and makes a `T` of it.
pub(crate) fn parse_text<N, T, E>(
    value: &Value,
    parse: impl FnOnce(&str) -> Result<T, E>,
) -> InputValueResult<T>
where
    N: NativeScalar,
    T: InputType,
    E: Display,
{
    match value {
        Value::String(text) => parse(text).map_err(|err| unreadable::<N, T>(&err, value)),
        _ => Err(InputValueError::expected_type(value.clone())),
    }
}

/// Reads a scalar as `N` and makes the type of another crate of it.
#[cfg(any(
    feature = "chrono",
    feature = "chrono-duration",
    feature = "jiff",
    feature = "time"
))]
pub(crate) fn parse_as<N, T>(value: &Value) -> InputValueResult<T>
where
    N: NativeScalar + std::str::FromStr,
    T: InputType + TryFrom<N, Error: Into<N::Err>>,
    N::Err: Display,
{
    parse_text::<N, T, N::Err>(value, |text| T::try_from(text.parse()?).map_err(Into::into))
}

/// The error for a value of the right kind that cannot be read.
pub(crate) fn unreadable<N: NativeScalar, T: InputType>(
    why: &dyn Display,
    value: &Value,
) -> InputValueError<T> {
    InputValueError::from_parts(InputErrorParts::about(
        &T::type_name,
        &format_args!("{why} in "),
        &crate::echo(value),
        &format_args!(", expected {}", N::EXPECTED),
    ))
}

/// Makes a type with an implementation of `ScalarType` the scalar `$native`.
macro_rules! native_scalar {
    ($ty:ty as $native:ty) => {
        impl $crate::InputType for $ty {
            type RawValueType = Self;

            fn type_name() -> ::std::borrow::Cow<'static, str> {
                ::std::borrow::Cow::Borrowed(<$native as $crate::types::NativeScalar>::NAME)
            }

            fn qualified_type_name() -> $crate::registry::Text {
                ::std::borrow::Cow::Borrowed(
                    <$native as $crate::types::NativeScalar>::QUALIFIED_NAME,
                )
            }

            fn create_type_info(
                registry: &mut $crate::registry::Registry,
            ) -> $crate::registry::Text {
                $crate::types::native::create_input::<$native>(registry)
            }

            #[cfg(feature = "resolvers")]
            fn parse(value: Option<$crate::Value>) -> $crate::InputValueResult<Self> {
                <$ty as $crate::ScalarType>::parse(value.unwrap_or_default())
            }

            #[cfg(feature = "resolvers")]
            fn read_value(
                value: &mut $crate::resolver_utils::Supplied<'_>,
            ) -> Result<Self, Box<$crate::resolver_utils::InputErrorParts>> {
                if let Some(error) = <$native as $crate::types::NativeScalar>::count_more(value) {
                    return Err(error);
                }
                $crate::resolver_utils::read_scalar(value)
            }

            fn to_value(&self) -> $crate::Result<$crate::Value> {
                $crate::ScalarType::try_to_value(self, None)
            }

            #[cfg(feature = "resolvers")]
            fn as_raw_value(&self) -> Option<&Self::RawValueType> {
                Some(self)
            }
        }

        impl $crate::OutputType for $ty {
            const SHOWS: $crate::resolver_utils::Shows<Self> =
                $crate::resolver_utils::Shows::coded();

            fn type_name() -> ::std::borrow::Cow<'static, str> {
                ::std::borrow::Cow::Borrowed(<$native as $crate::types::NativeScalar>::NAME)
            }

            fn qualified_type_name() -> $crate::registry::Text {
                ::std::borrow::Cow::Borrowed(
                    <$native as $crate::types::NativeScalar>::QUALIFIED_NAME,
                )
            }

            fn create_type_info(
                registry: &mut $crate::registry::Registry,
            ) -> $crate::registry::Text {
                $crate::types::native::create_output::<$native>(registry)
            }
        }

        impl $crate::Output for $ty {
            #[cfg(feature = "resolvers")]
            fn view(&self) -> $crate::resolver_utils::View<'_> {
                $crate::ScalarType::scalar_view(self)
            }

            #[cfg(feature = "resolvers")]
            fn into_returned<'a>(self) -> $crate::resolver_utils::Returned<'a>
            where
                Self: 'a,
            {
                $crate::ScalarType::into_scalar_returned(self, None)
            }
        }
    };
}
pub(crate) use native_scalar;

/// The conversions of a scalar that is text: from it with its `parse`, and to it
/// with its `Display`.
macro_rules! native_text {
    ($ty:ident, $err:ident) => {
        impl ::std::str::FromStr for $ty {
            type Err = $err;

            fn from_str(text: &str) -> ::std::result::Result<Self, Self::Err> {
                Self::parse(text)
            }
        }

        impl ::serde_core::Serialize for $ty {
            fn serialize<S: ::serde_core::Serializer>(
                &self,
                serializer: S,
            ) -> ::std::result::Result<S::Ok, S::Error> {
                serializer.collect_str(self)
            }
        }

        impl<'de> ::serde_core::Deserialize<'de> for $ty {
            fn deserialize<D: ::serde_core::Deserializer<'de>>(
                deserializer: D,
            ) -> ::std::result::Result<Self, D::Error> {
                struct Text;

                impl ::serde_core::de::Visitor<'_> for Text {
                    type Value = $ty;

                    fn expecting(&self, f: &mut ::std::fmt::Formatter<'_>) -> ::std::fmt::Result {
                        f.write_str(<$ty as $crate::types::NativeScalar>::EXPECTED)
                    }

                    fn visit_str<E: ::serde_core::de::Error>(
                        self,
                        text: &str,
                    ) -> ::std::result::Result<$ty, E> {
                        $ty::parse(text).map_err(E::custom)
                    }
                }

                deserializer.deserialize_str(Text)
            }
        }

        impl From<$ty> for $crate::Value {
            fn from(value: $ty) -> Self {
                Self::String(value.to_string())
            }
        }
    };
}
pub(crate) use native_text;

/// A scalar that is short text, itself. A view holds it as it is, where the text
/// would have to be allocated.
#[derive(Clone, Copy)]
pub(crate) enum ShortScalar {
    DateTime(crate::DateTime),
    Date(crate::Date),
    LocalTime(crate::LocalTime),
    Uuid(crate::Uuid),
    Duration(crate::Duration),
    #[cfg(any(feature = "chrono", feature = "jiff", feature = "time"))]
    LocalDateTime(crate::types::LocalDateTime),
    #[cfg(feature = "jiff")]
    Text(InlineText),
}

/// The text of a scalar that is larger than a view, if it is as short as most
/// are.
#[cfg(feature = "jiff")]
#[derive(Clone, Copy)]
pub(crate) struct InlineText {
    len: u8,
    text: [u8; 22],
}

#[cfg(feature = "jiff")]
impl InlineText {
    /// `None` if the text is too long.
    pub(crate) fn of(value: &dyn Display) -> Option<Self> {
        let mut text = Self {
            len: 0,
            text: [0; 22],
        };
        std::fmt::Write::write_fmt(&mut text, format_args!("{value}")).ok()?;
        Some(text)
    }

    /// It is there whenever `of` made it.
    fn as_str(&self) -> Option<&str> {
        let text = self.text.get(..usize::from(self.len))?;
        std::str::from_utf8(text).ok()
    }
}

#[cfg(feature = "jiff")]
impl std::fmt::Write for InlineText {
    fn write_str(&mut self, more: &str) -> std::fmt::Result {
        let from = usize::from(self.len);
        let to = from + more.len();
        let place = self.text.get_mut(from..to).ok_or(std::fmt::Error)?;
        place.copy_from_slice(more.as_bytes());
        self.len = u8::try_from(to).map_err(|_| std::fmt::Error)?;
        Ok(())
    }
}

#[cfg(all(feature = "resolvers", feature = "jiff"))]
impl Leaf for InlineText {
    fn write(&self, out: &mut crate::JsonWriter) -> bool {
        match self.as_str() {
            Some(text) => {
                out.string(text);
                true
            }
            None => false,
        }
    }

    fn value(&self) -> crate::Result<Value> {
        self.as_str()
            .map(Value::from)
            .ok_or_else(|| crate::resolver_utils::no_json("String", std::fmt::Error))
    }
}

#[cfg(feature = "resolvers")]
impl ShortScalar {
    pub(crate) fn leaf(&self) -> &dyn Leaf {
        match self {
            Self::DateTime(value) => value,
            Self::Date(value) => value,
            Self::LocalTime(value) => value,
            Self::Uuid(value) => value,
            Self::Duration(value) => value,
            #[cfg(any(feature = "chrono", feature = "jiff", feature = "time"))]
            Self::LocalDateTime(value) => value,
            #[cfg(feature = "jiff")]
            Self::Text(text) => text,
        }
    }
}

/// How a scalar that is not needed any more goes into a response: as the
/// [`ShortScalar`] made of it.
macro_rules! returned_short {
    ($kind:ident, $value:expr) => {
        fn into_scalar_returned<'a>(
            self,
            _name: Option<&str>,
        ) -> $crate::resolver_utils::Returned<'a> {
            let make: fn(Self) -> _ = $value;
            $crate::resolver_utils::Returned::view($crate::resolver_utils::View::short(
                $crate::types::native::ShortScalar::$kind(make(self)),
            ))
        }
    };
}
pub(crate) use returned_short;

/// Makes a `Copy` type of another crate the scalar `$native`, with a `TryFrom` each way.
/// It is read and written as the type of this crate is, so there is one text for the
/// scalar whatever the type in Rust. A value that the scalar does not have is an error at
/// its field. `$convert` is for a type that is not written with its `TryFrom`.
#[cfg(any(
    feature = "chrono",
    feature = "chrono-duration",
    feature = "jiff",
    feature = "time"
))]
macro_rules! converted_scalar {
    ($ty:ty as $native:ident) => {
        $crate::types::native::converted_scalar!($ty as $native, TryInto::try_into);
    };
    ($ty:ty as $native:ident, $convert:expr) => {
        $crate::types::native::native_scalar!($ty as $crate::types::$native);

        impl $crate::ScalarType for $ty {
            const LOOKS: bool = true;

            fn parse(value: $crate::Value) -> $crate::InputValueResult<Self> {
                Self::parse_ref(&value)
            }

            fn parse_ref(value: &$crate::Value) -> $crate::InputValueResult<Self> {
                $crate::types::native::parse_as::<$crate::types::$native, _>(value)
            }

            fn to_value(&self) -> $crate::Value {
                self.try_to_value(None).unwrap_or_default()
            }

            fn try_to_value(&self, _name: Option<&str>) -> $crate::Result<$crate::Value> {
                let convert: $crate::types::native::Convert<Self, $crate::types::$native> =
                    $convert;
                Ok(convert(*self)?.into())
            }

            fn write_json(&self, out: &mut $crate::JsonWriter) {
                if !self.try_write_json(out) {
                    out.null();
                }
            }

            fn try_write_json(&self, out: &mut $crate::JsonWriter) -> bool {
                let convert: $crate::types::native::Convert<Self, $crate::types::$native> =
                    $convert;
                match convert(*self) {
                    Ok(value) => {
                        value.write_json(out);
                        true
                    }
                    Err(_) => false,
                }
            }

            fn scalar_view(&self) -> $crate::resolver_utils::View<'_> {
                let convert: $crate::types::native::Convert<Self, $crate::types::$native> =
                    $convert;
                match convert(*self) {
                    Ok(value) => $crate::resolver_utils::View::short(
                        $crate::types::ShortScalar::$native(value),
                    ),
                    Err(err) => $crate::resolver_utils::View::error($crate::Error::from(err)),
                }
            }

            fn into_scalar_returned<'a>(
                self,
                _name: Option<&str>,
            ) -> $crate::resolver_utils::Returned<'a> {
                let convert: $crate::types::native::Convert<Self, $crate::types::$native> =
                    $convert;
                $crate::resolver_utils::Returned::view(match convert(self) {
                    Ok(value) => $crate::resolver_utils::View::short(
                        $crate::types::ShortScalar::$native(value),
                    ),
                    Err(err) => $crate::resolver_utils::View::error($crate::Error::from(err)),
                })
            }
        }
    };
}
#[cfg(any(
    feature = "chrono",
    feature = "chrono-duration",
    feature = "jiff",
    feature = "time"
))]
pub(crate) use converted_scalar;

/// How a type of another crate becomes the scalar `N`.
#[cfg(any(
    feature = "chrono",
    feature = "chrono-duration",
    feature = "jiff",
    feature = "time"
))]
pub(crate) type Convert<T, N> = fn(T) -> Result<N, <N as std::str::FromStr>::Err>;

/// All of a scalar with a `parse`, and with a `text` that makes a `ShortText`.
macro_rules! short_scalar {
    ($ty:ident, $err:ident) => {
        impl ::std::fmt::Display for $ty {
            fn fmt(&self, f: &mut ::std::fmt::Formatter<'_>) -> ::std::fmt::Result {
                f.pad(self.text().bare().ok_or(::std::fmt::Error)?)
            }
        }

        impl $crate::ScalarType for $ty {
            const LOOKS: bool = true;

            fn parse(value: $crate::Value) -> $crate::InputValueResult<Self> {
                Self::parse_ref(&value)
            }

            fn parse_ref(value: &$crate::Value) -> $crate::InputValueResult<Self> {
                $crate::types::native::parse_text::<Self, _, _>(value, Self::parse)
            }

            fn to_value(&self) -> $crate::Value {
                (*self).into()
            }

            fn write_json(&self, out: &mut $crate::JsonWriter) {
                match self.text().as_str() {
                    Some(text) => out.raw(text),
                    None => out.display(self),
                }
            }

            $crate::types::native::returned_short!($ty, |value| value);
        }

        $crate::types::native::native_scalar!($ty as $ty);
        $crate::types::native::native_text!($ty, $err);
    };
}
pub(crate) use short_scalar;

/// Declares why there is no value of a scalar: one variant for each cause, with
/// the text of it.
macro_rules! native_error {
    (
        $(#[$doc:meta])*
        pub enum $name:ident {
            $($(#[$variant_doc:meta])* $variant:ident => $text:literal,)*
        }
    ) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        #[non_exhaustive]
        pub enum $name {
            $($(#[$variant_doc])* $variant,)*
        }

        impl ::std::fmt::Display for $name {
            fn fmt(&self, f: &mut ::std::fmt::Formatter<'_>) -> ::std::fmt::Result {
                f.write_str(match self {
                    $(Self::$variant => $text,)*
                })
            }
        }

        impl ::std::error::Error for $name {}
    };
}
pub(crate) use native_error;
