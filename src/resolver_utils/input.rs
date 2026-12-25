//! What the input object derives share: reading an object's fields and writing
//! them back. Only `input_field`, `input_flatten`, `put_field` and
//! `put_flatten` are compiled per field type, and none per input object.

use std::borrow::Cow;

use crate::hash::IndexMap;
use crate::{InputType, InputValueError, InputValueResult, Name, Value, error::InputErrorParts};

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

/// Starts reading `value` as the input object `type_name`.
#[doc(hidden)]
pub fn input_fields(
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
        self.error.is_some() || self.values.contains_key(name)
    }

    /// Whether this is the only field of the object.
    pub fn only(&self, name: &str) -> bool {
        self.error.is_none() && self.values.len() == 1 && self.values.contains_key(name)
    }

    /// Whether there was an error.
    pub fn failed(&self) -> bool {
        self.error.is_some()
    }

    /// The error, for the input object `T`. Without one the object itself is
    /// what is wrong.
    pub fn fail<T>(self) -> InputValueResult<T> {
        Err(InputValueError::from_parts(self.into_error()))
    }

    fn into_error(self) -> Box<InputErrorParts> {
        match self.error {
            Some(error) => error,
            None => InputErrorParts::expected_type(self.type_name, Value::Object(self.values)),
        }
    }

    fn take(&mut self, name: &str) -> Option<Value> {
        if self.keep {
            self.values.get(name).cloned()
        } else {
            self.values.swap_remove(name)
        }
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

/// Reads a field. `None` after an error, which [`InputFields::fail`] returns.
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

/// An input object's value that is being made.
#[doc(hidden)]
pub struct InputValues(crate::Result<IndexMap<Name, Value>>);

/// Starts an input object's value.
#[doc(hidden)]
pub fn input_values() -> InputValues {
    InputValues(Ok(IndexMap::default()))
}

impl InputValues {
    /// The value with every field added so far, or the first error.
    pub fn finish(self) -> crate::Result<Value> {
        self.0.map(Value::Object)
    }

    fn put(&mut self, name: &str, value: crate::Result<Value>) {
        match (&mut self.0, value) {
            (Ok(values), Ok(value)) => {
                values.insert(Name::new(name), value);
            }
            (Ok(_), Err(err)) => self.0 = Err(err),
            (Err(_), _) => {}
        }
    }

    fn extend(&mut self, value: crate::Result<Value>) {
        match (&mut self.0, value) {
            (Ok(values), Ok(Value::Object(more))) => values.extend(more),
            (Ok(_), Err(err)) => self.0 = Err(err),
            _ => {}
        }
    }
}

/// Adds a field's value.
#[doc(hidden)]
pub fn put_field<T: InputType>(values: &mut InputValues, name: &str, value: &T) {
    values.put(name, value.to_value());
}

/// Adds the fields of a flattened field's value.
#[doc(hidden)]
pub fn put_flatten<T: InputType>(values: &mut InputValues, value: &T) {
    values.extend(value.to_value());
}
