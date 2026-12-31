// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Reads the arguments of a field as the types of a dynamic schema.
//!
//! What a value is read from, how it counts and what is said of a wrong one is the same as for
//! the types of Rust. What is read is a [`Value`] here.

use std::borrow::Cow;

use graphql_turbo_value::Value as WrittenValue;

use super::{
    InputObject, InputValue, Type, TypeRef, Types,
    checks::{Part, Steps, Taken},
};
use crate::{
    Context, ContextBase, ContextDirective, ErrorCode, Name, Number, Pos, Positioned, ServerResult,
    Value,
    budget::{Charged, Values},
    context::{Argument, Arguments, QueryEnv},
    dynamic::ObjectAccessor,
    error::InputErrorParts,
    hash::IndexMap,
    int_width::InputRules,
    misfit::Misfit,
    parser::types::{Field, VariableDefinition},
    registry::{MetaType, Registry, Text},
    resolver_utils::{Source, Supplied},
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
    let given = (&*ctx.item.node.arguments, ctx.item.pos);
    read_given(types, ctx, given, definitions)
}

/// The same for a directive in an operation.
pub(super) fn read_directive_arguments<'a>(
    ctx: &ContextDirective<'a>,
    definitions: &'a IndexMap<Text, InputValue>,
) -> ServerResult<ObjectAccessor<'a>> {
    let given = (&*ctx.item.node.arguments, ctx.item.pos);
    read_given(&ctx.schema_env.types, ctx, given, definitions)
}

/// Reads the arguments of what is at `pos` in the request.
fn read_given<'a, T>(
    types: &Types,
    ctx: &ContextBase<'a, T>,
    (arguments, pos): (&'a Arguments, Pos),
    definitions: &'a IndexMap<Text, InputValue>,
) -> ServerResult<ObjectAccessor<'a>> {
    if definitions.is_empty() {
        return Ok(ObjectAccessor::arguments(IndexMap::default()));
    }
    let mut args = room_for(arguments, definitions);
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
        depth: 0,
    };
    let mut argument = Argument::new(pos);
    argument.enter(rules);
    for (name, definition) in definitions {
        let located = |err| ctx.set_error_path(err);
        let (from, charged) = ctx
            .lend_argument((arguments, pos), name, &mut argument)
            .map_err(|err| located(*err))?;
        let is_absent = matches!(from, Source::Absent);
        let value = reader
            .argument(definition, (from, charged), &values, Reader::given)
            .map_err(|error| located(*argument.refused(error)))?;
        // What the schema has is lent, and yet it has a place among the arguments.
        if is_absent && matches!(value, Some(Cow::Borrowed(_))) && values.add(1).is_none() {
            return Err(located(*argument.refused(values.refused())));
        }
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
        depth: 0,
    };
    let mut args = room_for(&field.arguments, definitions);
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

/// Room for the arguments that are given and for those with a default: a request does not
/// have others.
fn room_for<'a>(
    given: &Arguments,
    definitions: &IndexMap<Text, InputValue>,
) -> IndexMap<Name, Cow<'a, Value>> {
    let all = definitions.values();
    let defaults = all.filter(|it| it.default_value.is_some()).count();
    let room = definitions.len().min(given.len().saturating_add(defaults));
    IndexMap::with_capacity_and_hasher(room, Default::default())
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
    /// How many lists and objects the value is in, with those that the schema adds.
    depth: u16,
}

/// The most lists and objects that are read inside each other. JSON has half as many, and a
/// list may be added around each of its values. The default of a field, whose type has a field
/// with a default, goes on without any end that the request has a say in.
const MOST_DEEP: u16 = 256;

impl Reader<'_> {
    /// The reader of what is in a list or an object.
    #[inline]
    fn deeper(self) -> Result<Self, Box<InputErrorParts>> {
        if self.depth >= MOST_DEEP {
            return Err(too_deep());
        }
        Ok(Self {
            depth: self.depth + 1,
            ..self
        })
    }

    /// An argument, or its default if it is left out. `read` is what is done with either.
    #[inline]
    fn argument<'v>(
        self,
        definition: &'v InputValue,
        (from, charged): (Source<'v>, Charged),
        values: &Values<'_>,
        read: impl Fn(Self, &InputValue, &mut Supplied<'_>, Taken) -> Read,
    ) -> Result<Option<Cow<'v, Value>>, Box<InputErrorParts>> {
        let (from, default) = match (from, &definition.default_value) {
            (Source::Absent, Some(default)) => (Source::Lent(default), Some(default)),
            (from, _) => (from, None),
        };
        let made = {
            let lent = match &from {
                // What is lent may be from a variable, and that is no matter once it is checked.
                Source::Owned(text @ Value::String(_)) if !self.is_checked => {
                    Source::Owned(text.clone())
                }
                from => from.lend(),
            };
            let mut value = Supplied::new(lent, values, charged.part());
            match default {
                // The schema has it, and it counts once it is copied.
                Some(default) => {
                    let made = read(self.of_schema(), definition, &mut value, Taken::Checks)?;
                    if made.is_some() {
                        let _ = value.spend_value(default)?;
                    }
                    made
                }
                None if matches!(from, Source::Absent) => self.field(definition, &mut value)?,
                None => read(self, definition, &mut value, Taken::All)?,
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

    // Values are in one another as deep as a request has them, and the frames of all that
    // reads them are on the stack together. So what is not for the way down is in functions
    // of its own.

    /// The value of an argument or a field, which is its default if it is left out. It is
    /// still absent if there is none and none is needed.
    fn field(self, definition: &InputValue, value: &mut Supplied<'_>) -> Read {
        if matches!(value.from, Source::Absent) {
            return self.left_out(definition, value);
        }
        self.given(definition, value, Taken::All)
    }

    #[inline(never)]
    fn left_out(self, definition: &InputValue, value: &mut Supplied<'_>) -> Read {
        if let Some(default) = &definition.default_value {
            let charged = value.spend_value(default)?;
            let mut value = Supplied::new(Source::Lent(default), value.values(), charged);
            let made = self
                .of_schema()
                .given(definition, &mut value, Taken::Checks)?;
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

    fn given(self, definition: &InputValue, value: &mut Supplied<'_>, taken: Taken) -> Read {
        let read = self.value(&definition.ty, value);
        if definition.steps.is_empty() && read.is_ok() {
            return read;
        }
        take_steps(&definition.steps, value, read, taken, &|part| match part {
            Part::Whole => name_without(&definition.ty),
            Part::Item => name_of_item(&definition.ty),
        })
        .map_err(|error| hide_if_secret(definition, error))
    }

    /// The same without the steps that an argument has as a whole.
    fn given_whole(self, definition: &InputValue, value: &mut Supplied<'_>, _taken: Taken) -> Read {
        self.value(&definition.ty, value)
            .map_err(|error| hide_if_secret(definition, error))
    }

    fn value(self, ty: &TypeRef, value: &mut Supplied<'_>) -> Read {
        match value.from {
            Source::Owned(Value::List(_) | Value::Object(_)) => self.owned(ty, value),
            _ => self.lent(ty, value),
        }
    }

    /// It stays whole until it is known whether it is read as it is. What is in it is lent.
    #[inline(never)]
    fn owned(self, ty: &TypeRef, value: &Supplied<'_>) -> Read {
        self.lent(ty, &mut value.lend())
    }

    fn lent(self, ty: &TypeRef, value: &mut Supplied<'_>) -> Read {
        let mut ty = ty;
        while let TypeRef::NonNull(inner) = ty {
            if value.is_null() {
                return Err(unexpected(inner, value));
            }
            ty = inner;
        }
        if value.is_null() {
            return Ok(None);
        }
        match ty {
            TypeRef::List(item) => self.list(ty, item, value),
            TypeRef::Named(name) => self.named(name, value),
            TypeRef::NonNull(_) => Ok(None),
        }
    }

    fn list(self, ty: &TypeRef, item: &TypeRef, value: &mut Supplied<'_>) -> Read {
        match value.from {
            Source::Lent(Value::List(items)) => self.lent_list(ty, item, items, value),
            Source::WrittenList(items, env) => self.written_list(ty, item, (items, env), value),
            _ => self.list_of_one(ty, item, value),
        }
    }

    #[inline(never)]
    fn lent_list(
        self,
        ty: &TypeRef,
        item_ty: &TypeRef,
        items: &[Value],
        value: &Supplied<'_>,
    ) -> Read {
        let reader = self.deeper()?;
        let mut all: Option<Vec<Value>> = None;
        for (index, item) in items.iter().enumerate() {
            let mut item = value.part(Source::Lent(item));
            let made = match reader.value(item_ty, &mut item) {
                Ok(made) => made,
                Err(error) => return Err(in_list(error, Some(index), item_ty, ty)),
            };
            if made.is_some() || all.is_some() {
                let all = all.get_or_insert_with(|| copy_of_items(items, index, value));
                all.push(or_given(made, &mut item));
            }
        }
        Ok(all.map(Value::List))
    }

    #[inline(never)]
    fn written_list(
        self,
        ty: &TypeRef,
        item_ty: &TypeRef,
        (items, env): (&[WrittenValue], &QueryEnv),
        value: &Supplied<'_>,
    ) -> Read {
        let reader = self.deeper()?;
        let mut all = Vec::with_capacity(items.len());
        for (index, item) in items.iter().enumerate() {
            let mut item = value.part(Source::written_item(item, env));
            match reader.value(item_ty, &mut item) {
                Ok(made) => all.push(or_given(made, &mut item)),
                Err(error) => return Err(in_list(error, Some(index), item_ty, ty)),
            }
        }
        Ok(Some(Value::List(all)))
    }

    /// A single value is a list with that value.
    #[inline(never)]
    fn list_of_one(self, ty: &TypeRef, item_ty: &TypeRef, value: &mut Supplied<'_>) -> Read {
        let _ = value.spend_list_of_one()?;
        match self.deeper()?.value(item_ty, value) {
            Ok(made) => Ok(Some(Value::List(vec![or_given(made, value)]))),
            Err(error) => Err(in_list(error, None, item_ty, ty)),
        }
    }

    fn named(self, name: &str, value: &mut Supplied<'_>) -> Read {
        if value.is_object() || !self.is_checked {
            let ty = self.known.types.by_name.get(name);
            if let Some(Type::InputObject(object)) = ty {
                return self.object(object, value);
            }
            if !self.is_checked {
                self.check(name, ty, value)?;
            }
        }
        self.number(name, value)
    }

    /// Has the enum or the scalar with this name look at a value.
    #[inline(never)]
    fn check(
        self,
        name: &str,
        ty: Option<&Type>,
        value: &mut Supplied<'_>,
    ) -> Result<(), Box<InputErrorParts>> {
        let Some(Type::Enum(ty)) = ty else {
            return self.check_scalar(name, value.get());
        };
        let type_name = || Cow::Owned(name.to_owned());
        let Some(item) = value.enum_name() else {
            return Err(value.unexpected(type_name()));
        };
        if !ty.enum_values.contains_key(item) {
            let misfit = Misfit::EnumValue {
                type_name: name,
                name: item,
            };
            return Err(InputErrorParts::misfit(&type_name, &misfit));
        }
        Ok(())
    }

    /// What a number is as the type with this name.
    #[inline(never)]
    fn number(self, name: &str, value: &Supplied<'_>) -> Read {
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
                let misfit = self.rules.int_width.misfit(number);
                let misfit = misfit.unwrap_or(Misfit::Fraction);
                return Err(InputErrorParts::misfit(&|| TypeRef::INT.into(), &misfit));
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
        let reader = self.deeper()?;
        let made = if object.oneof {
            reader.one_field(object, value)
        } else {
            reader.fields(object, value)
        };
        if object.steps.is_empty() {
            return made;
        }
        take_steps(&object.steps, value, made, Taken::All, &|_| {
            object.name.to_string().into()
        })
    }

    #[inline(never)]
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
            let made = match self.field(definition, &mut field) {
                Ok(made) => made,
                Err(error) => return Err(in_field(error, definition, object)),
            };
            if made.is_none() && all.is_none() {
                continue;
            }
            if all.is_none() {
                copy_of_first(&mut all, index, object, value);
            }
            insert(&mut all, definition, made, &mut field);
        }
        if unknown > 0 && all.is_none() {
            copy_of_first(&mut all, object.fields.len(), object, value);
        }
        Ok(whole(&mut all))
    }

    /// Reads an object that has to have one field, and nothing else.
    #[inline(never)]
    fn one_field(self, object: &InputObject, value: &mut Supplied<'_>) -> Read {
        let definition = value.only().and_then(|name| object.fields.get(name));
        let Some(definition) = definition else {
            return Err(value.not_one_field(&object.name));
        };
        let mut field = value.field(&definition.name);
        let made = match field.is_null() {
            true => {
                let error = field.unexpected(name_without(&definition.ty));
                Err(hide_if_secret(definition, error))
            }
            false => self.given(definition, &mut field, Taken::All),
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

/// Makes `all` an object with the first fields of the type, as far as they are given.
#[inline(never)]
fn copy_of_first(
    all: &mut Option<IndexMap<Name, Value>>,
    count: usize,
    object: &InputObject,
    value: &mut Supplied<'_>,
) {
    let copy = all.insert(new_object(count));
    for definition in object.fields.values().take(count) {
        if let Some(field) = value.field(&definition.name).take() {
            copy.insert(definition.key(), field);
        }
    }
}

/// Adds a field that was read, unless it is absent.
#[inline(never)]
fn insert(
    all: &mut Option<IndexMap<Name, Value>>,
    definition: &InputValue,
    made: Option<Value>,
    given: &mut Supplied<'_>,
) {
    if let (Some(all), Some(field)) = (all, made.or_else(|| given.take())) {
        all.insert(definition.key(), field);
    }
}

/// The object with all its fields. It stays as it is until the resolver is done.
#[inline(never)]
fn whole(all: &mut Option<IndexMap<Name, Value>>) -> Option<Value> {
    let mut all = all.take()?;
    if all.capacity() > all.len() {
        all.shrink_to_fit();
    }
    Some(Value::Object(all))
}

/// The first items of a list, in a list with room for all of them.
#[inline(never)]
fn copy_of_items(items: &[Value], count: usize, value: &Supplied<'_>) -> Vec<Value> {
    let mut copy = Vec::with_capacity(items.len());
    copy.extend(
        items
            .iter()
            .take(count)
            .map(|item| value.charged().copy(item)),
    );
    copy
}

/// What was read, or the value as it was given.
#[inline(never)]
fn or_given(made: Option<Value>, given: &mut Supplied<'_>) -> Value {
    made.or_else(|| given.take()).unwrap_or_default()
}

/// One with room for no more than these fields. A table that is made with a capacity has
/// more.
fn new_object(fields: usize) -> IndexMap<Name, Value> {
    let mut object = IndexMap::default();
    object.reserve_exact(fields);
    object
}

/// It is about no value in particular, as the schema may have added most of what is there.
#[cold]
#[inline(never)]
fn too_deep() -> Box<InputErrorParts> {
    InputErrorParts::too_many_values(
        ErrorCode::RecursionLimitExceeded,
        "An argument is nested too deep.".to_owned(),
        MOST_DEEP.into(),
    )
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

/// The same for the items of a list. A type that is no list is that of its one item.
fn name_of_item(ty: &TypeRef) -> Cow<'static, str> {
    match ty {
        TypeRef::NonNull(ty) => name_of_item(ty),
        TypeRef::List(item) => name_without(item),
        TypeRef::Named(_) => name_without(ty),
    }
}

/// For a value that is null and is of a type that cannot be.
#[cold]
#[inline(never)]
fn unexpected(ty: &TypeRef, value: &mut Supplied<'_>) -> Box<InputErrorParts> {
    value.unexpected(ty.to_string().into())
}

#[cold]
#[inline(never)]
fn in_list(
    error: Box<InputErrorParts>,
    index: Option<usize>,
    item: &TypeRef,
    list: &TypeRef,
) -> Box<InputErrorParts> {
    error.in_list(index, name_without(item), list.to_string().into())
}

#[cold]
#[inline(never)]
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
#[inline(never)]
fn take_steps(
    steps: &Steps,
    value: &mut Supplied<'_>,
    read: Read,
    taken: Taken,
    type_name: &dyn Fn(Part) -> Cow<'static, str>,
) -> Read {
    let mut made = read?;
    if !steps.is_empty() {
        steps.run(value, &mut made, taken, type_name)?;
    }
    Ok(made)
}
