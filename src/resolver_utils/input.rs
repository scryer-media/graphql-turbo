//! What the input object derives share: reading an object's fields and writing
//! them back. Of these functions, `input_object` is compiled per input object, and
//! `input_field`, `input_flatten`, `InputFields::refuse` and the methods of
//! `InputFieldValue` per type of field.

use std::{borrow::Cow, mem::take};

use crate::{InputType, InputValueError, InputValueResult, Name, Value, error::InputErrorParts};
use crate::{context::position_of_field, hash::IndexMap};

/// An input object that is being read. It keeps the first error, after which
/// no more fields are read.
#[doc(hidden)]
pub struct InputFields {
    values: IndexMap<Name, Value>,
    type_name: fn() -> Cow<'static, str>,
    /// Whether a flattened field reads the whole object, so that the other
    /// fields' values have to stay in it.
    keep: bool,
    error: Option<Box<InputErrorParts>>,
}

/// Reads `value` as the input object `T`. `read` returns nothing only when it has
/// left an error, or when the object itself is what is wrong.
#[doc(hidden)]
pub fn input_object<T: InputType>(
    value: Option<Value>,
    keep: bool,
    read: impl FnOnce(&mut InputFields) -> Option<T>,
) -> InputValueResult<T> {
    let mut fields = input_fields(value, T::type_name, keep);
    match read(&mut fields) {
        Some(object) => Ok(object),
        None => Err(InputValueError::from_parts(fields.take_error())),
    }
}

fn input_fields(
    value: Option<Value>,
    type_name: fn() -> Cow<'static, str>,
    keep: bool,
) -> InputFields {
    let (values, error) = match value.unwrap_or_default() {
        Value::Object(values) => (values, None),
        value => (
            IndexMap::default(),
            Some(InputErrorParts::expected_type(type_name, value)),
        ),
    };
    InputFields {
        values,
        type_name,
        keep,
        error,
    }
}

impl InputFields {
    /// Whether the field is to be read rather than given its default. After an
    /// error it is, so that reading it reports the error.
    pub fn given(&self, name: &str) -> bool {
        self.error.is_some() || position_of_field(&self.values, name).is_some()
    }

    /// Whether this is the only field of the object.
    pub fn only(&self, name: &str) -> bool {
        self.error.is_none()
            && self.values.len() == 1
            && position_of_field(&self.values, name).is_some()
    }

    /// Whether there was an error.
    pub fn failed(&self) -> bool {
        self.error.is_some()
    }

    /// Leaves what a validator says of a field.
    pub fn refuse<T: InputType>(&mut self, error: InputValueError<T>) {
        self.set_error(error.parts, T::type_name);
    }

    /// Leaves what a validator says of the object.
    pub fn reject<T>(&mut self, error: InputValueError<T>) {
        self.error = Some(error.parts);
    }

    fn take_error(&mut self) -> Box<InputErrorParts> {
        match self.error.take() {
            Some(error) => error,
            None => InputErrorParts::expected_type(
                self.type_name,
                Value::Object(take(&mut self.values)),
            ),
        }
    }

    /// The value of a field, each of which is read once. What was taken stays as
    /// null: to take the name out as well would need the hash of it.
    fn take(&mut self, name: &str) -> Option<Value> {
        let at = position_of_field(&self.values, name)?;
        let (_, value) = self.values.get_index_mut(at)?;
        Some(if self.keep {
            value.clone()
        } else {
            take(value)
        })
    }

    /// Takes the value of a field that is secret out of the error about it.
    pub fn hide_value(&mut self) {
        if let Some(error) = &mut self.error {
            error.hide_value();
        }
    }

    fn set_error(&mut self, error: Box<InputErrorParts>, from: fn() -> Cow<'static, str>) {
        self.error = Some(error.propagated(from, self.type_name));
    }
}

/// Reads a field. `None` after an error, which [`input_object`] returns.
#[doc(hidden)]
pub fn input_field<T: InputType>(fields: &mut InputFields, name: &str) -> Option<T> {
    if fields.failed() {
        return None;
    }
    match T::parse(fields.take(name)) {
        Ok(value) => Some(value),
        Err(error) => {
            fields.set_error(error.at_field(name).parts, T::type_name);
            None
        }
    }
}

/// Reads a flattened field, which sees the whole object.
#[doc(hidden)]
pub fn input_flatten<T: InputType>(fields: &mut InputFields) -> Option<T> {
    if fields.failed() {
        return None;
    }
    match T::parse(Some(Value::Object(fields.values.clone()))) {
        Ok(value) => Some(value),
        Err(error) => {
            fields.set_error(error.parts, T::type_name);
            None
        }
    }
}

/// The value of an input object with these fields, or the first error. A field
/// without a name is a flattened one, whose own fields are added.
///
/// The fields are in a table, so an input object has no code for each.
#[doc(hidden)]
pub fn input_object_value(
    names: &[Option<&'static str>],
    fields: &[&dyn InputFieldValue],
) -> crate::Result<Value> {
    let mut values = IndexMap::with_capacity_and_hasher(names.len(), Default::default());
    for (name, field) in names.iter().zip(fields) {
        match (name, field.field_value()?) {
            (Some(name), value) => {
                values.insert(Name::new(name), value);
            }
            (None, Value::Object(more)) => values.extend(more),
            (None, _) => {}
        }
    }
    Ok(Value::Object(values))
}

/// A field that [`input_object_value`] reads.
#[doc(hidden)]
pub trait InputFieldValue {
    fn field_value(&self) -> crate::Result<Value>;
}

impl<T: InputType> InputFieldValue for T {
    fn field_value(&self) -> crate::Result<Value> {
        self.to_value()
    }
}
