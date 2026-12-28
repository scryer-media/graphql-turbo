// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Reads the arguments of a field as the types of a dynamic schema.
//!
//! What a value is read from, how it counts and what is said of a wrong one is the same as for
//! the types of Rust. What is read is a [`Value`] here.

use std::borrow::Cow;

use super::{InputObject, InputValue, Type, TypeRef, Types, checks::Steps};
use crate::{
    Context, Name, Number, Positioned, ServerResult, Value,
    budget::{Charged, Values},
    context::Argument,
    dynamic::ObjectAccessor,
    error::InputErrorParts,
    hash::IndexMap,
    int_width::InputRules,
    parser::types::{Field, VariableDefinition},
    registry::{MetaType, Registry, Text},
    resolver_utils::{Source, Supplied, name_of, unknown_name},
    types::not_within,
    validation::VisitorContext,
};

/// What a value is once it is read. `None` if it is as it was given, and is still there then.
type Read = Result<Option<Value>, Box<InputErrorParts>>;

/// The arguments of a field: with the defaults of what the request leaves out, a list for each
/// single value that stands for one, and text for each ID. A value that is as it has to be
/// stays where the request has it.
pub(super) fn read_arguments<'a>(
    types: &'a Types,
    ctx: &'a Context<'a>,
    definitions: &'a IndexMap<Text, InputValue>,
) -> ServerResult<ObjectAccessor<'a>> {
    let mut args = IndexMap::with_capacity_and_hasher(definitions.len(), Default::default());
    if definitions.is_empty() {
        return Ok(ObjectAccessor::arguments(args));
    }
    let values = ctx.values();
    values.begin();
    let rules = ctx.input_rules();
    let reader = Reader {
        known: &Known {
            types,
            registry: &ctx.schema_env.registry,
        },
        rules,
        is_checked: ctx.query_env.is_checked(),
    };
    let mut argument = Argument::new(ctx.item.pos);
    argument.enter(rules);
    for (name, definition) in definitions {
        let located = |err| ctx.set_error_path(err);
        let (from, charged) = ctx
            .lend_argument(name, &mut argument)
            .map_err(|err| located(*err))?;
        let value = reader
            .argument(definition, (from, charged), &values, Reader::given)
            .map_err(|error| located(*argument.refused(error)))?;
        if let Some(value) = value {
            args.insert(definition.key(), value);
        }
    }
    Ok(ObjectAccessor::arguments(args))
}

/// The same for the function that calculates the complexity of a field, before anything is
/// executed. What a resolver has done to an argument as a whole, such as its validators, is
/// left out: that is done once, when the resolver is called.
pub(super) fn arguments_for_complexity<'v>(
    ctx: &'v VisitorContext<'_>,
    types: &'v Types,
    variables: &'v [Positioned<VariableDefinition>],
    field: &'v Field,
    definitions: &'v IndexMap<Text, InputValue>,
) -> ServerResult<ObjectAccessor<'v>> {
    let reader = Reader {
        known: &Known {
            types,
            registry: ctx.registry,
        },
        rules: ctx.limits.input,
        // The rules look at the values after the limits.
        is_checked: false,
    };
    let mut args = IndexMap::with_capacity_and_hasher(definitions.len(), Default::default());
    for (name, definition) in definitions {
        let mut argument = Argument::default();
        let from = ctx
            .argument(variables, field, name, &mut argument)
            .map_err(|err| *err)?;
        let charged = from.charged();
        let value = reader
            .argument(
                definition,
                (from.from, charged),
                &ctx.values,
                Reader::given_whole,
            )
            .map_err(|error| *argument.refused(error))?;
        if let Some(value) = value {
            args.insert(definition.key(), value);
        }
    }
    Ok(ObjectAccessor::arguments(args))
}

/// Where a type is found by its name.
struct Known<'a> {
    types: &'a Types,
    registry: &'a Registry,
}

// It is copied for each value, so it is small.
#[derive(Clone, Copy)]
struct Reader<'a> {
    known: &'a Known<'a>,
    rules: InputRules,
    /// Whether the scalars, the enums and the names of the fields were looked at before. The
    /// validation does, unless it is the fast one, and the schema does for its defaults.
    is_checked: bool,
}

impl Reader<'_> {
    /// An argument, or its default if it is left out. `read` is what is done with a value
    /// that is there.
    #[inline]
    fn argument<'v>(
        self,
        definition: &'v InputValue,
        (from, charged): (Source<'v>, Charged),
        values: &Values<'_>,
        read: impl Fn(Self, &InputValue, &mut Supplied<'_>) -> Read,
    ) -> Result<Option<Cow<'v, Value>>, Box<InputErrorParts>> {
        let (from, default) = match (from, &definition.default_value) {
            (Source::Absent, Some(default)) => (Source::Lent(default), Some(default)),
            (from, _) => (from, None),
        };
        let made = {
            let mut value = Supplied::new(from.lend(), values, charged.part());
            match default {
                // The schema has it, and it counts once it is copied.
                Some(default) => {
                    let made = read(self.of_schema(), definition, &mut value)?;
                    if made.is_some() {
                        let _ = value.spend_value(default)?;
                    }
                    made
                }
                None if matches!(from, Source::Absent) => self.field(definition, &mut value)?,
                None => read(self, definition, &mut value)?,
            }
        };
        Ok(match made {
            Some(made) => Some(Cow::Owned(made)),
            None => from.into_cow(charged),
        })
    }

    const fn of_schema(self) -> Self {
        Self {
            is_checked: true,
            ..self
        }
    }

    /// The value of an argument or a field, which is its default if it is left out. It is
    /// still absent if there is none and none is needed.
    fn field(self, definition: &InputValue, value: &mut Supplied<'_>) -> Read {
        if !matches!(value.from, Source::Absent) {
            return self.given(definition, value);
        }
        if let Some(default) = &definition.default_value {
            let charged = value.spend_value(default)?;
            let mut value = Supplied::new(Source::Lent(default), value.values(), charged);
            let made = self.of_schema().given(definition, &mut value)?;
            return Ok(made.or_else(|| value.take()));
        }
        match &definition.ty {
            TypeRef::NonNull(ty) => {
                let error = value.unexpected(ty.to_string().into());
                Err(hide_if_secret(definition, error))
            }
            TypeRef::Named(_) | TypeRef::List(_) => Ok(None),
        }
    }

    fn given(self, definition: &InputValue, value: &mut Supplied<'_>) -> Read {
        let read = self
            .value(&definition.ty, value)
            .and_then(|made| take_steps(&definition.steps, value, made));
        read.map_err(|error| hide_if_secret(definition, error))
    }

    /// The same without the steps that an argument has as a whole.
    fn given_whole(self, definition: &InputValue, value: &mut Supplied<'_>) -> Read {
        self.value(&definition.ty, value)
            .map_err(|error| hide_if_secret(definition, error))
    }

    fn value(self, ty: &TypeRef, value: &mut Supplied<'_>) -> Read {
        if let Source::Owned(Value::List(_) | Value::Object(_)) = value.from {
            // It stays whole until it is known whether it is read as it is.
            return self.value(ty, &mut value.lend());
        }
        match ty {
            TypeRef::NonNull(ty) if value.is_null() => Err(value.unexpected(ty.to_string().into())),
            TypeRef::NonNull(ty) => self.value(ty, value),
            _ if value.is_null() => Ok(None),
            TypeRef::List(item) => self.list(ty, item, value),
            TypeRef::Named(name) => self.named(name, value),
        }
    }

    fn list(self, ty: &TypeRef, item: &TypeRef, value: &mut Supplied<'_>) -> Read {
        let wrong = |error: Box<InputErrorParts>, index| {
            error.in_list(index, name_without(item), ty.to_string().into())
        };
        let read_item = |index, value: &mut Supplied<'_>| {
            self.value(item, value)
                .map_err(|error| wrong(error, Some(index)))
        };
        match &value.from {
            Source::Lent(Value::List(items)) => {
                let mut all: Option<Vec<Value>> = None;
                for (index, item) in items.iter().enumerate() {
                    let mut item = value.part(Source::Lent(item));
                    let made = read_item(index, &mut item)?;
                    let all = match (&made, &mut all) {
                        (None, None) => continue,
                        (_, Some(all)) => all,
                        (Some(_), None) => {
                            let mut before = Vec::with_capacity(items.len());
                            let copy = |item| value.charged().copy(item);
                            before.extend(items.iter().take(index).map(copy));
                            all.insert(before)
                        }
                    };
                    all.push(made.or_else(|| item.take()).unwrap_or_default());
                }
                Ok(all.map(Value::List))
            }
            Source::WrittenList(items, env) => {
                let mut all = Vec::with_capacity(items.len());
                for (index, item) in items.iter().enumerate() {
                    let mut item = value.part(Source::written_item(item, env));
                    let made = read_item(index, &mut item)?;
                    all.push(made.or_else(|| item.take()).unwrap_or_default());
                }
                Ok(Some(Value::List(all)))
            }
            // A single value is a list with that value.
            _ => {
                let _ = value.spend_list_of_one()?;
                let made = self
                    .value(item, value)
                    .map_err(|error| wrong(error, None))?;
                let item = made.or_else(|| value.take()).unwrap_or_default();
                Ok(Some(Value::List(vec![item])))
            }
        }
    }

    fn named(self, name: &str, value: &mut Supplied<'_>) -> Read {
        if value.is_object() || !self.is_checked {
            match self.known.types.by_name.get(name) {
                Some(Type::InputObject(object)) => return self.object(object, value),
                Some(Type::Enum(ty)) if !self.is_checked => {
                    let type_name = || Cow::Owned(name.to_owned());
                    let Some(item) = name_of(value.get()) else {
                        return Err(value.unexpected(type_name()));
                    };
                    if !ty.enum_values.contains_key(item) {
                        return Err(unknown_name(&type_name, item));
                    }
                }
                _ if !self.is_checked => self.check_scalar(name, value.get())?,
                _ => {}
            }
        }
        let number = match &value.from {
            Source::Lent(Value::Number(number)) | Source::Owned(Value::Number(number)) => number,
            _ => return Ok(None),
        };
        // A JSON library may read an integer as the zero of a float. A resolver gets what it
        // gets from a query.
        let zero = Number::from(0);
        let is_float_zero = number.as_i64() == Some(0) && *number != zero;
        let number = if is_float_zero { &zero } else { number };
        Ok(match name {
            TypeRef::ID => Some(Value::String(number.to_string())),
            TypeRef::INT if !number.is_f64() && !self.rules.int_width.fits(number) => {
                let why = not_within(i32::MIN.into(), i32::MAX.into());
                return Err(InputErrorParts::custom(&|| TypeRef::INT.into(), &why));
            }
            TypeRef::INT | TypeRef::LONG if is_float_zero => Some(Value::Number(zero)),
            _ => None,
        })
    }

    /// Has the scalar with this name look at a value.
    fn check_scalar(self, name: &str, value: &Value) -> Result<(), Box<InputErrorParts>> {
        match (self.known.registry.types.get(name), value) {
            // Its range is that of the schema, whatever Rust type is behind it.
            (_, Value::Number(number)) if name == TypeRef::INT && !number.is_f64() => Ok(()),
            (
                Some(MetaType::Scalar {
                    check: Some(check), ..
                }),
                value,
            ) => check(value).map_err(|error| error.parts.of_type(name)),
            _ => Ok(()),
        }
    }

    fn object(self, object: &InputObject, value: &mut Supplied<'_>) -> Read {
        if !value.is_object() {
            return Err(value.unexpected(object.name.to_string().into()));
        }
        let made = if object.oneof {
            self.one_field(object, value)?
        } else {
            self.fields(object, value)?
        };
        take_steps(&object.steps, value, made)
    }

    fn fields(self, object: &InputObject, value: &mut Supplied<'_>) -> Read {
        let mut all = match &value.from {
            Source::WrittenObject(fields, _) => Some(new_object(fields.len())),
            _ => None,
        };
        // How many fields it has that the type does not have, once all of these are read.
        let mut unknown = match &value.from {
            Source::Lent(Value::Object(fields)) => fields.len(),
            _ => 0,
        };
        for (index, definition) in object.fields.values().enumerate() {
            let mut field = value.field(&definition.name);
            if !matches!(field.from, Source::Absent) {
                unknown = unknown.saturating_sub(1);
            }
            let made = self
                .field(definition, &mut field)
                .map_err(|error| in_field(error, definition, object))?;
            let all = match (&made, &mut all) {
                (None, None) => continue,
                (_, Some(all)) => all,
                (Some(_), None) => all.insert(copy_of_first(index, object, value)),
            };
            if let Some(field) = made.or_else(|| field.take()) {
                all.insert(definition.key(), field);
            }
        }
        if unknown > 0 && all.is_none() {
            all = Some(copy_of_first(object.fields.len(), object, value));
        }
        Ok(all.map(|mut all| {
            // It stays as it is until the resolver is done.
            if all.capacity() > all.len() {
                all.shrink_to_fit();
            }
            Value::Object(all)
        }))
    }

    /// Reads an object that has to have one field, and nothing else.
    fn one_field(self, object: &InputObject, value: &mut Supplied<'_>) -> Read {
        let mut definitions = object.fields.values();
        let Some(definition) = definitions.find(|field| value.is_only(&field.name)) else {
            let mut error = value.unexpected(object.name.to_string().into());
            if object.fields.values().any(|field| field.secret) {
                error.hide_value();
            }
            return Err(error);
        };
        let mut field = value.field(&definition.name);
        let made = match field.is_null() {
            true => {
                let error = field.unexpected(name_without(&definition.ty));
                Err(hide_if_secret(definition, error))
            }
            false => self.given(definition, &mut field),
        };
        let made = made.map_err(|error| in_field(error, definition, object))?;
        if made.is_none() && matches!(value.from, Source::Lent(_)) {
            return Ok(None);
        }
        let mut all = new_object(1);
        let field = made.or_else(|| field.take()).unwrap_or_default();
        all.insert(definition.key(), field);
        Ok(Some(Value::Object(all)))
    }
}

/// An object with the first fields of the type, as far as they are given.
fn copy_of_first(
    count: usize,
    object: &InputObject,
    value: &mut Supplied<'_>,
) -> IndexMap<Name, Value> {
    let mut copy = new_object(count);
    for definition in object.fields.values().take(count) {
        if let Some(field) = value.field(&definition.name).take() {
            copy.insert(definition.key(), field);
        }
    }
    copy
}

/// One with room for no more than these fields. A table that is made with a capacity has
/// more.
fn new_object(fields: usize) -> IndexMap<Name, Value> {
    let mut object = IndexMap::default();
    object.reserve_exact(fields);
    object
}

#[cold]
fn hide_if_secret(
    definition: &InputValue,
    mut error: Box<InputErrorParts>,
) -> Box<InputErrorParts> {
    if definition.secret {
        error.hide_value();
    }
    error
}

/// What the type is called in an error, where nothing says that it is not nullable.
#[cold]
fn name_without(ty: &TypeRef) -> Cow<'static, str> {
    match ty {
        TypeRef::NonNull(ty) => ty.to_string().into(),
        ty => ty.to_string().into(),
    }
}

#[cold]
fn in_field(
    error: Box<InputErrorParts>,
    definition: &InputValue,
    object: &InputObject,
) -> Box<InputErrorParts> {
    error.in_object(
        Some(&definition.name),
        name_without(&definition.ty),
        object.name.to_string().into(),
    )
}

/// Takes the steps for a value that is of its type, unless it is null.
fn take_steps(steps: &Steps, value: &mut Supplied<'_>, mut made: Option<Value>) -> Read {
    if !steps.is_empty() {
        steps.run(value, &mut made)?;
    }
    Ok(made)
}
