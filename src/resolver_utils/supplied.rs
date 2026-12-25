// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{borrow::Cow, mem::take};

use graphql_turbo_value::Value as InputValue;

use crate::{
    Name, ScalarType, Value,
    context::{QueryEnv, copy_of_written, find_field, position_of_field},
    error::InputErrorParts,
    hash::IndexMap,
};

/// A value that an argument, or a field of an input object, is read from.
///
/// Those of a request are lent: the request has them for as long as it is executed,
/// and one that is read more than once is not copied. What a type keeps of it, like the
/// text of a `String`, is a copy then.
///
/// A list or an object that is written in the query is read where it is, so that the
/// variables in it are lent as well. The request has all of them that it has to have:
/// this is checked before.
#[doc(hidden)]
#[derive(Default)]
pub enum Supplied<'a> {
    /// It is left out.
    #[default]
    Absent,
    Lent(&'a Value),
    Owned(Value),
    WrittenList(&'a [InputValue], &'a QueryEnv),
    WrittenObject(&'a IndexMap<Name, InputValue>, &'a QueryEnv),
}

impl<'a> Supplied<'a> {
    /// What is written in the query.
    #[inline]
    pub(crate) fn written(value: &'a InputValue, env: &'a QueryEnv) -> Self {
        Self::Owned(match value {
            InputValue::Variable(name) => {
                return env.value_of(name).map_or(Self::Absent, Self::Lent);
            }
            InputValue::List(items) => return Self::WrittenList(items, env),
            InputValue::Object(fields) => return Self::WrittenObject(fields, env),
            InputValue::Null => Value::Null,
            InputValue::Number(value) => Value::Number(*value),
            InputValue::String(value) => Value::String(value.clone()),
            InputValue::Boolean(value) => Value::Boolean(*value),
            InputValue::Binary(value) => Value::Binary(value.clone()),
            InputValue::Enum(value) => Value::Enum(value.clone()),
        })
    }

    /// The same for an item of a list. That is there even if it is a variable which is
    /// left out, and null then.
    #[inline]
    pub(crate) fn written_item(value: &'a InputValue, env: &'a QueryEnv) -> Self {
        match Self::written(value, env) {
            Self::Absent => Self::Owned(Value::Null),
            value => value,
        }
    }

    #[cfg(feature = "dynamic-schema")]
    pub(crate) fn into_cow(mut self) -> Option<Cow<'a, Value>> {
        match self {
            Self::Lent(value) => Some(Cow::Borrowed(value)),
            _ => self.take().map(Cow::Owned),
        }
    }

    /// The value for one that needs it whole, which copies what is lent. Nothing is
    /// left of it.
    pub fn take(&mut self) -> Option<Value> {
        match take(self) {
            Self::Absent => None,
            Self::Lent(value) => Some(value.clone()),
            Self::Owned(value) => Some(value),
            Self::WrittenList(items, env) => {
                let copies = items.iter().map(|item| copy_of_written(item, env));
                Some(Value::List(copies.map(Option::unwrap_or_default).collect()))
            }
            Self::WrittenObject(fields, env) => {
                let copies = fields.iter().filter_map(|(name, value)| {
                    copy_of_written(value, env).map(|value| (name.clone(), value))
                });
                Some(Value::Object(copies.collect()))
            }
        }
    }

    /// Whether it is left out or null.
    #[inline]
    pub(crate) fn is_null(&self) -> bool {
        matches!(
            self,
            Supplied::Absent | Supplied::Lent(Value::Null) | Supplied::Owned(Value::Null)
        )
    }

    /// Whether it is an input object.
    #[inline]
    pub(super) fn is_object(&self) -> bool {
        matches!(
            self,
            Supplied::Lent(Value::Object(_))
                | Supplied::Owned(Value::Object(_))
                | Supplied::WrittenObject(..)
        )
    }

    /// Whether it is an input object that has this field, and no other one.
    pub(super) fn is_only(&self, name: &str) -> bool {
        match self {
            Supplied::Lent(Value::Object(values)) | Supplied::Owned(Value::Object(values)) => {
                values.len() == 1 && position_of_field(values, name).is_some()
            }
            Supplied::WrittenObject(fields, env) => {
                // One whose variable is left out is not there.
                let given = |value| !matches!(Supplied::written(value, env), Supplied::Absent);
                let mut given = fields.iter().filter(|(_, value)| match value {
                    InputValue::Variable(_) => given(value),
                    _ => true,
                });
                given.next().is_some_and(|(it, _)| it.as_str() == name) && given.next().is_none()
            }
            _ => false,
        }
    }

    /// The value, which is null if it is left out. What is written in the query is
    /// copied for it, which hardly any type needs.
    #[inline]
    pub(crate) fn get(&mut self) -> &Value {
        static NULL: Value = Value::Null;
        if let Supplied::WrittenList(..) | Supplied::WrittenObject(..) = self {
            *self = Self::from(self.take());
        }
        match self {
            Supplied::Lent(value) => value,
            Supplied::Owned(value) => value,
            Supplied::Absent | Supplied::WrittenList(..) | Supplied::WrittenObject(..) => &NULL,
        }
    }

    /// The value of a field of an input object, each of which is read once. What was
    /// owned stays there as null: to take the name out as well would need the hash of
    /// it.
    #[inline]
    pub(super) fn field(&mut self, name: &str) -> Self {
        match self {
            Supplied::Lent(Value::Object(values)) => {
                find_field(values, name).map_or(Supplied::Absent, Supplied::Lent)
            }
            Supplied::Owned(Value::Object(values)) => position_of_field(values, name)
                .and_then(|at| values.get_index_mut(at))
                .map_or(Supplied::Absent, |(_, value)| Supplied::Owned(take(value))),
            Supplied::WrittenObject(fields, env) => find_field(fields, name)
                .map_or(Supplied::Absent, |value| Supplied::written(value, env)),
            _ => Supplied::Absent,
        }
    }

    /// The same value for one of those that read it one after the other.
    pub(super) fn lend(&self) -> Supplied<'_> {
        match self {
            Supplied::Absent => Supplied::Absent,
            Supplied::Lent(value) => Supplied::Lent(value),
            Supplied::Owned(value) => Supplied::Lent(value),
            Supplied::WrittenList(items, env) => Supplied::WrittenList(items, env),
            Supplied::WrittenObject(fields, env) => Supplied::WrittenObject(fields, env),
        }
    }

    /// Drops it. Most values have nothing to drop, and need no call for it then.
    #[inline]
    pub(super) fn discard(self) {
        match self {
            Self::Owned(value)
                if !matches!(value, Value::Null | Value::Number(_) | Value::Boolean(_)) =>
            {
                drop(value);
            }
            value => std::mem::forget(value),
        }
    }

    /// That it is not a value of the type.
    #[cold]
    pub(crate) fn unexpected(&mut self, type_name: Cow<'static, str>) -> Box<InputErrorParts> {
        InputErrorParts::expected(type_name, self.take().unwrap_or_default())
    }
}

impl From<Option<Value>> for Supplied<'_> {
    #[inline]
    fn from(value: Option<Value>) -> Self {
        value.map_or(Self::Absent, Self::Owned)
    }
}

/// Reads a scalar, which does not get what is lent if looking at it is enough.
#[doc(hidden)]
#[inline]
pub fn read_scalar<T: ScalarType>(value: &mut Supplied<'_>) -> Result<T, Box<InputErrorParts>> {
    let read = if T::LOOKS {
        T::parse_ref(value.get())
    } else {
        match take(value) {
            Supplied::Owned(value) => T::parse(value),
            Supplied::Lent(value) => T::parse_ref(value),
            Supplied::Absent => T::parse(Value::Null),
            mut value => T::parse(value.take().unwrap_or_default()),
        }
    };
    match read {
        Ok(value) => Ok(value),
        Err(error) => Err(error.parts),
    }
}
