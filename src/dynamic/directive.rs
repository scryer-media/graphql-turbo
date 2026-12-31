// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::borrow::Cow;

use super::{InputValue, ObjectAccessor, insert, read::read_directive_arguments};
use crate::hash::IndexMap;
use crate::{
    ContextDirective, CustomDirective, CustomDirectiveFactory, ServerResult, TypeDirective, Value,
    parser::types,
    registry::{
        __DirectiveLocation, Deprecation, MetaDirective, MetaDirectiveInvocation, Registry,
        SchemaCoordinate, SchemaError, Text,
    },
};

/// The definition of a directive that types, fields, values and so on can have, or the
/// fields of an operation.
///
/// Register one for the schema with
/// [`SchemaBuilder::type_directive`](super::SchemaBuilder::type_directive), which also takes
/// one that is made with `#[TypeDirective]`. A [`Directive`] uses it. Register one for
/// operations with
/// [`SchemaBuilder::executable_directive`](super::SchemaBuilder::executable_directive).
///
/// # Examples
///
/// ```
/// use graphql_turbo::{dynamic::*, value};
///
/// let unit = DirectiveDefinition::new("unit")
///     .argument(InputValue::new("name", TypeRef::named_nn(TypeRef::STRING)))
///     .location(DirectiveLocation::FIELD_DEFINITION);
/// let speed = Field::new("speed", TypeRef::named(TypeRef::FLOAT), |_| {
///     FieldFuture::from_value(None)
/// })
/// .directive(Directive::new("unit").argument("name", value!("m/s")));
/// let schema = Schema::build("Query", None, None)
///     .register(Object::new("Query").field(speed))
///     .type_directive(unit)
///     .finish()?;
/// assert!(schema.sdl().contains(r#"speed: Float @unit(name: "m/s")"#));
/// # Ok::<_, SchemaError>(())
/// ```
#[derive(Debug)]
pub struct DirectiveDefinition {
    pub(crate) visible: Option<fn(&crate::Context<'_>) -> bool>,
    name: Text,
    description: Option<Text>,
    arguments: IndexMap<Text, InputValue>,
    duplicate: Option<Text>,
    locations: Vec<__DirectiveLocation>,
    is_repeatable: bool,
    deprecation: Deprecation,
    composable: Option<Text>,
}

impl DirectiveDefinition {
    /// Create the definition of a directive. It needs a [`location`](Self::location).
    #[must_use]
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            visible: None,
            name: Text::Owned(name.into()),
            description: None,
            arguments: IndexMap::default(),
            duplicate: None,
            locations: Vec::new(),
            is_repeatable: false,
            deprecation: Deprecation::NoDeprecated,
            composable: None,
        }
    }

    impl_set_description!();
    impl_set_visible!();
    impl_set_deprecation!();

    /// Add an argument
    #[must_use]
    pub fn argument(mut self, argument: InputValue) -> Self {
        let name = argument.name.clone();
        insert(&mut self.arguments, &mut self.duplicate, name, argument);
        self
    }

    /// Add something that the directive can be on
    #[must_use]
    pub fn location(mut self, location: __DirectiveLocation) -> Self {
        if !self.locations.contains(&location) {
            self.locations.push(location);
        }
        self
    }

    /// Allow it more than once on one thing
    #[must_use]
    pub fn repeatable(mut self) -> Self {
        self.is_repeatable = true;
        self
    }

    /// Keep it in the supergraph when using Apollo Federation, which leaves it out
    /// otherwise. The URL is that of its specification.
    ///
    /// [`SDLExportOptions::compose_directive`](crate::SDLExportOptions::compose_directive)
    /// writes this.
    ///
    /// Reference: <https://www.apollographql.com/docs/graphos/reference/federation/directives#composedirective>
    #[must_use]
    pub fn composable(mut self, url: impl Into<String>) -> Self {
        self.composable = Some(Text::Owned(url.into()));
        self
    }
}

impl TypeDirective for DirectiveDefinition {
    fn name(&self) -> Cow<'static, str> {
        self.name.clone()
    }

    fn register(&self, registry: &mut Registry) {
        if let Some(argument) = &self.duplicate {
            let at = SchemaCoordinate::Directive(&self.name).argument(argument);
            let at = at.to_string();
            registry.error.get_or_insert(SchemaError::Duplicate { at });
        }
        let arguments = self.arguments.iter();
        registry.add_directive(MetaDirective {
            name: self.name.clone(),
            description: self.description.clone(),
            locations: self.locations.clone(),
            args: arguments
                .map(|(name, argument)| (name.clone(), argument.to_meta_input_value()))
                .collect(),
            is_repeatable: self.is_repeatable,
            deprecation: self.deprecation.clone(),
            visible: self.visible,
            composable: self.composable.clone(),
        });
    }
}

/// A directive that operations can use, and what makes the one that runs for a field.
pub(super) struct Executable<F> {
    pub definition: DirectiveDefinition,
    pub make: F,
}

impl<F, D> CustomDirectiveFactory for Executable<F>
where
    F: Fn(ObjectAccessor<'_>) -> crate::Result<D> + Send + Sync + 'static,
    D: CustomDirective,
{
    fn name(&self) -> Cow<'static, str> {
        self.definition.name.clone()
    }

    fn register(&self, registry: &mut Registry) {
        let DirectiveDefinition {
            name, locations, ..
        } = &self.definition;
        // The checks tell of one without any location.
        if !locations.is_empty() && !locations.contains(&__DirectiveLocation::FIELD) {
            let at = SchemaCoordinate::Directive(name).to_string();
            registry
                .error
                .get_or_insert(SchemaError::NotOnFields { at });
        }
        TypeDirective::register(&self.definition, registry);
    }

    fn create(
        &self,
        ctx: &ContextDirective<'_>,
        _directive: &types::Directive,
    ) -> ServerResult<Box<dyn CustomDirective>> {
        let arguments = read_directive_arguments(ctx, &self.definition.arguments)?;
        match (self.make)(arguments) {
            Ok(directive) => Ok(Box::new(directive)),
            Err(error) => Err(ctx.set_error_path(error.into_server_error(ctx.item.pos))),
        }
    }
}

/// The use of a directive, whose definition is a [`DirectiveDefinition`] or made
/// with `#[TypeDirective]`.
#[derive(Debug, Clone)]
pub struct Directive {
    name: Text,
    args: IndexMap<Text, Value>,
}

impl Directive {
    /// Create a directive usage
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: Text::Owned(name.into()),
            args: IndexMap::default(),
        }
    }

    /// Add an argument to the directive
    #[inline]
    pub fn argument(mut self, name: impl Into<String>, value: Value) -> Self {
        self.args.insert(Text::Owned(name.into()), value);
        self
    }
}

impl From<Directive> for MetaDirectiveInvocation {
    fn from(directive: Directive) -> Self {
        Self {
            name: directive.name,
            args: directive.args,
        }
    }
}

pub fn to_meta_directive_invocation(directives: Vec<Directive>) -> Vec<MetaDirectiveInvocation> {
    directives
        .into_iter()
        .map(MetaDirectiveInvocation::from)
        .collect()
}
