// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use crate::{
    InputType, InputValueError, InputValueResult, IntWidth, JsonWriter, Number, Scalar, ScalarType,
    Value,
    resolver_utils::{Returned, Shown, View},
};

/// The smallest and the largest number of a type.
pub(crate) type Bounds = (i128, i128);

/// Which numbers of a type are accepted.
#[derive(Clone, Copy)]
pub(crate) enum As {
    /// Those that an `Int` can be too, which is up to the schema.
    Int,
    /// All of them.
    Long,
}

impl As {
    fn bounds(self, (min, max): Bounds) -> Bounds {
        match self {
            Self::Int if IntWidth::current() == IntWidth::Bits32 => {
                (min.max(i32::MIN.into()), max.min(i32::MAX.into()))
            }
            Self::Int | Self::Long => (min, max),
        }
    }
}

fn whole(number: &Number) -> Option<i128> {
    let signed = number.as_i64().map(i128::from);
    signed.or_else(|| number.as_u64().map(i128::from))
}

enum Refused {
    Type,
    Message(String),
}

impl Refused {
    fn of<T: InputType>(self, value: &Value) -> InputValueError<T> {
        match self {
            Self::Type => InputValueError::expected_type(value.clone()),
            Self::Message(message) => InputValueError::custom(message),
        }
    }
}

/// Not generic, so it is compiled once for all of them.
fn read(value: &Value, (min, max): Bounds, zero: bool) -> Result<i128, Refused> {
    let Value::Number(number) = value else {
        return Err(Refused::Type);
    };
    match whole(number) {
        None => Err(Refused::Message("Invalid number".to_owned())),
        Some(0) if !zero => Err(Refused::Message("Only non zero are accepted.".to_owned())),
        Some(number) if number < min || number > max => Err(Refused::Message(not_within(min, max))),
        Some(number) => Ok(number),
    }
}

pub(crate) fn not_within(min: i128, max: i128) -> String {
    format!("Only integers from {min} to {max} are accepted.")
}

/// The number, if it is within the bounds and `make` can make the type of it.
// Never a part of what reads a number that is `plain`, which would have to save registers
// for the errors in here each time.
#[inline(never)]
pub(crate) fn parse_whole<T: InputType>(
    value: &Value,
    kind: As,
    bounds: Bounds,
    zero: bool,
    make: fn(i128) -> Option<T>,
) -> InputValueResult<T> {
    let number = read(value, kind.bounds(bounds), zero).map_err(|refused| refused.of(value))?;
    make(number).ok_or_else(|| InputValueError::expected_type(value.clone()))
}

/// Whether `parse_whole` accepts the value.
pub(crate) fn check_whole<T: InputType>(
    value: &Value,
    kind: As,
    bounds: Bounds,
    zero: bool,
) -> Result<(), InputValueError<T>> {
    read(value, kind.bounds(bounds), zero)
        .map(drop)
        .map_err(|refused| refused.of(value))
}

/// The number, if there is nothing to look up for it: that it is an integer of the type
/// which every schema accepts for an `Int`. Nearly all are.
#[inline]
pub(crate) fn plain_whole<T: TryFrom<i32>>(value: &Value) -> Option<T> {
    match value {
        Value::Number(number) => {
            let number = i32::try_from(number.as_i64()?).ok()?;
            T::try_from(number).ok()
        }
        _ => None,
    }
}

macro_rules! integers {
    ($($ty:ident, $wide:ident, $write:ident, $view:expr;)*) => {$(
        /// The `Int` scalar type represents non-fractional whole numeric values.
        #[Scalar(internal, name = "Int")]
        impl ScalarType for $ty {
            const LOOKS: bool = true;

            const SHOWN: Shown<Self> = Shown::<Self>::DIRECT;

            fn parse(value: Value) -> InputValueResult<Self> {
                Self::parse_ref(&value)
            }

            fn parse_ref(value: &Value) -> InputValueResult<Self> {
                const ALL: Bounds = ($ty::MIN as i128, $ty::MAX as i128);
                if let Some(number) = plain_whole(value) {
                    return Ok(number);
                }
                parse_whole(value, As::Int, ALL, true, |number| Self::try_from(number).ok())
            }

            fn parse_long(value: Value) -> InputValueResult<Self> {
                Self::parse_long_ref(&value)
            }

            fn parse_long_ref(value: &Value) -> InputValueResult<Self> {
                const ALL: Bounds = ($ty::MIN as i128, $ty::MAX as i128);
                if let Some(number) = plain_whole(value) {
                    return Ok(number);
                }
                parse_whole(value, As::Long, ALL, true, |number| Self::try_from(number).ok())
            }

            fn check(value: &Value) -> Result<(), InputValueError<Self>> {
                check_whole(value, As::Int, ($ty::MIN as i128, $ty::MAX as i128), true)
            }

            fn check_long(value: &Value) -> Result<(), InputValueError<Self>> {
                check_whole(value, As::Long, ($ty::MIN as i128, $ty::MAX as i128), true)
            }

            fn to_value(&self) -> Value {
                Value::Number(Number::from(*self as $wide))
            }

            fn write_json(&self, out: &mut JsonWriter) {
                out.$write(*self as $wide);
            }

            fn scalar_view(&self) -> View<'_> {
                $view(*self)
            }

            fn into_scalar_returned<'a>(self, _name: Option<&str>) -> Returned<'a> {
                Returned::view($view(self))
            }
        }
    )*};
}

integers! {
    i8, i64, int, (|number| View::int(i32::from(number)));
    i16, i64, int, (|number| View::int(i32::from(number)));
    i32, i64, int, View::int;
    i64, i64, int, View::wide_int;
    isize, i64, int, (|number| View::wide_int(number as i64));
    u8, u64, uint, (|number| View::int(i32::from(number)));
    u16, u64, uint, (|number| View::int(i32::from(number)));
    u32, u64, uint, (|number| View::wide_uint(u64::from(number)));
    u64, u64, uint, View::wide_uint;
    usize, u64, uint, (|number| View::wide_uint(number as u64));
}
