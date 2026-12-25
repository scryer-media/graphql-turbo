use std::{
    borrow::Cow,
    fmt::{self, Display, Formatter},
};

use super::{Directive, checks::Steps, directive::to_meta_directive_invocation};
use crate::hash::IndexMap;
use crate::{
    Any, Context, CustomValidator, ErrorCode, InputType, InputValueError, Name, PathSegment,
    ServerError, ServerResult, Value,
    dynamic::{ObjectAccessor, Schema, Type, TypeRef},
    registry::Text,
    registry::{Deprecation, MetaInputValue},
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
/// list for each single value that stands for one, and text for each ID.
pub(crate) fn coerce_arguments(
    schema: &Schema,
    ctx: &Context<'_>,
    definitions: &IndexMap<Text, InputValue>,
) -> ServerResult<ObjectAccessor<'static>> {
    let mut args = IndexMap::default();
    for (name, value) in &ctx.item.node.arguments {
        // Drop omitted variable-backed arguments instead of materializing them as
        // `null`.
        if let Some(value) = ctx.resolve_input_value(value)? {
            args.insert(name.node.clone(), value);
        }
    }
    for (name, definition) in definitions {
        complete_argument(schema, name, definition, &mut args).map_err(|refused| {
            ctx.set_error_path(match refused {
                Refused::Invalid(err) => ctx.arg_error(name, err),
                refused => ServerError::coded(
                    ErrorCode::BadUserInput,
                    refused.to_string(),
                    Some(ctx.item.pos),
                ),
            })
        })?;
    }
    Ok(ObjectAccessor(Cow::Owned(args)))
}

/// What is wrong with a value that validation did not look at: it does not know the
/// values of variables, and does not check any in the fast mode.
enum Refused<'a> {
    /// The input object with this name does not have the one field it needs.
    OneOf(&'a str),
    /// A number is not within the 32 bits of an `Int`.
    IntRange,
    /// There is null for a type that has none.
    Null(&'a TypeRef),
    /// There is no value for an argument or input field that needs one.
    Missing(&'a InputValue),
    /// A validator refuses the value.
    Invalid(InputValueError<Any>),
}

impl Refused<'_> {
    fn at(self, step: PathSegment) -> Self {
        match self {
            Self::Invalid(mut err) => {
                err.parts.push_step(step);
                Self::Invalid(err)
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
            Self::Null(ty) => write!(f, "A value of type \"{ty}\" must not be null."),
            Self::Missing(definition) => write!(
                f,
                "\"{}\" of type \"{}\" is required but not provided.",
                definition.name, definition.ty
            ),
            Self::Invalid(err) => f.write_str(err.parts.message()),
        }
    }
}

/// This ends: no default of a schema leads to itself.
fn add_defaults<'a>(
    schema: &'a Schema,
    definitions: &'a IndexMap<Text, InputValue>,
    values: &mut IndexMap<Name, Value>,
) -> Result<(), Refused<'a>> {
    for (name, definition) in definitions {
        complete_argument(schema, name, definition, values)
            .map_err(|refused| refused.at(PathSegment::Field(name.to_string())))?;
    }
    Ok(())
}

fn complete_argument<'a>(
    schema: &'a Schema,
    name: &str,
    definition: &'a InputValue,
    values: &mut IndexMap<Name, Value>,
) -> Result<(), Refused<'a>> {
    let complete = |value: &mut Value| {
        let completed = complete_value(schema, &definition.ty, value)
            .and_then(|()| run_steps(schema, &definition.steps, value));
        completed.map_err(|refused| match refused {
            Refused::Invalid(err) if definition.secret => Refused::Invalid(err.hide_value()),
            refused => refused,
        })
    };
    if let Some(value) = values.get_mut(name) {
        complete(value)?;
    } else if let Some(default) = &definition.default_value {
        let mut value = default.clone();
        complete(&mut value)?;
        values.insert(Name::new(name), value);
    } else if !definition.ty.is_nullable() {
        return Err(Refused::Missing(definition));
    }
    Ok(())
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

fn complete_value<'a>(
    schema: &'a Schema,
    ty: &'a TypeRef,
    value: &mut Value,
) -> Result<(), Refused<'a>> {
    match (ty, value) {
        (TypeRef::NonNull(_), Value::Null) => return Err(Refused::Null(ty)),
        (TypeRef::NonNull(ty), value) => complete_value(schema, ty, value)?,
        (_, Value::Null) => {}
        (TypeRef::List(ty), Value::List(items)) => {
            for (idx, item) in items.iter_mut().enumerate() {
                complete_value(schema, ty, item)
                    .map_err(|refused| refused.at(PathSegment::Index(idx)))?;
            }
        }
        (TypeRef::List(ty), value) => {
            // A single value is a list with that value.
            complete_value(schema, ty, value)?;
            *value = Value::List(vec![std::mem::take(value)]);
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
                add_defaults(schema, &object.fields, values)?;
                run_steps(schema, &object.steps, value)?;
            }
        }
        _ => {}
    }
    Ok(())
}
