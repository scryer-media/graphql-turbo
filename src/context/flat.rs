// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The arguments of a field, for a resolver that has them as the fields of an input object.

use std::cell::OnceCell;

use graphql_turbo_value::Value as InputValue;

use super::{Argument, Arguments, FindVariable, QueryEnv, is_same_name};
use crate::{
    PathSegment, Pos, Positioned, ServerError, Value, budget::Values, error::InputErrorParts,
    hash::IndexMap, resolver_utils::Supplied,
};

/// What an input object with `flatten` is read from. An argument is looked at, and counts,
/// when the field of its name is read: the others of the field are not of this object.
pub(crate) struct FlatArguments<'a> {
    env: &'a QueryEnv,
    arguments: &'a Arguments,
    /// Why an argument has no value, which is no error of its type. Then the resolver is not
    /// called, whatever was made without it.
    error: OnceCell<Box<ServerError>>,
}

impl<'a> FlatArguments<'a> {
    pub(super) const fn new(env: &'a QueryEnv, arguments: &'a Arguments) -> Self {
        Self {
            env,
            arguments,
            error: OnceCell::new(),
        }
    }

    /// The value of the argument, which is absent if there was an error.
    #[inline(never)]
    pub(crate) fn find<'v>(&'v self, name: &str, values: &'v Values<'v>) -> Supplied<'v> {
        let mut arguments = self.arguments.iter();
        let argument = arguments.find(|(it, _)| is_same_name(it.node.as_str(), name));
        self.read(argument.map(|(_, value)| value), values)
    }

    fn read<'v>(
        &'v self,
        value: Option<&'v Positioned<InputValue>>,
        values: &'v Values<'v>,
    ) -> Supplied<'v> {
        let mut supplied = Supplied::absent(values);
        let variable: &FindVariable<'_, '_> =
            &|name, pos, into| self.env.var_value(values, name, pos, into);
        let error = Argument::default().find_into(value, Some(self.env), variable, &mut supplied);
        match error {
            None => supplied,
            Some(error) => {
                // The first one counts.
                let _ = self.error.set(error);
                Supplied::absent(values)
            }
        }
    }

    /// All of them as one object, for a type that reads itself from that.
    pub(crate) fn whole(&self) -> Value {
        let values = self.env.values(&self.env.limits);
        let mut all = IndexMap::default();
        for (name, value) in self.arguments {
            if !all.contains_key(&name.node)
                && let Some(value) = self.read(Some(value), &values).take()
            {
                all.insert(name.node.clone(), value);
            }
        }
        Value::Object(all)
    }

    /// The name of the argument, if there is no other one.
    pub(crate) fn only(&self) -> Option<&str> {
        let mut given = self
            .arguments
            .iter()
            .filter(|(_, value)| self.env.has_value(&value.node));
        let (name, _) = given.next()?;
        given.next().is_none().then_some(name.node.as_str())
    }

    /// The error of an argument that has no value.
    pub(crate) fn into_error(self) -> Option<Box<ServerError>> {
        self.error.into_inner()
    }

    /// The error of the object. `pos` is that of the field.
    #[cold]
    pub(crate) fn refused(self, parts: Box<InputErrorParts>, pos: Pos) -> Box<ServerError> {
        match self.error.into_inner() {
            Some(error) => error,
            None => refused_argument(parts, self.arguments, pos),
        }
    }
}

/// The error of an object that is made of `arguments`: that of one of them, as if the
/// resolver had that itself, or one of the field at `pos`.
fn refused_argument(
    mut parts: Box<InputErrorParts>,
    arguments: &Arguments,
    pos: Pos,
) -> Box<ServerError> {
    let of = match parts.pop_step() {
        Some(PathSegment::Field(name)) => arguments
            .iter()
            .find(|(it, _)| is_same_name(it.node.as_str(), &name)),
        Some(PathSegment::Index(_)) | None => None,
    };
    Argument::new(of.map_or(pos, |(_, value)| value.pos)).refused(parts)
}
