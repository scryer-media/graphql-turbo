// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use super::{
    external::{As, Bounds, check_whole, parse_whole},
    native::{NativeScalar, native_scalar},
};
use crate::{
    InputValueError, InputValueResult, JsonWriter, ScalarType, Value,
    members::transparent,
    resolver_utils::{Returned, View},
};

/// The scalar `Long`: a whole number of 64 bits with a sign.
///
/// It is a JSON number both ways, as the scalar's [specification] has it, and has
/// all its bits whatever [`SchemaBuilder::int_width`] is set to. No feature has to
/// be turned on for it.
///
/// JavaScript reads a number above 9007199254740991 (2^53 - 1) as the nearest one
/// it has. If that matters, send text: `BigInt`, with the feature `big-numbers`,
/// or an [`ID`](crate::ID).
///
/// [specification]: https://scalars.graphql.org/chillicream/long.html
/// [`SchemaBuilder::int_width`]: crate::SchemaBuilder::int_width
///
/// # Examples
///
/// ```
/// use graphql_turbo::*;
///
/// struct Query;
///
/// #[Object]
/// impl Query {
///     /// In bytes.
///     async fn free_space(&self) -> Long {
///         Long(3_000_000_000)
///     }
/// }
/// ```
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Long(pub i64);

transparent!(Long);

const ALL: Bounds = (i64::MIN as i128, i64::MAX as i128);

impl From<i64> for Long {
    fn from(value: i64) -> Self {
        Self(value)
    }
}

impl From<Long> for i64 {
    fn from(value: Long) -> Self {
        value.0
    }
}

impl From<Long> for Value {
    fn from(value: Long) -> Self {
        Self::Number(value.0.into())
    }
}

impl std::fmt::Display for Long {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl NativeScalar for Long {
    const NAME: &'static str = "Long";
    const QUALIFIED_NAME: &'static str = "Long!";
    const DESCRIPTION: &'static str = "A whole number from -9223372036854775808 to \
                                       9223372036854775807.";
    const SPECIFIED_BY_URL: Option<&'static str> =
        Some("https://scalars.graphql.org/chillicream/long.html");
    const EXPECTED: &'static str = "a whole number of 64 bits";
}

native_scalar!(Long as Long);

impl ScalarType for Long {
    const LOOKS: bool = true;

    fn parse(value: Value) -> InputValueResult<Self> {
        Self::parse_ref(&value)
    }

    fn parse_ref(value: &Value) -> InputValueResult<Self> {
        let make = |number| i64::try_from(number).ok().map(Self);
        parse_whole(value, As::Long, ALL, true, make)
    }

    fn check(value: &Value) -> Result<(), InputValueError<Self>> {
        check_whole(value, As::Long, ALL, true)
    }

    fn to_value(&self) -> Value {
        (*self).into()
    }

    fn write_json(&self, out: &mut JsonWriter) {
        out.int(self.0);
    }

    fn scalar_view(&self) -> View<'_> {
        View::long(self.0)
    }

    fn into_scalar_returned<'a>(self, _name: Option<&str>) -> Returned<'a> {
        Returned::view(View::long(self.0))
    }
}
