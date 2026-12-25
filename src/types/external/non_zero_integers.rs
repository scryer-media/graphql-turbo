// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::num::{
    NonZeroI8, NonZeroI16, NonZeroI32, NonZeroI64, NonZeroIsize, NonZeroU8, NonZeroU16, NonZeroU32,
    NonZeroU64, NonZeroUsize,
};

use super::integers::{As, Bounds, check_whole, parse_whole};
use crate::{
    InputValueError, InputValueResult, JsonWriter, Scalar, ScalarType, Value,
    resolver_utils::{Returned, View},
};

// Everything but the zero is as for the numbers these are made of.
macro_rules! non_zero_integers {
    ($($ty:ident, $of:ident, $min:expr, $view:expr;)*) => {$(
        /// The `Int` scalar type represents non-fractional whole numeric values.
        #[Scalar(internal, name = "Int")]
        impl ScalarType for $ty {
            const LOOKS: bool = true;

            fn parse(value: Value) -> InputValueResult<Self> {
                Self::parse_ref(&value)
            }

            fn parse_ref(value: &Value) -> InputValueResult<Self> {
                const ALL: Bounds = ($min as i128, $of::MAX as i128);
                parse_whole(value, As::Int, ALL, false, |number| {
                    $of::try_from(number).ok().and_then(Self::new)
                })
            }

            fn parse_long(value: Value) -> InputValueResult<Self> {
                Self::parse_long_ref(&value)
            }

            fn parse_long_ref(value: &Value) -> InputValueResult<Self> {
                const ALL: Bounds = ($min as i128, $of::MAX as i128);
                parse_whole(value, As::Long, ALL, false, |number| {
                    $of::try_from(number).ok().and_then(Self::new)
                })
            }

            fn check(value: &Value) -> Result<(), InputValueError<Self>> {
                check_whole(value, As::Int, ($min as i128, $of::MAX as i128), false)
            }

            fn check_long(value: &Value) -> Result<(), InputValueError<Self>> {
                check_whole(value, As::Long, ($min as i128, $of::MAX as i128), false)
            }

            fn to_value(&self) -> Value {
                ScalarType::to_value(&self.get())
            }

            fn write_json(&self, out: &mut JsonWriter) {
                ScalarType::write_json(&self.get(), out);
            }

            fn scalar_view(&self) -> View<'_> {
                $view(self.get())
            }

            fn into_scalar_returned<'a>(self, _name: Option<&str>) -> Returned<'a> {
                Returned::view($view(self.get()))
            }
        }
    )*};
}

non_zero_integers! {
    NonZeroI8, i8, i8::MIN, (|number| View::int(i32::from(number)));
    NonZeroI16, i16, i16::MIN, (|number| View::int(i32::from(number)));
    NonZeroI32, i32, i32::MIN, View::int;
    NonZeroI64, i64, i64::MIN, View::wide_int;
    NonZeroIsize, isize, isize::MIN, (|number| View::wide_int(number as i64));
    NonZeroU8, u8, 1, (|number| View::int(i32::from(number)));
    NonZeroU16, u16, 1, (|number| View::int(i32::from(number)));
    NonZeroU32, u32, 1, (|number| View::wide_uint(u64::from(number)));
    NonZeroU64, u64, 1, View::wide_uint;
    NonZeroUsize, usize, 1, (|number| View::wide_uint(number as u64));
}
