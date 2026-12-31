// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{borrow::Cow, mem::take};

use graphql_turbo_value::Value as InputValue;

#[cfg(feature = "resolvers")]
use crate::context::FlatArguments;
use crate::{
    Name, ScalarType, Value,
    budget::{Charged, SMALL_ROOM, Values, room_weight},
    context::{QueryEnv, copy_of_written, find_field, position_of_field},
    error::InputErrorParts,
    hash::IndexMap,
    misfit::{Misfit, enum_name},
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
pub struct Supplied<'a> {
    pub(crate) from: Source<'a>,
    /// What is made for it, such as the default of a field, counts there. The value itself
    /// did before.
    values: &'a Values<'a>,
    charged: Charged,
}

/// Where a [`Supplied`] has its value.
#[derive(Default)]
pub(crate) enum Source<'a> {
    /// It is left out.
    #[default]
    Absent,
    Lent(&'a Value),
    Owned(Value),
    WrittenList(&'a [InputValue], &'a QueryEnv),
    WrittenObject(&'a IndexMap<Name, InputValue>, &'a QueryEnv),
    /// The arguments of the field, which are the fields of an input object with `flatten`.
    #[cfg(feature = "resolvers")]
    Arguments(&'a FlatArguments<'a>),
}

impl<'a> Source<'a> {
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
    pub(crate) fn into_cow(self, charged: Charged) -> Option<Cow<'a, Value>> {
        match self {
            Self::Lent(value) => Some(Cow::Borrowed(value)),
            value => value.into_value(charged).map(Cow::Owned),
        }
    }

    /// The same for one of those that read it one after the other.
    pub(crate) fn lend(&self) -> Source<'_> {
        match self {
            Self::Absent => Source::Absent,
            Self::Lent(value) => Source::Lent(value),
            Self::Owned(value) => Source::Lent(value),
            Self::WrittenList(items, env) => Source::WrittenList(items, env),
            Self::WrittenObject(fields, env) => Source::WrittenObject(fields, env),
            #[cfg(feature = "resolvers")]
            Self::Arguments(arguments) => Source::Arguments(arguments),
        }
    }

    /// The value for one that needs it whole, which copies what is lent.
    pub(crate) fn into_value(self, charged: Charged) -> Option<Value> {
        match self {
            Self::Absent => None,
            Self::Lent(value) => Some(value.clone()),
            Self::Owned(value) => Some(value),
            Self::WrittenList(items, env) => {
                let copies = items
                    .iter()
                    .map(|item| copy_of_written(item, env, charged.part()));
                Some(Value::List(copies.map(Option::unwrap_or_default).collect()))
            }
            Self::WrittenObject(fields, env) => {
                let copies = fields.iter().filter_map(|(name, value)| {
                    copy_of_written(value, env, charged.part()).map(|value| (name.clone(), value))
                });
                Some(Value::Object(copies.collect()))
            }
            #[cfg(feature = "resolvers")]
            Self::Arguments(arguments) => Some(arguments.whole()),
        }
    }
}

impl From<Option<Value>> for Source<'_> {
    #[inline]
    fn from(value: Option<Value>) -> Self {
        value.map_or(Self::Absent, Self::Owned)
    }
}

impl<'a> Supplied<'a> {
    #[inline]
    pub(crate) const fn new(from: Source<'a>, values: &'a Values<'a>, charged: Charged) -> Self {
        Self {
            from,
            values,
            charged,
        }
    }

    /// One that is left out, until it is put in here. There is nothing to count for it.
    #[inline]
    pub(crate) const fn absent(values: &'a Values<'a>) -> Self {
        Self::new(Source::Absent, values, Charged::ELSEWHERE)
    }

    /// Takes the receipt for the value that was put in here.
    #[inline]
    pub(crate) const fn charge(&mut self, charged: Charged) {
        self.charged = charged;
    }

    /// Something that is part of this, so it counted with it.
    #[inline]
    pub(crate) const fn part<'p>(&self, from: Source<'p>) -> Supplied<'p>
    where
        'a: 'p,
    {
        Supplied::new(from, self.values, self.charged.part())
    }

    /// That this has counted, for what is part of it.
    #[inline]
    pub(crate) const fn charged(&self) -> Charged {
        self.charged.part()
    }

    /// One whose values belong to no request.
    #[inline]
    pub(crate) fn uncounted(from: Source<'a>) -> Self {
        static UNCOUNTED: Values<'static> = Values::UNCOUNTED;
        // Nothing counts them.
        Self::new(from, &UNCOUNTED, Charged::ELSEWHERE)
    }

    /// Where the values that are made for this count.
    #[inline]
    pub(crate) const fn values(&self) -> &'a Values<'a> {
        self.values
    }

    /// Counts values that are to be made. There is an error if there may not be as many.
    #[inline]
    pub(crate) fn spend(&self, count: usize) -> Result<Charged, Box<InputErrorParts>> {
        match self.values.add(count) {
            Some(charged) => Ok(charged),
            None => Err(self.values.refused()),
        }
    }

    /// Counts the memory for `count` values of a type of this size, before there is any.
    /// Whoever makes room for values that this is, or has in it, calls this: what is in
    /// that room without memory of its own counts with it, and so does a field that is left
    /// out. Each has counted one as the value that it is read from, which is all there is
    /// for a small type.
    #[inline]
    pub(crate) fn spend_room(&self, size: usize, count: usize) -> Option<Box<InputErrorParts>> {
        if size <= SMALL_ROOM {
            return None;
        }
        self.spend_large_room(size, count)
    }

    /// The same for an argument, unless the query leaves it out: then there is nothing that
    /// counted for it.
    #[cfg(feature = "resolvers")]
    #[inline]
    pub(crate) fn spend_argument(&self, size: usize) -> Option<Box<InputErrorParts>> {
        if size <= SMALL_ROOM || matches!(self.from, Source::Absent) {
            return None;
        }
        self.spend_large_room(size, 1)
    }

    #[inline(never)]
    fn spend_large_room(&self, size: usize, count: usize) -> Option<Box<InputErrorParts>> {
        self.spend(room_weight(size, count)).err()
    }

    /// The same for the list that is made around a single value, which stands for one.
    #[inline]
    pub(crate) fn spend_list_of_one(&self) -> Result<Charged, Box<InputErrorParts>> {
        self.spend(1)
    }

    /// The same for a copy of a value that the request did not give, such as a default.
    #[cfg(feature = "dynamic-schema")]
    pub(crate) fn spend_value(&self, value: &Value) -> Result<Charged, Box<InputErrorParts>> {
        self.values
            .spend(value)
            .ok_or_else(|| self.values.refused())
    }

    /// The value for one that needs it whole, which copies what is lent. Nothing is
    /// left of it.
    pub fn take(&mut self) -> Option<Value> {
        take(&mut self.from).into_value(self.charged.part())
    }

    /// Whether it is left out or null.
    #[inline]
    pub(crate) fn is_null(&self) -> bool {
        matches!(
            self.from,
            Source::Absent | Source::Lent(Value::Null) | Source::Owned(Value::Null)
        )
    }

    /// Whether it is a copy of a list or an object, with that of the variables in it.
    #[inline]
    pub(crate) fn items_or_fields_are_owned(&self) -> bool {
        matches!(self.from, Source::Owned(Value::List(_) | Value::Object(_)))
    }

    /// How many items a list has that is read from it. A single value stands for a list of
    /// one, and null for none.
    #[inline]
    pub(crate) fn items(&self) -> usize {
        match &self.from {
            Source::Lent(Value::List(items)) | Source::Owned(Value::List(items)) => items.len(),
            Source::WrittenList(items, _) => items.len(),
            _ => usize::from(!self.is_null()),
        }
    }

    /// Whether it is an input object.
    #[inline]
    pub(crate) fn is_object(&self) -> bool {
        matches!(
            self.from,
            Source::Lent(Value::Object(_))
                | Source::Owned(Value::Object(_))
                | Source::WrittenObject(..)
        ) || self.is_arguments()
    }

    #[inline]
    const fn is_arguments(&self) -> bool {
        #[cfg(feature = "resolvers")]
        return matches!(self.from, Source::Arguments(_));
        #[cfg(not(feature = "resolvers"))]
        return false;
    }

    /// The name of the field of an input object that has no other one.
    pub(crate) fn only(&self) -> Option<&str> {
        let name = match &self.from {
            Source::Lent(Value::Object(values)) | Source::Owned(Value::Object(values)) => {
                let (name, _) = values.first().filter(|_| values.len() == 1)?;
                name
            }
            Source::WrittenObject(fields, env) => {
                // One whose variable is left out is not there.
                let given = |value| !matches!(Source::written(value, env), Source::Absent);
                let mut given = fields.iter().filter(|(_, value)| match value {
                    InputValue::Variable(_) => given(value),
                    _ => true,
                });
                let (name, _) = given.next()?;
                given.next().is_none().then_some(name)?
            }
            #[cfg(feature = "resolvers")]
            Source::Arguments(arguments) => return arguments.only(),
            _ => return None,
        };
        Some(name.as_str())
    }

    /// The name of a value of an enum.
    #[inline]
    pub(crate) fn enum_name(&mut self) -> Option<&str> {
        // Of a request, what a variable has is lent. So it made this for what is written.
        let is_written =
            matches!(self.from, Source::Owned(Value::String(_))) && self.values.are_counted();
        enum_name(self.get(), || is_written)
    }

    /// The value, which is null if it is left out. What is written in the query is
    /// copied for it, which hardly any type needs.
    #[inline]
    pub(crate) fn get(&mut self) -> &Value {
        static NULL: Value = Value::Null;
        let is_written = matches!(
            self.from,
            Source::WrittenList(..) | Source::WrittenObject(..)
        );
        if is_written || self.is_arguments() {
            self.copy_written();
        }
        match &self.from {
            Source::Lent(value) => value,
            Source::Owned(value) => value,
            _ => &NULL,
        }
    }

    /// Puts a copy in place of a list or an object that is written in the query. It is not in
    /// [`get`](Self::get), as the reader of each scalar has that.
    #[cold]
    #[inline(never)]
    fn copy_written(&mut self) {
        self.from = Source::from(self.take());
    }

    /// The value of a field of an input object, each of which is read once. What was
    /// owned stays there as null: to take the name out as well would need the hash of
    /// it.
    #[inline]
    pub(crate) fn field(&mut self, name: &str) -> Self {
        self.field_in_loop(name)
    }

    /// The same for the one loop that reads all of the fields of a table, which has no call
    /// for it.
    #[cfg_attr(not(unoptimized), inline(always))]
    pub(super) fn field_in_loop(&mut self, name: &str) -> Self {
        let from = match &mut self.from {
            Source::Lent(Value::Object(values)) => {
                find_field(values, name).map_or(Source::Absent, Source::Lent)
            }
            Source::Owned(Value::Object(values)) => position_of_field(values, name)
                .and_then(|at| values.get_index_mut(at))
                .map_or(Source::Absent, |(_, value)| Source::Owned(take(value))),
            Source::WrittenObject(fields, env) => {
                find_field(fields, name).map_or(Source::Absent, |value| Source::written(value, env))
            }
            #[cfg(feature = "resolvers")]
            Source::Arguments(arguments) => return arguments.find(name, self.values),
            _ => Source::Absent,
        };
        self.part(from)
    }

    /// The same value for one of those that read it one after the other.
    pub(crate) fn lend(&self) -> Supplied<'_> {
        self.part(self.from.lend())
    }

    /// Drops it. Most values have nothing to drop, and need no call for it then.
    #[inline]
    pub(super) fn discard(self) {
        match self.from {
            Source::Owned(value)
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

    /// That it does not have one of the fields of a `type_name` alone.
    #[cold]
    pub(crate) fn not_one_field(&mut self, type_name: &str) -> Box<InputErrorParts> {
        if !self.is_object() {
            return self.unexpected(type_name.to_owned().into());
        }
        let misfit = match self.only() {
            Some(name) => Misfit::UnknownField { type_name, name },
            None => Misfit::NotOneField,
        };
        InputErrorParts::misfit(&|| type_name.to_owned().into(), &misfit)
    }
}

impl From<Option<Value>> for Supplied<'_> {
    #[inline]
    fn from(value: Option<Value>) -> Self {
        Self::uncounted(Source::from(value))
    }
}

/// Reads a scalar, which does not get what is lent if looking at it is enough.
#[doc(hidden)]
#[inline]
pub fn read_scalar<T: ScalarType>(value: &mut Supplied<'_>) -> Result<T, Box<InputErrorParts>> {
    let read = if T::LOOKS {
        T::parse_ref(value.get())
    } else {
        let charged = value.charged();
        match take(&mut value.from) {
            Source::Owned(value) => T::parse(value),
            Source::Lent(value) => T::parse_ref(value),
            Source::Absent => T::parse(Value::Null),
            value => T::parse(value.into_value(charged).unwrap_or_default()),
        }
    };
    match read {
        Ok(value) => Ok(value),
        Err(error) => Err(error.parts),
    }
}
