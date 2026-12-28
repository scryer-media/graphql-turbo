// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{
    borrow::Cow,
    fmt::{self, Display, Formatter},
};

use super::{Directive, checks::Steps, directive::to_meta_directive_invocation};
use crate::hash::IndexMap;
use crate::{
    Any, Context, CustomValidator, ErrorCode, InputType, InputValueError, Name, PathSegment,
    ServerError, ServerResult, ValidationMode, Value,
    budget::{Charged, Values, input::TOO_MANY},
    dynamic::{ObjectAccessor, Schema, Type, TypeRef},
    error::InputErrorParts,
    registry::Text,
    registry::{Deprecation, MetaInputValue, MetaType},
};

/// A GraphQL input value type
#[derive(Debug)]
pub struct InputValue {
    pub(crate) visible: Option<fn(&crate::Context<'_>) -> bool>,
    pub(crate) name: Text,
    pub(crate) description: Option<Text>,
    pub(crate) ty: TypeRef,
    pub(crate) default_value: Option<Value>,
    pub(crate) inaccessible: bool,
    pub(crate) tags: Vec<Text>,
    pub(crate) directives: Vec<Directive>,
    pub(crate) deprecation: Deprecation,
    secret: bool,
    steps: Steps,
}

impl InputValue {
    /// Create a GraphQL input value type
    #[inline]
    pub fn new(name: impl Into<String>, ty: impl Into<TypeRef>) -> Self {
        Self {
            visible: None,
            name: Text::Owned(name.into()),
            description: None,
            ty: ty.into(),
            default_value: None,
            inaccessible: false,
            tags: Vec::new(),
            directives: vec![],
            deprecation: Deprecation::NoDeprecated,
            secret: false,
            steps: Steps::default(),
        }
    }

    impl_set_description!();
    impl_set_visible!();
    impl_set_inaccessible!();
    impl_set_tags!();
    impl_directive!();
    impl_set_deprecation!();

    /// Set the default value
    #[inline]
    pub fn default_value(self, value: impl Into<Value>) -> Self {
        Self {
            default_value: Some(value.into()),
            ..self
        }
    }

    /// Keep the value out of errors, logs and traces
    #[inline]
    pub fn secret(self) -> Self {
        Self {
            secret: true,
            ..self
        }
    }

    /// Change the value before the resolver gets it. It is not called for null.
    ///
    /// Several of these, and the [`validator`](Self::validator)s, run in the order
    /// in which they are added.
    #[inline]
    pub fn process_with(mut self, process: impl Fn(&mut Value) + Send + Sync + 'static) -> Self {
        self.steps.process(process);
        self
    }

    /// Check the value before the resolver gets it. It is not called for null.
    ///
    /// `T` is the Rust type that the value is read as: any [`InputType`], so the
    /// functions of [`validators`](crate::validators) can be used, with their codes.
    ///
    /// ```
    /// use graphql_turbo::{ErrorCode, dynamic::*, validators::maximum};
    ///
    /// # tokio::runtime::Runtime::new().unwrap().block_on(async move {
    /// let first = InputValue::new("first", TypeRef::named_nn(TypeRef::INT))
    ///     .validator(|first: &i32| maximum(first, 100));
    /// let items = Field::new("items", TypeRef::named(TypeRef::INT), |_| {
    ///     FieldFuture::from_value(None)
    /// });
    /// let schema = Schema::build("Query", None, None)
    ///     .register(Object::new("Query").field(items.argument(first)))
    ///     .finish()?;
    /// let response = schema.execute("{ items(first: 101) }").await;
    /// assert_eq!(response.errors[0].code, Some(ErrorCode::ValueTooLarge));
    /// # Ok::<_, SchemaError>(())
    /// # }).unwrap();
    /// ```
    #[inline]
    pub fn validator<T: InputType>(
        mut self,
        validator: impl CustomValidator<T> + Send + Sync + 'static,
    ) -> Self {
        self.steps.validate(validator);
        self
    }

    pub(crate) fn to_meta_input_value(&self) -> MetaInputValue {
        MetaInputValue {
            name: self.name.clone(),
            description: self.description.clone(),
            ty: Text::Owned(self.ty.to_string()),
            type_index: Default::default(),
            deprecation: self.deprecation.clone(),
            default_value: self
                .default_value
                .as_ref()
                .map(|it| Text::Owned(it.to_string())),
            visible: self.visible,
            inaccessible: self.inaccessible,
            tags: self.tags.clone(),
            is_secret: self.secret,
            pattern: None,
            directive_invocations: to_meta_directive_invocation(self.directives.clone()),
        }
    }
}

/// The arguments of a field, with the defaults of what the request leaves out, a
/// list for each single value that stands for one, and text for each ID. A value that
/// is as it has to be stays where it is.
pub(crate) fn coerce_arguments<'a>(
    schema: &'a Schema,
    ctx: &'a Context<'a>,
    definitions: &'a IndexMap<Text, InputValue>,
) -> ServerResult<ObjectAccessor<'a>> {
    let mut args = given_arguments(ctx)?;
    let values = ctx.values();
    let completing = Completing { schema, values };
    for (name, definition) in definitions {
        complete_given(completing, name, definition, &mut args).map_err(|refused| {
            ctx.set_error_path(match refused {
                Refused::Invalid(err) | Refused::Null(err) => ctx.arg_error(name, err),
                Refused::TooMany => values.error(Some(position_of(ctx, name))),
                refused => ServerError::coded(
                    ErrorCode::BadUserInput,
                    refused.to_string(),
                    Some(position_of(ctx, name)),
                ),
            })
        })?;
    }
    Ok(ObjectAccessor::arguments(args))
}

/// Where the value of an argument is, or the field if it has none.
fn position_of(ctx: &Context<'_>, name: &str) -> crate::Pos {
    let value = ctx.item.node.get_argument(name);
    value.map_or(ctx.item.pos, |value| value.pos)
}

/// The arguments of a field, as the request has them.
pub(crate) fn given_arguments<'a>(
    ctx: &'a Context<'a>,
) -> ServerResult<IndexMap<Name, Cow<'a, Value>>> {
    let mut args = IndexMap::default();
    for (name, value) in &ctx.item.node.arguments {
        // Drop omitted variable-backed arguments instead of materializing them as
        // `null`.
        if let Some(value) = ctx.lend_input_value(value)? {
            args.insert(name.node.clone(), value);
        }
    }
    Ok(args)
}

/// What it takes to complete the arguments of a field.
#[derive(Clone, Copy)]
struct Completing<'a> {
    schema: &'a Schema,
    /// Where the values count that are made for them.
    values: Values<'a>,
}

/// What is wrong with a value that validation did not look at: it does not know the
/// values of variables, and does not check any in the fast mode.
enum Refused<'a> {
    /// The input object with this name does not have the one field it needs.
    OneOf(&'a str),
    /// A number is not within the 32 bits of an `Int`.
    IntRange,
    /// There is null for a type that has none. The error is the one of a static schema,
    /// which names the types around it.
    Null(InputValueError<Any>),
    /// There is no value for an argument or input field that needs one.
    Missing(&'a InputValue),
    /// A validator refuses the value.
    Invalid(InputValueError<Any>),
    /// The request reads more values than it may.
    TooMany,
}

impl Refused<'_> {
    fn at(self, step: PathSegment) -> Self {
        match self {
            Self::Invalid(mut err) => {
                err.parts.push_step(step);
                Self::Invalid(err)
            }
            Self::Null(mut err) => {
                err.parts.push_step(step);
                Self::Null(err)
            }
            refused => refused,
        }
    }

    /// `ty` is the list or the input object with the value.
    fn within(self, ty: &dyn Display) -> Self {
        match self {
            Self::Null(err) => {
                let parts = err.parts.propagated("".into(), ty.to_string().into());
                Self::Null(InputValueError::from_parts(parts))
            }
            refused => refused,
        }
    }
}

impl Display for Refused<'_> {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::OneOf(name) => write!(
                f,
                "Oneof input object \"{name}\" needs exactly one field, and that must not be null"
            ),
            Self::IntRange => write!(
                f,
                "Only integers from {} to {} are accepted.",
                i32::MIN,
                i32::MAX
            ),
            Self::Missing(definition) => write!(
                f,
                "\"{}\" of type \"{}\" is required but not provided.",
                definition.name, definition.ty
            ),
            Self::Invalid(err) | Self::Null(err) => f.write_str(err.parts.message()),
            Self::TooMany => f.write_str(TOO_MANY),
        }
    }
}

/// This ends: no default of a schema leads to itself.
fn add_defaults<'a>(
    completing: Completing<'a>,
    definitions: &'a IndexMap<Text, InputValue>,
    values: &mut IndexMap<Name, Value>,
) -> Result<(), Refused<'a>> {
    for (name, definition) in definitions {
        complete_field(completing, name, definition, values)
            .map_err(|refused| refused.at(PathSegment::Field(name.to_string())))?;
    }
    Ok(())
}

/// Has the scalars check what the request gives for an argument, which nothing else did
/// if the validation is fast: a literal, and a variable of another type.
fn check_scalars<'a>(
    schema: &Schema,
    definition: &InputValue,
    value: &Value,
) -> Result<(), Refused<'a>> {
    check_scalars_of(schema, &definition.ty, value).map_err(|refused| match refused {
        Refused::Invalid(err) if definition.secret => Refused::Invalid(err.hide_value()),
        refused => refused,
    })
}

fn check_scalars_of<'a>(schema: &Schema, ty: &TypeRef, value: &Value) -> Result<(), Refused<'a>> {
    match (ty, value) {
        // Whether there may be null is looked at later.
        (_, Value::Null) => Ok(()),
        (TypeRef::NonNull(ty), value) => check_scalars_of(schema, ty, value),
        (TypeRef::List(ty), Value::List(items)) => {
            for (idx, item) in items.iter().enumerate() {
                check_scalars_of(schema, ty, item)
                    .map_err(|refused| refused.at(PathSegment::Index(idx)))?;
            }
            Ok(())
        }
        (TypeRef::List(ty), value) => check_scalars_of(schema, ty, value),
        (TypeRef::Named(name), value) => {
            if let Some(Type::InputObject(object)) = schema.0.types.get(name.as_ref()) {
                let Value::Object(values) = value else {
                    return Ok(());
                };
                for (name, value) in values {
                    if let Some(definition) = object.fields.get(name.as_str()) {
                        check_scalars(schema, definition, value)
                            .map_err(|refused| refused.at(PathSegment::Field(name.to_string())))?;
                    }
                }
                return Ok(());
            }
            let registry = &schema.0.env.registry;
            match (registry.types.get(name.as_ref()), value) {
                // Its range is that of the schema, and looked at later.
                (_, Value::Number(number)) if name == TypeRef::INT && !number.is_f64() => Ok(()),
                (
                    Some(MetaType::Scalar {
                        check: Some(check), ..
                    }),
                    value,
                ) => registry
                    .input
                    .apply(|| check(value))
                    .map_err(|err| Refused::Invalid(err.retyped())),
                _ => Ok(()),
            }
        }
    }
}

fn complete_given<'a>(
    completing: Completing<'a>,
    name: &str,
    definition: &'a InputValue,
    values: &mut IndexMap<Name, Cow<'a, Value>>,
) -> Result<(), Refused<'a>> {
    let schema = completing.schema;
    if let Some(value) = values.get(name)
        && matches!(schema.0.checks.validation_mode, ValidationMode::Fast)
    {
        check_scalars(schema, definition, value)?;
    }
    if let Some(value) = values.get_mut(name) {
        if !is_complete(schema, definition, value) {
            complete(completing, definition, value.to_mut())?;
        }
    } else if let Some(default) = &definition.default_value {
        let mut value = Cow::Borrowed(default);
        if !is_complete(schema, definition, default) {
            // It is copied then, which counts. Otherwise it is lent.
            let charged = completing.values.spend(default).ok_or(Refused::TooMany)?;
            value = Cow::Owned(charged.copy(default));
            complete(completing, definition, value.to_mut())?;
        }
        values.insert(Name::new(name), value);
    } else if !definition.ty.is_nullable() {
        return Err(Refused::Missing(definition));
    }
    Ok(())
}

fn complete_field<'a>(
    completing: Completing<'a>,
    name: &str,
    definition: &'a InputValue,
    values: &mut IndexMap<Name, Value>,
) -> Result<(), Refused<'a>> {
    if let Some(value) = values.get_mut(name) {
        complete(completing, definition, value)?;
    } else if let Some(default) = &definition.default_value {
        // The name counts as well.
        let counted = completing.values;
        let charged = counted.add(1).and_then(|_| counted.spend(default));
        let mut value = charged.ok_or(Refused::TooMany)?.copy(default);
        complete(completing, definition, &mut value)?;
        values.insert(Name::new(name), value);
    } else if !definition.ty.is_nullable() {
        return Err(Refused::Missing(definition));
    }
    Ok(())
}

fn complete<'a>(
    completing: Completing<'a>,
    definition: &'a InputValue,
    value: &mut Value,
) -> Result<(), Refused<'a>> {
    let schema = completing.schema;
    complete_value(completing, &definition.ty, value)
        .and_then(|()| run_steps(schema, &definition.steps, value))
        .map_err(|refused| match refused {
            Refused::Invalid(err) if definition.secret => Refused::Invalid(err.hide_value()),
            Refused::Null(err) if definition.secret => Refused::Null(err.hide_value()),
            refused => refused,
        })
}

/// Whether [`complete`] would neither change the value nor refuse it. It may also say
/// no for one where that is so.
fn is_complete(schema: &Schema, definition: &InputValue, value: &Value) -> bool {
    definition.steps.is_empty() && is_complete_value(schema, &definition.ty, value)
}

fn is_complete_value(schema: &Schema, ty: &TypeRef, value: &Value) -> bool {
    match (ty, value) {
        (TypeRef::NonNull(ty), value) => {
            *value != Value::Null && is_complete_value(schema, ty, value)
        }
        (_, Value::Null) => true,
        (TypeRef::List(ty), Value::List(items)) => {
            items.iter().all(|item| is_complete_value(schema, ty, item))
        }
        (TypeRef::List(_), _) => false,
        // A copy of one takes no memory.
        (TypeRef::Named(name), Value::Number(number)) => {
            let is_int = name == TypeRef::INT;
            number.as_i64() != Some(0)
                && name != TypeRef::ID
                && (!is_int || number.is_f64() || schema.0.env.registry.int_width.fits(number))
        }
        (TypeRef::Named(name), Value::Object(values)) => match schema.0.types.get(name.as_ref()) {
            Some(Type::InputObject(object)) => {
                object.steps.is_empty()
                    && !(object.oneof && (values.len() != 1 || values[0] == Value::Null))
                    && object.fields.iter().all(|(name, definition)| {
                        match values.get(name.as_ref() as &str) {
                            Some(value) => is_complete(schema, definition, value),
                            None => {
                                definition.default_value.is_none() && definition.ty.is_nullable()
                            }
                        }
                    })
            }
            _ => true,
        },
        _ => true,
    }
}

/// The validators read the value with the limits of the schema.
fn run_steps<'a>(schema: &Schema, steps: &Steps, value: &mut Value) -> Result<(), Refused<'a>> {
    let rules = schema.0.env.registry.input;
    rules.apply(|| steps.run(value)).map_err(Refused::Invalid)
}

/// Makes the zero that a JSON library read as a float an integer, so a resolver
/// gets what it gets from a query.
fn integer_zero(value: &mut Value) {
    if let Value::Number(number) = value
        && number.as_i64() == Some(0)
    {
        *number = 0.into();
    }
}

fn list_of_one(value: Value, _charged: Charged) -> Value {
    Value::List(vec![value])
}

fn complete_value<'a>(
    completing: Completing<'a>,
    ty: &'a TypeRef,
    value: &mut Value,
) -> Result<(), Refused<'a>> {
    let Completing {
        schema,
        values: counted,
    } = completing;
    match (ty, value) {
        (TypeRef::NonNull(ty), Value::Null) => {
            let parts = InputErrorParts::expected(ty.to_string().into(), Value::Null);
            return Err(Refused::Null(InputValueError::from_parts(parts)));
        }
        (TypeRef::NonNull(ty), value) => complete_value(completing, ty, value)?,
        (_, Value::Null) => {}
        (TypeRef::List(item_ty), Value::List(items)) => {
            for (idx, item) in items.iter_mut().enumerate() {
                complete_value(completing, item_ty, item)
                    .map_err(|refused| refused.at(PathSegment::Index(idx)).within(ty))?;
            }
        }
        (TypeRef::List(item_ty), value) => {
            // A single value is a list with that value, which counts as well.
            let charged = counted.add(1).ok_or(Refused::TooMany)?;
            complete_value(completing, item_ty, value).map_err(|refused| refused.within(ty))?;
            *value = list_of_one(std::mem::take(value), charged);
        }
        (TypeRef::Named(name), value @ Value::Number(_)) if name == TypeRef::ID => {
            integer_zero(value);
            *value = Value::String(value.to_string());
        }
        (TypeRef::Named(name), value @ Value::Number(_)) if name == TypeRef::LONG => {
            integer_zero(value);
        }
        (TypeRef::Named(name), value @ Value::Number(_)) if name == TypeRef::INT => {
            integer_zero(value);
            if let Value::Number(number) = value
                && !number.is_f64()
                && !schema.0.env.registry.int_width.fits(number)
            {
                return Err(Refused::IntRange);
            }
        }
        (TypeRef::Named(name), value @ Value::Object(_)) => {
            if let Some(Type::InputObject(object)) = schema.0.types.get(name.as_ref())
                && let Value::Object(values) = value
            {
                if object.oneof && (values.len() != 1 || values[0] == Value::Null) {
                    return Err(Refused::OneOf(&object.name));
                }
                add_defaults(completing, &object.fields, values)
                    .map_err(|refused| refused.within(name))?;
                run_steps(schema, &object.steps, value)?;
            }
        }
        _ => {}
    }
    Ok(())
}
