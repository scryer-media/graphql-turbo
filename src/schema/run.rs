// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Runs requests against a schema.

use std::{
    pin::{Pin, pin},
    sync::Arc,
    task::{Context, Poll, ready},
};

use futures_util::{
    future::{BoxFuture, FutureExt},
    stream::{BoxStream, FuturesOrdered, StreamExt},
};

use super::{
    Checks, ErrorMapper, IntrospectionMode, Kind, Schema, SchemaEnvInner, SchemaInner,
    executor_methods,
};
#[cfg(feature = "persisted-queries")]
use crate::persisted_queries::{LoadError, PersistedQueryManifest};
#[cfg(feature = "dynamic-schema")]
use crate::validation::ValidationMode;
use crate::{
    BatchRequest, BatchResponse, CacheControl, ContextBase, ContextSelectionSet, ErrorCode,
    ErrorExtensionValues, Executor, ObjectType, QueryEnv, QueryPathSegment, Request, Response,
    ServerError, ServerResult, SubscriptionType, Value, Variables,
    budget::{Answer, Batch, Counters, Peers, Requested, Step, ValueMeter, Values},
    context::{Data, QueryEnvInner, QueryPathNode, Seldom, SharedData},
    document_cache::{
        KnownDocument, LiveDocuments, Passed, Prepared, PreparedOperation, selected_operation,
    },
    executor::DynExecutor,
    extensions::{Extensions, LimitsUsed},
    http::{ResponseFormat, Statuses},
    int_width::{InputRules, OwnRules, OwnRulesStream},
    parser::{
        Positioned,
        types::{BaseType, ExecutableDocument, OperationType, VariableDefinition},
    },
    persisted_queries::{Lookup, Origin, PersistedQueryError},
    registry::Registry,
    request::{parsed_before, read_document, share_limits},
    resolver_utils::{Root, View, resolve_object},
    response_stream::ResponseStream,
    subscription::{Begun, Responses, run_subscription},
    types::introspection_only,
    validation::{
        Asked, Definitions, InForce, Input, InputCheck, LimitMode, Limits, Misfits, check_rules,
        is_valid_input_value,
    },
};
#[cfg(feature = "dynamic-schema")]
use crate::{
    dynamic::{Named, root_value},
    subscription::RootSubscription,
};
#[cfg(feature = "shared-subscriptions")]
use crate::{shared_subscriptions::NotShared, subscription::check_shared};

impl<Query, Mutation, Subscription> Schema<Query, Mutation, Subscription>
where
    Query: ObjectType + 'static,
    Mutation: ObjectType + 'static,
    Subscription: SubscriptionType + 'static,
{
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
}

impl<Query, Mutation, Subscription> Executor for Schema<Query, Mutation, Subscription>
where
    Query: ObjectType + 'static,
    Mutation: ObjectType + 'static,
    Subscription: SubscriptionType + 'static,
{
    executor_methods!();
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

    fn limit_mode(&self) -> LimitMode {
        self.checks.limit_mode
    }
}

impl SchemaInner {
    #[cfg(feature = "persisted-queries")]
    pub(crate) fn load_persisted_queries(
        &self,
        manifest: PersistedQueryManifest,
    ) -> Result<(), LoadError> {
        let checks = &self.checks;
        // No request marks a list, so it is held to what the schema says.
        let in_force = checks.in_force(&self.env, None);
        checks.persisted.load(manifest, in_force)
    }

    /// Whether subscribers with this request have their answers together.
    #[cfg(feature = "shared-subscriptions")]
    pub(crate) async fn check_shared_subscription(
        &self,
        mut request: Request,
    ) -> Result<(), NotShared> {
        let (schema_env, checks) = (&self.env, &self.checks);
        let extensions = self.create_extensions(SharedData::default());
        let prepared = prepare_request(extensions, &mut request, schema_env, checks, true);
        let (env, _) = OwnRules::new(Box::pin(prepared))
            .await
            .map_err(|refusal| NotShared::Refused(refusal.into_response().errors))?;
        if env.prepared.operation.node.ty != OperationType::Subscription
            || schema_env.registry.subscription_type.is_none()
            || introspection_only(schema_env, &env)
        {
            return Err(NotShared::NoSubscription);
        }
        check_shared(schema_env, &env)
    }

    fn create_extensions(&self, session_data: SharedData) -> Extensions {
        Extensions::new(&self.env.extensions, self.env.clone(), session_data)
    }

    /// The object that a query or a mutation begins with. Fails with the operation if there
    /// is none for it.
    #[inline]
    fn root<'a>(&'a self, env: &'a QueryEnv) -> Result<(Root, View<'a>), OperationType> {
        let registry = &self.env.registry;
        let root = match env.prepared.operation.node.ty {
            OperationType::Query => Root::Query,
            // An extension can let one pass that the checks do not.
            ty @ OperationType::Mutation if registry.mutation_type.is_none() => return Err(ty),
            OperationType::Mutation => Root::Mutation,
            ty @ OperationType::Subscription => return Err(ty),
        };
        let view = match &self.kind {
            Kind::Rust(objects) => match root {
                Root::Query => objects.query.viewed(),
                Root::Mutation => objects.mutation.viewed(),
            },
            #[cfg(feature = "dynamic-schema")]
            Kind::Dynamic => {
                let name = match root {
                    Root::Query => Some(&registry.query_type),
                    Root::Mutation => registry.mutation_type.as_ref(),
                };
                let object = self.env.types.root(name, root_value(env));
                object.map_or(View::null(), View::named)
            }
        };
        Ok((root, view))
    }

    /// What the fields of that object are resolved in.
    #[inline]
    fn root_context<'a>(
        &'a self,
        env: &'a QueryEnv,
        execute_data: Option<&'a Data>,
    ) -> ContextSelectionSet<'a> {
        ContextBase {
            path_node: None,
            is_for_introspection: false,
            item: &env.prepared.operation.node.selection_set,
            schema_env: &self.env,
            query_env: env,
            execute_data,
        }
    }

    async fn execute_once(&self, env: &QueryEnv, execute_data: Option<&Data>) -> Response {
        let (root, view) = match self.root(env) {
            Ok(root) => root,
            Err(ty) => return no_root(ty),
        };
        let ctx = self.root_context(env, execute_data);
        let res = match view.as_object() {
            Some(object) => resolve_object(&ctx, object, Some(root)).await,
            None => Err(no_object()),
        };
        env.response_of(res).http_headers(env.take_http_headers())
    }

    // The futures below are boxed here, not where they are awaited: the crate
    // that turns a future into a `dyn Future` is the one that compiles it.

    pub(crate) fn execute(&self, mut request: Request) -> BoxFuture<'_, Response> {
        request.take_one_response();
        let format = (request.response_format, request.statuses);
        let condition = std::mem::take(&mut request.condition);
        let complete = move |mut response| {
            complete(&mut response, format, self.error_mapper.as_ref());
            response.set_condition(condition);
            response
        };
        // Two boxes and not one, or the future of a request with hooks would have
        // the room of one without.
        if !self
            .env
            .extensions
            .iter()
            .any(|factory| factory.is_enabled())
        {
            let future = self.answer(None, request);
            Box::pin(OwnRules::new(future).map(complete))
        } else {
            let future = self.answer_with_hooks(request);
            Box::pin(OwnRules::new(future).map(complete))
        }
    }

    #[expect(
        clippy::manual_async_fn,
        reason = "the bound says once that the future is `Send`"
    )]
    fn answer_with_hooks(&self, request: Request) -> impl Future<Output = Response> + Send {
        async move {
            let extensions = self.create_extensions(Default::default());
            let answer = self.answer(Some(extensions.clone()), request);
            futures_util::pin_mut!(answer);
            extensions.request(&mut answer).await
        }
    }

    /// `extensions` are those of the request, if the schema has any.
    ///
    /// These are two futures, one after the other in the same place: what is
    /// needed to prepare a request, and the request itself, is gone while it runs.
    fn answer(
        &self,
        extensions: Option<Extensions>,
        mut request: Request,
    ) -> impl Future<Output = Response> + Send {
        let prepare = async move {
            // None of the schema's are asked: there is none that is enabled.
            let extensions = extensions
                .unwrap_or_else(|| Extensions::new(&[], self.env.clone(), Default::default()));
            prepare_request(extensions, &mut request, &self.env, &self.checks, false).await
        };
        Steps::new(prepare, move |prepared| self.execute_prepared(prepared))
    }

    /// The response to a query or a mutation, or to what is refused.
    // Not an `async fn`, which has its arguments twice: as they came, and as variables.
    #[expect(
        clippy::manual_async_fn,
        reason = "an `async fn` holds its arguments twice"
    )]
    fn execute_prepared(&self, prepared: PreparedRequest) -> impl Future<Output = Response> + Send {
        async move {
            let (env, cache_control) = match prepared {
                Ok(prepared) => prepared,
                Err(refusal) => return refusal.into_response(),
            };
            let env = &env;
            // In place, so that a request has one future in all.
            if env.extensions.is_empty() {
                let response = self.execute_once(env, None).await;
                return response.cache_control(cache_control);
            }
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

    pub(crate) fn execute_batch(
        &self,
        batch_request: BatchRequest,
    ) -> BoxFuture<'_, BatchResponse> {
        Box::pin(async move {
            match batch_request {
                BatchRequest::Single(request) => BatchResponse::Single(self.execute(request).await),
                BatchRequest::Batch(requests) => {
                    let requests = share_limits(requests).map(|request| self.execute(request));
                    // Of one poll, so that they share the batches of a loader.
                    let future = FuturesOrdered::from_iter(requests).collect();
                    BatchResponse::Batch(OwnRules::new(future).await)
                }
            }
        })
    }

    pub(crate) fn start_stream(
        self: Arc<Self>,
        request: Request,
        session_data: Arc<Data>,
    ) -> BoxStream<'static, Response> {
        let format = (request.response_format, request.statuses);
        let session_data = SharedData::from(session_data);
        let extensions = self.create_extensions(session_data);

        let stream = self.clone().responses(extensions.clone(), request);
        let complete =
            move |response: &mut _| complete(response, format, self.error_mapper.as_ref());
        Box::pin(OwnRulesStream::new(extensions.subscribe(stream), complete))
    }

    /// The responses to a request, before the hooks around all of them.
    fn responses(
        self: Arc<Self>,
        extensions: Extensions,
        mut request: Request,
    ) -> BoxStream<'static, Response> {
        let begin = async move {
            let (env, checks) = (&self.env, &self.checks);
            let prepared = prepare_request(extensions, &mut request, env, checks, true);
            let env = match prepared.await {
                #[cfg(feature = "incremental-delivery")]
                Ok((env, cache_control)) if env.later().is_some() => {
                    let responses = ResponseStream::new(self.deliver(env, cache_control));
                    return Begun::Subscribed(responses.boxed());
                }
                Ok((env, _)) if env.prepared.operation.node.ty == OperationType::Subscription => {
                    env
                }
                prepared => {
                    // Only here can a query be one of a WebSocket connection.
                    let env = prepared.as_ref().ok().map(|(env, _)| env.clone());
                    let mut answering = env.as_ref().map(|env| (env, env.answering()));
                    let response = pin!(self.execute_prepared(prepared));
                    let response = match &mut answering {
                        Some((env, answering)) => answering.run(*env, response).await,
                        None => response.await,
                    };
                    return Begun::Answered(response);
                }
            };

            // As with a mutation.
            let has_root = self.env.registry.subscription_type.is_some();
            if introspection_only(&self.env, &env) || !has_root {
                return Begun::Answered(not_configured(OperationType::Subscription));
            }
            Begun::Subscribed(ResponseStream::new(self.subscribe(env)).boxed())
        };
        Responses::Beginning(Box::pin(begin)).boxed()
    }

    /// Runs a query or a mutation with `@defer` or `@stream`. There may turn out to be
    /// only one response.
    #[cfg(feature = "incremental-delivery")]
    async fn deliver(self: Arc<Self>, env: QueryEnv, cache_control: CacheControl) {
        use std::{future::poll_fn, pin::pin, sync::OnceLock};

        use crate::{resolver_utils::stage::Staged, response_stream::send};

        let env = &env;
        let Some(outbox) = env.later() else {
            return;
        };
        // Set before the future is polled that reads it, and there for as long.
        let execute_data = OnceLock::<Data>::new();
        let future = pin!(async {
            let (root, view) = self.root(env).map_err(|_| no_object())?;
            let object = view.as_object().ok_or_else(no_object)?;
            let ctx = self.root_context(env, execute_data.get());
            resolve_object(&ctx, object, Some(root)).await
        });
        let mut left = None;
        let response = {
            let (future, left) = (Staged::new(future), &mut left);
            let execute = async |data: Option<Data>| {
                if let Some(data) = data {
                    // There was none.
                    let _ = execute_data.set(data);
                }
                if let Err(ty) = self.root(env) {
                    return no_root(ty);
                }
                let (result, rest) = future.first(env).await;
                let mut response = env
                    .response_of(result)
                    .http_headers(env.take_http_headers())
                    .cache_control(cache_control);
                // Without data there is nothing for the rest to be in.
                let mut rest = rest.filter(|_| !response.data.is_null());
                if rest.is_some() {
                    // Here, so that an extension sees whether it is the only response.
                    *left =
                        poll_fn(|cx| Poll::Ready(rest.take().and_then(|it| it.announce(cx)))).await;
                    if let Some((delivery, has_next)) = outbox.take(env, left.is_some()) {
                        response = response.with_delivery(delivery, has_next);
                    }
                }
                if !response.has_next() {
                    *left = None;
                }
                env.tell_used(left.is_some());
                response
            };
            env.extensions
                .execute(env.prepared.name.as_deref(), execute)
                .await
        };
        let mut response = response;
        // An extension may have given another one, which the parts do not belong to.
        let mut goes_on = response.keeps_parts(left.is_some());
        if !goes_on && left.take().is_some() {
            env.tell_used(false);
        }
        send(response).await;
        while goes_on {
            let next = poll_fn(|cx| {
                let Some(running) = &mut left else {
                    return Poll::Ready(None);
                };
                if running.poll_rest(cx).is_ready() {
                    left = None;
                }
                match outbox.take(env, left.is_some()) {
                    None if left.is_some() => Poll::Pending,
                    next => Poll::Ready(next.map(|(it, more)| Response::from_delivery(it, more))),
                }
            });
            let Some(response) = next.await else {
                return;
            };
            goes_on = response.has_next();
            if !goes_on {
                env.tell_used(false);
            }
            env.extensions.delivered(&response);
            send(response).await;
        }
    }

    /// What a subscription needs until it ends, which may be for days. So it holds what
    /// the request came to, and not the request.
    // As above, not an `async fn`.
    #[expect(
        clippy::manual_async_fn,
        reason = "an `async fn` holds its arguments twice"
    )]
    fn subscribe(self: Arc<Self>, env: QueryEnv) -> impl Future<Output = ()> + Send {
        async move {
            match &self.kind {
                Kind::Rust(objects) => {
                    run_subscription(&self.env, &env, &*objects.subscription).await;
                }
                #[cfg(feature = "dynamic-schema")]
                Kind::Dynamic => {
                    let root: &dyn RootSubscription<Named> = &self.env.types;
                    run_subscription(&self.env, &env, root).await;
                }
            }
        }
    }
}

pin_project_lite::pin_project! {
    /// Two futures, the second of which is made from what the first one gives, and takes
    /// its place.
    ///
    /// It is made there, once the first one is gone. With the futures of a library for each
    /// step, it is up to how a program is compiled whether it is moved there instead, which
    /// is more than some requests take for a field.
    #[project = StepsProject]
    enum Steps<A, B, F> {
        First {
            #[pin]
            future: A,
            next: F,
        },
        Second {
            #[pin]
            future: B,
        },
        Between,
    }
}

impl<A, B, F> Steps<A, B, F>
where
    A: Future,
    F: Fn(A::Output) -> B + Copy,
{
    fn new(future: A, next: F) -> Self {
        Self::First { future, next }
    }
}

impl<A, B, F> Future for Steps<A, B, F>
where
    A: Future,
    B: Future<Output = Response>,
    F: Fn(A::Output) -> B + Copy,
{
    type Output = Response;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Response> {
        if let StepsProject::First { future, next } = self.as_mut().project() {
            let output = ready!(future.poll(cx));
            let next = *next;
            self.set(Self::Between);
            self.set(Self::Second {
                future: next(output),
            });
        }
        match self.project() {
            StepsProject::Second { future } => future.poll(cx),
            // Only if something has polled it again after a panic in between.
            StepsProject::First { .. } | StepsProject::Between => {
                Poll::Ready(Response::from_request_errors(vec![ServerError::coded(
                    ErrorCode::InternalServerError,
                    "The request ended before there was a response.",
                    None,
                )]))
            }
        }
    }
}

/// The error of a root that the schema was not to be finished with.
#[cold]
pub(crate) fn no_object() -> ServerError {
    ServerError::coded(
        ErrorCode::InternalServerError,
        "A root is not an object.",
        None,
    )
}

/// The response to a query or a mutation that has no root, and to a subscription where there
/// can only be one response.
#[cold]
fn no_root(operation: OperationType) -> Response {
    match operation {
        OperationType::Subscription => no_stream(),
        OperationType::Query | OperationType::Mutation => not_configured(operation),
    }
}

/// The response to an operation that the schema has no root for.
// Out of the futures that every request polls, as is the one below.
#[cold]
#[inline(never)]
fn not_configured(operation: OperationType) -> Response {
    Response::from_request_errors(vec![ServerError::coded(
        ErrorCode::OperationNotSupported,
        format!("Schema is not configured for {operation}."),
        None,
    )])
}

/// The response to a subscription where there can only be one response.
#[cold]
#[inline(never)]
fn no_stream() -> Response {
    Response::from_request_errors(vec![ServerError::coded(
        ErrorCode::OperationNotSupported,
        "Subscriptions are not supported on this transport.",
        None,
    )])
}

/// The last thing that is done with a response before a transport gets it. It is done
/// in place: a response is large to move, and this is for each event.
#[inline]
fn complete(
    response: &mut Response,
    format: (ResponseFormat, Statuses),
    error_mapper: Option<&ErrorMapper>,
) {
    if let Some(error_mapper) = error_mapper {
        map_errors(response, error_mapper);
    }
    (response.format, response.statuses) = format;
}

/// Lets the schema change each error, those of parts as well.
fn map_errors(response: &mut Response, error_mapper: &ErrorMapper) {
    let map = |errors: &mut Vec<ServerError>| {
        let mapped = std::mem::take(errors).into_iter().map(error_mapper);
        *errors = mapped.collect();
    };
    map(&mut response.errors);
    #[cfg(feature = "incremental-delivery")]
    if let Some(delivery) = response.delivery_mut() {
        delivery.error_lists().for_each(map);
    }
}

/// What is needed to execute a request, and how long its response may be cached.
type PreparedRequest = Result<(QueryEnv, CacheControl), Refusal>;

/// Why a request is not executed.
pub(super) enum Refusal {
    Errors(Vec<ServerError>),
    /// It is no query, and came with `GET`.
    NeedsPost,
    /// It is a subscription, and came from a client that takes the parts of one answer.
    #[cfg(feature = "incremental-delivery")]
    NeedsEvents,
    PersistedQuery(PersistedQueryError),
}

impl Refusal {
    pub(super) fn into_response(self) -> Response {
        match self {
            Self::Errors(errors) => Response::from_request_errors(errors),
            Self::NeedsPost => Response::needs_post(),
            #[cfg(feature = "incremental-delivery")]
            Self::NeedsEvents => no_stream(),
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
    rules: InputRules,
    document: &ExecutableDocument,
    definitions: &[Positioned<VariableDefinition>],
    variables: &Variables,
    values: Values<'_>,
) -> ServerResult<()> {
    let first = Definitions::new(definitions);
    for (at, definition) in definitions.iter().enumerate() {
        // The first one with a name is the one that counts, and any further one is an
        // error of the document. The value may be long, so it is checked once.
        if first.find(&definition.node.name.node) != Some(at) {
            continue;
        }
        let VariableDefinition {
            name,
            var_type,
            default_value,
            ..
        } = &definition.node;
        let (name, ty) = (&name.node, &var_type.node);
        let given = variables.lent(name);
        let (message, path, extensions) = match given {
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
            Some(value) if value.is_null() && ty.nullable => continue,
            Some(value) if value.is_null() => (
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
                let Some(named) = registry.concrete_type_by_name(ty) else {
                    continue;
                };
                let root = QueryPathNode {
                    parent: None,
                    segment: QueryPathSegment::Name(name),
                };
                let check = InputCheck {
                    registry,
                    rules,
                    values,
                };
                let invalid = match value.as_value() {
                    Some(value) => {
                        let value = Input::Variable(value);
                        is_valid_input_value(&check, None, ty, Some(named), value, root)
                    }
                    None => is_valid_input_value(&check, None, ty, Some(named), value, root),
                };
                match invalid {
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
    fn batch(&self) -> Option<&Batch> {
        self.peers.as_deref()?.batch()
    }

    /// Has a step count the input values it reads, with those of the batch if the
    /// request is in one. `own_items` is how many its document has: those of a batch have
    /// noted theirs.
    ///
    /// Inlined, as each step has one caller, which LLVM does not see when the two are in
    /// different codegen units.
    #[inline]
    fn count_values<T>(
        &self,
        step: Step,
        own_items: u32,
        limits: &Limits,
        read: impl FnOnce(Values<'_>) -> T,
    ) -> T {
        let own = (Counters::default(), Requested::default());
        let values = match self.batch() {
            Some(batch) => batch.value_meter(&own.0),
            None => {
                own.1.set_own_values(own_items);
                ValueMeter::new(&own.0, &own.1)
            }
        };
        read(values.step_values(step, limits.input_values, &self.variables))
    }
}

/// How a request says which limits it is held to, if it does: in its data, or else in that
/// of its session. The requests of a batch use up the limits together, so for them
/// [`share_limits`] settled it: an extension can hold one of them to those of the schema,
/// and not free it of them.
fn marked(request: &Request, extensions: &Extensions) -> Option<LimitMode> {
    let own = extensions.limit_mode();
    match request.batch() {
        Some(batch) if own != Some(LimitMode::Strict) => batch.limit_mode,
        _ => own,
    }
}

/// See [`QueryEnvInner::has_many_fields`]. Fewer than these are no more than that
/// many times the longest text of the schema, for each item of a list.
const MANY_FIELDS: usize = 256;

/// Calls a function that is not needed again. If it were called where it is, an
/// `async` block would keep room for it. Inlined, as each function has one caller, which
/// LLVM does not see when the two are in different codegen units.
#[inline(always)]
fn call<T>(f: impl FnOnce() -> T) -> T {
    f()
}

/// Whether the document of a request is that of its text.
#[derive(Clone, Copy)]
enum Text {
    OfRequest,
    /// The document may be shared with the subscriptions that run.
    OfStream,
    /// It came with the request.
    Parsed,
    #[cfg(feature = "persisted-queries")]
    OfHash,
}

/// A document that was parsed for this request, and what the rules found in it once they ran.
struct Parsed {
    document: Arc<ExecutableDocument>,
    items: usize,
    found: Option<(Misfits, usize)>,
}

impl Parsed {
    /// Nothing if the rules did not run, as an extension may also answer without them.
    fn passed(self, mode: LimitMode) -> Option<Passed> {
        let (misfits, compared) = self.found?;
        Some(Passed {
            document: self.document,
            misfits,
            mode,
            items: self.items,
            compared,
        })
    }
}

/// Has a subscription share the document of its text with the others that run. Not inlined, as
/// most requests are no subscriptions.
#[inline(never)]
fn share_document(
    checks: &Checks,
    request: &Request,
    document: &ExecutableDocument,
    known: Option<Arc<KnownDocument>>,
    parsed: Option<Box<Parsed>>,
    mode: LimitMode,
) -> Option<Arc<KnownDocument>> {
    // Only of a document that is the one of the text.
    if known.is_none() && parsed.is_none() {
        return None;
    }
    let operation = selected_operation(document, request.operation_name.as_deref());
    let runs_on =
        operation.is_some_and(|operation| operation.node.ty == OperationType::Subscription);
    let known = known.or_else(|| {
        let passed = parsed?.passed(mode)?;
        match &checks.documents {
            Some(documents) => Some(documents.insert(request.query.clone(), passed)),
            None => runs_on.then(|| Arc::new(KnownDocument::new(passed))),
        }
    })?;
    // One that is known may have been checked with another mode, and an extension may have
    // answered without running the rules.
    if !runs_on || LiveDocuments::has(&known) || !known.has_passed(mode) {
        return Some(known);
    }
    let known = checks.live.share(&request.query, known);
    // What another subscription brought first has the same text.
    known.set_passed(mode);
    Some(known)
}

/// The future of a request has room for this one in it, so it holds little: there is
/// only a pointer to what an extension or a store does.
pub(super) async fn prepare_request(
    mut extensions: Extensions,
    request: &mut Request,
    schema_env: &SchemaEnvInner,
    checks: &Checks,
    is_stream: bool,
) -> PreparedRequest {
    if !extensions.is_empty() {
        extensions.prepare_request(request).await?;
    }
    // What reads the arguments for types that are made at run time tells apart the kinds of
    // values that it is given, and has them as values.
    #[cfg(feature = "dynamic-schema")]
    if !schema_env.types.is_empty() {
        request.variables.keep_values();
    }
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
    // Nothing changes it from here on, also not while a subscription goes on. It is the mode
    // alone, as this future has room for all that is there while it waits.
    let mode = checks
        .in_force(schema_env, marked(request, &extensions))
        .mode;

    // Boxed, as hardly any request has it.
    let mut used = extensions
        .want_limits_used()
        .then(|| Box::new(LimitsUsed::new(mode)));

    // A document that is there already says nothing about the query text.
    let documents = checks
        .documents
        .as_ref()
        .filter(|_| request.parsed_query.is_none());
    let text = match origin {
        Origin::Text if request.parsed_query.is_some() => Text::Parsed,
        Origin::Text if is_stream => Text::OfStream,
        Origin::Text => Text::OfRequest,
        // What a client names by its hash is shared by the cache.
        #[cfg(feature = "persisted-queries")]
        _ => Text::OfHash,
    };
    let known = match &origin {
        Origin::Text => {
            let known = documents.and_then(|documents| documents.get(&request.query));
            match text {
                Text::OfStream if known.is_none() => checks.live.get(&request.query),
                _ => known,
            }
        }
        #[cfg(feature = "persisted-queries")]
        Origin::Known(known) => Some(known.clone()),
        #[cfg(feature = "persisted-queries")]
        Origin::New { .. } => None,
    };
    // What to remember if this one turns out valid. Boxed, as only a few requests with a
    // cache of documents have it.
    let mut parsed: Option<Box<Parsed>> = None;

    // Unless the parser says that nothing in the document comes later, it is looked for.
    #[cfg(feature = "incremental-delivery")]
    let mut may_have_later = true;

    let fit = |items| u32::try_from(items).unwrap_or(u32::MAX);
    // How many items the document has, which is as many as were counted when it was parsed.
    let mut own_items = 0;
    let parsed_query = request.parsed_query.take();
    let parse = || {
        let limits = InForce::new(schema_env, mode).limits;
        if let Some(known) = &known {
            let text = matches!(origin, Origin::Text).then_some(&*request.query);
            own_items = fit(known.items);
            return parsed_before(&known.document, known.items, limits, text);
        }
        if let Some(ahead) = parsed_query {
            own_items = fit(ahead.items);
            // The server may give one that has more than a client may send.
            if ahead.is_from_server {
                return Ok(ahead.document);
            }
            return parsed_before(&ahead.document, ahead.items, limits, Some(&request.query));
        }
        let read = read_document(&request.query, limits, request.batch())?;
        #[cfg(feature = "incremental-delivery")]
        {
            // An extension may put another document in its place.
            may_have_later = read.has_later || !extensions.is_empty();
        }
        own_items = fit(read.items);
        let (document, items) = (Arc::new(read.document), read.items);
        if documents.is_some() || matches!(text, Text::OfStream) || used.is_some() {
            parsed = Some(Box::new(Parsed {
                document: document.clone(),
                items,
                found: None,
            }));
        }
        Ok(document)
    };
    let document = if extensions.is_empty() {
        call(parse)?
    } else {
        let (document, is_parsed) = extensions
            .parse_query(&request.query, &request.variables, parse)
            .await?;
        // Nobody counted one that an extension has from elsewhere.
        if !is_parsed {
            own_items = fit(document.count_items());
        }
        document
    };
    if let Some(batch) = request.batch() {
        batch.add_own_values(own_items, &request.variables);
    }

    // An extension may have put another document in its place. That one says
    // nothing about the query text, and nothing is known about it.
    let known = known.filter(|known| Arc::ptr_eq(&known.document, &document));
    let mut parsed = parsed.filter(|parsed| Arc::ptr_eq(&parsed.document, &document));
    if let Some(used) = &mut used {
        let known = known.as_ref().map(|known| known.items);
        used.items = known.or(parsed.as_ref().map(|parsed| parsed.items));
        if documents.is_none() && !matches!(text, Text::OfStream) {
            parsed = None;
        }
    }

    // Boxed, as most requests have no such error.
    let variables_checked = call(|| {
        let operation = selected_operation(&document, request.operation_name.as_deref());
        let definitions =
            operation.map_or(&[][..], |operation| &operation.node.variable_definitions);
        let limits = InForce::new(schema_env, mode).limits;
        request
            .count_values(Step::Variables, own_items, limits, |values| {
                if definitions.is_empty() {
                    return Ok(());
                }
                let (registry, rules) = (&schema_env.registry, limits.input);
                let variables = &request.variables;
                let checked =
                    check_variables(registry, rules, &document, definitions, variables, values);
                if let Some(used) = &mut used {
                    used.note(values);
                }
                checked
            })
            .map_err(Box::new)
    });

    // check rules
    #[cfg(feature = "dynamic-schema")]
    let mut is_checked = false;
    let validate = || {
        let in_force = InForce::new(schema_env, mode);
        let result = request.count_values(Step::Validation, own_items, in_force.limits, |values| {
            let asked = Asked {
                document: &document,
                operation_name: request.operation_name.as_deref(),
                // Wrong ones say nothing about the document, whose errors go first.
                variables: variables_checked.is_ok().then_some(&request.variables),
                known: known.as_deref(),
            };
            let measured = used.as_mut().map(|used| &mut used.measured);
            let result = check_rules(in_force, asked, checks, values, measured);
            if let Some(used) = &mut used {
                used.note(values);
            }
            result
        });
        if let Some(parsed) = &mut parsed {
            let checked = result.as_ref().ok();
            parsed.found = checked.map(|checked| (checked.misfits, checked.compared));
        }
        if result.is_ok()
            && let Err(err) = &variables_checked
        {
            return Err(vec![(**err).clone()]);
        }
        #[cfg(feature = "dynamic-schema")]
        {
            is_checked = result.is_ok() && matches!(checks.validation_mode, ValidationMode::Strict);
        }
        result.map(|checked| checked.costs)
    };
    let costs = if extensions.is_empty() {
        call(validate)
    } else {
        extensions.validation(validate).await
    }?;
    if let Some(batch) = request.batch() {
        batch.add_selections(costs.selections, InForce::new(schema_env, mode).limits)?;
    }
    let cache_control = costs.cache_control;
    if let Some(used) = &mut used {
        used.costs = costs;
    }
    let has_many_fields = costs.selections > MANY_FIELDS;
    // Whether plans that another request made could be more than this one may run.
    let may_be_many =
        schema_env.most_planned(costs.selections) > schema_env.limits_of(mode).selections;
    // Only of a document that is known to be the one of the text.
    let is_text = matches!(text, Text::OfRequest | Text::OfStream)
        && (known.is_some() || parsed.is_some() || extensions.is_empty());
    let known_schema = if is_text {
        let (query, last) = (&request.query, &checks.introspection);
        call(|| last.find(query, &document, &schema_env.registry))
    } else {
        None
    };
    let known = match text {
        Text::OfStream => {
            let parsed = parsed.take();
            share_document(checks, request, &document, known, parsed, mode)
        }
        _ => known,
    };
    let mut keep = None;
    let known = if known.is_none()
        && let Some(documents) = documents
        && let Some(passed) = parsed.and_then(|parsed| parsed.passed(mode))
    {
        let query = std::mem::take(&mut request.query);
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
    #[cfg_attr(not(feature = "incremental-delivery"), expect(unused_mut))]
    let mut prepared = match known {
        Some(known) => known.prepare(operation_name, &request.variables),
        None => PreparedOperation::new(
            Arc::unwrap_or_clone(document),
            operation_name,
            Some(&request.variables),
            #[cfg(feature = "incremental-delivery")]
            may_have_later,
        )
        .map(Prepared::once),
    }?;
    if request.queries_only && prepared.operation.node.ty != OperationType::Query {
        return Err(Refusal::NeedsPost);
    }
    #[cfg(feature = "incremental-delivery")]
    if prepared.operation.node.ty == OperationType::Subscription
        && (request.accept_parts || request.subscribed.is_some())
    {
        match request.subscribed.take() {
            Some(subscribed) => subscribed.tell(),
            None => return Err(Refusal::NeedsEvents),
        }
    }
    if let Some(room) = request.peers.as_deref().and_then(Peers::room)
        && let Some(operation) = prepared.shared()
    {
        room.share(operation);
    }

    #[cfg(feature = "incremental-delivery")]
    let mut later = None;
    #[cfg(feature = "incremental-delivery")]
    if prepared.has_later() {
        // An event is one response.
        if prepared.operation.node.ty == OperationType::Subscription {
            let err = ServerError::coded(
                ErrorCode::OperationNotSupported,
                "A subscription cannot have `@defer` or `@stream`.",
                Some(prepared.operation.pos),
            );
            return Err(err.into());
        }
        prepared.check_counts(&request.variables)?;
        if request.accept_parts {
            later = Some(Box::default());
        } else {
            prepared = prepared.in_one();
        }
    }

    let tracks_plans = may_be_many && prepared.is_shared();
    let (answer, requested) = (Answer::default(), Requested::default());
    requested.set_own_values(own_items);
    #[cfg(feature = "dynamic-schema")]
    let is_unchecked = !is_checked && !schema_env.types.is_empty();
    #[cfg(not(feature = "dynamic-schema"))]
    let is_unchecked = false;
    // Looked at first, so that a request without any of it does not make one.
    let has_seldom = known_schema.is_some()
        || !request.uploads.is_empty()
        || request.introspection_mode != IntrospectionMode::default()
        || has_many_fields
        || is_unchecked
        || tracks_plans
        || used.is_some();
    #[cfg(feature = "incremental-delivery")]
    let has_seldom = has_seldom || later.is_some();
    let seldom = has_seldom.then(|| {
        Box::new(Seldom {
            known_schema,
            uploads: std::mem::take(&mut request.uploads),
            introspection_mode: request.introspection_mode,
            has_many_fields,
            tracks_plans,
            #[cfg(feature = "dynamic-schema")]
            is_unchecked,
            limits_used: used,
            #[cfg(feature = "incremental-delivery")]
            later,
        })
    });
    let env = QueryEnvInner {
        extensions,
        variables: std::mem::take(&mut request.variables),
        prepared,
        seldom,
        found: Default::default(),
        limits: schema_env.limits_of(mode).clone(),
        answer,
        requested,
        peers: request.peers.take(),
    };
    Ok((QueryEnv::new(env), cache_control))
}
