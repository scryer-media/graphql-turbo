use std::borrow::Cow;

use crate::{InputType, InputValueResult, Name, Value, error::InputErrorParts};

/// A GraphQL enum: two tables, which the library reads.
pub trait EnumType: Sized + Eq + Send + Copy + 'static {
    /// The names of the variants.
    const NAMES: &'static [&'static str];

    /// The variants, in the order of [`NAMES`](Self::NAMES).
    const VALUES: &'static [Self];

    /// The name of this variant.
    fn name(self) -> &'static str {
        let index = Self::VALUES.iter().position(|value| *value == self);
        enum_name(Self::NAMES, index.unwrap_or(usize::MAX))
    }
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
