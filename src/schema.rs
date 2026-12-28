// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{
    any::{Any, TypeId},
    borrow::Cow,
    marker::PhantomData,
    ops::Deref,
    sync::Arc,
};

#[cfg(all(feature = "resolvers", feature = "persisted-queries"))]
use crate::persisted_queries::PersistedQueries;
use crate::{
    InputType, ObjectType, OutputType, ServerError, SubscriptionType,
    by_name::sort_map,
    context::Data,
    custom_directive::CustomDirectiveFactory,
    hash::{HashMap, HashSet},
    registry::{
        Registry, RootNames, SDLExportOptions, SchemaCoordinate, SchemaCoordinateError,
        SchemaElement, SchemaError,
    },
    validation::{Limits, ValidationMode},
};
#[cfg(feature = "resolvers")]
use crate::{
    document_cache::{DocumentCache, DocumentCacheOptions},
    extensions::ExtensionFactory,
    introspection::LastIntrospection,
    persisted_queries::Persisted,
    resolver_utils::Viewed,
    subscription::RootSubscription,
};

#[cfg(feature = "resolvers")]
mod run;
mod settings;

pub(crate) use settings::{Settings, shared_setters};

#[cfg(feature = "dynamic-schema")]
pub(crate) use run::{complete, no_stream, no_subscription, prepare_request};

/// Introspection mode
#[derive(Debug, Copy, Clone, PartialEq, Eq, Default)]
pub enum IntrospectionMode {
    /// Introspection only
    IntrospectionOnly,
    /// Enables introspection
    #[default]
    Enabled,
    /// Disables introspection
    Disabled,
}

/// Schema builder
pub struct SchemaBuilder<Query, Mutation, Subscription> {
    parts: Box<Parts>,
    roots: PhantomData<Roots<Query, Mutation, Subscription>>,
}

/// The types of the roots, which nothing is held of.
type Roots<Query, Mutation, Subscription> = fn() -> (Query, Mutation, Subscription);

/// What a schema does with each error before it is sent.
pub(crate) type ErrorMapper = Box<dyn Fn(ServerError) -> ServerError + Send + Sync>;

/// What a [`SchemaBuilder`] holds. It does not name the types of the roots, so
/// neither does what is done with it.
struct Parts {
    objects: RootObjects,
    registry: Registry,
    settings: Settings,
}

/// The roots themselves. Without the feature `resolvers` nothing asks them.
struct RootObjects {
    #[cfg(feature = "resolvers")]
    query: Box<dyn Viewed>,
    #[cfg(feature = "resolvers")]
    mutation: Box<dyn Viewed>,
    #[cfg(feature = "resolvers")]
    subscription: Box<dyn RootSubscription>,
}

/// What a schema, static or dynamic, checks a request against beside its types,
/// and what it keeps of the requests that passed.
pub(crate) struct Checks {
    pub(crate) validation_mode: ValidationMode,
    pub(crate) limits: Limits,
    #[cfg(feature = "resolvers")]
    pub(crate) documents: Option<DocumentCache>,
    #[cfg(feature = "resolvers")]
    pub(crate) persisted: Persisted,
    #[cfg(feature = "resolvers")]
    pub(crate) introspection: LastIntrospection,
}

impl Default for Checks {
    fn default() -> Self {
        Self {
            validation_mode: ValidationMode::Strict,
            limits: Limits::default(),
            #[cfg(feature = "resolvers")]
            documents: None,
            #[cfg(feature = "resolvers")]
            persisted: Persisted::off(),
            #[cfg(feature = "resolvers")]
            introspection: LastIntrospection::default(),
        }
    }
}

#[cfg(all(feature = "resolvers", feature = "persisted-queries"))]
impl Checks {
    pub(crate) fn set_persisted_queries(&mut self, mode: PersistedQueries) {
        self.persisted = Persisted::new(mode);
        if self.persisted.needs_cache() && self.documents.is_none() {
            self.documents = Some(DocumentCache::new(DocumentCacheOptions::default()));
        }
    }
}

impl<Query, Mutation, Subscription> SchemaBuilder<Query, Mutation, Subscription> {
    /// Manually register a input type in the schema.
    ///
    /// You can use this function to register schema types that are not directly
    /// referenced.
    #[must_use]
    pub fn register_input_type<T: InputType>(mut self) -> Self {
        T::create_type_info(&mut self.parts.registry);
        self
    }

    /// Manually register a output type in the schema.
    ///
    /// You can use this function to register schema types that are not directly
    /// referenced.
    #[must_use]
    pub fn register_output_type<T: OutputType>(mut self) -> Self {
        T::create_type_info(&mut self.parts.registry);
        self
    }

    shared_setters!(parts.settings, parts.add_directive);

    /// Make the Federation SDL include subscriptions.
    ///
    /// Note: Not included by default, in order to be compatible with Apollo
    /// Server.
    #[must_use]
    pub fn enable_subscription_in_federation(mut self) -> Self {
        self.parts.settings.federation_subscription = true;
        self
    }

    /// Override the name of the specified input type.
    #[must_use]
    pub fn override_input_type_description<T: InputType>(mut self, desc: &'static str) -> Self {
        self.parts.registry.set_description(&*T::type_name(), desc);
        self
    }

    /// Override the name of the specified output type.
    #[must_use]
    pub fn override_output_type_description<T: OutputType>(mut self, desc: &'static str) -> Self {
        self.parts.registry.set_description(&*T::type_name(), desc);
        self
    }

    /// Make all fields sorted on introspection queries.
    pub fn with_sorted_fields(mut self) -> Self {
        use crate::registry::MetaType;
        for ty in self.parts.registry.types.values_mut() {
            match ty {
                MetaType::Object { fields, .. } | MetaType::Interface { fields, .. } => {
                    sort_map(fields);
                }
                MetaType::InputObject { input_fields, .. } => {
                    sort_map(input_fields);
                }
                MetaType::Scalar { .. } | MetaType::Enum { .. } | MetaType::Union { .. } => {
                    // have no fields
                }
            }
        }
        self
    }

    /// Make all enum variants sorted on introspection queries.
    pub fn with_sorted_enums(mut self) -> Self {
        use crate::registry::MetaType;
        for ty in &mut self.parts.registry.types.values_mut() {
            if let MetaType::Enum { enum_values, .. } = ty {
                sort_map(enum_values);
            }
        }
        self
    }

    /// Consumes this builder and returns a schema.
    ///
    /// Rust, and the macros, rule out only some of what is not valid: an
    /// interface whose object does not have one of its arguments, for example,
    /// compiles. The schema is checked here.
    ///
    /// # Errors
    ///
    /// Returns the first rule of the specification for type systems that the
    /// schema breaks.
    pub fn finish(self) -> Result<Schema<Query, Mutation, Subscription>, SchemaError> {
        Ok(Schema(self.parts.finish()?, PhantomData))
    }
}

impl Parts {
    fn new(
        objects: RootObjects,
        roots: &RootTypes,
        ignore_name_conflicts: HashSet<crate::registry::Text>,
    ) -> Box<Self> {
        Box::new(Parts {
            objects,
            registry: create_registry(roots, ignore_name_conflicts),
            settings: Settings::default(),
        })
    }

    fn add_directive(&mut self, directive: Box<dyn CustomDirectiveFactory>) {
        self.registry.add_custom_directive(&*directive);
        self.settings.custom_directives.push(directive);
    }

    fn finish(mut self: Box<Self>) -> Result<Arc<SchemaInner>, SchemaError> {
        // Types may have been added since the registry was created.
        self.registry.inherit_interfaces();
        let finished = self.settings.finish(self.registry)?;
        Ok(Arc::new(SchemaInner {
            objects: self.objects,
            checks: finished.checks,
            error_mapper: finished.error_mapper,
            #[cfg(feature = "resolvers")]
            extensions: finished.extensions,
            env: finished.env,
        }))
    }
}

#[doc(hidden)]
pub struct SchemaEnvInner {
    pub registry: Registry,
    pub data: Data,
    pub custom_directives: HashMap<String, Box<dyn CustomDirectiveFactory>>,
    pub(crate) limits: Limits,
}

#[doc(hidden)]
#[derive(Clone)]
pub struct SchemaEnv(pub(crate) Arc<SchemaEnvInner>);

impl Deref for SchemaEnv {
    type Target = SchemaEnvInner;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

/// What a [`Schema`] holds. Like [`Parts`], it does not name the types of the
/// roots: requests run in this crate, whatever the schema.
pub(crate) struct SchemaInner {
    objects: RootObjects,
    pub(crate) checks: Checks,
    error_mapper: Option<ErrorMapper>,
    #[cfg(feature = "resolvers")]
    pub(crate) extensions: Vec<Box<dyn ExtensionFactory>>,
    pub(crate) env: SchemaEnv,
}

/// GraphQL schema.
///
/// Cloning a schema is cheap, so it can be easily shared.
pub struct Schema<Query, Mutation, Subscription>(
    pub(crate) Arc<SchemaInner>,
    PhantomData<Roots<Query, Mutation, Subscription>>,
);

impl<Query, Mutation, Subscription> Clone for Schema<Query, Mutation, Subscription> {
    fn clone(&self) -> Self {
        Schema(self.0.clone(), PhantomData)
    }
}

impl<Query, Mutation, Subscription> Schema<Query, Mutation, Subscription>
where
    Query: ObjectType + 'static,
    Mutation: ObjectType + 'static,
    Subscription: SubscriptionType + 'static,
{
    /// Create a schema builder
    ///
    /// The root object for the query and Mutation needs to be specified.
    /// If there is no mutation, you can use `EmptyMutation`.
    /// If there is no subscription, you can use `EmptySubscription`.
    pub fn build(
        query: Query,
        mutation: Mutation,
        subscription: Subscription,
    ) -> SchemaBuilder<Query, Mutation, Subscription> {
        SchemaBuilder {
            parts: Parts::new(
                Self::objects(query, mutation, subscription),
                &Self::ROOTS,
                HashSet::default(),
            ),
            roots: PhantomData,
        }
    }

    /// Create a schema builder and specifies a list to ignore type conflict
    /// detection.
    ///
    /// NOTE: It is not recommended to use it unless you know what it does.
    #[must_use]
    pub fn build_with_ignore_name_conflicts<I, T>(
        query: Query,
        mutation: Mutation,
        subscription: Subscription,
        ignore_name_conflicts: I,
    ) -> SchemaBuilder<Query, Mutation, Subscription>
    where
        I: IntoIterator<Item = T>,
        T: Into<String>,
    {
        SchemaBuilder {
            parts: Parts::new(
                Self::objects(query, mutation, subscription),
                &Self::ROOTS,
                ignore_name_conflicts
                    .into_iter()
                    .map(|name| crate::registry::Text::Owned(name.into()))
                    .collect(),
            ),
            roots: PhantomData,
        }
    }

    #[cfg(feature = "resolvers")]
    fn objects(query: Query, mutation: Mutation, subscription: Subscription) -> RootObjects {
        RootObjects {
            query: Box::new(query),
            mutation: Box::new(mutation),
            subscription: Box::new(subscription),
        }
    }

    #[cfg(not(feature = "resolvers"))]
    fn objects(_query: Query, _mutation: Mutation, _subscription: Subscription) -> RootObjects {
        RootObjects {}
    }

    const ROOTS: RootTypes = RootTypes {
        query: RootType {
            name: Query::type_name,
            create: Query::create_type_info,
        },
        mutation: RootType {
            name: Mutation::type_name,
            create: Mutation::create_type_info,
        },
        has_mutation: || !Mutation::is_empty(),
        subscription: RootType {
            name: Subscription::type_name,
            create: Subscription::create_type_info,
        },
        has_subscription: || !Subscription::is_empty(),
    };

    #[cfg(test)]
    pub(crate) fn create_registry(
        ignore_name_conflicts: HashSet<crate::registry::Text>,
    ) -> Registry {
        create_registry(&Self::ROOTS, ignore_name_conflicts)
    }

    /// Create a schema
    ///
    /// # Errors
    ///
    /// See [`SchemaBuilder::finish`].
    pub fn new(
        query: Query,
        mutation: Mutation,
        subscription: Subscription,
    ) -> Result<Schema<Query, Mutation, Subscription>, SchemaError> {
        Self::build(query, mutation, subscription).finish()
    }

    #[inline]
    #[allow(unused)]
    pub(crate) fn registry(&self) -> &Registry {
        &self.0.env.registry
    }

    /// What a coordinate such as `Type.field` names, or `None` if the type is there
    /// and the field is not.
    ///
    /// # Errors
    ///
    /// If what the element would be in is not there, or cannot have it.
    pub fn resolve_coordinate(
        &self,
        coordinate: SchemaCoordinate<'_>,
    ) -> Result<Option<SchemaElement<'_>>, SchemaCoordinateError> {
        self.registry().resolve_coordinate(coordinate)
    }

    /// Returns SDL(Schema Definition Language) of this schema.
    pub fn sdl(&self) -> String {
        self.0.env.registry.export_sdl(Default::default())
    }

    /// Returns SDL(Schema Definition Language) of this schema with options.
    pub fn sdl_with_options(&self, options: SDLExportOptions) -> String {
        self.0.env.registry.export_sdl(options)
    }

    /// Get all names in this schema
    ///
    /// Maybe you want to serialize a custom binary protocol. In order to
    /// minimize message size, a dictionary is usually used to compress type
    /// names, field names, directive names, and parameter names. This function
    /// gets all the names, so you can create this dictionary.
    pub fn names(&self) -> Vec<String> {
        self.0.env.registry.names()
    }

    /// Access global data stored in the Schema
    pub fn data<D: Any + Send + Sync>(&self) -> Option<&D> {
        self.0
            .env
            .data
            .get(&TypeId::of::<D>())
            .and_then(|d| d.downcast_ref::<D>())
    }
}

/// The name of a root, and what registers it.
struct RootType {
    name: fn() -> Cow<'static, str>,
    create: fn(&mut Registry) -> crate::registry::Text,
}

/// The types of the roots, as a constant for each schema and not as code.
struct RootTypes {
    query: RootType,
    mutation: RootType,
    has_mutation: fn() -> bool,
    subscription: RootType,
    has_subscription: fn() -> bool,
}

fn create_registry(
    roots: &RootTypes,
    ignore_name_conflicts: HashSet<crate::registry::Text>,
) -> Registry {
    let mutation = (roots.has_mutation)().then_some(&roots.mutation);
    let subscription = (roots.has_subscription)().then_some(&roots.subscription);
    let names = RootNames {
        query: (roots.query.name)(),
        mutation: mutation.map(|root| (root.name)()),
        subscription: subscription.map(|root| (root.name)()),
    };
    let mut registry = Registry::new(names, ignore_name_conflicts);

    (roots.query.create)(&mut registry);
    registry.create_introspection_types();
    for root in [mutation, subscription].into_iter().flatten() {
        (root.create)(&mut registry);
    }

    registry.inherit_interfaces();
    registry.remove_unused_types();
    registry
}
