use std::{fmt::Write, sync::Arc};

use futures_util::{FutureExt, StreamExt, stream::BoxStream};
use tracing::{Level, span, span_enabled};
use tracing_futures::Instrument;

use crate::{
    PathSegment, Response, ServerError, ServerResult, ValidationResult, Value, Variables,
    extensions::{
        BoxFuture, Extension, ExtensionContext, ExtensionFactory, FieldInfo, NextExecute,
        NextParseQuery, NextRequest, NextResolve, NextSubscribe, NextValidation, ResolveInfo,
    },
    parser::types::ExecutableDocument,
    registry::{MetaType, MetaTypeName},
};

/// Tracing extension
///
/// All spans and events have the target `graphql_turbo::graphql`.
///
/// - At the level `INFO` there are the spans `request` or `subscribe`, `parse`,
///   `validation` and `execute`, which has the name of the `operation`. Each error of
///   the response is an event `error` with its `code` and its `path`.
/// - At the level `DEBUG` each field has the span `field` with its `path`,
///   `parent_type` and `return_type`, unless it is a scalar or an enum.
///
/// Nothing in them is a value that the client sent, or one that a resolver
/// returned. [`with_document`](TracingConfig::with_document) and
/// [`with_error_messages`](TracingConfig::with_error_messages) add what can have
/// such values.
///
/// It is asked once, at the start of a request, whether a subscriber takes these
/// spans. If none does, the request runs as if the schema did not have the
/// extension, and if none takes those of fields, no field is told to it.
///
/// # References
///
/// <https://crates.io/crates/tracing>
///
/// # Examples
///
/// ```no_run
/// use graphql_turbo::{extensions::Tracing, *};
///
/// #[derive(SimpleObject)]
/// struct Query {
///     value: i32,
/// }
///
/// let schema = Schema::build(Query { value: 100 }, EmptyMutation, EmptySubscription)
///     .extension(Tracing)
///     .finish().unwrap();
///
/// # tokio::runtime::Runtime::new().unwrap().block_on(async {
/// schema.execute(Request::new("{ value }")).await;
/// # });
/// ```
#[cfg_attr(docsrs, doc(cfg(feature = "tracing")))]
pub struct Tracing;

impl Tracing {
    /// Create a configurable tracing extension.
    ///
    /// # Example
    ///
    /// ```no_run
    /// use graphql_turbo::{extensions::Tracing, *};
    ///
    /// #[derive(SimpleObject)]
    /// struct Query {
    ///     value: i32,
    /// }
    ///
    /// // Trace all fields including scalars
    /// let schema = Schema::build(Query { value: 100 }, EmptyMutation, EmptySubscription)
    ///     .extension(Tracing::config().with_trace_scalars(true))
    ///     .finish().unwrap();
    /// ```
    pub fn config() -> TracingConfig {
        TracingConfig::default()
    }
}

impl ExtensionFactory for Tracing {
    fn create(&self) -> Arc<dyn Extension> {
        Self::config().create()
    }

    fn is_enabled(&self) -> bool {
        Self::config().is_enabled()
    }
}

/// Configuration for the [`Tracing`] extension.
#[cfg_attr(docsrs, doc(cfg(feature = "tracing")))]
#[derive(Clone, Copy, Debug, Default)]
pub struct TracingConfig {
    trace_scalars: bool,
    document: bool,
    error_messages: bool,
}

impl TracingConfig {
    /// Enable or disable tracing for scalar and enum field resolutions.
    ///
    /// When `false` (the default), spans are not created for fields that return
    /// scalar or enum types. This significantly reduces the number of spans
    /// generated, preventing span explosion in queries with many scalar fields.
    ///
    /// When `true`, spans are created for all field resolutions, including
    /// scalars and enums.
    #[must_use]
    pub fn with_trace_scalars(mut self, trace_scalars: bool) -> Self {
        self.trace_scalars = trace_scalars;
        self
    }

    /// Set whether the span `parse` has the text of the document as `source`. It is
    /// not there by default, as it has the arguments and the variables with their
    /// values, which can be personal data.
    #[must_use]
    pub fn with_document(mut self, document: bool) -> Self {
        self.document = document;
        self
    }

    /// Set whether the event of an error has its message as `error`. It is not there by
    /// default, as the message of a resolver can have personal data.
    #[must_use]
    pub fn with_error_messages(mut self, error_messages: bool) -> Self {
        self.error_messages = error_messages;
        self
    }
}

impl ExtensionFactory for TracingConfig {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(TracingExtension {
            config: *self,
            fields: takes_fields(),
        })
    }

    fn is_enabled(&self) -> bool {
        span_enabled!(target: "graphql_turbo::graphql", Level::INFO) || takes_fields()
    }
}

fn takes_fields() -> bool {
    span_enabled!(
        target: "graphql_turbo::graphql",
        Level::DEBUG,
        path,
        parent_type,
        return_type
    )
}

struct TracingExtension {
    config: TracingConfig,
    /// Whether a subscriber took the spans of fields when the request came.
    fields: bool,
}

impl TracingExtension {
    /// Whether a field with this type has a span.
    fn traces(&self, ctx: &ExtensionContext<'_>, info: &ResolveInfo<'_>) -> bool {
        !info.is_for_introspection
            && (self.config.trace_scalars || {
                let name = MetaTypeName::concrete_typename(info.return_type);
                let ty = ctx.schema_env.registry.types.get(name);
                !ty.is_some_and(MetaType::is_leaf)
            })
    }
}

impl TracingConfig {
    fn tell_errors(self, response: &Response) {
        for err in &response.errors {
            tracing::info!(
                target: "graphql_turbo::graphql",
                code = err.code.map(|code| code.as_str()),
                path = (!err.path().is_empty()).then(|| path_of(err)),
                error = self.error_messages.then_some(err.message.as_str()),
                "error",
            );
        }
    }
}

/// The path of an error as the one of a field is written.
fn path_of(err: &ServerError) -> String {
    let mut path = String::new();
    for (idx, segment) in err.path().iter().enumerate() {
        let dot = if idx == 0 { "" } else { "." };
        let _ = match segment {
            PathSegment::Field(name) => write!(path, "{dot}{name}"),
            PathSegment::Index(at) => write!(path, "{dot}{at}"),
        };
    }
    path
}

impl Extension for TracingExtension {
    fn request<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        next: NextRequest<'a>,
    ) -> BoxFuture<'a, Response> {
        Box::pin(
            next.run(ctx)
                .inspect(|response| self.config.tell_errors(response))
                .instrument(span!(
                    target: "graphql_turbo::graphql",
                    Level::INFO,
                    "request",
                )),
        )
    }

    fn subscribe<'s>(
        &self,
        ctx: &ExtensionContext<'_>,
        stream: BoxStream<'s, Response>,
        next: NextSubscribe<'_>,
    ) -> BoxStream<'s, Response> {
        let config = self.config;
        let stream = next.run(ctx, stream);
        let told = stream.inspect(move |response| config.tell_errors(response));
        Box::pin(told.instrument(span!(
            target: "graphql_turbo::graphql",
            Level::INFO,
            "subscribe",
        )))
    }

    fn parse_query<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        query: &'a str,
        variables: &'a Variables,
        next: NextParseQuery<'a>,
    ) -> BoxFuture<'a, ServerResult<Arc<ExecutableDocument>>> {
        let span = span!(
            target: "graphql_turbo::graphql",
            Level::INFO,
            "parse",
            source = tracing::field::Empty
        );
        let parse = next.run(ctx, query, variables);
        if !self.config.document || span.is_disabled() {
            return Box::pin(parse.instrument(span));
        }
        let source_of = span.clone();
        let record = move |parsed: &ServerResult<Arc<ExecutableDocument>>| {
            if let Ok(doc) = parsed {
                let source = ctx.stringify_execute_doc(doc, variables);
                source_of.record("source", source.as_str());
            }
        };
        Box::pin(parse.inspect(record).instrument(span))
    }

    fn validation<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        next: NextValidation<'a>,
    ) -> BoxFuture<'a, Result<ValidationResult, Vec<ServerError>>> {
        Box::pin(next.run(ctx).instrument(span!(
            target: "graphql_turbo::graphql",
            Level::INFO,
            "validation"
        )))
    }

    fn execute<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        operation_name: Option<&'a str>,
        next: NextExecute<'a>,
    ) -> BoxFuture<'a, Response> {
        let span = span!(
            target: "graphql_turbo::graphql",
            Level::INFO,
            "execute",
            operation = operation_name
        );
        Box::pin(next.run(ctx, operation_name).instrument(span))
    }

    fn resolve<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        info: ResolveInfo<'a>,
        next: NextResolve<'a>,
    ) -> BoxFuture<'a, ServerResult<Option<Value>>> {
        if !self.traces(ctx, &info) {
            return next.run(ctx, info).into_boxed();
        }
        let span = span!(
            target: "graphql_turbo::graphql",
            Level::DEBUG,
            "field",
            path = %info.path_node,
            parent_type = info.parent_type,
            return_type = info.return_type,
        );
        Box::pin(next.run(ctx, info).instrument(span))
    }

    fn wants(&self, field: &FieldInfo<'_>) -> bool {
        !field.is_for_introspection && (self.config.trace_scalars || !field.is_leaf())
    }

    fn has_resolve(&self) -> bool {
        self.fields
    }
}
