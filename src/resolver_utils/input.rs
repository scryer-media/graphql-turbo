//! What a `OneofObject` derive reads its one field with, and what writes the
//! fields of an input object back. Of these functions, `input_object` is compiled
//! per object, and `input_field`, `InputFields::refuse` and the methods of
//! `InputFieldValue` per type of field. The fields of an `InputObject` are read
//! in `layout`.

use std::{borrow::Cow, mem::take};

use crate::hash::IndexMap;
use crate::{InputType, InputValueError, InputValueResult, Name, Value, error::InputErrorParts};
#[cfg(not(feature = "resolvers"))]
pub use tuples::{InputFieldValues, table_value};

/// An input object that is being read. It keeps the first error, after which
/// no more fields are read.
#[doc(hidden)]
pub struct InputFields {
    values: IndexMap<Name, Value>,
    type_name: fn() -> Cow<'static, str>,
    error: Option<Box<InputErrorParts>>,
}

/// Reads `value` as the input object `T`. `read` returns nothing only when it has
/// left an error, or when the object itself is what is wrong.
#[doc(hidden)]
pub fn input_object<T: InputType>(
    value: Option<Value>,
    read: impl FnOnce(&mut InputFields) -> Option<T>,
) -> InputValueResult<T> {
    let mut fields = input_fields(value, T::type_name);
    match read(&mut fields) {
        Some(object) => Ok(object),
        None => Err(InputValueError::from_parts(fields.take_error())),
    }
}

fn input_fields(value: Option<Value>, type_name: fn() -> Cow<'static, str>) -> InputFields {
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
        error,
    }
}

impl InputFields {
    /// Whether this is the only field of the object.
    pub fn only(&self, name: &str) -> bool {
        self.error.is_none() && self.values.len() == 1 && self.values.contains_key(name)
    }

    /// Leaves what a validator says of a field.
    pub fn refuse<T: InputType>(&mut self, error: InputValueError<T>) {
        self.set_error(error.parts, T::type_name);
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

    /// Takes the value of a field that is secret out of the error about it.
    pub fn hide_value(&mut self) {
        if let Some(error) = &mut self.error {
            error.hide_value();
        }
    }

    fn set_error(&mut self, error: Box<InputErrorParts>, from: fn() -> Cow<'static, str>) {
        self.error = Some(error.propagated(from(), (self.type_name)()));
    }
}

/// Reads a field. `None` after an error, which [`input_object`] returns.
#[doc(hidden)]
pub fn input_field<T: InputType>(fields: &mut InputFields, name: &str) -> Option<T> {
    if fields.error.is_some() {
        return None;
    }
    match T::parse(fields.values.swap_remove(name)) {
        Ok(value) => Some(value),
        Err(error) => {
            fields.set_error(error.at_field(name).parts, T::type_name);
            None
        }
    }
}

/// The value of an input object with these fields, or the first error. There is a
/// `\0` between two names, and an empty one is for a flattened field, whose own fields
/// are added.
///
/// The fields are in a table, so an input object has no code for each.
#[doc(hidden)]
pub fn input_object_value(
    names: &'static str,
    fields: &[&dyn InputFieldValue],
) -> crate::Result<Value> {
    object_value(&mut names.split('\0'), fields)
}

fn object_value(
    names: &mut dyn Iterator<Item = &'static str>,
    fields: &[&dyn InputFieldValue],
) -> crate::Result<Value> {
    let mut values = IndexMap::with_capacity_and_hasher(fields.len(), Default::default());
    for (name, field) in names.zip(fields) {
        match (name, field.field_value()?) {
            ("", Value::Object(more)) => values.extend(more),
            ("", _) => {}
            (name, value) => {
                values.insert(Name::new(name), value);
            }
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

#[cfg(not(feature = "resolvers"))]
mod tuples {
    use super::{InputFieldValue, object_value};
    use crate::{
        InputType, Value,
        registry::{Both, TypeRef},
    };

    /// The same as `input_object_value` with all fields in one value, of which the compiler
    /// makes nothing unless this is called, and the names from the table of the type.
    #[doc(hidden)]
    #[inline]
    pub fn table_value(ty: TypeRef, fields: impl InputFieldValues) -> crate::Result<Value> {
        fields.with(&mut |fields| object_value(&mut ty.field_names(), fields))
    }

    /// References to the fields that [`table_value`] reads.
    #[doc(hidden)]
    pub trait InputFieldValues {
        fn with(
            self,
            read: &mut dyn FnMut(&[&dyn InputFieldValue]) -> crate::Result<Value>,
        ) -> crate::Result<Value>;
    }

    macro_rules! field_values {
        ($($first:ident $($rest:ident)*)?) => {$(
            impl<$first: InputType, $($rest: InputType),*> InputFieldValues for (&$first, $(&$rest,)*) {
                #[allow(non_snake_case)]
                fn with(
                    self,
                    read: &mut dyn FnMut(&[&dyn InputFieldValue]) -> crate::Result<Value>,
                ) -> crate::Result<Value> {
                    let ($first, $($rest,)*) = self;
                    read(&[$first, $($rest),*])
                }
            }

            field_values!($($rest)*);
        )?};
    }

    // The macros know how many there are at most.
    field_values!(A B C D E F G H I J K L M N O P);

    impl<A: InputFieldValues, B: InputFieldValues + Copy> InputFieldValues for Both<A, B> {
        fn with(
            self,
            read: &mut dyn FnMut(&[&dyn InputFieldValue]) -> crate::Result<Value>,
        ) -> crate::Result<Value> {
            let Self(first, then) = self;
            first.with(&mut |first| then.with(&mut |then| read(&[first, then].concat())))
        }
    }
}
