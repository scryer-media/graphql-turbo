use std::{
    borrow::Cow,
    fmt::{self, Display, Formatter},
};

use super::{Directive, directive::to_meta_directive_invocation};
use crate::hash::IndexMap;
use crate::{
    Context, ErrorCode, Name, ServerError, ServerResult, Value,
    dynamic::{ObjectAccessor, Schema, Type, TypeRef},
    registry::Text,
    registry::{Deprecation, MetaInputValue},
};

/// A GraphQL input value type
#[derive(Debug)]
pub struct InputValue {
    pub(crate) name: Text,
    pub(crate) description: Option<Text>,
    pub(crate) ty: TypeRef,
    pub(crate) default_value: Option<Value>,
    pub(crate) inaccessible: bool,
    pub(crate) tags: Vec<Text>,
    pub(crate) directives: Vec<Directive>,
    pub(crate) deprecation: Deprecation,
}

impl InputValue {
    /// Create a GraphQL input value type
    #[inline]
    pub fn new(name: impl Into<String>, ty: impl Into<TypeRef>) -> Self {
        Self {
            name: Text::Owned(name.into()),
            description: None,
            ty: ty.into(),
            default_value: None,
            inaccessible: false,
            tags: Vec::new(),
            directives: vec![],
            deprecation: Deprecation::NoDeprecated,
        }
    }

    impl_set_description!();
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

    pub(crate) fn to_meta_input_value(&self) -> MetaInputValue {
        MetaInputValue {
            name: self.name.clone(),
            description: self.description.clone(),
            ty: Text::Owned(self.ty.to_string()),
            deprecation: self.deprecation.clone(),
            default_value: self
                .default_value
                .as_ref()
                .map(|it| Text::Owned(it.to_string())),
            visible: None,
            inaccessible: self.inaccessible,
            tags: self.tags.clone(),
            is_secret: false,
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
        if let Some(value) = ctx.resolve_input_value(value.clone())? {
            args.insert(name.node.clone(), value);
        }
    }
    match add_defaults(schema, definitions, &mut args) {
        Ok(()) => Ok(ObjectAccessor(Cow::Owned(args))),
        Err(refused) => Err(ctx.set_error_path(ServerError::coded(
            ErrorCode::BadUserInput,
            refused.to_string(),
            Some(ctx.item.pos),
        ))),
    }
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
        if let Some(value) = values.get_mut(name.as_ref()) {
            complete_value(schema, &definition.ty, value)?;
        } else if let Some(default) = &definition.default_value {
            let mut value = default.clone();
            complete_value(schema, &definition.ty, &mut value)?;
            values.insert(Name::new(name), value);
        } else if !definition.ty.is_nullable() {
            return Err(Refused::Missing(definition));
        }
    }
    Ok(())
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
            for item in items {
                complete_value(schema, ty, item)?;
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
        (TypeRef::Named(name), Value::Object(values)) => {
            if let Some(Type::InputObject(object)) = schema.0.types.get(name.as_ref()) {
                if object.oneof && (values.len() != 1 || values[0] == Value::Null) {
                    return Err(Refused::OneOf(&object.name));
                }
                add_defaults(schema, &object.fields, values)?;
            }
        }
        _ => {}
    }
    Ok(())
}
