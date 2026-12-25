use std::{
    any::{Any, TypeId},
    borrow::Cow,
    marker::PhantomData,
    ops::Deref,
    sync::Arc,
};

use futures_util::{
    future::BoxFuture,
    stream::{BoxStream, FuturesOrdered, StreamExt},
};

#[cfg(feature = "persisted-queries")]
use crate::persisted_queries::{LoadError, PersistedQueries, PersistedQueryManifest};
#[cfg(feature = "resolvers")]
use crate::subscription::{Begun, Responses, run_subscription};
use crate::{
    AnyExecutor, BatchRequest, BatchResponse, CacheControl, ContextBase, ContextSelectionSet,
    EmptyMutation, ErrorCode, ErrorExtensionValues, Executor, InputType, IntWidth, ObjectType,
    OutputType, QueryEnv, QueryPathSegment, Request, Response, ServerError, ServerResult,
    SubscriptionType, Value, Variables,
    context::{Data, QueryEnvInner, QueryPathNode, SharedData},
    custom_directive::CustomDirectiveFactory,
    document_cache::{
        DocumentCache, DocumentCacheOptions, Passed, Prepared, PreparedOperation,
        selected_operation,
    },
    executor::DynExecutor,
    extensions::{ExtensionFactory, Extensions},
    hash::{HashMap, HashSet},
    http::ResponseFormat,
    int_width::{InputRules, OwnRules, OwnRulesStream},
    parser::{
        Positioned, parse_query,
        types::{BaseType, ExecutableDocument, OperationType, VariableDefinition},
    },
    persisted_queries::{Lookup, Origin, Persisted, PersistedQueryError},
    registry::{
        MetaTypeName, Registry, SDLExportOptions, SchemaCoordinate, SchemaCoordinateError,
        SchemaElement, SchemaError,
    },
    request::share_limits,
    resolver_utils::{Output, Root, resolve_object},
    schema_only::{self, SCHEMA_ONLY},
    spent::{Answer, Spent, Values},
    subscription::RootSubscription,
    validation::{Input, Limits, ValidationMode, check_rules, is_valid_input_value},
};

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
    query: Box<dyn Output>,
    mutation: Box<dyn Output>,
    subscription: Box<dyn RootSubscription>,
    registry: Registry,
    data: Data,
    checks: Checks,
    error_mapper: Option<ErrorMapper>,
    extensions: Vec<Box<dyn ExtensionFactory>>,
    custom_directives: HashMap<String, Box<dyn CustomDirectiveFactory>>,
}

/// What a schema, static or dynamic, checks a request against beside its types,
/// and what it keeps of the requests that passed.
pub(crate) struct Checks {
    pub(crate) validation_mode: ValidationMode,
    pub(crate) limits: Limits,
    pub(crate) documents: Option<DocumentCache>,
    pub(crate) persisted: Persisted,
}

impl Default for Checks {
    fn default() -> Self {
        Self {
            validation_mode: ValidationMode::Strict,
            limits: Limits::default(),
            documents: None,
            persisted: Persisted::off(),
        }
    }
}

impl Checks {
    #[cfg(feature = "persisted-queries")]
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

    /// Set the description of the schema, which introspection and the SDL show.
    #[must_use]
    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.parts.registry.description = Some(description.into().into());
        self
    }

    /// Sets how many seconds a field may be cached that has to say so and does
    /// not: one of a root object, or one with an object, an interface or a union.
    /// Without it the response is not to be cached. See [`CacheControl`].
    #[must_use]
    pub fn default_max_age(mut self, seconds: u32) -> Self {
        self.parts.registry.default_max_age = Some(seconds);
        self
    }

    /// Set how many bits an `Int` has, default is [`IntWidth::Bits32`].
    ///
    /// Every integer type of Rust is published as `Int`. The specification gives
    /// that 32 bits: a literal, a variable or a default outside -2147483648 to
    /// 2147483647 is refused, and such a number in a response is an error at its
    /// field.
    ///
    /// With [`IntWidth::Bits64`], an `Int` is any number that the Rust type
    /// behind it holds, both ways: up to 9223372036854775807 for an `i64`, and
    /// 18446744073709551615 for a `u64`.
    ///
    /// Clients cannot see that. Introspection and the SDL are the same, and the
    /// type still has the name `Int`, so typed clients that are generated from
    /// them store it in 32 bits, and may fail or cut off a larger number.
    /// JavaScript loses precision above 9007199254740991 (2^53 - 1). Use it where
    /// all the clients are your own and expect such numbers. For others, the
    /// scalar [`Long`](crate::Long) says what it is. It always has 64 bits,
    /// whatever this is set to, and so has a scalar of your own.
    #[must_use]
    pub fn int_width(mut self, int_width: IntWidth) -> Self {
        self.parts.registry.int_width = int_width;
        self.parts.registry.input.int_width = int_width;
        self
    }

    /// Disable introspection queries.
    #[must_use]
    pub fn disable_introspection(mut self) -> Self {
        self.parts.registry.introspection_mode = IntrospectionMode::Disabled;
        self
    }

    /// Only process introspection queries, everything else is processed as an
    /// error.
    #[must_use]
    pub fn introspection_only(mut self) -> Self {
        self.parts.registry.introspection_mode = IntrospectionMode::IntrospectionOnly;
        self
    }

    /// Set the maximum complexity a query can have. By default, there is no
    /// limit.
    #[must_use]
    pub fn limit_complexity(mut self, complexity: usize) -> Self {
        self.parts.checks.limits.complexity = Some(complexity);
        self
    }

    /// Set the maximum amount of aliases a query can have. By default, there is
    /// no limit.
    #[must_use]
    pub fn limit_aliases(mut self, max_aliases: usize) -> Self {
        self.parts.checks.limits.aliases = Some(max_aliases);
        self
    }

    /// Remember the documents of the last different queries that passed
    /// validation, so that the same query text is not parsed and checked against
    /// the schema again.
    ///
    /// The limits, and the checks of the values of variables, still run for every
    /// request. An [`Extension`](crate::extensions::Extension) still
    /// sees the document of every request in `parse_query`. If it returns another
    /// one, that one is checked in full and not remembered. Neither is a document
    /// for which an extension's `validation` did not call the next one. By
    /// default nothing is remembered.
    #[must_use]
    pub fn document_cache(mut self, options: DocumentCacheOptions) -> Self {
        self.parts.checks.documents = Some(DocumentCache::new(options));
        self
    }

    /// Set which queries run, and whether a request may name one by its hash. By
    /// default every query runs from its text.
    ///
    /// ```
    /// use graphql_turbo::{persisted_queries::PersistedQueries, *};
    ///
    /// # struct Query;
    /// # #[Object]
    /// # impl Query {
    /// #     async fn value(&self) -> i32 { 1 }
    /// # }
    /// let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
    ///     .persisted_queries(PersistedQueries::Automatic { store: None })
    ///     .finish()
    ///     .unwrap();
    /// ```
    #[cfg(feature = "persisted-queries")]
    #[cfg_attr(docsrs, doc(cfg(feature = "persisted-queries")))]
    #[must_use]
    pub fn persisted_queries(mut self, mode: PersistedQueries) -> Self {
        self.parts.checks.set_persisted_queries(mode);
        self
    }

    /// Set the maximum depth a query can have. By default, there is no limit.
    #[must_use]
    pub fn limit_depth(mut self, depth: usize) -> Self {
        self.parts.checks.limits.depth = Some(depth);
        self
    }

    /// Set the maximum recursive depth a query can have. (default: 32)
    ///
    /// If the value is too large, stack overflow may occur, usually `32` is
    /// enough.
    #[must_use]
    pub fn limit_recursive_depth(mut self, depth: usize) -> Self {
        self.parts.checks.limits.recursive_depth = depth;
        self
    }

    /// Set the maximum number of directives on a single field. (default: no
    /// limit)
    pub fn limit_directives(mut self, max_directives: usize) -> Self {
        self.parts.checks.limits.directives = Some(max_directives);
        self
    }

    /// Set how many errors of fields a response has at most. (default: 10,000)
    ///
    /// A field that fails in each item of a list has an error for each. The fields
    /// of those that are left out are null as well, and the last error of the
    /// response has the code
    /// [`ErrorCode::TooManyExecutionErrors`](crate::ErrorCode::TooManyExecutionErrors)
    /// then. The requests of a batch count together.
    #[must_use]
    pub fn limit_execution_errors(mut self, max_errors: usize) -> Self {
        self.parts.checks.limits.execution_errors = max_errors;
        self
    }

    /// Set how many input values a request may read. (default: 2,000,000)
    ///
    /// The value of a variable is read wherever the variable is used, and each
    /// argument for each object whose field has it, so a request can read a lot more
    /// than it has. What it has itself does not count towards the limit. Text
    /// counts for each 64 bytes, and an input object for each 4 fields of its type
    /// as well. A field whose arguments take more has an error with the code
    /// [`ErrorCode::TooManyInputValues`](crate::ErrorCode::TooManyInputValues), and
    /// the request is refused if its validation does. The requests of a batch
    /// count together.
    #[must_use]
    pub fn limit_input_values(mut self, max_values: usize) -> Self {
        self.parts.checks.limits.input_values = max_values;
        self
    }

    /// Set how many selections an operation may have with its fragments written
    /// out. (default: 250,000)
    ///
    /// A fragment counts each time it is spread, so a short query can have a lot
    /// of them. One with more is refused with the code
    /// [`ErrorCode::TooManySelections`](crate::ErrorCode::TooManySelections). The
    /// requests of a batch count together.
    #[must_use]
    pub fn limit_selections(mut self, max_selections: usize) -> Self {
        self.parts.checks.limits.selections = max_selections;
        self
    }

    /// Set how many lists of an introspection query may be in each other.
    /// (default: 2)
    ///
    /// The fields `fields`, `interfaces`, `possibleTypes` and `inputFields` lead
    /// from a type to others and back, and multiply the types with each level. The
    /// queries of tools need one. More than this is refused with the code
    /// [`ErrorCode::IntrospectionTooDeep`](crate::ErrorCode::IntrospectionTooDeep).
    #[must_use]
    pub fn limit_introspection_depth(mut self, max_depth: usize) -> Self {
        self.parts.checks.limits.introspection_depth = max_depth;
        self
    }

    /// Set the maximum number of validation errors in a response. (default: 100)
    ///
    /// The validation stops at the next one, and an error with the code
    /// [`ErrorCode::TooManyValidationErrors`](crate::ErrorCode::TooManyValidationErrors)
    /// comes after the others.
    #[must_use]
    pub fn limit_validation_errors(mut self, max_errors: usize) -> Self {
        self.parts.checks.limits.errors = max_errors;
        self
    }

    /// Set how much fields may be compared with each other. (default: 1,000,000)
    ///
    /// Fields with one name in the response have to be the same, also those of
    /// different fragments. That takes a few steps for each selection, but there
    /// are documents that merge ever new combinations of them. Validation refuses
    /// what takes more steps than this, with the code
    /// [`ErrorCode::TooManyFieldComparisons`](crate::ErrorCode::TooManyFieldComparisons).
    #[must_use]
    pub fn limit_field_comparisons(mut self, max_comparisons: usize) -> Self {
        self.parts.checks.limits.comparisons = max_comparisons;
        self
    }

    /// Set how many bytes the text of an argument of the scalar
    /// [`Bytes`](crate::Bytes) may stand for, default is 16 MiB.
    ///
    /// Text for more is refused before it is decoded. What a resolver returns has
    /// no limit. The size of a request over HTTP has a limit of its own, which is
    /// 16 MiB too: raise both.
    #[must_use]
    pub fn limit_decoded_bytes(mut self, max_bytes: u32) -> Self {
        self.parts.registry.input.bytes = max_bytes;
        self
    }

    /// Set how many digits an argument of the scalars
    /// [`BigInt`](crate::BigInt) and [`BigDecimal`](crate::BigDecimal) may have,
    /// default is 4,096.
    ///
    /// They are counted without an exponent, so `1e3` has four. What a resolver
    /// returns has no limit.
    #[cfg(feature = "big-numbers")]
    #[must_use]
    pub fn limit_big_number_digits(mut self, max_digits: u32) -> Self {
        self.parts.registry.input.digits = max_digits;
        self
    }

    /// Change the errors of a response before it is sent. The function is called
    /// once for each of them, after the extensions, and what it returns takes
    /// the place of the error.
    ///
    /// This is the place to log an error or to hide what a client is not to
    /// see. An HTTP request that is refused before it gets to the schema has no
    /// such call.
    ///
    /// # Examples
    ///
    /// ```rust
    /// use graphql_turbo::*;
    ///
    /// struct Query;
    ///
    /// #[Object]
    /// impl Query {
    ///     async fn value(&self) -> Result<i32> {
    ///         Err(Error::new("cannot connect to 10.0.0.1"))
    ///     }
    /// }
    ///
    /// # tokio::runtime::Runtime::new().unwrap().block_on(async move {
    /// let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
    ///     .map_errors(|mut err| {
    ///         if err.sent_code().is_none() {
    ///             err.message = "Something went wrong.".to_string();
    ///             err.code = Some(ErrorCode::InternalServerError);
    ///         }
    ///         err
    ///     })
    ///     .finish()
    ///     .unwrap();
    /// let response = schema.execute("{ value }").await;
    /// assert_eq!(response.errors[0].message, "Something went wrong.");
    /// # });
    /// ```
    #[must_use]
    pub fn map_errors(
        mut self,
        f: impl Fn(ServerError) -> ServerError + Send + Sync + 'static,
    ) -> Self {
        self.parts.error_mapper = Some(Box::new(f));
        self
    }

    /// Add an extension to the schema.
    ///
    /// # Examples
    ///
    /// ```rust
    /// use graphql_turbo::*;
    ///
    /// struct Query;
    ///
    /// #[Object]
    /// impl Query {
    ///     async fn value(&self) -> i32 {
    ///         100
    ///     }
    /// }
    ///
    /// let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
    ///     .extension(extensions::Analyzer)
    ///     .finish()
    ///     .unwrap();
    /// ```
    #[must_use]
    pub fn extension(mut self, extension: impl ExtensionFactory) -> Self {
        self.parts.add_extension(Box::new(extension));
        self
    }

    /// Add a global data that can be accessed in the `Schema`. You access it
    /// with `Context::data`.
    #[must_use]
    pub fn data<D: Any + Send + Sync>(mut self, data: D) -> Self {
        self.parts.data.insert(data);
        self
    }

    /// Set the validation mode, default is `ValidationMode::Strict`.
    #[must_use]
    pub fn validation_mode(mut self, validation_mode: ValidationMode) -> Self {
        self.parts.checks.validation_mode = validation_mode;
        self
    }

    /// Enable federation, which is automatically enabled if the Query has least
    /// one entity definition.
    #[must_use]
    pub fn enable_federation(mut self) -> Self {
        self.parts.registry.enable_federation = true;
        self
    }

    /// Make the Federation SDL include subscriptions.
    ///
    /// Note: Not included by default, in order to be compatible with Apollo
    /// Server.
    #[must_use]
    pub fn enable_subscription_in_federation(mut self) -> Self {
        self.parts.registry.federation_subscription = true;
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

    /// Register a custom directive.
    ///
    /// The schema can have only one of a name: [`finish`](Self::finish) returns
    /// the error.
    #[must_use]
    pub fn directive<T: CustomDirectiveFactory>(mut self, directive: T) -> Self {
        let name = directive.name();
        let instance = Box::new(directive);

        instance.register(&mut self.parts.registry);

        if name == "skip"
            || name == "include"
            || self
                .parts
                .custom_directives
                .insert(name.clone().into(), instance)
                .is_some()
        {
            self.parts
                .registry
                .error
                .get_or_insert_with(|| SchemaError::Duplicate {
                    at: SchemaCoordinate::Directive(&name).to_string(),
                });
        }

        self
    }

    /// Disable field suggestions.
    #[must_use]
    pub fn disable_suggestions(mut self) -> Self {
        self.parts.registry.enable_suggestions = false;
        self
    }

    /// Make all fields sorted on introspection queries.
    pub fn with_sorted_fields(mut self) -> Self {
        use crate::registry::MetaType;
        for ty in self.parts.registry.types.values_mut() {
            match ty {
                MetaType::Object { fields, .. } | MetaType::Interface { fields, .. } => {
                    fields.sort_keys();
                }
                MetaType::InputObject { input_fields, .. } => {
                    input_fields.sort_keys();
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
                enum_values.sort_keys();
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
        query: Box<dyn Output>,
        mutation: Box<dyn Output>,
        subscription: Box<dyn RootSubscription>,
        roots: &RootTypes,
        ignore_name_conflicts: HashSet<crate::registry::Text>,
    ) -> Box<Self> {
        Box::new(Parts {
            query,
            mutation,
            subscription,
            registry: create_registry(roots, ignore_name_conflicts),
            data: Default::default(),
            checks: Checks::default(),
            error_mapper: None,
            extensions: Default::default(),
            custom_directives: Default::default(),
        })
    }

    fn add_extension(&mut self, extension: Box<dyn ExtensionFactory>) {
        self.extensions.push(extension);
    }

    fn finish(mut self: Box<Self>) -> Result<Arc<SchemaInner>, SchemaError> {
        // Types may have been added since the registry was created.
        self.registry.inherit_interfaces();
        // federation
        if self.registry.enable_federation || self.registry.has_entities() {
            self.registry.create_federation_types();
        }
        self.registry.recent = Default::default();
        self.registry.check()?;
        self.registry.find_cache_control();

        Ok(Arc::new(SchemaInner {
            query: self.query,
            mutation: self.mutation,
            subscription: self.subscription,
            checks: self.checks,
            error_mapper: self.error_mapper,
            extensions: self.extensions,
            env: SchemaEnv(Arc::new(SchemaEnvInner {
                registry: self.registry,
                data: self.data,
                custom_directives: self.custom_directives,
            })),
        }))
    }
}

#[doc(hidden)]
pub struct SchemaEnvInner {
    pub registry: Registry,
    pub data: Data,
    pub custom_directives: HashMap<String, Box<dyn CustomDirectiveFactory>>,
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
    query: Box<dyn Output>,
    mutation: Box<dyn Output>,
    subscription: Box<dyn RootSubscription>,
    checks: Checks,
    error_mapper: Option<ErrorMapper>,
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
                Box::new(query),
                Box::new(mutation),
                Box::new(subscription),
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
                Box::new(query),
                Box::new(mutation),
                Box::new(subscription),
                &Self::ROOTS,
                ignore_name_conflicts
                    .into_iter()
                    .map(|name| crate::registry::Text::Owned(name.into()))
                    .collect(),
            ),
            roots: PhantomData,
        }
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

    /// Replace the queries that a schema with
    /// [`PersistedQueries::Allowlist`] runs. Requests that run already go on.
    ///
    /// Each query is parsed and checked against the schema here, and not again
    /// when it runs.
    ///
    /// # Errors
    ///
    /// Fails if one of the operations is not valid, and names all of these. Then
    /// the queries of the call before are still the ones that run.
    #[cfg(feature = "persisted-queries")]
    #[cfg_attr(docsrs, doc(cfg(feature = "persisted-queries")))]
    pub fn load_persisted_queries(
        &self,
        manifest: PersistedQueryManifest,
    ) -> Result<(), LoadError> {
        let schema = &self.0;
        schema
            .checks
            .persisted
            .load(manifest, &schema.env.registry, &schema.checks)
    }

    /// Execute a GraphQL query.
    pub fn execute(&self, request: impl Into<Request>) -> BoxFuture<'_, Response> {
        self.0.execute(request.into())
    }

    /// Execute a GraphQL batch query.
    pub fn execute_batch(&self, batch_request: BatchRequest) -> BoxFuture<'_, BatchResponse> {
        self.0.execute_batch(batch_request)
    }

    /// Execute a GraphQL subscription with session data.
    pub fn execute_stream_with_session_data(
        &self,
        request: impl Into<Request>,
        session_data: Arc<Data>,
    ) -> BoxStream<'static, Response> {
        self.0.clone().start_stream(request.into(), session_data)
    }

    /// Execute a GraphQL subscription.
    pub fn execute_stream(&self, request: impl Into<Request>) -> BoxStream<'static, Response> {
        self.execute_stream_with_session_data(request, Default::default())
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

impl<Query, Mutation, Subscription> Executor for Schema<Query, Mutation, Subscription>
where
    Query: ObjectType + 'static,
    Mutation: ObjectType + 'static,
    Subscription: SubscriptionType + 'static,
{
    fn execute(&self, request: Request) -> impl Future<Output = Response> + Send {
        self.0.execute(request)
    }

    fn execute_batch(
        &self,
        batch_request: BatchRequest,
    ) -> impl Future<Output = BatchResponse> + Send {
        self.0.execute_batch(batch_request)
    }

    fn execute_stream(
        &self,
        request: Request,
        session_data: Option<Arc<Data>>,
    ) -> BoxStream<'static, Response> {
        self.0
            .clone()
            .start_stream(request, session_data.unwrap_or_default())
    }

    fn into_any(self) -> AnyExecutor {
        AnyExecutor(self.0)
    }
}

impl DynExecutor for SchemaInner {
    fn execute(&self, request: Request) -> BoxFuture<'_, Response> {
        SchemaInner::execute(self, request)
    }

    fn execute_batch(&self, request: BatchRequest) -> BoxFuture<'_, BatchResponse> {
        SchemaInner::execute_batch(self, request)
    }

    fn execute_stream(
        self: Arc<Self>,
        request: Request,
        session_data: Option<Arc<Data>>,
    ) -> BoxStream<'static, Response> {
        self.start_stream(request, session_data.unwrap_or_default())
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
    let mut registry = Registry {
        description: None,
        default_max_age: None,
        int_width: IntWidth::default(),
        input: InputRules::default(),
        uses_cache_control: false,
        types: Default::default(),
        directives: Default::default(),
        implements: Default::default(),
        query_type: (roots.query.name)(),
        mutation_type: mutation.map(|root| (root.name)()),
        subscription_type: subscription.map(|root| (root.name)()),
        introspection_mode: IntrospectionMode::Enabled,
        enable_federation: false,
        federation_subscription: false,
        ignore_name_conflicts,
        enable_suggestions: true,
        error: None,
        recent: Default::default(),
    };
    registry.add_system_types();

    (roots.query.create)(&mut registry);
    registry.create_introspection_types();
    for root in [mutation, subscription].into_iter().flatten() {
        (root.create)(&mut registry);
    }

    registry.inherit_interfaces();
    registry.remove_unused_types();
    registry
}

impl SchemaInner {
    fn create_extensions(&self, session_data: SharedData) -> Extensions {
        Extensions::new(
            self.extensions
                .iter()
                .filter(|factory| factory.is_enabled())
                .map(|factory| factory.create()),
            self.env.clone(),
            session_data,
        )
    }

    fn introspection_only(&self, env: &QueryEnv) -> bool {
        self.env.registry.introspection_mode == IntrospectionMode::IntrospectionOnly
            || env.introspection_mode == IntrospectionMode::IntrospectionOnly
    }

    async fn execute_once(&self, env: &QueryEnv, execute_data: Option<&Data>) -> Response {
        if SCHEMA_ONLY && let Err(err) = schema_only::check(env) {
            return Response::from_request_errors(vec![err]);
        }
        // execute
        let ctx = ContextBase {
            path_node: None,
            is_for_introspection: false,
            item: &env.prepared.operation.node.selection_set,
            schema_env: &self.env,
            query_env: env,
            execute_data,
        };

        let res = match &env.prepared.operation.node.ty {
            OperationType::Query => {
                let root = if SCHEMA_ONLY {
                    &schema_only::SchemaRoot
                } else {
                    &*self.query
                };
                resolve_root(&ctx, root, Root::Query).await
            }
            OperationType::Mutation => {
                let root = if self.introspection_only(env) {
                    &EmptyMutation
                } else {
                    &*self.mutation
                };
                resolve_root(&ctx, root, Root::Mutation).await
            }
            OperationType::Subscription => return no_stream(),
        };

        let mut resp = match res {
            Ok(value) => Response::new(value),
            Err(err) => Response::from_errors(vec![err]),
        }
        .http_headers(env.take_http_headers());

        env.finish(&mut resp);
        resp
    }

    // The futures below are boxed here, not where they are awaited: the crate
    // that turns a future into a `dyn Future` is the one that compiles it.

    fn execute(&self, mut request: Request) -> BoxFuture<'_, Response> {
        let format = request.response_format;
        Box::pin(async move {
            let hooks = self.extensions.iter().any(|factory| factory.is_enabled());
            let response = if !hooks {
                OwnRules {
                    future: self.answer(None, &mut request),
                }
                .await
            } else {
                OwnRules {
                    future: self.answer_with_hooks(&mut request),
                }
                .await
            };
            let mut response = complete(response, format, self.error_mapper.as_ref());
            response.condition = std::mem::take(&mut request.condition);
            response
        })
    }

    fn answer_with_hooks<'a>(&'a self, request: &'a mut Request) -> BoxFuture<'a, Response> {
        Box::pin(async move {
            let extensions = self.create_extensions(Default::default());
            let answer = self.answer(Some(&extensions), request);
            futures_util::pin_mut!(answer);
            extensions.request(&mut answer).await
        })
    }

    /// `extensions` are those of the request, if the schema has any.
    #[expect(
        clippy::manual_async_fn,
        reason = "an `async fn` keeps its arguments twice. With this and the other one written so, the future of a request grows from 496 to 592 bytes"
    )]
    fn answer<'a>(
        &'a self,
        extensions: Option<&'a Extensions>,
        request: &'a mut Request,
    ) -> impl Future<Output = Response> + Send + 'a {
        async move {
            let prepared = prepare_request(
                match extensions {
                    Some(extensions) => extensions.clone(),
                    None => Extensions::new([], self.env.clone(), Default::default()),
                },
                request,
                &self.env.registry,
                &self.checks,
            );
            let (env, cache_control) = match prepared.await {
                Ok(prepared) => prepared,
                Err(refusal) => return refusal.into_response(),
            };
            let env = &env;
            let execute = move |execute_data: Option<Data>| async move {
                self.execute_once(env, execute_data.as_ref())
                    .await
                    .cache_control(cache_control)
            };
            env.extensions
                .execute(env.prepared.name.as_deref(), execute)
                .await
        }
    }

    fn execute_batch(&self, batch_request: BatchRequest) -> BoxFuture<'_, BatchResponse> {
        Box::pin(async move {
            match batch_request {
                BatchRequest::Single(request) => BatchResponse::Single(self.execute(request).await),
                BatchRequest::Batch(requests) => {
                    let requests = share_limits(requests).map(|request| self.execute(request));
                    // Of one poll, so that they share the batches of a loader.
                    let future = FuturesOrdered::from_iter(requests).collect();
                    BatchResponse::Batch(OwnRules { future }.await)
                }
            }
        })
    }

    fn start_stream(
        self: Arc<Self>,
        request: Request,
        session_data: Arc<Data>,
    ) -> BoxStream<'static, Response> {
        let format = request.response_format;
        let session_data = SharedData::from(session_data);
        let extensions = self.create_extensions(session_data);

        let stream = self.clone().responses(extensions.clone(), request);
        OwnRulesStream(extensions.subscribe(stream))
            .map(move |response| complete(response, format, self.error_mapper.as_ref()))
            .boxed()
    }

    /// The responses to a request, before the hooks around all of them.
    #[cfg(feature = "resolvers")]
    fn responses(
        self: Arc<Self>,
        extensions: Extensions,
        mut request: Request,
    ) -> BoxStream<'static, Response> {
        let begin = async move {
            let prepared =
                prepare_request(extensions, &mut request, &self.env.registry, &self.checks);
            let (env, cache_control) = match prepared.await {
                Ok(prepared) => prepared,
                Err(refusal) => return Begun::Answered(refusal.into_response()),
            };

            if env.prepared.operation.node.ty != OperationType::Subscription {
                let (env, schema) = (&env, &self);
                let execute = move |execute_data: Option<Data>| async move {
                    schema
                        .execute_once(env, execute_data.as_ref())
                        .await
                        .cache_control(cache_control)
                };
                let response = env
                    .extensions
                    .execute(env.prepared.name.as_deref(), execute);
                return Begun::Answered(response.await.cache_control(cache_control));
            }

            if self.introspection_only(&env) || self.subscription.is_empty() {
                let err = ServerError::coded(
                    ErrorCode::OperationNotSupported,
                    "Schema is not configured for subscription.",
                    None,
                );
                return Begun::Answered(Response::from_request_errors(vec![err]));
            }
            Begun::Subscribed(
                asynk_strim::stream_fn(|yielder| async move {
                    run_subscription(&self.env, &env, &*self.subscription, yielder).await;
                })
                .boxed(),
            )
        };
        Responses::Beginning(Box::pin(begin)).boxed()
    }

    /// The same where nothing is subscribed to.
    #[cfg(not(feature = "resolvers"))]
    fn responses(
        self: Arc<Self>,
        extensions: Extensions,
        mut request: Request,
    ) -> BoxStream<'static, Response> {
        futures_util::stream::once(
            async move { self.answer(Some(&extensions), &mut request).await },
        )
        .boxed()
    }
}

/// The response to a subscription where there can only be one response.
pub(crate) fn no_stream() -> Response {
    Response::from_request_errors(vec![ServerError::coded(
        ErrorCode::OperationNotSupported,
        "Subscriptions are not supported on this transport.",
        None,
    )])
}

/// The last thing that is done with a response before a transport gets it.
pub(crate) fn complete(
    mut response: Response,
    format: ResponseFormat,
    error_mapper: Option<&ErrorMapper>,
) -> Response {
    if let Some(error_mapper) = error_mapper {
        response.errors = response.errors.into_iter().map(error_mapper).collect();
    }
    response.format(format)
}

/// Why a request is not executed.
pub(crate) enum Refusal {
    Errors(Vec<ServerError>),
    /// It is no query, and came with `GET`.
    NeedsPost,
    PersistedQuery(PersistedQueryError),
}

impl Refusal {
    pub(crate) fn into_response(self) -> Response {
        match self {
            Self::Errors(errors) => Response::from_request_errors(errors),
            Self::NeedsPost => Response::needs_post(),
            Self::PersistedQuery(error) => error.into_response(),
        }
    }
}

impl From<Vec<ServerError>> for Refusal {
    fn from(errors: Vec<ServerError>) -> Self {
        Self::Errors(errors)
    }
}

impl From<ServerError> for Refusal {
    fn from(error: ServerError) -> Self {
        Self::Errors(vec![error])
    }
}

/// Checks the variables of a request against the types that the operation declares
/// for them, whether or not it uses them.
///
/// This is the only place that does, so what uses a variable does not have to check
/// its value again.
fn check_variables(
    registry: &Registry,
    document: &ExecutableDocument,
    definitions: &[Positioned<VariableDefinition>],
    variables: &Variables,
    values: Values<'_>,
) -> ServerResult<()> {
    for definition in definitions {
        let VariableDefinition {
            name,
            var_type,
            default_value,
            ..
        } = &definition.node;
        let (name, ty) = (&name.node, &var_type.node);
        let (message, path, extensions) = match variables.get(name) {
            None if ty.nullable || default_value.is_some() => continue,
            None => (
                format!(
                    "Variable \"${}\" of the required type \"{}\" was not provided.",
                    crate::echo(name),
                    crate::echo(ty)
                ),
                Vec::new(),
                ErrorExtensionValues::default(),
            ),
            Some(Value::Null) if ty.nullable => continue,
            Some(Value::Null) => (
                format!(
                    "Variable \"${}\" of the type \"{}\" must not be null.",
                    crate::echo(name),
                    crate::echo(ty)
                ),
                Vec::new(),
                ErrorExtensionValues::default(),
            ),
            Some(value) => {
                // The value is not null, so whether it may be makes no difference.
                let list;
                let ty = match &ty.base {
                    BaseType::Named(name) => name.as_str(),
                    base @ BaseType::List(_) => {
                        list = base.to_string();
                        list.as_str()
                    }
                };
                // Without all rules of validation the type may not be there. Then
                // no argument can take the variable.
                if !registry
                    .types
                    .contains_key(MetaTypeName::concrete_typename(ty))
                {
                    continue;
                }
                let root = QueryPathNode {
                    parent: None,
                    segment: QueryPathSegment::Name(name),
                };
                let input = Input::Variable(value);
                match is_valid_input_value(registry, None, values, ty, input, root) {
                    Some(mut invalid) => {
                        if registry.is_secret_variable(document, name) {
                            invalid.hide_value();
                        }
                        (
                            format!("Invalid value for variable {invalid}"),
                            // Without the variable itself.
                            invalid.path.into_iter().skip(1).collect(),
                            invalid.extensions,
                        )
                    }
                    None if values.is_used_up() => return Err(values.error(Some(definition.pos))),
                    None => continue,
                }
            }
        };
        let err = ServerError::coded(ErrorCode::BadUserInput, message, Some(definition.pos))
            .with_extensions(extensions)
            .with_extension("variable", name.to_string())
            .with_extension("path", Value::List(path));
        return Err(err);
    }
    Ok(())
}

impl Request {
    /// Has a step count the input values it reads, with those of the batch if the
    /// request is in one.
    fn count_values<T>(&self, checks: &Checks, step: impl FnOnce(Values<'_>) -> T) -> T {
        let own = Spent::default();
        let spent = self.batch.as_deref().unwrap_or(&own);
        let (batched, single) = match self.batch {
            Some(_) => (Some(&self.variables), None),
            None => (None, Some(&self.variables)),
        };
        spent.add_own_values(self.query_bytes, batched);
        step(Values::new(spent, checks.limits.input_values, single))
    }
}

/// Calls a function that is not needed again. If it were called where it is, an
/// `async` block would keep room for it.
fn call<T>(f: impl FnOnce() -> T) -> T {
    f()
}

/// The future of a request has this one in it, so it holds little: the request stays
/// where it is, and there is only a pointer to what an extension or a store does.
#[expect(
    clippy::manual_async_fn,
    reason = "an `async fn` keeps its arguments twice. With this and the other one written so, the future of a request grows from 496 to 592 bytes"
)]
pub(crate) fn prepare_request<'a>(
    mut extensions: Extensions,
    request: &'a mut Request,
    registry: &'a Registry,
    checks: &'a Checks,
) -> impl Future<Output = Result<(QueryEnv, CacheControl), Refusal>> + Send + 'a {
    async move {
        if !extensions.is_empty() {
            extensions.prepare_request(request).await?;
        }
        // Later the cache may have the text.
        request.query_bytes = u32::try_from(request.query.len()).unwrap_or(u32::MAX);
        let origin = match checks.persisted.origin(
            request,
            // Taken again below, as it would stay in the future otherwise.
            checks.documents.as_ref(),
            &extensions,
        ) {
            Lookup::Done(origin) => origin,
            #[cfg(feature = "persisted-queries")]
            Lookup::Store(origin) => origin.await,
        }
        .map_err(Refusal::PersistedQuery)?;
        if request.query.is_empty()
            && request.parsed_query.is_none()
            && matches!(origin, Origin::Text)
            && !request.extensions.is_empty()
        {
            let err = ServerError::coded(ErrorCode::BadRequest, "The request has no query.", None);
            return Err(err.into());
        }
        extensions.attach_query_data(SharedData::from(std::mem::take(&mut request.data)));

        // A document that is there already says nothing about the query text.
        let documents = checks
            .documents
            .as_ref()
            .filter(|_| request.parsed_query.is_none());
        let known = match &origin {
            Origin::Text => documents.and_then(|documents| documents.get(&request.query)),
            #[cfg(feature = "persisted-queries")]
            Origin::Known(known) => Some(known.clone()),
            #[cfg(feature = "persisted-queries")]
            Origin::New { .. } => None,
        };
        // What to remember if this one turns out valid.
        let mut parsed = None;

        let parsed_query = request.parsed_query.take();
        let parse = || {
            if let Some(known) = &known {
                return Ok(known.document.clone());
            }
            let document = match parsed_query {
                Some(document) => document,
                None => Arc::new(parse_query(&request.query)?),
            };
            if documents.is_some() {
                parsed = Some(document.clone());
            }
            Ok(document)
        };
        let document = if extensions.is_empty() {
            call(parse)?
        } else {
            extensions
                .parse_query(&request.query, &request.variables, parse)
                .await?
        };

        // An extension may have put another document in its place. That one says
        // nothing about the query text, and nothing is known about it.
        let known = known.filter(|known| Arc::ptr_eq(&known.document, &document));
        let parsed = parsed.filter(|parsed| Arc::ptr_eq(parsed, &document));

        // Boxed, as most requests have no such error.
        let variables_checked = call(|| {
            let operation = selected_operation(&document, request.operation_name.as_deref());
            let definitions =
                operation.map_or(&[][..], |operation| &operation.node.variable_definitions);
            request
                .count_values(checks, |values| {
                    check_variables(registry, &document, definitions, &request.variables, values)
                })
                .map_err(Box::new)
        });

        // check rules
        // What to look for in the variables of one that passed.
        let mut passed = None;
        let validate = || {
            let result = request.count_values(checks, |values| {
                check_rules(
                    registry,
                    &document,
                    // Wrong ones say nothing about the document, whose errors go first.
                    variables_checked.is_ok().then_some(&request.variables),
                    request.operation_name.as_deref(),
                    checks,
                    known.as_deref(),
                    values,
                )
            });
            passed = result.as_ref().ok().map(|checked| checked.misfits);
            if passed.is_some()
                && let Err(err) = &variables_checked
            {
                return Err(vec![(**err).clone()]);
            }
            result.map(|checked| checked.costs)
        };
        let costs = if extensions.is_empty() {
            call(validate)
        } else {
            extensions.validation(validate).await
        }?;
        if let Some(batch) = &request.batch {
            batch.add_selections(costs.selections, checks.limits.selections)?;
        }
        let cache_control = costs.cache_control;
        let mut keep = None;
        let known = if known.is_none()
            && let Some(documents) = documents
            && let Some(parsed) = parsed
            // An extension may also have answered without running the rules.
            && let Some(misfits) = passed
        {
            let query = std::mem::take(&mut request.query);
            let passed = Passed {
                document: parsed,
                misfits,
            };
            let (known, store) =
                checks
                    .persisted
                    .remember(origin, query, passed, documents, &extensions);
            keep = store;
            Some(known)
        } else {
            known
        };
        if let Some(keep) = keep {
            keep.await;
        }

        variables_checked.map_err(|err| *err)?;
        let operation_name = request.operation_name.as_deref();
        let prepared = match known {
            Some(known) => known.prepare(operation_name, &request.variables),
            None => PreparedOperation::new(
                Arc::unwrap_or_clone(document),
                operation_name,
                Some(&request.variables),
            )
            .map(Prepared::once),
        }?;
        if request.queries_only && prepared.operation.node.ty != OperationType::Query {
            return Err(Refusal::NeedsPost);
        }

        let answer = Answer::default();
        let spent = request.batch.as_deref().unwrap_or(&answer.spent);
        let batched = request.batch.is_some().then_some(&request.variables);
        spent.add_own_values(request.query_bytes, batched);
        let env = QueryEnvInner {
            extensions,
            variables: std::mem::take(&mut request.variables),
            prepared,
            uploads: std::mem::take(&mut request.uploads),
            http_headers: Default::default(),
            introspection_mode: request.introspection_mode,
            max_errors: checks.limits.execution_errors,
            max_values: checks.limits.input_values,
            answer,
            batch: request.batch.take(),
        };
        Ok((QueryEnv::new(env), cache_control))
    }
}

/// Resolves one of the root objects, whose fields are those of the operation.
async fn resolve_root(
    ctx: &ContextSelectionSet<'_>,
    root: &dyn Output,
    which: Root,
) -> ServerResult<Value> {
    let view = root.view();
    match view.as_object() {
        Some(object) => resolve_object(ctx, object, Some(which)).await,
        None => Err(ServerError::coded(
            ErrorCode::InternalServerError,
            "A root is not an object.",
            None,
        )),
    }
}
