// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use graphql_turbo_value::Node;

use crate::{
    Error, ErrorCode, InputValueError, InputValueResult, JsonWriter, Value,
    registry::KnownScalar,
    resolver_utils::{Returned, Shown, View},
};

/// A GraphQL scalar.
///
/// You can implement the trait to create a custom scalar.
///
/// # Examples
///
/// ```rust
/// use graphql_turbo::*;
///
/// struct MyInt(i32);
///
/// #[Scalar]
/// impl ScalarType for MyInt {
///     fn parse(value: Value) -> InputValueResult<Self> {
///         if let Value::Number(n) = &value {
///             if let Some(n) = n.as_i64() {
///                 return Ok(MyInt(n as i32));
///             }
///         }
///         Err(InputValueError::expected_type(value))
///     }
///
///     fn to_value(&self) -> Value {
///         Value::Number(self.0.into())
///     }
/// }
/// ```
///
/// An `Int` has 32 bits, and a larger `i64` or `u64` in a response is an error.
/// [`Long`](crate::Long) has 64, and so can a scalar of your own:
///
/// ```rust
/// use graphql_turbo::*;
///
/// /// A size in bytes.
/// #[derive(NewType)]
/// #[graphql(name = "FileSize")]
/// struct FileSize(i64);
/// ```
pub trait ScalarType: Sized + Send {
    /// Whether `parse_ref` never copies more than `parse` does. Then a value is not
    /// moved to be read.
    #[doc(hidden)]
    const LOOKS: bool = false;

    /// What a value of it is, for those that the library reads without a view.
    #[doc(hidden)]
    const SHOWN: Shown<Self> = Shown::BY_VIEW;

    /// Which scalar of the library it is, if values of it are told without `check`.
    #[doc(hidden)]
    const KNOWN: Option<KnownScalar> = None;

    /// Parse a scalar value.
    fn parse(value: Value) -> InputValueResult<Self>;

    /// `parse` for a value that stays where it is, as those of the variables of a
    /// request do.
    ///
    /// Unless you write it, this is `parse` with a copy of the value. Write it if
    /// looking at the value is enough, or if only a part of it is kept.
    fn parse_ref(value: &Value) -> InputValueResult<Self> {
        Self::parse(value.clone())
    }

    /// Reads a value of a variable where it was read from JSON, for those that need no
    /// [`Value`] for that. `None` leaves it to the others, which also say what is wrong.
    #[doc(hidden)]
    #[inline]
    fn parse_node(_value: Node<'_>) -> Option<Self> {
        None
    }

    /// Says why a value of a request is not one of the scalar, before anything
    /// of the request is executed.
    ///
    /// This is `parse_ref` unless you write it, so a value is parsed for this and
    /// again for the resolver. Write it if that takes long, for example because
    /// the value is large, and there is a quicker way to know. A value that only
    /// `parse` refuses is an error of the field, and not of the request.
    fn check(value: &Value) -> Result<(), InputValueError<Self>> {
        Self::parse_ref(value).map(drop)
    }

    /// `parse` for a scalar of another name that is made of this one, as those
    /// of `#[derive(NewType)]` are. The 32 bits of `Int` are not its bounds: an
    /// `i64` may be any here.
    fn parse_long(value: Value) -> InputValueResult<Self> {
        Self::parse(value)
    }

    /// `parse_long` for a value that is only lent. It parses a copy, unless you
    /// implement it.
    fn parse_long_ref(value: &Value) -> InputValueResult<Self> {
        Self::parse_long(value.clone())
    }

    /// `check` for what `parse_long` accepts.
    fn check_long(value: &Value) -> Result<(), InputValueError<Self>> {
        Self::check(value)
    }

    /// Convert the scalar to `Value`.
    fn to_value(&self) -> Value;

    /// The same, or why there is no value for it. That is said of the scalar
    /// `name`, if this one is all that is in it.
    #[doc(hidden)]
    fn try_to_value(&self, _name: Option<&str>) -> Result<Value, Error> {
        Ok(self.to_value())
    }

    /// Write the scalar as JSON: what `to_value` gives, unless it can be written
    /// without making a `Value` first.
    fn write_json(&self, out: &mut JsonWriter) {
        out.value(&self.to_value());
    }

    /// The same, unless there is no value for it. Then it is `false`, and
    /// nothing is written.
    #[doc(hidden)]
    fn try_write_json(&self, out: &mut JsonWriter) -> bool {
        self.write_json(out);
        true
    }

    /// What the scalar is in a response.
    #[doc(hidden)]
    fn scalar_view(&self) -> View<'_>
    where
        Self: Sync,
    {
        View::scalar(self)
    }

    /// The same for a scalar that is not needed any more.
    #[doc(hidden)]
    fn into_scalar_returned<'a>(self, name: Option<&str>) -> Returned<'a> {
        Returned::view(match self.try_to_value(name) {
            Ok(value) => View::value(value),
            Err(err) => View::error(err),
        })
    }
}

/// The error for a value that a scalar has no JSON for. What was wrong is in
/// its source: the text may have some of the value in it.
#[doc(hidden)]
#[must_use]
pub fn no_json(scalar: &str, err: impl std::error::Error + Send + Sync + 'static) -> Error {
    Error::coded(
        ErrorCode::InternalServerError,
        format!("{scalar} cannot represent the value."),
    )
    .with_source(err)
}

/// The error for a number that JSON has no text for.
#[cold]
pub(crate) fn not_finite(scalar: &str, value: f64) -> Error {
    Error::coded(
        ErrorCode::InternalServerError,
        format!("{scalar} cannot represent the value {value}."),
    )
}

/// Define a scalar
///
/// If your type implemented `serde::Serialize` and `serde::Deserialize`, then
/// you can use this macro to define a scalar more simply. It helps you
/// implement the `ScalarType::parse` and `ScalarType::to_value` functions by
/// calling the [from_value](fn.from_value.html) and
/// [to_value](fn.to_value.html) functions.
///
/// # Examples
///
/// ```rust
/// use graphql_turbo::*;
/// use serde::{Serialize, Deserialize};
/// use std::collections::HashMap;
///
/// #[derive(Serialize, Deserialize)]
/// struct MyValue {
///     a: i32,
///     b: HashMap<String, i32>,
/// }
///
/// scalar!(MyValue);
///
/// // Rename to `MV`.
/// // scalar!(MyValue, "MV");
///
/// // Rename to `MV` and add description.
/// // scalar!(MyValue, "MV", "This is my value");
///
/// // Rename to `MV`, add description and specifiedByURL.
/// // scalar!(MyValue, "MV", "This is my value", "https://tools.ietf.org/html/rfc4122");
///
/// struct Query;
///
/// #[Object]
/// impl Query {
///     async fn value(&self, input: MyValue) -> MyValue {
///         input
///     }
/// }
///
/// # tokio::runtime::Runtime::new().unwrap().block_on(async move {
/// let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
/// let res = schema.execute(r#"{ value(input: {a: 10, b: {v1: 1, v2: 2} }) }"#).await.into_result().unwrap().data;
/// assert_eq!(res, value!({
///     "value": {
///         "a": 10,
///         "b": {"v1": 1, "v2": 2},
///     }
/// }));
/// # });
/// ```
#[macro_export]
macro_rules! scalar {
    ($ty:ty, $name:literal, $desc:literal, $specified_by_url:literal) => {
        $crate::scalar_internal!(
            $ty,
            $name,
            ::std::option::Option::Some(::std::convert::Into::into($desc)),
            ::std::option::Option::Some(::std::convert::Into::into($specified_by_url))
        );
    };

    ($ty:ty, $name:literal, $desc:literal) => {
        $crate::scalar_internal!(
            $ty,
            $name,
            ::std::option::Option::Some(::std::convert::Into::into($desc)),
            ::std::option::Option::None
        );
    };

    ($ty:ty, $name:literal) => {
        $crate::scalar_internal!(
            $ty,
            $name,
            ::std::option::Option::None,
            ::std::option::Option::None
        );
    };

    ($ty:ty) => {
        $crate::scalar_internal!(
            $ty,
            ::std::stringify!($ty),
            ::std::option::Option::None,
            ::std::option::Option::None
        );
    };
}

#[macro_export]
#[doc(hidden)]
macro_rules! scalar_internal {
    ($ty:ty, $name:expr, $desc:expr, $specified_by_url:expr) => {
        impl $crate::ScalarType for $ty {
            fn parse(value: $crate::Value) -> $crate::InputValueResult<Self> {
                ::std::result::Result::map_err(
                    $crate::from_value(value),
                    $crate::InputValueError::unreadable,
                )
            }

            fn to_value(&self) -> $crate::Value {
                $crate::to_value(self).unwrap_or_else(|_| $crate::Value::Null)
            }

            fn try_to_value(
                &self,
                name: ::std::option::Option<&::std::primitive::str>,
            ) -> $crate::Result<$crate::Value> {
                $crate::to_value(self)
                    .map_err(|err| $crate::__private::no_json(name.unwrap_or($name), err))
            }

            fn write_json(&self, out: &mut $crate::JsonWriter) {
                if !$crate::ScalarType::try_write_json(self, out) {
                    out.null();
                }
            }

            fn try_write_json(&self, out: &mut $crate::JsonWriter) -> bool {
                out.serialize(self).is_ok()
            }
        }

        impl $crate::InputType for $ty {
            type RawValueType = Self;

            fn type_name() -> ::std::borrow::Cow<'static, ::std::primitive::str> {
                ::std::borrow::Cow::Borrowed($name)
            }

            fn qualified_type_name() -> $crate::__private::Text {
                ::std::borrow::Cow::Borrowed(::std::concat!($name, "!"))
            }

            fn create_type_info(
                registry: &mut $crate::__private::Registry,
            ) -> $crate::__private::Text {
                registry.create_input_type::<$ty, _>($crate::__private::MetaTypeId::Scalar, |_| {
                    $crate::__private::ScalarParts {
                        name: ::std::borrow::Cow::Borrowed($name),
                        description: $desc,
                        check: $crate::__private::scalar_check::<$ty>(),
                        visible: ::std::option::Option::None,
                        inaccessible: false,
                        tags: ::std::vec::Vec::new(),
                        specified_by_url: $specified_by_url,
                        directive_invocations: ::std::vec::Vec::new(),
                        requires_scopes: ::std::vec::Vec::new(),
                        rust_typename: ::std::any::type_name::<$ty>(),
                    }
                    .build()
                })
            }

            fn parse(
                value: ::std::option::Option<$crate::Value>,
            ) -> $crate::InputValueResult<Self> {
                <$ty as $crate::ScalarType>::parse(value.unwrap_or_default())
            }

            fn read_value(
                value: &mut $crate::__private::Supplied<'_>,
            ) -> ::std::result::Result<Self, ::std::boxed::Box<$crate::__private::InputErrorParts>>
            {
                $crate::__private::read_scalar(value)
            }

            fn to_value(&self) -> $crate::Result<$crate::Value> {
                <$ty as $crate::ScalarType>::try_to_value(self, ::std::option::Option::None)
            }

            fn as_raw_value(&self) -> ::std::option::Option<&Self::RawValueType> {
                ::std::option::Option::Some(self)
            }
        }

        $crate::scalar_internal_output!($ty, $name, $desc, $specified_by_url);
    };
}

#[macro_export]
#[doc(hidden)]
macro_rules! scalar_internal_output {
    ($ty:ty, $name:expr, $desc:expr, $specified_by_url:expr) => {
        impl $crate::OutputType for $ty {
            const SHOWS: $crate::__private::Shows<Self> = $crate::__private::Shows::coded();

            fn type_name() -> ::std::borrow::Cow<'static, ::std::primitive::str> {
                ::std::borrow::Cow::Borrowed($name)
            }

            fn qualified_type_name() -> $crate::__private::Text {
                ::std::borrow::Cow::Borrowed(::std::concat!($name, "!"))
            }

            fn create_type_info(
                registry: &mut $crate::__private::Registry,
            ) -> $crate::__private::Text {
                registry.create_output_type::<$ty, _>($crate::__private::MetaTypeId::Scalar, |_| {
                    $crate::__private::ScalarParts {
                        name: ::std::borrow::Cow::Borrowed($name),
                        description: $desc,
                        check: $crate::__private::scalar_check::<$ty>(),
                        visible: ::std::option::Option::None,
                        inaccessible: false,
                        tags: ::std::vec::Vec::new(),
                        specified_by_url: $specified_by_url,
                        directive_invocations: ::std::vec::Vec::new(),
                        requires_scopes: ::std::vec::Vec::new(),
                        rust_typename: ::std::any::type_name::<$ty>(),
                    }
                    .build()
                })
            }
        }

        impl $crate::Output for $ty {
            fn view(&self) -> $crate::__private::View<'_> {
                $crate::ScalarType::scalar_view(self)
            }
        }
    };
}
