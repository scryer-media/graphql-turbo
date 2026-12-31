// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{
    any::{Any, TypeId},
    borrow::Cow,
    marker::PhantomData,
    ops::Deref,
    sync::Arc,
};

#[cfg(feature = "dynamic-schema")]
use crate::dynamic::Types;
#[cfg(all(feature = "resolvers", feature = "persisted-queries"))]
use crate::persisted_queries::PersistedQueries;
use crate::{
    InputType, ObjectType, OutputType, ServerError, SubscriptionType,
    context::Data,
    custom_directive::CustomDirectiveFactory,
    hash::{HashMap, HashSet},
    registry::{Registry, RootNames, SchemaError},
    validation::{LimitMode, Limits, PerMode, ValidationMode},
};
#[cfg(feature = "resolvers")]
use crate::{
    budget::Defaults,
    document_cache::{DocumentCache, LiveDocuments},
    extensions::ExtensionFactory,
    introspection::LastIntrospection,
    persisted_queries::Persisted,
    resolver_utils::Viewed,
    subscription::{RootSubscription, Typed},
};

mod facade;
#[cfg(feature = "resolvers")]
mod run;
mod settings;
#[cfg(feature = "resolvers")]
mod with_context;

#[cfg(feature = "resolvers")]
pub(crate) use facade::executor_methods;
pub(crate) use facade::shared_methods;
#[cfg(feature = "resolvers")]
pub(crate) use run::no_object;
pub(crate) use settings::{Finished, Settings, shared_setters};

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
pub(crate) struct RootObjects {
    #[cfg(feature = "resolvers")]
    query: Box<dyn Viewed>,
    #[cfg(feature = "resolvers")]
    mutation: Box<dyn Viewed>,
    #[cfg(feature = "resolvers")]
    subscription: Box<dyn RootSubscription<Typed>>,
}

/// What a schema, static or dynamic, checks a request against beside its types,
/// and what it keeps of the requests that passed.
pub(crate) struct Checks {
    pub(crate) validation_mode: ValidationMode,
    /// For a request that does not say it itself.
    pub(crate) limit_mode: LimitMode,
    #[cfg(feature = "resolvers")]
    pub(crate) documents: Option<DocumentCache>,
    /// Those of the subscriptions that run, which are there without a cache too.
    #[cfg(feature = "resolvers")]
    pub(crate) live: LiveDocuments,
    #[cfg(feature = "resolvers")]
    pub(crate) persisted: Persisted,
    #[cfg(feature = "resolvers")]
    pub(crate) introspection: LastIntrospection,
}

impl Default for Checks {
    fn default() -> Self {
        Self {
            validation_mode: ValidationMode::Strict,
            limit_mode: LimitMode::Strict,
            #[cfg(feature = "resolvers")]
            documents: None,
            #[cfg(feature = "resolvers")]
            live: LiveDocuments::default(),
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
            self.documents = Some(DocumentCache::new(Default::default()));
        }
    }
}

impl<Query, Mutation, Subscription> SchemaBuilder<Query, Mutation, Subscription> {
    /// Manually register an input type in the schema.
    ///
    /// You can use this function to register schema types that are not directly
    /// referenced.
    #[must_use]
    pub fn register_input_type<T: InputType>(mut self) -> Self {
        T::create_type_info(&mut self.parts.registry);
        self
    }

    /// Manually register an output type in the schema.
    ///
    /// You can use this function to register schema types that are not directly
    /// referenced.
    #[must_use]
    pub fn register_output_type<T: OutputType>(mut self) -> Self {
        T::create_type_info(&mut self.parts.registry);
        self
    }

    shared_setters!(parts.settings, parts.add_directive);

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
        Ok(SchemaInner::new(Kind::Rust(self.objects), finished))
    }
}

#[doc(hidden)]
pub struct SchemaEnvInner {
    pub registry: Registry,
    pub(crate) data: Data,
    pub(crate) custom_directives: HashMap<String, Box<dyn CustomDirectiveFactory>>,
    /// Those that were made at run time.
    #[cfg(feature = "dynamic-schema")]
    pub(crate) types: Types,
    /// How many events of a subscription are resolved at the same time.
    #[cfg(feature = "resolvers")]
    pub(crate) events_at_once: usize,
    #[cfg(feature = "resolvers")]
    pub(crate) extensions: Vec<Box<dyn ExtensionFactory>>,
    /// See [`Self::most_planned`].
    #[cfg(feature = "resolvers")]
    types_of_a_field: usize,
    /// What the defaults of arguments count for.
    #[cfg(feature = "resolvers")]
    pub(crate) defaults: Defaults,
    /// Only to be had for a mode, so that nothing goes by those of another request.
    limits: PerMode<Arc<Limits>>,
}

impl SchemaEnvInner {
    /// The limits of a mode. What runs a request has them, and is asked for them instead.
    #[inline]
    pub(crate) fn limits_of(&self, mode: LimitMode) -> &Arc<Limits> {
        self.limits.of(mode)
    }

    /// What the plans for so many selections count as at most, if there is an object of each
    /// type in each field. With `@defer` a selection counts for what asks for it as well.
    #[cfg(feature = "resolvers")]
    pub(crate) const fn most_planned(&self, selections: usize) -> usize {
        const EACH: usize = 4;
        selections
            .saturating_mul(self.types_of_a_field)
            .saturating_mul(EACH)
    }

    #[cfg(test)]
    pub(crate) fn limits_of_mut(&mut self, mode: LimitMode) -> &mut Limits {
        Arc::make_mut(self.limits.of_mut(mode))
    }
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

/// What the types of a schema are made of, which is all that two schemas differ in.
pub(crate) enum Kind {
    /// They are types of Rust, and the roots know the others.
    Rust(RootObjects),
    /// They were made at run time, and the [environment](SchemaEnvInner) has them by their
    /// names.
    #[cfg(feature = "dynamic-schema")]
    Dynamic,
}

/// What a schema holds, whether it is a [`Schema`] or a dynamic one. Like [`Parts`], it
/// does not name the types of the roots: requests run in this crate, whatever the
/// schema.
pub(crate) struct SchemaInner {
    kind: Kind,
    pub(crate) checks: Checks,
    error_mapper: Option<ErrorMapper>,
    pub(crate) env: SchemaEnv,
}

impl SchemaInner {
    pub(crate) fn new(kind: Kind, finished: Finished) -> Arc<Self> {
        Arc::new(Self {
            kind,
            checks: finished.checks,
            error_mapper: finished.error_mapper,
            env: SchemaEnv(Arc::new(finished.env)),
        })
    }

    pub(crate) fn data<D: Any + Send + Sync>(&self) -> Option<&D> {
        let data = self.env.data.get(&TypeId::of::<D>())?;
        data.downcast_ref()
    }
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

    shared_methods!();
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
    for root in [mutation, subscription].into_iter().flatten() {
        (root.create)(&mut registry);
    }

    registry.create_introspection_types();
    registry.inherit_interfaces();
    registry.remove_unused_types();
    registry
}
