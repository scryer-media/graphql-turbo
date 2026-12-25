use std::{
    any::{Any, TypeId},
    borrow::Cow,
    marker::PhantomData,
    ops::Deref,
    sync::Arc,
};

use futures_util::{
    future::BoxFuture,
    stream::{self, BoxStream, FuturesOrdered, StreamExt},
};
use graphql_turbo_parser::types::{BaseType, ExecutableDocument};

#[cfg(feature = "persisted-queries")]
use crate::persisted_queries::{LoadError, PersistedQueries, PersistedQueryManifest};
use crate::{
    BatchRequest, BatchResponse, CacheControl, ContextBase, EmptyMutation, EmptySubscription,
    ErrorCode, Executor, InputType, ObjectType, OutputType, QueryEnv, QueryPathSegment, Request,
    Response, ServerError, ServerResult, SubscriptionType, Value, Variables,
    context::{Data, QueryEnvInner, QueryPathNode, SharedData},
    custom_directive::CustomDirectiveFactory,
    document_cache::{
        DocumentCache, DocumentCacheOptions, Prepared, PreparedOperation, variable_definitions,
    },
    extensions::{ExtensionFactory, Extensions},
    hash::{HashMap, HashSet},
    http::ResponseFormat,
    parser::{
        Positioned, parse_query,
        types::{OperationType, Selection, SelectionSet, VariableDefinition},
    },
    persisted_queries::{Lookup, Origin, Persisted, PersistedQueryError},
    registry::{MetaTypeName, Registry, SDLExportOptions},
    resolver_utils::resolve_container_dyn,
    subscription::{RootSubscription, collect_subscription_streams},
    types::{MutationRoot, QueryRoot, RootObject},
    validation::{MAX_ERRORS, ValidationMode, check_rules, is_valid_input_value},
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
    query: Box<dyn RootObject>,
    mutation: Box<dyn RootObject>,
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
    pub(crate) complexity: Option<usize>,
    pub(crate) depth: Option<usize>,
    pub(crate) recursive_depth: usize,
    pub(crate) max_directives: Option<usize>,
    pub(crate) max_aliases: Option<usize>,
    pub(crate) max_errors: usize,
    pub(crate) documents: Option<DocumentCache>,
    pub(crate) persisted: Persisted,
}

impl Default for Checks {
    fn default() -> Self {
        Self {
            validation_mode: ValidationMode::Strict,
            complexity: None,
            depth: None,
            recursive_depth: 32,
            max_directives: None,
            max_aliases: None,
            max_errors: MAX_ERRORS,
            documents: None,
            persisted: Persisted::default(),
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

    /// Checks the limits that do not depend on the types.
    pub(crate) fn limits(&self, document: &ExecutableDocument) -> ServerResult<()> {
        check_recursive_depth(document, self.recursive_depth)?;
        if let Some(max_directives) = self.max_directives {
            check_max_directives(document, max_directives)?;
        }
        if let Some(max_aliases) = self.max_aliases {
            check_alias_count(document, max_aliases)?;
        }
        Ok(())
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
        self.parts.checks.complexity = Some(complexity);
        self
    }

    /// Set the maximum amount of aliases a query can have. By default, there is
    /// no limit.
    #[must_use]
    pub fn limit_aliases(mut self, max_aliases: usize) -> Self {
        self.parts.checks.max_aliases = Some(max_aliases);
        self
    }

    /// Remember the documents of the last different queries that passed
    /// validation, so that the same query text is not parsed and checked against
    /// the schema again.
    ///
    /// The limits, and the rule that checks the values of variables, still run
    /// for every request. An [`Extension`](crate::extensions::Extension) still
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
    ///     .finish();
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
        self.parts.checks.depth = Some(depth);
        self
    }

    /// Set the maximum recursive depth a query can have. (default: 32)
    ///
    /// If the value is too large, stack overflow may occur, usually `32` is
    /// enough.
    #[must_use]
    pub fn limit_recursive_depth(mut self, depth: usize) -> Self {
        self.parts.checks.recursive_depth = depth;
        self
    }

    /// Set the maximum number of directives on a single field. (default: no
    /// limit)
    pub fn limit_directives(mut self, max_directives: usize) -> Self {
        self.parts.checks.max_directives = Some(max_directives);
        self
    }

    /// Set the maximum number of validation errors in a response. (default: 100)
    ///
    /// The validation stops at the next one, and an error with the code
    /// [`ErrorCode::TooManyValidationErrors`](crate::ErrorCode::TooManyValidationErrors)
    /// comes after the others.
    #[must_use]
    pub fn limit_validation_errors(mut self, max_errors: usize) -> Self {
        self.parts.checks.max_errors = max_errors;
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
    ///     .finish();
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
    ///     .extension(extensions::Logger)
    ///     .finish();
    /// ```
    #[must_use]
    pub fn extension(mut self, extension: impl ExtensionFactory) -> Self {
        self.parts.extensions.push(Box::new(extension));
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
    /// # Panics
    ///
    /// Panics if the directive with the same name is already registered.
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
            panic!("Directive `{}` already exists", name);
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
    pub fn finish(self) -> Schema<Query, Mutation, Subscription> {
        Schema(self.parts.finish(), PhantomData)
    }
}

impl Parts {
    fn new(
        query: Box<dyn RootObject>,
        mutation: Box<dyn RootObject>,
        subscription: Box<dyn RootSubscription>,
        registry: Registry,
    ) -> Box<Self> {
        Box::new(Parts {
            query,
            mutation,
            subscription,
            registry,
            data: Default::default(),
            checks: Checks::default(),
            error_mapper: None,
            extensions: Default::default(),
            custom_directives: Default::default(),
        })
    }

    fn finish(mut self: Box<Self>) -> Arc<SchemaInner> {
        // federation
        if self.registry.enable_federation || self.registry.has_entities() {
            self.registry.create_federation_types();
        }

        Arc::new(SchemaInner {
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
        })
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
    query: Box<dyn RootObject>,
    mutation: Box<dyn RootObject>,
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

impl<Query, Mutation, Subscription> Default for Schema<Query, Mutation, Subscription>
where
    Query: Default + ObjectType + 'static,
    Mutation: Default + ObjectType + 'static,
    Subscription: Default + SubscriptionType + 'static,
{
    fn default() -> Self {
        Schema::new(
            Query::default(),
            Mutation::default(),
            Subscription::default(),
        )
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
        Self::build_with_ignore_name_conflicts(query, mutation, subscription, [] as [&str; 0])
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
        let registry =
            Self::create_registry(ignore_name_conflicts.into_iter().map(Into::into).collect());
        SchemaBuilder {
            parts: Parts::new(
                Box::new(query),
                Box::new(mutation),
                Box::new(subscription),
                registry,
            ),
            roots: PhantomData,
        }
    }

    pub(crate) fn create_registry(ignore_name_conflicts: HashSet<String>) -> Registry {
        create_registry(
            RootType {
                name: Query::type_name(),
                create: Query::create_type_info,
            },
            (!Mutation::is_empty()).then(|| RootType {
                name: Mutation::type_name(),
                create: Mutation::create_type_info,
            }),
            (!Subscription::is_empty()).then(|| RootType {
                name: Subscription::type_name(),
                create: Subscription::create_type_info,
            }),
            ignore_name_conflicts,
        )
    }

    /// Create a schema
    pub fn new(
        query: Query,
        mutation: Mutation,
        subscription: Subscription,
    ) -> Schema<Query, Mutation, Subscription> {
        Self::build(query, mutation, subscription).finish()
    }

    #[inline]
    #[allow(unused)]
    pub(crate) fn registry(&self) -> &Registry {
        &self.0.env.registry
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
        self.0.execute_stream(request.into(), session_data)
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
            .execute_stream(request, session_data.unwrap_or_default())
    }
}

/// The name of a root, and what registers it.
struct RootType {
    name: Cow<'static, str>,
    create: fn(&mut Registry) -> String,
}

fn create_registry(
    query: RootType,
    mutation: Option<RootType>,
    subscription: Option<RootType>,
    ignore_name_conflicts: HashSet<String>,
) -> Registry {
    let name = |root: &RootType| root.name.to_string();
    let mut registry = Registry {
        types: Default::default(),
        directives: Default::default(),
        implements: Default::default(),
        query_type: name(&query),
        mutation_type: mutation.as_ref().map(name),
        subscription_type: subscription.as_ref().map(name),
        introspection_mode: IntrospectionMode::Enabled,
        enable_federation: false,
        federation_subscription: false,
        ignore_name_conflicts,
        enable_suggestions: true,
    };
    registry.add_system_types();

    (query.create)(&mut registry);
    registry.create_introspection_types();
    for root in [mutation, subscription].into_iter().flatten() {
        (root.create)(&mut registry);
    }

    registry.remove_unused_types();
    registry
}

impl SchemaInner {
    fn create_extensions(&self, session_data: SharedData) -> Extensions {
        Extensions::new(
            self.extensions.iter().map(|f| f.create()),
            self.env.clone(),
            session_data,
        )
    }

    fn introspection_only(&self, env: &QueryEnv) -> bool {
        self.env.registry.introspection_mode == IntrospectionMode::IntrospectionOnly
            || env.introspection_mode == IntrospectionMode::IntrospectionOnly
    }

    async fn execute_once(&self, env: &QueryEnv, execute_data: Option<&Data>) -> Response {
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
                resolve_container_dyn(&ctx, &QueryRoot(&*self.query), true).await
            }
            OperationType::Mutation => {
                let root = if self.introspection_only(env) {
                    &EmptyMutation
                } else {
                    &*self.mutation
                };
                resolve_container_dyn(&ctx, &MutationRoot(root), false).await
            }
            OperationType::Subscription => return no_stream(),
        };

        let mut resp = match res {
            Ok(value) => Response::new(value),
            Err(err) => Response::from_errors(vec![err]),
        }
        .http_headers(env.take_http_headers());

        resp.errors
            .extend(std::mem::take(&mut *env.errors.lock().unwrap()));
        resp
    }

    // The futures below are boxed here, not where they are awaited: the crate
    // that turns a future into a `dyn Future` is the one that compiles it.

    fn execute(&self, mut request: Request) -> BoxFuture<'_, Response> {
        let format = request.response_format;
        Box::pin(async move {
            let response = if self.extensions.is_empty() {
                self.answer(None, &mut request).await
            } else {
                self.answer_with_hooks(&mut request).await
            };
            complete(response, format, self.error_mapper.as_ref())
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
    fn answer<'a>(
        &'a self,
        extensions: Option<&'a Extensions>,
        request: &'a mut Request,
    ) -> impl Future<Output = Response> + Send + 'a {
        async move {
            let prepared = prepare_request(
                match extensions {
                    Some(extensions) => extensions.clone(),
                    None => self.create_extensions(Default::default()),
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
                BatchRequest::Batch(requests) => BatchResponse::Batch(
                    FuturesOrdered::from_iter(
                        requests.into_iter().map(|request| self.execute(request)),
                    )
                    .collect()
                    .await,
                ),
            }
        })
    }

    fn execute_stream(
        self: &Arc<Self>,
        mut request: Request,
        session_data: Arc<Data>,
    ) -> BoxStream<'static, Response> {
        let schema = self.clone();
        let format = request.response_format;
        let session_data = SharedData::from(session_data);
        let extensions = self.create_extensions(session_data);

        let stream = futures_util::stream::StreamExt::boxed({
            let extensions = extensions.clone();
            asynk_strim::stream_fn(|mut yielder| async move {
                let prepared = prepare_request(
                    extensions,
                    &mut request,
                    &schema.env.registry,
                    &schema.checks,
                );
                let (env, cache_control) = match prepared.await {
                    Ok(prepared) => prepared,
                    Err(refusal) => {
                        yielder.yield_item(refusal.into_response()).await;
                        return;
                    }
                };

                if env.prepared.operation.node.ty != OperationType::Subscription {
                    let (env, schema) = (&env, &schema);
                    let f = move |execute_data: Option<Data>| async move {
                        schema
                            .execute_once(env, execute_data.as_ref())
                            .await
                            .cache_control(cache_control)
                    };
                    yielder
                        .yield_item(
                            env.extensions
                                .execute(env.prepared.name.as_deref(), f)
                                .await
                                .cache_control(cache_control),
                        )
                        .await;
                    return;
                }

                let ctx = env.create_context(
                    &schema.env,
                    None,
                    &env.prepared.operation.node.selection_set,
                    None,
                );

                let root = if schema.introspection_only(&env) {
                    &EmptySubscription
                } else {
                    &*schema.subscription
                };
                let mut stream = stream::select_all(collect_subscription_streams(&ctx, root));
                while let Some(resp) = stream.next().await {
                    yielder.yield_item(resp).await;
                }
            })
        });
        let schema = self.clone();
        extensions
            .subscribe(stream)
            .map(move |response| complete(response, format, schema.error_mapper.as_ref()))
            .boxed()
    }
}

// The checks below follow fragment spreads. Each remembers what it found in a
// fragment: spreads that lead to the same one can multiply with every fragment on
// the way, so to go every way takes exponential time.

fn check_max_directives(doc: &ExecutableDocument, max_directives: usize) -> ServerResult<()> {
    fn check_selection_set<'a>(
        doc: &'a ExecutableDocument,
        selection_set: &'a Positioned<SelectionSet>,
        limit_directives: usize,
        // The fragments that were gone into.
        seen: &mut HashSet<&'a str>,
    ) -> ServerResult<()> {
        for selection in &selection_set.node.items {
            match &selection.node {
                Selection::Field(field) => {
                    if field.node.directives.len() > limit_directives {
                        return Err(ServerError::coded(
                            ErrorCode::DirectiveLimitExceeded,
                            format!(
                                "The number of directives on the field `{}` cannot be greater than `{}`",
                                crate::echo(&field.node.name.node), limit_directives
                            ),
                            Some(field.pos),
                        )
                        .with_limit(limit_directives, Some(field.node.directives.len())));
                    }
                    check_selection_set(doc, &field.node.selection_set, limit_directives, seen)?;
                }
                Selection::FragmentSpread(fragment_spread) => {
                    let name = &fragment_spread.node.fragment_name.node;
                    if let Some(fragment) = doc.fragments.get(name)
                        && seen.insert(name)
                    {
                        check_selection_set(
                            doc,
                            &fragment.node.selection_set,
                            limit_directives,
                            seen,
                        )?;
                    }
                }
                Selection::InlineFragment(inline_fragment) => {
                    check_selection_set(
                        doc,
                        &inline_fragment.node.selection_set,
                        limit_directives,
                        seen,
                    )?;
                }
            }
        }

        Ok(())
    }

    let mut seen = HashSet::default();
    for (_, operation) in doc.operations.iter() {
        check_selection_set(
            doc,
            &operation.node.selection_set,
            max_directives,
            &mut seen,
        )?;
    }

    Ok(())
}

fn check_alias_count(doc: &ExecutableDocument, max_aliases: usize) -> ServerResult<()> {
    fn check_selection_set<'a>(
        doc: &'a ExecutableDocument,
        selection_set: &'a Positioned<SelectionSet>,
        current_aliases: &mut usize,
        max_aliases: usize,
        // The aliases in each fragment, with those in the fragments it spreads.
        counts: &mut HashMap<&'a str, usize>,
    ) -> ServerResult<()> {
        for selection in &selection_set.node.items {
            match &selection.node {
                Selection::Field(field) => {
                    if field.node.alias.is_some() {
                        *current_aliases += 1;
                    }
                    if !field.node.selection_set.node.items.is_empty() {
                        check_selection_set(
                            doc,
                            &field.node.selection_set,
                            current_aliases,
                            max_aliases,
                            counts,
                        )?;
                    }
                }
                Selection::FragmentSpread(fragment_spread) => {
                    let name = &fragment_spread.node.fragment_name.node;
                    if let Some(fragment) = doc.fragments.get(name) {
                        let before = *current_aliases;
                        match counts
                            .get(name.as_str())
                            .and_then(|count| before.checked_add(*count))
                            .filter(|after| *after <= max_aliases)
                        {
                            Some(after) => *current_aliases = after,
                            // Also when it does not fit, for where that is.
                            None => {
                                check_selection_set(
                                    doc,
                                    &fragment.node.selection_set,
                                    current_aliases,
                                    max_aliases,
                                    counts,
                                )?;
                                counts.insert(name, *current_aliases - before);
                            }
                        }
                    }
                }
                Selection::InlineFragment(inline_fragment) => {
                    check_selection_set(
                        doc,
                        &inline_fragment.node.selection_set,
                        current_aliases,
                        max_aliases,
                        counts,
                    )?;
                }
            }

            if *current_aliases > max_aliases {
                return Err(ServerError::coded(
                    ErrorCode::AliasLimitExceeded,
                    format!(
                        "The amount of aliases of the query cannot be greater than `{}`",
                        max_aliases
                    ),
                    Some(selection_set.pos),
                )
                .with_limit(max_aliases, None));
            }
        }

        Ok(())
    }

    let mut current_aliases = 0;
    let mut counts = HashMap::default();
    for (_, operation) in doc.operations.iter() {
        check_selection_set(
            doc,
            &operation.node.selection_set,
            &mut current_aliases,
            max_aliases,
            &mut counts,
        )?;
    }

    Ok(())
}

fn check_recursive_depth(doc: &ExecutableDocument, max_depth: usize) -> ServerResult<()> {
    /// Returns how many levels are under the selection set.
    fn check_selection_set<'a>(
        doc: &'a ExecutableDocument,
        selection_set: &'a Positioned<SelectionSet>,
        current_depth: usize,
        max_depth: usize,
        // What this returned for each fragment.
        levels: &mut HashMap<&'a str, usize>,
    ) -> ServerResult<usize> {
        if current_depth > max_depth {
            return Err(ServerError::coded(
                ErrorCode::RecursionLimitExceeded,
                format!(
                    "The recursion depth of the query cannot be greater than `{}`",
                    max_depth
                ),
                Some(selection_set.pos),
            )
            .with_limit(max_depth, None));
        }

        let mut deepest = 0;
        for selection in &selection_set.node.items {
            let (inner, fragment) = match &selection.node {
                Selection::Field(field) => {
                    if field.node.selection_set.node.items.is_empty() {
                        continue;
                    }
                    (&field.node.selection_set, None)
                }
                Selection::FragmentSpread(fragment_spread) => {
                    let name = &fragment_spread.node.fragment_name.node;
                    let Some(fragment) = doc.fragments.get(name) else {
                        continue;
                    };
                    (&fragment.node.selection_set, Some(name.as_str()))
                }
                Selection::InlineFragment(inline_fragment) => {
                    (&inline_fragment.node.selection_set, None)
                }
            };
            let known = fragment
                .and_then(|name| levels.get(name).copied())
                .filter(|under| current_depth + 1 + under <= max_depth);
            let under = match known {
                Some(under) => under,
                // Also when it is too deep here, for where that is.
                None => check_selection_set(doc, inner, current_depth + 1, max_depth, levels)?,
            };
            if let Some(name) = fragment {
                levels.insert(name, under);
            }
            deepest = deepest.max(under + 1);
        }

        Ok(deepest)
    }

    let mut levels = HashMap::default();
    for (_, operation) in doc.operations.iter() {
        check_selection_set(
            doc,
            &operation.node.selection_set,
            0,
            max_depth,
            &mut levels,
        )?;
    }

    Ok(())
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
    definitions: &[Positioned<VariableDefinition>],
    variables: &Variables,
) -> ServerResult<()> {
    for definition in definitions {
        let VariableDefinition {
            name,
            var_type,
            default_value,
            ..
        } = &definition.node;
        let (name, ty) = (&name.node, &var_type.node);
        let (message, path) = match variables.get(name) {
            None if ty.nullable || default_value.is_some() => continue,
            None => (
                format!(
                    "Variable \"${}\" of the required type \"{}\" was not provided.",
                    crate::echo(name),
                    crate::echo(ty)
                ),
                Vec::new(),
            ),
            Some(Value::Null) if ty.nullable => continue,
            Some(Value::Null) => (
                format!(
                    "Variable \"${}\" of the type \"{}\" must not be null.",
                    crate::echo(name),
                    crate::echo(ty)
                ),
                Vec::new(),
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
                match is_valid_input_value(registry, ty, value, root) {
                    Some(invalid) => (
                        format!("Invalid value for variable {invalid}"),
                        // Without the variable itself.
                        invalid.path.into_iter().skip(1).collect(),
                    ),
                    None => continue,
                }
            }
        };
        let err = ServerError::coded(ErrorCode::BadUserInput, message, Some(definition.pos))
            .with_extension("variable", name.to_string())
            .with_extension("path", Value::List(path));
        return Err(err);
    }
    Ok(())
}

/// Calls a function that is not needed again. If it were called where it is, an
/// `async` block would keep room for it.
fn call<T>(f: impl FnOnce() -> T) -> T {
    f()
}

/// The future of a request has this one in it, so it holds little: the request stays
/// where it is, and there is only a pointer to what an extension or a store does.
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
        let documents = checks.documents.as_ref();
        let origin = match checks.persisted.origin(request, documents, &extensions) {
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
        let documents = documents.filter(|_| request.parsed_query.is_none());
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
            checks.limits(&document)?;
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
        let variables_checked = check_variables(
            registry,
            variable_definitions(&document, request.operation_name.as_deref()),
            &request.variables,
        )
        .map_err(Box::new);

        // check rules
        let mut passed = false;
        let validate = || {
            let result = check_rules(
                registry,
                &document,
                // Wrong ones say nothing about the document, whose errors go first.
                variables_checked.is_ok().then_some(&request.variables),
                request.operation_name.as_deref(),
                checks,
                known.as_deref(),
            );
            passed = result.is_ok();
            if passed && let Err(err) = &variables_checked {
                return Err(vec![(**err).clone()]);
            }
            result
        };
        let cache_control = if extensions.is_empty() {
            call(validate)
        } else {
            extensions.validation(validate).await
        }?
        .cache_control;
        // An extension may also have answered without running the rules.
        let parsed = parsed.filter(|_| passed);
        let mut keep = None;
        let known = if known.is_none()
            && let Some(documents) = documents
            && let Some(parsed) = parsed
        {
            let query = std::mem::take(&mut request.query);
            let (known, store) =
                checks
                    .persisted
                    .remember(origin, query, parsed, documents, &extensions);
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

        let env = QueryEnvInner {
            extensions,
            variables: std::mem::take(&mut request.variables),
            prepared,
            uploads: std::mem::take(&mut request.uploads),
            http_headers: Default::default(),
            introspection_mode: request.introspection_mode,
            errors: Default::default(),
        };
        Ok((QueryEnv::new(env), cache_control))
    }
}

#[cfg(test)]
mod tests {
    use std::{sync::mpsc, thread, time::Duration};

    use super::*;

    /// Each fragment but the last spreads the next one twice, so there are
    /// `2 ^ (length - 1)` ways to the last one.
    fn chain(length: usize, last: &str) -> ExecutableDocument {
        let mut query = "{ ...F1 }".to_string();
        for n in 1..length {
            query += &format!(" fragment F{n} on Query {{ ...F{0} ...F{0} }}", n + 1);
        }
        query += &format!(" fragment F{length} on Query {{ {last} }}");
        parse_query(query).unwrap()
    }

    /// Runs a check that takes no time unless it goes every way.
    fn finishes(
        doc: ExecutableDocument,
        check: fn(&ExecutableDocument) -> ServerResult<()>,
    ) -> ServerResult<()> {
        let (sender, receiver) = mpsc::channel();
        thread::spawn(move || sender.send(check(&doc)));
        receiver
            .recv_timeout(Duration::from_secs(60))
            .expect("the check to finish")
    }

    #[test]
    fn recursive_depth_of_chained_fragments() {
        let check = |doc: &ExecutableDocument| check_recursive_depth(doc, 40);
        assert!(finishes(chain(40, "a"), check).is_ok());
        let err = finishes(chain(40, "a { b }"), check).unwrap_err();
        assert_eq!(
            err.message,
            "The recursion depth of the query cannot be greater than `40`"
        );
    }

    #[test]
    fn directives_of_chained_fragments() {
        let check = |doc: &ExecutableDocument| check_max_directives(doc, 1);
        assert!(finishes(chain(40, "a @x"), check).is_ok());
        let err = finishes(chain(40, "a @x @y"), check).unwrap_err();
        assert_eq!(
            err.message,
            "The number of directives on the field `a` cannot be greater than `1`"
        );
    }

    #[test]
    fn aliases_of_chained_fragments() {
        let check = |doc: &ExecutableDocument| check_alias_count(doc, 1 << 39);
        assert!(finishes(chain(40, "a"), check).is_ok());
        // One alias for each way to the last fragment.
        assert!(finishes(chain(40, "b: a"), check).is_ok());
        let err = finishes(chain(41, "b: a"), check).unwrap_err();
        assert_eq!(
            err.message,
            format!(
                "The amount of aliases of the query cannot be greater than `{}`",
                1_u64 << 39
            )
        );
    }

    #[test]
    fn a_fragment_that_fits_once_may_not_fit_deeper() {
        let doc = parse_query("{ ...F a { b { ...F } } } fragment F on Query { c { d } }").unwrap();
        assert!(check_recursive_depth(&doc, 4).is_ok());
        assert!(check_recursive_depth(&doc, 3).is_err());
    }

    #[test]
    fn an_alias_error_is_where_the_limit_is_passed() {
        let doc = parse_query("{ ...F\n...F }\nfragment F on Query { x: a y: b }").unwrap();
        assert!(check_alias_count(&doc, 4).is_ok());
        let err = check_alias_count(&doc, 3).unwrap_err();
        assert_eq!(err.locations, [doc.fragments["F"].node.selection_set.pos]);
    }
}
