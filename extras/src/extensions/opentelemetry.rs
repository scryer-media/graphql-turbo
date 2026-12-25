use std::{
    fmt::Write,
    sync::{Arc, Mutex, PoisonError},
};

use futures_util::{FutureExt as _, StreamExt, TryFutureExt, stream::BoxStream};
use graphql_turbo::{
    PathSegment, Response, ServerError, ServerResult, ValidationResult, Value,
    extensions::{
        BoxFuture, Extension, ExtensionContext, ExtensionFactory, FieldInfo, NextExecute,
        NextParseQuery, NextRequest, NextResolve, NextSubscribe, NextValidation, ResolveInfo,
    },
    json,
    registry::{MetaType, MetaTypeName},
};
use graphql_turbo_parser::types::ExecutableDocument;
use graphql_turbo_value::Variables;
use opentelemetry::{
    Context as OpenTelemetryContext, Key, KeyValue,
    trace::{FutureExt, Span, SpanKind, TraceContextExt, Tracer},
};

const KEY_SOURCE: Key = Key::from_static_str("graphql.source");
const KEY_VARIABLES: Key = Key::from_static_str("graphql.variables");
const KEY_PARENT_TYPE: Key = Key::from_static_str("graphql.parentType");
const KEY_RETURN_TYPE: Key = Key::from_static_str("graphql.returnType");
const KEY_ERROR: Key = Key::from_static_str("graphql.error");
const KEY_ERROR_CODE: Key = Key::from_static_str("graphql.error.code");
const KEY_ERROR_PATH: Key = Key::from_static_str("graphql.error.path");
const KEY_COMPLEXITY: Key = Key::from_static_str("graphql.complexity");
const KEY_DEPTH: Key = Key::from_static_str("graphql.depth");

/// What the extension tells about a request.
#[derive(Clone, Copy, Default)]
struct Config {
    scalars: bool,
    document: bool,
    variables: bool,
    error_messages: bool,
}

/// OpenTelemetry extension
///
/// A request has the span `request` or `subscribe`, and in it `parse`, `validation`
/// with `graphql.complexity` and `graphql.depth`, `execute`, and one with the path of
/// each field that is not a scalar or an enum. Each error of the response is an event
/// `error` of the span of the request, with `graphql.error.code` and
/// `graphql.error.path`. An error of a field with a span is one of that span too.
///
/// Nothing in them is a value that the client sent, or one that a resolver returned.
/// [`with_document`](OpenTelemetry::with_document),
/// [`with_variables`](OpenTelemetry::with_variables) and
/// [`with_error_messages`](OpenTelemetry::with_error_messages) add what can have such
/// values.
///
/// If the span of a request does not record, as with a tracer that does nothing or a
/// request that is not sampled, the request has no other spans, and no field is told
/// to the extension.
///
/// # Example
///
/// ```ignore
/// use graphql_turbo_extras::extensions::OpenTelemetry;
///
/// let tracer = todo!("create your OpenTelemetry tracer");
///
/// let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
///     .extension(OpenTelemetry::new(tracer))
///     .finish().unwrap();
/// ```
#[cfg_attr(docsrs, doc(cfg(feature = "opentelemetry")))]
pub struct OpenTelemetry<T> {
    tracer: Arc<T>,
    config: Config,
}

impl<T> OpenTelemetry<T> {
    /// Use `tracer` to create an OpenTelemetry extension.
    pub fn new(tracer: T) -> OpenTelemetry<T>
    where
        T: Tracer + Send + Sync + 'static,
        <T as Tracer>::Span: Sync + Send,
    {
        Self {
            tracer: Arc::new(tracer),
            config: Config::default(),
        }
    }

    /// Set whether a field that returns a scalar or an enum has a span. It has none by
    /// default, as a request can have very many of them.
    #[must_use]
    pub fn with_trace_scalars(mut self, trace_scalars: bool) -> Self {
        self.config.scalars = trace_scalars;
        self
    }

    /// Set whether the span `parse` has the text of the document as `graphql.source`. It
    /// is not there by default, as it has the arguments and the variables with their
    /// values, which can be personal data. Those that are `secret` are left out.
    #[must_use]
    pub fn with_document(mut self, document: bool) -> Self {
        self.config.document = document;
        self
    }

    /// Set whether the span `parse` has the variables of the request as
    /// `graphql.variables`. They are not there by default, as they can be personal data.
    /// They are as the client sent them, also those for an argument that is `secret`.
    #[must_use]
    pub fn with_variables(mut self, variables: bool) -> Self {
        self.config.variables = variables;
        self
    }

    /// Set whether the event of an error has its message as `graphql.error`. It is not
    /// there by default, as the message of a resolver can have personal data.
    #[must_use]
    pub fn with_error_messages(mut self, error_messages: bool) -> Self {
        self.config.error_messages = error_messages;
        self
    }
}

impl<T> ExtensionFactory for OpenTelemetry<T>
where
    T: Tracer + Send + Sync + 'static,
    <T as Tracer>::Span: Sync + Send,
{
    fn create(&self) -> Arc<dyn Extension> {
        // The request starts right after this, and whether its span records says what
        // there is to do for it.
        let span = start(&*self.tracer, "request");
        Arc::new(OpenTelemetryExtension {
            tracer: self.tracer.clone(),
            config: self.config,
            records: span.is_recording(),
            span: Mutex::new(Some(span)),
        })
    }
}

fn start<T: Tracer>(tracer: &T, name: &'static str) -> T::Span {
    let builder = tracer.span_builder(name).with_kind(SpanKind::Server);
    builder.start(tracer)
}

struct OpenTelemetryExtension<T: Tracer> {
    tracer: Arc<T>,
    config: Config,
    /// Whether the span of the request does something with what it is told.
    records: bool,
    /// The span of the request, until this starts.
    span: Mutex<Option<T::Span>>,
}

impl<T> OpenTelemetryExtension<T>
where
    T: Tracer + Send + Sync + 'static,
    <T as Tracer>::Span: Sync + Send,
{
    fn root(&self, name: &'static str) -> OpenTelemetryContext {
        let span = self
            .span
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let mut span = span.unwrap_or_else(|| start(&*self.tracer, name));
        if name != "request" {
            span.update_name(name);
        }
        OpenTelemetryContext::current_with_span(span)
    }

    fn child(&self, name: &'static str) -> OpenTelemetryContext {
        OpenTelemetryContext::current_with_span(start(&*self.tracer, name))
    }

    /// Whether a field with this type has a span.
    fn traces(&self, ctx: &ExtensionContext<'_>, info: &ResolveInfo<'_>) -> bool {
        !info.is_for_introspection
            && (self.config.scalars || {
                let name = MetaTypeName::concrete_typename(info.return_type);
                let ty = ctx.schema_env.registry.types.get(name);
                !ty.is_some_and(MetaType::is_leaf)
            })
    }
}

impl Config {
    fn tell_error(self, err: &ServerError) {
        let code = err
            .code
            .map(|code| KeyValue::new(KEY_ERROR_CODE, code.as_str()));
        let message = self
            .error_messages
            .then(|| KeyValue::new(KEY_ERROR, err.message.clone()));
        let path = (!err.path().is_empty()).then(|| KeyValue::new(KEY_ERROR_PATH, path_of(err)));
        let attributes = code.into_iter().chain(path).chain(message).collect();
        let current = OpenTelemetryContext::current();
        current.span().add_event("error", attributes);
    }

    fn tell_errors(self, response: &Response) {
        for err in &response.errors {
            self.tell_error(err);
        }
    }
}

/// The path of an error as the name of the span of a field is written.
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

impl<T> Extension for OpenTelemetryExtension<T>
where
    T: Tracer + Send + Sync + 'static,
    <T as Tracer>::Span: Sync + Send,
{
    fn request<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        next: NextRequest<'a>,
    ) -> BoxFuture<'a, Response> {
        let (config, records) = (self.config, self.records);
        let answer = next.run(ctx).inspect(move |response| {
            if records {
                config.tell_errors(response);
            }
        });
        Box::pin(answer.with_context(self.root("request")))
    }

    fn subscribe<'s>(
        &self,
        ctx: &ExtensionContext<'_>,
        stream: BoxStream<'s, Response>,
        next: NextSubscribe<'_>,
    ) -> BoxStream<'s, Response> {
        let (config, records) = (self.config, self.records);
        let answers = next.run(ctx, stream).inspect(move |response| {
            if records {
                config.tell_errors(response);
            }
        });
        Box::pin(answers.with_context(self.root("subscribe")))
    }

    fn parse_query<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        query: &'a str,
        variables: &'a Variables,
        next: NextParseQuery<'a>,
    ) -> BoxFuture<'a, ServerResult<Arc<ExecutableDocument>>> {
        let parse = next.run(ctx, query, variables);
        if !self.records {
            return Box::pin(parse);
        }
        let of_span = self.child("parse");
        let told = of_span.clone();
        if self.config.variables {
            let variables = json::to_string(variables).unwrap_or_default();
            let variables = KeyValue::new(KEY_VARIABLES, variables);
            told.span().set_attribute(variables);
        }
        let document = self.config.document;
        let tell = move |doc: &Arc<ExecutableDocument>| {
            if document {
                let source = ctx.stringify_execute_doc(doc, variables);
                told.span().set_attribute(KeyValue::new(KEY_SOURCE, source));
            }
        };
        Box::pin(parse.inspect_ok(tell).with_context(of_span))
    }

    fn validation<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        next: NextValidation<'a>,
    ) -> BoxFuture<'a, Result<ValidationResult, Vec<ServerError>>> {
        let validation = next.run(ctx);
        if !self.records {
            return Box::pin(validation);
        }
        let of_span = self.child("validation");
        let told = of_span.clone();
        let tell = move |res: &ValidationResult| {
            let span = told.span();
            span.set_attribute(KeyValue::new(KEY_COMPLEXITY, res.complexity as i64));
            span.set_attribute(KeyValue::new(KEY_DEPTH, res.depth as i64));
        };
        Box::pin(validation.inspect_ok(tell).with_context(of_span))
    }

    fn execute<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        operation_name: Option<&'a str>,
        next: NextExecute<'a>,
    ) -> BoxFuture<'a, Response> {
        let execute = next.run(ctx, operation_name);
        if !self.records {
            return Box::pin(execute);
        }
        Box::pin(execute.with_context(self.child("execute")))
    }

    fn resolve<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        info: ResolveInfo<'a>,
        next: NextResolve<'a>,
    ) -> BoxFuture<'a, ServerResult<Option<Value>>> {
        if !self.records || !self.traces(ctx, &info) {
            return Box::pin(next.run(ctx, info));
        }
        let attributes = [
            KeyValue::new(KEY_PARENT_TYPE, info.parent_type.to_string()),
            KeyValue::new(KEY_RETURN_TYPE, info.return_type.to_string()),
        ];
        let span = self
            .tracer
            .span_builder(info.path_node.to_string())
            .with_kind(SpanKind::Server)
            .with_attributes(attributes)
            .start(&*self.tracer);
        let config = self.config;
        let resolve = next.run(ctx, info);
        let resolve = resolve.inspect_err(move |err| config.tell_error(err));
        Box::pin(resolve.with_context(OpenTelemetryContext::current_with_span(span)))
    }

    fn wants(&self, field: &FieldInfo<'_>) -> bool {
        !field.is_for_introspection && (self.config.scalars || !field.is_leaf())
    }

    fn has_resolve(&self) -> bool {
        self.records
    }
}
