// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::borrow::Cow;

use serde_core::de::DeserializeOwned;

use crate::{Error, ErrorCode, Name, Result, Upload, Value, hash::IndexMap};

/// A value accessor
pub struct ValueAccessor<'a>(&'a Value);

impl<'a> ValueAccessor<'a> {
    /// Returns `true` if the value is null, otherwise returns `false`
    #[inline]
    pub fn is_null(&self) -> bool {
        matches!(self.0, Value::Null)
    }

    /// Returns the boolean
    pub fn boolean(&self) -> Result<bool> {
        match self.0 {
            Value::Boolean(b) => Ok(*b),
            _ => Err(Error::coded(
                ErrorCode::InternalServerError,
                "internal: not a boolean",
            )),
        }
    }

    /// Returns the enum name
    pub fn enum_name(&self) -> Result<&str> {
        match self.0 {
            Value::Enum(s) => Ok(s),
            Value::String(s) => Ok(s.as_str()),
            _ => Err(Error::coded(
                ErrorCode::InternalServerError,
                "internal: not an enum name",
            )),
        }
    }

    /// Returns the number as `i64`
    pub fn i64(&self) -> Result<i64> {
        if let Value::Number(number) = self.0
            && let Some(value) = number.as_i64()
        {
            return Ok(value);
        }
        Err(Error::coded(
            ErrorCode::InternalServerError,
            "internal: not an signed integer",
        ))
    }

    /// Returns the number as `u64`
    pub fn u64(&self) -> Result<u64> {
        if let Value::Number(number) = self.0
            && let Some(value) = number.as_u64()
        {
            return Ok(value);
        }
        Err(Error::coded(
            ErrorCode::InternalServerError,
            "internal: not an unsigned integer",
        ))
    }

    /// Returns the number as `f32`
    pub fn f32(&self) -> Result<f32> {
        if let Value::Number(number) = self.0
            && let Some(value) = number.as_f64()
        {
            return Ok(value as f32);
        }
        Err(Error::coded(
            ErrorCode::InternalServerError,
            "internal: not a float",
        ))
    }

    /// Returns the number as `f64`
    pub fn f64(&self) -> Result<f64> {
        if let Value::Number(number) = self.0
            && let Some(value) = number.as_f64()
        {
            return Ok(value);
        }
        Err(Error::coded(
            ErrorCode::InternalServerError,
            "internal: not a float",
        ))
    }

    /// Returns the string value
    pub fn string(&self) -> Result<&'a str> {
        if let Value::String(value) = self.0 {
            Ok(value)
        } else {
            Err(Error::coded(
                ErrorCode::InternalServerError,
                "internal: not a string",
            ))
        }
    }

    /// Returns the object accessor
    pub fn object(&self) -> Result<ObjectAccessor<'a>> {
        if let Value::Object(obj) = self.0 {
            Ok(ObjectAccessor(Members::Object(obj)))
        } else {
            Err(Error::coded(
                ErrorCode::InternalServerError,
                "internal: not an object",
            ))
        }
    }

    /// Returns the list accessor
    pub fn list(&self) -> Result<ListAccessor<'a>> {
        if let Value::List(list) = self.0 {
            Ok(ListAccessor(list))
        } else {
            Err(Error::coded(
                ErrorCode::InternalServerError,
                "internal: not a list",
            ))
        }
    }

    /// Deserialize the value to `T`
    pub fn deserialize<T: DeserializeOwned>(&self) -> Result<T> {
        T::deserialize(self.0.clone()).map_err(|err| {
            Error::coded(ErrorCode::InternalServerError, format!("internal: {}", err))
        })
    }

    /// Returns a reference to the underlying `Value`
    #[inline]
    pub fn as_value(&self) -> &'a Value {
        self.0
    }

    /// Returns the file that was uploaded
    pub fn upload(&self) -> Result<Upload> {
        <Upload as crate::InputType>::parse(Some(self.0.clone()))
            .map_err(|_| Error::coded(ErrorCode::InternalServerError, "internal: not an upload"))
    }
}

/// A object accessor
pub struct ObjectAccessor<'a>(Members<'a>);

enum Members<'a> {
    Object(&'a IndexMap<Name, Value>),
    /// Those of a field. The value of a variable stays where the request has it.
    Arguments(IndexMap<Name, Cow<'a, Value>>),
}

impl<'a> ObjectAccessor<'a> {
    pub(crate) fn arguments(arguments: IndexMap<Name, Cow<'a, Value>>) -> Self {
        Self(Members::Arguments(arguments))
    }

    fn member(&self, name: &str) -> Option<&Value> {
        match &self.0 {
            Members::Object(object) => object.get(name),
            Members::Arguments(arguments) => arguments.get(name).map(AsRef::as_ref),
        }
    }

    fn members(&self) -> impl Iterator<Item = (&Name, &Value)> {
        let (object, arguments) = match &self.0 {
            Members::Object(object) => (Some(object.iter()), None),
            Members::Arguments(arguments) => (None, Some(arguments.iter())),
        };
        let arguments = arguments.into_iter().flatten();
        let object = object.into_iter().flatten();
        object.chain(arguments.map(|(name, value)| (name, value.as_ref())))
    }

    /// Return a reference to the value stored for `key`, if it is present,
    /// else `None`.
    #[inline]
    pub fn get(&self, name: &str) -> Option<ValueAccessor<'_>> {
        self.member(name).map(ValueAccessor)
    }

    /// Like [`ObjectAccessor::get`], returns `Err` if the index does not exist
    #[inline]
    pub fn try_get(&self, name: &str) -> Result<ValueAccessor<'_>> {
        self.get(name).ok_or_else(|| {
            Error::coded(
                ErrorCode::InternalServerError,
                format!("internal: key \"{}\" not found", name),
            )
        })
    }

    /// Return an iterator over the key-value pairs of the object, in their
    /// order
    #[inline]
    pub fn iter(&self) -> impl Iterator<Item = (&Name, ValueAccessor<'_>)> + '_ {
        self.members()
            .map(|(name, value)| (name, ValueAccessor(value)))
    }

    /// Return an iterator over the keys of the object, in their order
    #[inline]
    pub fn keys(&self) -> impl Iterator<Item = &Name> + '_ {
        self.members().map(|(name, _)| name)
    }

    /// Return an iterator over the values of the object, in their order
    #[inline]
    pub fn values(&self) -> impl Iterator<Item = ValueAccessor<'_>> + '_ {
        self.members().map(|(_, value)| ValueAccessor(value))
    }

    /// Returns the number of elements in the object
    #[inline]
    pub fn len(&self) -> usize {
        match &self.0 {
            Members::Object(object) => object.len(),
            Members::Arguments(arguments) => arguments.len(),
        }
    }

    /// Returns `true` if the object has no members
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Returns the members as an IndexMap. That of the arguments of a field is made
    /// for it, with a copy of each value.
    #[must_use]
    pub fn to_index_map(&self) -> Cow<'_, IndexMap<Name, Value>> {
        match &self.0 {
            Members::Object(object) => Cow::Borrowed(object),
            Members::Arguments(_) => Cow::Owned(
                self.members()
                    .map(|(name, value)| (name.clone(), value.clone()))
                    .collect(),
            ),
        }
    }
}

/// A list accessor
pub struct ListAccessor<'a>(pub(crate) &'a [Value]);

impl<'a> ListAccessor<'a> {
    /// Returns the number of elements in the list
    #[inline]
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Returns `true` if the list has a length of 0
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Returns an iterator over the list
    #[inline]
    pub fn iter(&self) -> impl Iterator<Item = ValueAccessor<'_>> + '_ {
        self.0.iter().map(ValueAccessor)
    }

    /// Returns a reference to an element depending on the index
    #[inline]
    pub fn get(&self, idx: usize) -> Option<ValueAccessor<'_>> {
        self.0.get(idx).map(ValueAccessor)
    }

    /// Like [`ListAccessor::get`], returns `Err` if the index does not exist
    #[inline]
    pub fn try_get(&self, idx: usize) -> Result<ValueAccessor<'_>> {
        self.get(idx).ok_or_else(|| {
            Error::coded(
                ErrorCode::InternalServerError,
                format!("internal: index \"{}\" not found", idx),
            )
        })
    }

    /// Returns a new ListAccessor that represents a slice of the original
    #[inline]
    pub fn as_slice(&self, start: usize, end: usize) -> Result<ListAccessor<'a>> {
        if start <= end && end <= self.len() {
            Ok(ListAccessor(&self.0[start..end]))
        } else {
            Err(Error::coded(
                ErrorCode::InternalServerError,
                "internal: invalid slice indices",
            ))
        }
    }

    /// Returns a reference to the underlying `&[Value]`
    #[inline]
    pub fn as_values_slice(&self) -> &'a [Value] {
        self.0
    }
}
