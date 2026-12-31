// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Extensions for schema

mod analyzer;
#[cfg(feature = "apollo_tracing")]
mod apollo_tracing;
mod limit_report;
mod limit_usage;
#[cfg(feature = "log")]
mod logger;
mod tell;
#[cfg(feature = "tracing")]
mod tracing;

use std::{
    any::{Any, TypeId},
    future::{Future, ready},
    marker::PhantomData,
    pin::Pin,
    sync::{
        Arc, OnceLock, Weak,
        atomic::{AtomicU32, AtomicU64, Ordering},
    },
    task::Poll,
};

pub use crate::BoxStream;
pub use crate::custom_directive::{BoxFuture, ResolveFut};

pub use self::analyzer::Analyzer;
#[cfg(feature = "apollo_tracing")]
pub use self::apollo_tracing::ApolloTracing;
pub use self::limit_report::{LimitReport, ReportLimits};
pub use self::limit_usage::LimitUsage;
pub(crate) use self::limit_usage::LimitsUsed;
#[cfg(feature = "log")]
pub use self::logger::Logger;
pub use self::tell::TellOptions;
#[cfg(feature = "tracing")]
pub use self::tracing::Tracing;
#[cfg(feature = "dynamic-schema")]
use crate::dynamic::KeptRoot;
use crate::{
    Data, DataContext, Error, ErrorCode, QueryPathNode, Request, Response, Result,
    SDLExportOptions, SchemaEnv, ServerError, ServerResult, SharedData, ValidationResult, Value,
    Variables,
    parser::types::{ExecutableDocument, Field},
    persisted_queries::PersistedQueryEvent,
    registry::{MetaField, MetaType},
    validation::LimitMode,
};

/// Context for extension
pub struct ExtensionContext<'a> {
    /// Schema-scope context data, [`Registry`](crate::registry::Registry), and custom directives.
    pub schema_env: &'a SchemaEnv,

    /// Extension-scoped context data shared across all extensions.
    ///
    /// Can be accessed only from hooks that implement the [`Extension`] trait.
    ///
    /// It is created with each new [`Request`] and is empty by default.
    ///
    /// For subscriptions, the session ends when the subscription is closed.
    pub session_data: &'a Data,

    /// Request-scoped context data shared across all resolvers.
    ///
    /// This is a reference to [`Request::data`](Request) field.
    /// If the request has not initialized yet, the value is seen as `None`
    /// inside the [`Extension::request`], [`Extension::subscribe`], and
    /// [`Extension::prepare_request`] hooks.
    pub query_data: Option<&'a Data>,
}

impl<'a> DataContext<'a> for ExtensionContext<'a> {
    fn data<D: Any + Send + Sync>(&self) -> Result<&'a D> {
        ExtensionContext::data::<D>(self)
    }

    fn data_unchecked<D: Any + Send + Sync>(&self) -> &'a D {
        ExtensionContext::data_unchecked::<D>(self)
    }

    fn data_opt<D: Any + Send + Sync>(&self) -> Option<&'a D> {
        ExtensionContext::data_opt::<D>(self)
    }
}

impl<'a> ExtensionContext<'a> {
    /// Convert the specified [ExecutableDocument] into a query string.
    ///
    /// Usually used for log extension, it can hide secret arguments. The value of an
    /// argument or input field that the schema does not have is hidden too, as its name
    /// may be that of a secret one with a mistake in it.
    ///
    /// The value of a variable is written in the places where the variable is used,
    /// so that the text can be read without the variables. The first use of each
    /// variable always has the value. Further uses have it until the values written
    /// again come to 4096 bytes. After that, a value that is longer than what is left
    /// of these is written as the variable, `$name`. So the text is not much longer
    /// than the query and its variables, however often it uses them.
    pub fn stringify_execute_doc(&self, doc: &ExecutableDocument, variables: &Variables) -> String {
        self.schema_env
            .registry
            .stringify_exec_doc(variables, doc)
            .unwrap_or_default()
    }

    /// Returns SDL(Schema Definition Language) of this schema.
    pub fn sdl(&self) -> String {
        self.schema_env.registry.export_sdl(Default::default())
    }

    /// Returns SDL(Schema Definition Language) of this schema with options.
    pub fn sdl_with_options(&self, options: SDLExportOptions) -> String {
        self.schema_env.registry.export_sdl(options)
    }

    /// Gets the global data defined in the `Context` or `Schema`.
    ///
    /// If both `Schema` and `Query` have the same data type, the data in the
    /// `Query` is obtained.
    ///
    /// # Errors
    ///
    /// Returns a `Error` if the specified type data does not exist.
    pub fn data<D: Any + Send + Sync>(&self) -> Result<&'a D> {
        self.data_opt::<D>().ok_or_else(|| {
            Error::coded(
                ErrorCode::InternalServerError,
                format!("Data `{}` does not exist.", std::any::type_name::<D>()),
            )
        })
    }

    /// Gets the global data defined in the `Context` or `Schema`.
    ///
    /// # Panics
    ///
    /// It will panic if the specified data type does not exist.
    pub fn data_unchecked<D: Any + Send + Sync>(&self) -> &'a D {
        self.data_opt::<D>()
            .unwrap_or_else(|| panic!("Data `{}` does not exist.", std::any::type_name::<D>()))
    }

    /// Gets the global data defined in the `Context` or `Schema` or `None` if
    /// the specified type data does not exist.
    pub fn data_opt<D: Any + Send + Sync>(&self) -> Option<&'a D> {
        self.query_data
            .and_then(|query_data| query_data.get(&TypeId::of::<D>()))
            .or_else(|| self.session_data.get(&TypeId::of::<D>()))
            .or_else(|| self.schema_env.data.get(&TypeId::of::<D>()))
            .and_then(|d| d.downcast_ref::<D>())
    }
}

/// Parameters for `Extension::resolve_field_start`
pub struct ResolveInfo<'a> {
    /// Current path node, You can go through the entire path.
    pub path_node: &'a QueryPathNode<'a>,

    /// Parent type
    pub parent_type: &'a str,

    /// Current return type, is qualified name.
    pub return_type: &'a str,

    /// Current field name
    pub name: &'a str,

    /// Current field alias
    pub alias: Option<&'a str>,

    /// If `true` means the current field is for introspection.
    pub is_for_introspection: bool,

    /// Current field
    pub field: &'a Field,
}

/// A field that a query asks for, as the schema has it. See [`Extension::wants`].
#[derive(Clone, Copy)]
#[non_exhaustive]
pub struct FieldInfo<'a> {
    /// The name of the type that has the field.
    pub parent_type: &'a str,

    /// What the schema has about the field: its name, its type, its tags.
    pub field: &'a MetaField,

    /// The type of the field without the lists and non-nulls around it.
    pub concrete_type: Option<&'a MetaType>,

    /// Whether the field is for introspection.
    pub is_for_introspection: bool,
}

impl FieldInfo<'_> {
    /// Whether the field is a scalar or an enum, or a list of them.
    #[must_use]
    pub fn is_leaf(&self) -> bool {
        self.concrete_type.is_some_and(MetaType::is_leaf)
    }
}

type RequestFut<'a> = &'a mut (dyn Future<Output = Response> + Send + Unpin);

type ParseFut<'a> =
    &'a mut (dyn Future<Output = ServerResult<Arc<ExecutableDocument>>> + Send + Unpin);

type ValidationFut<'a> =
    &'a mut (dyn Future<Output = Result<ValidationResult, Vec<ServerError>>> + Send + Unpin);

/// A function that starts the execution. Unlike a pointer to the function
/// itself, one to this also stands for one with a shorter lifetime, which the
/// hooks need.
trait ExecuteFutFactory: Send {
    fn start<'s>(self: Box<Self>, data: Option<Data>) -> BoxFuture<'s, Response>
    where
        Self: 's;
}

struct ExecuteFn<F, T>(F, PhantomData<fn() -> T>);

impl<F, T> ExecuteFutFactory for ExecuteFn<F, T>
where
    F: FnOnce(Option<Data>) -> T + Send,
    T: Future<Output = Response> + Send,
{
    fn start<'s>(self: Box<Self>, data: Option<Data>) -> BoxFuture<'s, Response>
    where
        Self: 's,
    {
        Box::pin((self.0)(data))
    }
}

/// What calling the next extension returns: the future of its hook, or the one
/// that does the work once no extension is left.
#[must_use = "futures do nothing unless polled"]
pub struct NextFuture<'a, T>(NextFutureKind<'a, T>);

enum NextFutureKind<'a, T> {
    Hook(BoxFuture<'a, T>),
    Last(&'a mut (dyn Future<Output = T> + Send + Unpin)),
}

impl<'a, T: 'a> NextFuture<'a, T> {
    fn hook(fut: BoxFuture<'a, T>) -> Self {
        NextFuture(NextFutureKind::Hook(fut))
    }

    fn last(fut: &'a mut (dyn Future<Output = T> + Send + Unpin)) -> Self {
        NextFuture(NextFutureKind::Last(fut))
    }

    /// The future as a hook returns it. That of another hook is passed on as it
    /// is.
    fn into_boxed(self) -> BoxFuture<'a, T> {
        match self.0 {
            NextFutureKind::Hook(fut) => fut,
            NextFutureKind::Last(fut) => Box::pin(fut),
        }
    }
}

impl<T> Future for NextFuture<'_, T> {
    type Output = T;

    fn poll(mut self: Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> Poll<T> {
        match &mut self.0 {
            NextFutureKind::Hook(fut) => fut.as_mut().poll(cx),
            NextFutureKind::Last(fut) => Pin::new(&mut **fut).poll(cx),
        }
    }
}

/// The remainder of a extension chain for request.
pub struct NextRequest<'a> {
    chain: &'a [Arc<dyn Extension>],
    request_fut: RequestFut<'a>,
}

impl<'a> NextRequest<'a> {
    /// Call the [Extension::request] function of next extension.
    pub fn run<'s>(self, ctx: &'s ExtensionContext<'_>) -> NextFuture<'s, Response>
    where
        'a: 's,
    {
        if let Some((first, next)) = self.chain.split_first() {
            NextFuture::hook(first.request(
                ctx,
                NextRequest {
                    chain: next,
                    request_fut: self.request_fut,
                },
            ))
        } else {
            NextFuture::last(self.request_fut)
        }
    }
}

/// The remainder of a extension chain for subscribe.
pub struct NextSubscribe<'a> {
    chain: &'a [Arc<dyn Extension>],
}

impl NextSubscribe<'_> {
    /// Call the [Extension::subscribe] function of next extension.
    pub fn run<'s>(
        self,
        ctx: &ExtensionContext<'_>,
        stream: BoxStream<'s, Response>,
    ) -> BoxStream<'s, Response> {
        if let Some((first, next)) = self.chain.split_first() {
            first.subscribe(ctx, stream, NextSubscribe { chain: next })
        } else {
            stream
        }
    }
}

/// The remainder of a extension chain for subscribe.
pub struct NextPrepareRequest<'a> {
    chain: &'a [Arc<dyn Extension>],
}

impl<'a> NextPrepareRequest<'a> {
    /// Call the [Extension::prepare_request] function of next extension.
    pub fn run<'s>(
        self,
        ctx: &'s ExtensionContext<'_>,
        request: Request,
    ) -> NextFuture<'s, ServerResult<Request>>
    where
        'a: 's,
    {
        if let Some((first, next)) = self.chain.split_first() {
            NextFuture::hook(first.prepare_request(
                ctx,
                request,
                NextPrepareRequest { chain: next },
            ))
        } else {
            NextFuture::hook(Box::pin(ready(Ok(request))))
        }
    }
}

/// The remainder of a extension chain for parse query.
pub struct NextParseQuery<'a> {
    chain: &'a [Arc<dyn Extension>],
    parse_query_fut: ParseFut<'a>,
}

impl<'a> NextParseQuery<'a> {
    /// Call the [Extension::parse_query] function of next extension.
    pub fn run<'s>(
        self,
        ctx: &'s ExtensionContext<'_>,
        query: &'s str,
        variables: &'s Variables,
    ) -> NextFuture<'s, ServerResult<Arc<ExecutableDocument>>>
    where
        'a: 's,
    {
        if let Some((first, next)) = self.chain.split_first() {
            NextFuture::hook(first.parse_query(
                ctx,
                query,
                variables,
                NextParseQuery {
                    chain: next,
                    parse_query_fut: self.parse_query_fut,
                },
            ))
        } else {
            NextFuture::last(self.parse_query_fut)
        }
    }
}

/// The remainder of a extension chain for validation.
pub struct NextValidation<'a> {
    chain: &'a [Arc<dyn Extension>],
    validation_fut: ValidationFut<'a>,
}

impl<'a> NextValidation<'a> {
    /// Call the [Extension::validation] function of next extension.
    pub fn run<'s>(
        self,
        ctx: &'s ExtensionContext<'_>,
    ) -> NextFuture<'s, Result<ValidationResult, Vec<ServerError>>>
    where
        'a: 's,
    {
        if let Some((first, next)) = self.chain.split_first() {
            NextFuture::hook(first.validation(
                ctx,
                NextValidation {
                    chain: next,
                    validation_fut: self.validation_fut,
                },
            ))
        } else {
            NextFuture::last(self.validation_fut)
        }
    }
}

/// The remainder of a extension chain for execute.
pub struct NextExecute<'a> {
    chain: &'a [Arc<dyn Extension>],
    execute_fut_factory: Box<dyn ExecuteFutFactory + 'a>,
    execute_data: Option<Data>,
}

impl<'a> NextExecute<'a> {
    fn internal_run<'s>(
        self,
        ctx: &'s ExtensionContext<'_>,
        operation_name: Option<&'s str>,
        data: Option<Data>,
    ) -> NextFuture<'s, Response>
    where
        'a: 's,
    {
        let execute_data = match (self.execute_data, data) {
            (Some(mut data1), Some(data2)) => {
                data1.merge(data2);
                Some(data1)
            }
            (Some(data), None) => Some(data),
            (None, Some(data)) => Some(data),
            (None, None) => None,
        };

        if let Some((first, next)) = self.chain.split_first() {
            NextFuture::hook(first.execute(
                ctx,
                operation_name,
                NextExecute {
                    chain: next,
                    execute_fut_factory: self.execute_fut_factory,
                    execute_data,
                },
            ))
        } else {
            NextFuture::hook(self.execute_fut_factory.start(execute_data))
        }
    }

    /// Call the [Extension::execute] function of next extension.
    pub fn run<'s>(
        self,
        ctx: &'s ExtensionContext<'_>,
        operation_name: Option<&'s str>,
    ) -> NextFuture<'s, Response>
    where
        'a: 's,
    {
        self.internal_run(ctx, operation_name, None)
    }

    /// Call the [Extension::execute] function of next extension with context
    /// data.
    pub fn run_with_data<'s>(
        self,
        ctx: &'s ExtensionContext<'_>,
        operation_name: Option<&'s str>,
        data: Data,
    ) -> NextFuture<'s, Response>
    where
        'a: 's,
    {
        self.internal_run(ctx, operation_name, Some(data))
    }
}

/// The remainder of a extension chain for resolve.
pub struct NextResolve<'a> {
    chain: &'a [Arc<dyn Extension>],
    resolve_fut: ResolveFut<'a>,
    /// Index of the first extension in `chain` among all of the request's
    /// extensions.
    index: usize,
    /// The extension before `chain`, which this is given to.
    current: Option<&'a dyn Extension>,
    pass_through: &'a AtomicU32,
    /// Bit `i` is set if extension `i` does not want the field.
    unwanted: u32,
}

impl<'a> NextResolve<'a> {
    /// Records that the extension before `chain` uses the default
    /// [`Extension::resolve`], which only calls the next one.
    ///
    /// `caller` is the type whose default this is called from. It is another one
    /// than the extension's if that wraps an extension and hands this on to it.
    /// Then nothing is known about what the wrapper does.
    fn mark_pass_through(&self, caller: TypeId) {
        if self.current.map(Extension::extension_type) == Some(caller)
            && let Some(bit) = self.index.checked_sub(1).filter(|bit| *bit < 32)
        {
            self.pass_through.fetch_or(1 << bit, Ordering::Relaxed);
        }
    }

    /// Call the [Extension::resolve] function of next extension.
    pub fn run<'s>(
        self,
        ctx: &'s ExtensionContext<'_>,
        info: ResolveInfo<'s>,
    ) -> NextFuture<'s, ServerResult<Option<Value>>>
    where
        'a: 's,
    {
        let known = self.pass_through.load(Ordering::Relaxed) | self.unwanted;
        let (mut chain, mut index) = (self.chain, self.index);
        // What would only call the next one is left out.
        while index < 32
            && known & (1 << index) != 0
            && let Some((_, next)) = chain.split_first()
        {
            (chain, index) = (next, index + 1);
        }
        if let Some((first, next)) = chain.split_first() {
            NextFuture::hook(first.resolve(
                ctx,
                info,
                NextResolve {
                    chain: next,
                    resolve_fut: self.resolve_fut,
                    index: index + 1,
                    current: Some(&**first),
                    pass_through: self.pass_through,
                    unwanted: self.unwanted,
                },
            ))
        } else {
            NextFuture::last(self.resolve_fut)
        }
    }
}

/// Represents a GraphQL extension
///
/// Every hook has a default that calls the next one. The hooks return boxed
/// futures, so that an extension can be used through a pointer:
///
/// ```
/// use graphql_turbo::{Response, extensions::*};
///
/// struct Timing;
///
/// impl Extension for Timing {
///     fn request<'a>(
///         &'a self,
///         ctx: &'a ExtensionContext<'_>,
///         next: NextRequest<'a>,
///     ) -> BoxFuture<'a, Response> {
///         Box::pin(async move {
///             let start = std::time::Instant::now();
///             let response = next.run(ctx).await;
///             println!("{:?}", start.elapsed());
///             response
///         })
///     }
/// }
/// ```
pub trait Extension: Sync + Send + 'static {
    /// Called at start query/mutation request.
    fn request<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        next: NextRequest<'a>,
    ) -> BoxFuture<'a, Response> {
        next.run(ctx).into_boxed()
    }

    /// Called at subscribe request.
    fn subscribe<'s>(
        &self,
        ctx: &ExtensionContext<'_>,
        stream: BoxStream<'s, Response>,
        next: NextSubscribe<'_>,
    ) -> BoxStream<'s, Response> {
        next.run(ctx, stream)
    }

    /// Called at prepare request.
    fn prepare_request<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        request: Request,
        next: NextPrepareRequest<'a>,
    ) -> BoxFuture<'a, ServerResult<Request>> {
        next.run(ctx, request).into_boxed()
    }

    /// Called when a request asked for a persisted query, or was refused as only
    /// persisted ones run. This is for counting: it changes nothing.
    fn persisted_query(&self, ctx: &ExtensionContext<'_>, event: PersistedQueryEvent) {
        let _ = (ctx, event);
    }

    /// Whether [`limits_used`](Extension::limits_used) has anything to do in this request.
    /// This is asked before the document is parsed, and again when it is time for the hook,
    /// so the answer has to stay the same for a request. Without an extension that says so,
    /// no request pays for the hook.
    fn wants_limits_used(&self, ctx: &ExtensionContext<'_>) -> bool {
        let _ = ctx;
        false
    }

    /// Called with what a request used of each limit once all of its fields are done, inside
    /// of [`execute`](Extension::execute), and so for each event of a subscription. This is
    /// for counting: it changes nothing. A request that is refused before it runs has no such
    /// call.
    ///
    /// With the feature `incremental-delivery`, an operation with parts that come later has
    /// one call too: when the last part is done, and so after `execute`. There is none if the
    /// client leaves before that. For what the first response used there is
    /// `limits_used_so_far`.
    ///
    /// Only an extension that [wants](Extension::wants_limits_used) to be told is.
    ///
    /// ```
    /// use graphql_turbo::{LimitKind, extensions::*};
    ///
    /// struct Longest(std::sync::atomic::AtomicUsize);
    ///
    /// impl Extension for Longest {
    ///     fn wants_limits_used(&self, _: &ExtensionContext<'_>) -> bool {
    ///         true
    ///     }
    ///
    ///     fn limits_used(&self, _: &ExtensionContext<'_>, usage: &LimitUsage<'_>) {
    ///         let bytes = usage.used(LimitKind::ResponseBytes).unwrap_or(0);
    ///         self.0.fetch_max(bytes, std::sync::atomic::Ordering::Relaxed);
    ///     }
    /// }
    /// ```
    fn limits_used(&self, ctx: &ExtensionContext<'_>, usage: &LimitUsage<'_>) {
        let _ = (ctx, usage);
    }

    /// Called with what the first response to an operation used of each limit, if there are
    /// others, inside of [`execute`](Extension::execute). This is for an extension that says
    /// something of it in that response. One that counts goes by
    /// [`limits_used`](Extension::limits_used) alone, which has all that the operation used,
    /// this included.
    ///
    /// Only an extension that [wants](Extension::wants_limits_used) to be told is.
    #[cfg(feature = "incremental-delivery")]
    #[cfg_attr(docsrs, doc(cfg(feature = "incremental-delivery")))]
    fn limits_used_so_far(&self, ctx: &ExtensionContext<'_>, usage: &LimitUsage<'_>) {
        let _ = (ctx, usage);
    }

    /// Called at parse query.
    fn parse_query<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        query: &'a str,
        variables: &'a Variables,
        next: NextParseQuery<'a>,
    ) -> BoxFuture<'a, ServerResult<Arc<ExecutableDocument>>> {
        next.run(ctx, query, variables).into_boxed()
    }

    /// Called at validation query.
    fn validation<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        next: NextValidation<'a>,
    ) -> BoxFuture<'a, Result<ValidationResult, Vec<ServerError>>> {
        next.run(ctx).into_boxed()
    }

    /// Called at execute query.
    ///
    /// It lasts until there is a response. With the feature `incremental-delivery` that can be
    /// the first of several, without what `@defer` and `@stream` leave for later. Its
    /// `delivery` says so, for an extension that keeps or counts whole answers. The extension
    /// is told of the others with `delivered`.
    ///
    /// The parts belong to the response that `next` gives. An extension that returns that one
    /// may have changed it, but what a part is in has to stay in the data. If it returns
    /// another one, or one whose data is null, that is the only response, and nothing more is
    /// resolved.
    fn execute<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        operation_name: Option<&'a str>,
        next: NextExecute<'a>,
    ) -> BoxFuture<'a, Response> {
        next.run(ctx, operation_name).into_boxed()
    }

    /// Called with each response after the first one to an operation with `@defer` or
    /// `@stream`, before it is sent. This is for looking at it: it changes nothing. An
    /// extension that changes such responses does so in [`subscribe`](Extension::subscribe),
    /// which has all responses.
    #[cfg(feature = "incremental-delivery")]
    #[cfg_attr(docsrs, doc(cfg(feature = "incremental-delivery")))]
    fn delivered(&self, ctx: &ExtensionContext<'_>, response: &Response) {
        let _ = (ctx, response);
    }

    /// Called at resolve field.
    fn resolve<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        info: ResolveInfo<'a>,
        next: NextResolve<'a>,
    ) -> BoxFuture<'a, ServerResult<Option<Value>>> {
        next.mark_pass_through(TypeId::of::<Self>());
        next.run(ctx, info).into_boxed()
    }

    /// Whether [`resolve`](Extension::resolve) has anything to do in this request.
    ///
    /// This is asked once, when the request starts. If no extension says so, no
    /// field pays for the hook.
    fn has_resolve(&self) -> bool {
        true
    }

    /// Whether [`resolve`](Extension::resolve) is called for a field, and for the
    /// items in it if it is a list. A field that no extension wants runs as fast
    /// as in a schema without any.
    ///
    /// The answer is kept for as long as the document of the query is, and holds
    /// for the other requests with it. So it may depend on the schema and on how
    /// the extension was set up, and not on the request. For what differs between
    /// requests there is [`has_resolve`](Extension::has_resolve).
    ///
    /// ```
    /// use graphql_turbo::extensions::*;
    ///
    /// /// Is told of fields with objects, and of no scalars.
    /// struct Objects;
    ///
    /// impl Extension for Objects {
    ///     fn wants(&self, field: &FieldInfo<'_>) -> bool {
    ///         !field.is_leaf()
    ///     }
    /// }
    /// ```
    fn wants(&self, field: &FieldInfo<'_>) -> bool {
        let _ = field;
        true
    }

    /// The type of the extension itself, also behind a `dyn Extension`.
    #[doc(hidden)]
    fn extension_type(&self) -> TypeId {
        TypeId::of::<Self>()
    }
}

/// What becomes of an extension when an event of a subscription is resolved once for a group of
/// subscribers, which the feature `shared-subscriptions` does. An extension says it with
/// [`ExtensionFactory::event_sharing`].
///
/// For such an event these run for each subscriber, on its own instance and in its own task,
/// around the answer that all of the group have: [`Extension::subscribe`],
/// [`Extension::execute`] and [`Extension::limits_used`]. So does all that comes before the
/// first event, such as [`Extension::parse_query`]. What a subscriber's extension does to its
/// response is for this subscriber alone. The data that `execute` passes to the next one is
/// not there for the resolvers of a shared event.
///
/// This leaves [`Extension::resolve`]. An event that a subscriber resolves itself calls it as
/// always, whatever the extension says here.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
#[non_exhaustive]
pub enum EventSharing {
    /// A schema with the extension shares no events: each subscriber resolves its own, with
    /// all hooks. This is for an extension that changes or checks fields by who asks, that
    /// gives resolvers data in `execute`, or that keeps account of the resolvers of each
    /// response.
    #[default]
    Never,
    /// Events are shared, and `resolve` is not called for them. This is for an extension that
    /// does not have that hook, or that can do without it.
    WithoutResolve,
    /// Events are shared, and `resolve` is called once for each field of an event, for all of
    /// the group. This is for an extension whose `resolve` does the same for all subscribers
    /// with the same query, variables and scope.
    ///
    /// It is called on an instance that [`ExtensionFactory::create`] makes for the event, on
    /// the task that resolves it. No other hook of this instance is called, and its context has
    /// the data of the schema and what the hub gives the resolvers, but none of a request or a
    /// session.
    ResolveOnce,
}

/// Extension factory
///
/// Used to create an extension instance.
pub trait ExtensionFactory: Send + Sync + 'static {
    /// Create an extended instance.
    fn create(&self) -> Arc<dyn Extension>;

    /// Whether a request has an instance at all. This is asked when the request
    /// starts. A request without extensions runs as fast as that of a schema
    /// without any.
    fn is_enabled(&self) -> bool {
        true
    }

    /// Whether subscribers can share the events of a subscription in a schema with this
    /// extension. By default they cannot, as only the extension knows whether it does something
    /// that is for one of them. The answer has to stay the same.
    ///
    /// ```
    /// use std::sync::Arc;
    ///
    /// use graphql_turbo::extensions::*;
    ///
    /// /// Counts responses, and has no `resolve`.
    /// struct Counts;
    ///
    /// impl ExtensionFactory for Counts {
    ///     fn create(&self) -> Arc<dyn Extension> {
    ///         Arc::new(CountsExtension)
    ///     }
    ///
    ///     fn event_sharing(&self) -> EventSharing {
    ///         EventSharing::WithoutResolve
    ///     }
    /// }
    ///
    /// struct CountsExtension;
    ///
    /// impl Extension for CountsExtension {}
    /// ```
    fn event_sharing(&self) -> EventSharing {
        EventSharing::Never
    }

    /// The name of the type of the factory itself, also behind a `dyn ExtensionFactory`.
    #[doc(hidden)]
    fn factory_type_name(&self) -> &'static str {
        std::any::type_name::<Self>()
    }
}

pub(crate) struct Extensions {
    extensions: Box<[Arc<dyn Extension>]>,
    /// Bit `i` is set if extension `i` has nothing to do for a field, or once it is
    /// seen to use the default [`Extension::resolve`]. When every extension does, fields and list items
    /// skip the per-field hooks, which would only pass each one straight through.
    pass_through_resolve: AtomicU32,
    /// Bit `i` is set if the extension of factory `i` of the schema is there. They
    /// are in the order of the factories.
    present: u32,
    schema_env: SchemaEnv,
    session_data: SharedData,
    query_data: Option<SharedData>,
}

impl Clone for Extensions {
    fn clone(&self) -> Self {
        Extensions {
            extensions: self.extensions.clone(),
            // The clone holds the same extension instances.
            pass_through_resolve: AtomicU32::new(self.pass_through_resolve.load(Ordering::Relaxed)),
            present: self.present,
            schema_env: self.schema_env.clone(),
            session_data: self.session_data.clone(),
            query_data: self.query_data.clone(),
        }
    }
}

impl Extensions {
    /// The extensions that a request has of those of the schema.
    pub(crate) fn new(
        factories: &[Box<dyn ExtensionFactory>],
        schema_env: SchemaEnv,
        session_data: SharedData,
    ) -> Self {
        Self::of(factories, |_| true, schema_env, session_data)
    }

    /// Those that are told of the fields of an event that is resolved for several subscribers.
    #[cfg(feature = "shared-subscriptions")]
    pub(crate) fn of_group(schema_env: SchemaEnv) -> Self {
        let env = schema_env.clone();
        let is_told = |factory: &dyn ExtensionFactory| match factory.event_sharing() {
            EventSharing::ResolveOnce => true,
            EventSharing::Never | EventSharing::WithoutResolve => false,
        };
        Self::of(&env.extensions, is_told, schema_env, SharedData::default())
    }

    #[inline]
    fn of(
        factories: &[Box<dyn ExtensionFactory>],
        is_wanted: impl Fn(&dyn ExtensionFactory) -> bool,
        schema_env: SchemaEnv,
        session_data: SharedData,
    ) -> Self {
        let mut present = 0;
        // Most often all of them are there, and the list has the right size at once.
        let mut extensions = Vec::with_capacity(factories.len());
        for (idx, factory) in factories.iter().enumerate() {
            if is_wanted(&**factory) && factory.is_enabled() {
                present |= 1_u32.checked_shl(idx as u32).unwrap_or(0);
                extensions.push(factory.create());
            }
        }
        let pass_through = extensions
            .iter()
            .take(32)
            .enumerate()
            .filter(|(_, extension)| !extension.has_resolve())
            .fold(0, |bits, (idx, _)| bits | 1 << idx);
        Extensions {
            extensions: extensions.into_boxed_slice(),
            pass_through_resolve: AtomicU32::new(pass_through),
            present,
            schema_env,
            session_data,
            query_data: None,
        }
    }

    #[inline]
    pub(crate) fn attach_query_data(&mut self, data: SharedData) {
        self.query_data = Some(data);
    }

    /// Whether resolving a field needs to go through [`Extensions::resolve`]:
    /// some extension overrides [`Extension::resolve`], or has not resolved a
    /// field yet in this request, so it is not yet known whether it does.
    #[inline]
    pub(crate) fn has_resolve_hooks(&self) -> bool {
        !self.extensions.is_empty() && self.tells(0)
    }

    /// The same for a field with these [`unwanted`](Extensions::unwanted).
    #[inline(never)]
    pub(crate) fn tells(&self, unwanted: u32) -> bool {
        let left_out = || self.pass_through_resolve.load(Ordering::Relaxed) | unwanted;
        match self.extensions.len() {
            0 => false,
            len @ 1..=31 => left_out() != (1 << len) - 1,
            32 => left_out() != u32::MAX,
            _ => true,
        }
    }

    #[inline]
    pub(crate) fn create_context(&self) -> ExtensionContext<'_> {
        ExtensionContext {
            schema_env: &self.schema_env,
            session_data: &self.session_data,
            query_data: self.query_data.as_deref(),
        }
    }

    /// What the request has under this type, or else its session.
    pub(crate) fn data(&self, id: &TypeId) -> Option<&Box<dyn Any + Send + Sync>> {
        let query_data = self.query_data.as_deref();
        query_data
            .and_then(|data| data.get(id))
            .or_else(|| self.session_data.get(id))
    }

    /// The limits that the data of the request, or else that of its session, is marked with.
    /// Inlined up to where there is data, as most requests have none.
    #[inline]
    pub(crate) fn limit_mode(&self) -> Option<LimitMode> {
        if self.session_data.is_none() && self.query_data.as_ref().is_none_or(SharedData::is_none) {
            return None;
        }
        self.data(&TypeId::of::<LimitMode>())?
            .downcast_ref()
            .copied()
    }

    /// Whether there is nothing to call. Each of the futures below takes memory for
    /// its hook, also in the one that awaits it, so they are only for when there is.
    pub(crate) fn is_empty(&self) -> bool {
        self.extensions.is_empty()
    }

    pub(crate) async fn request(&self, request_fut: RequestFut<'_>) -> Response {
        let next = NextRequest {
            chain: &self.extensions,
            request_fut,
        };
        next.run(&self.create_context()).await
    }

    pub fn subscribe<'s>(&self, stream: BoxStream<'s, Response>) -> BoxStream<'s, Response> {
        let next = NextSubscribe {
            chain: &self.extensions,
        };
        next.run(&self.create_context(), stream)
    }

    pub(crate) fn persisted_query(&self, event: PersistedQueryEvent) {
        let ctx = self.create_context();
        for extension in &self.extensions {
            extension.persisted_query(&ctx, event);
        }
    }

    /// Whether an extension wants to be told what the request uses of the limits.
    #[inline]
    pub(crate) fn want_limits_used(&self) -> bool {
        if self.is_empty() {
            return false;
        }
        let ctx = self.create_context();
        let mut extensions = self.extensions.iter();
        extensions.any(|extension| extension.wants_limits_used(&ctx))
    }

    pub(crate) fn limits_used(&self, used: &LimitsUsed) {
        let ctx = self.create_context();
        let usage = LimitUsage::new(used, &self.schema_env);
        for extension in &self.extensions {
            if extension.wants_limits_used(&ctx) {
                extension.limits_used(&ctx, &usage);
            }
        }
    }

    #[cfg(feature = "incremental-delivery")]
    pub(crate) fn limits_used_so_far(&self, used: &LimitsUsed) {
        let ctx = self.create_context();
        let usage = LimitUsage::new(used, &self.schema_env);
        for extension in &self.extensions {
            if extension.wants_limits_used(&ctx) {
                extension.limits_used_so_far(&ctx, &usage);
            }
        }
    }

    #[cfg(feature = "incremental-delivery")]
    pub(crate) fn delivered(&self, response: &Response) {
        if self.is_empty() {
            return;
        }
        let ctx = self.create_context();
        for extension in &self.extensions {
            extension.delivered(&ctx, response);
        }
    }

    pub(crate) fn prepare_request<'a>(
        &'a self,
        request: &'a mut Request,
    ) -> BoxFuture<'a, ServerResult<()>> {
        Box::pin(async move {
            let next = NextPrepareRequest {
                chain: &self.extensions,
            };
            // It is of the HTTP request, also if an extension makes another one.
            let condition = std::mem::take(&mut request.condition);
            #[cfg(feature = "dynamic-schema")]
            let root = KeptRoot::take_from(request);
            let taken = std::mem::replace(request, Request::new(String::new()));
            let prepared = next.run(&self.create_context(), taken).await;
            let prepared = prepared.map(|prepared| *request = prepared);
            request.condition = condition;
            #[cfg(feature = "dynamic-schema")]
            root.put_into(request);
            prepared
        })
    }

    /// Also says whether the document is the one that `parse` made.
    pub(crate) fn parse_query<'a>(
        &'a self,
        query: &'a str,
        variables: &'a Variables,
        parse: impl FnOnce() -> ServerResult<Arc<ExecutableDocument>> + Send + 'a,
    ) -> BoxFuture<'a, ServerResult<(Arc<ExecutableDocument>, bool)>> {
        Box::pin(async move {
            // Weak, so that an extension can still take the document apart. It keeps the
            // place in memory, where no other document can be then.
            let parsed = OnceLock::new();
            let parse_query_fut = async {
                let document = parse();
                if let Ok(document) = &document {
                    let _ = parsed.set(Arc::downgrade(document));
                }
                document
            };
            futures_util::pin_mut!(parse_query_fut);
            let next = NextParseQuery {
                chain: &self.extensions,
                parse_query_fut: &mut parse_query_fut,
            };
            let context = self.create_context();
            let document = next.run(&context, query, variables).await?;
            let is_parsed = parsed
                .get()
                .is_some_and(|parsed| std::ptr::eq(Weak::as_ptr(parsed), &*document));
            Ok((document, is_parsed))
        })
    }

    pub(crate) fn validation<'a>(
        &'a self,
        validate: impl FnOnce() -> Result<ValidationResult, Vec<ServerError>> + Send + 'a,
    ) -> BoxFuture<'a, Result<ValidationResult, Vec<ServerError>>> {
        Box::pin(async move {
            let validation_fut = async move { validate() };
            futures_util::pin_mut!(validation_fut);
            let next = NextValidation {
                chain: &self.extensions,
                validation_fut: &mut validation_fut,
            };
            next.run(&self.create_context()).await
        })
    }

    pub fn execute<'a, F, T>(
        &'a self,
        operation_name: Option<&'a str>,
        execute_fut_factory: F,
    ) -> BoxFuture<'a, Response>
    where
        F: FnOnce(Option<Data>) -> T + Send + 'a,
        T: Future<Output = Response> + Send + 'a,
    {
        if self.extensions.is_empty() {
            return Box::pin(execute_fut_factory(None));
        }
        self.execute_boxed(
            operation_name,
            Box::new(ExecuteFn(execute_fut_factory, PhantomData)),
        )
    }

    fn execute_boxed<'a>(
        &'a self,
        operation_name: Option<&'a str>,
        execute_fut_factory: Box<dyn ExecuteFutFactory + 'a>,
    ) -> BoxFuture<'a, Response> {
        Box::pin(async move {
            let next = NextExecute {
                chain: &self.extensions,
                execute_fut_factory,
                execute_data: None,
            };
            next.run(&self.create_context(), operation_name).await
        })
    }

    /// Which extensions do not want a field: bit `i` is for extension `i`.
    ///
    /// `known` has the answers so far, for all requests, by the factories of the
    /// schema: those that were asked are in the upper half, and those that said no
    /// in the lower one. The factories that are not in it are always told.
    /// Extensions with nothing to do in this request are not asked in it.
    pub(crate) fn unwanted(
        &self,
        known: &AtomicU64,
        parent_type: &str,
        field: &str,
        is_for_introspection: bool,
    ) -> u32 {
        let done = self.pass_through_resolve.load(Ordering::Relaxed);
        let places = || {
            let present = (0..32_u32).filter(|place| self.present & (1 << place) != 0);
            self.extensions.iter().zip(present).enumerate()
        };
        let mut answers = known.load(Ordering::Relaxed);
        // With all of the factories there, the place of an extension is its number.
        let all = self.present & self.present.wrapping_add(1) == 0;
        let asked = (answers >> 32) as u32;
        if all && (asked | done) & self.present == self.present {
            return answers as u32 & self.present;
        }
        let missing = |answers: u64, at: usize, place: u32| {
            done & (1 << at) == 0 && answers & (1 << (place + 32)) == 0
        };
        if places().any(|(at, (_, place))| missing(answers, at, place)) {
            let registry = &self.schema_env.registry;
            let ty = registry.types.get(parent_type);
            let Some(field) = ty.and_then(|ty| ty.field_by_name(field)) else {
                return 0;
            };
            let field = FieldInfo {
                parent_type,
                field,
                concrete_type: field.concrete_type(registry),
                is_for_introspection,
            };
            for (at, (extension, place)) in places() {
                if missing(answers, at, place) {
                    let no = u64::from(!extension.wants(&field));
                    answers |= 1 << (place + 32) | no << place;
                }
            }
            known.fetch_or(answers, Ordering::Relaxed);
        }
        places().fold(0, |unwanted, (at, (_, place))| {
            unwanted | ((answers >> place & 1) as u32) << at
        })
    }

    /// Resolves a field through the extensions but the `unwanted` ones. No `async fn`: who
    /// awaits this, once for each field and item, has no room for `info`, and what is made
    /// here is not on the stack below the resolver.
    #[inline(never)]
    pub(crate) fn resolve<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        unwanted: u32,
        info: ResolveInfo<'a>,
        resolve_fut: ResolveFut<'a>,
    ) -> NextFuture<'a, ServerResult<Option<Value>>> {
        let next = NextResolve {
            chain: &self.extensions,
            resolve_fut,
            index: 0,
            current: None,
            pass_through: &self.pass_through_resolve,
            unwanted,
        };
        next.run(ctx, info)
    }
}
