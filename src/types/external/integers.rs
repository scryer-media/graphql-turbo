use crate::{
    InputType, InputValueError, InputValueResult, JsonWriter, Number, Scalar, ScalarType, Value,
    resolver_utils::{Returned, View},
};

/// The smallest and the largest number that is accepted.
pub(super) type Bounds = (i128, i128);

/// The numbers of a type that an `Int` can be too: it has 32 bits.
pub(super) const fn int_bounds((min, max): Bounds) -> Bounds {
    const MIN: i128 = i32::MIN as i128;
    const MAX: i128 = i32::MAX as i128;
    (
        if min < MIN { MIN } else { min },
        if max > MAX { MAX } else { max },
    )
}

fn whole(number: &Number) -> Option<i128> {
    let signed = number.as_i64().map(i128::from);
    signed.or_else(|| number.as_u64().map(i128::from))
}

/// Whether `parse` accepts the value.
pub(super) fn is_whole(value: &Value, (min, max): Bounds, zero: bool) -> bool {
    matches!(value, Value::Number(number) if whole(number)
        .is_some_and(|number| min <= number && number <= max && (zero || number != 0)))
}

enum Refused {
    Type,
    Message(String),
}

/// Not generic, so it is compiled once for all of them.
fn read(value: &Value, (min, max): Bounds, zero: bool) -> Result<i128, Refused> {
    let Value::Number(number) = value else {
        return Err(Refused::Type);
    };
    match whole(number) {
        None => Err(Refused::Message("Invalid number".to_owned())),
        Some(0) if !zero => Err(Refused::Message("Only non zero are accepted.".to_owned())),
        Some(number) if number < min || number > max => Err(Refused::Message(format!(
            "Only integers from {min} to {max} are accepted."
        ))),
        Some(number) => Ok(number),
    }
}

/// The number, if it is within the bounds and `make` can make the type of it.
pub(super) fn parse_whole<T: InputType>(
    value: Value,
    bounds: Bounds,
    zero: bool,
    make: fn(i128) -> Option<T>,
) -> InputValueResult<T> {
    match read(&value, bounds, zero) {
        Ok(number) => make(number).ok_or_else(|| InputValueError::expected_type(value)),
        Err(Refused::Type) => Err(InputValueError::expected_type(value)),
        Err(Refused::Message(message)) => Err(InputValueError::custom(message)),
    }
}

macro_rules! integers {
    ($($ty:ident, $wide:ident, $write:ident, $view:expr;)*) => {$(
        /// The `Int` scalar type represents non-fractional whole numeric values.
        #[Scalar(internal, name = "Int")]
        impl ScalarType for $ty {
            fn parse(value: Value) -> InputValueResult<Self> {
                const INT: Bounds = int_bounds(($ty::MIN as i128, $ty::MAX as i128));
                parse_whole(value, INT, true, |number| Self::try_from(number).ok())
            }

            fn parse_long(value: Value) -> InputValueResult<Self> {
                const ALL: Bounds = ($ty::MIN as i128, $ty::MAX as i128);
                parse_whole(value, ALL, true, |number| Self::try_from(number).ok())
            }

            fn is_valid(value: &Value) -> bool {
                is_whole(value, int_bounds(($ty::MIN as i128, $ty::MAX as i128)), true)
            }

            fn is_valid_long(value: &Value) -> bool {
                is_whole(value, ($ty::MIN as i128, $ty::MAX as i128), true)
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

            fn into_scalar_returned<'a>(self) -> Returned<'a> {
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
