use std::borrow::Cow;

use crate::{InputType, InputValueError, InputValueResult, Name, Value, error::InputErrorParts};

/// A variant of an enum.
pub struct EnumItem<T> {
    /// The name of the variant.
    pub name: &'static str,
    /// The value of the variant.
    pub value: T,
}

/// A GraphQL enum.
pub trait EnumType: Sized + Eq + Send + Copy + Sized + 'static {
    /// Get a list of possible variants of the enum and their values.
    fn items() -> &'static [EnumItem<Self>];

    /// The name of this variant.
    fn name(self) -> &'static str {
        Self::items()
            .iter()
            .find(|item| item.value == self)
            .map_or("", |item| item.name)
    }
}

/// Parse a value as an enum value.
///
/// This can be used to implement `InputType::parse`.
pub fn parse_enum<T: EnumType + InputType>(value: Value) -> InputValueResult<T> {
    let items = T::items();
    match find_name(value, items.len(), &|index| items[index].name, T::type_name) {
        Ok(index) => Ok(items[index].value),
        Err(error) => Err(InputValueError::from_parts(error)),
    }
}

/// The index of the name in `value`, of the `len` names that `name_at` gives.
/// Not generic, so every enum shares it.
fn find_name(
    value: Value,
    len: usize,
    name_at: &dyn Fn(usize) -> &'static str,
    type_name: fn() -> Cow<'static, str>,
) -> Result<usize, Box<InputErrorParts>> {
    let name = match &value {
        Value::Enum(name) => name.as_str(),
        Value::String(name) => name.as_str(),
        _ => return Err(InputErrorParts::expected_type(type_name, value)),
    };
    (0..len)
        .find(|index| name_at(*index) == name)
        .ok_or_else(|| {
            InputErrorParts::custom(
                type_name,
                &format_args!(
                    r#"Enumeration type does not contain value "{}"."#,
                    crate::echo(&name)
                ),
            )
        })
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
