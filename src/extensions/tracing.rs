// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
};

use futures_util::{FutureExt, Stream, StreamExt, stream::BoxStream};
use tracing::{Instrument, Level, Span, span, span_enabled};

use crate::{
    Response, ServerError, ServerResult, ValidationResult, Value, Variables,
    extensions::{
        BoxFuture, EventSharing, Extension, ExtensionContext, ExtensionFactory, FieldInfo,
        NextExecute, NextParseQuery, NextRequest, NextResolve, NextSubscribe, NextValidation,
        ResolveInfo, TellOptions,
    },
    parser::types::ExecutableDocument,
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
/// returned. [`with_options`](Tracing::with_options) adds what can have such values: the
/// span `parse` then has the text of the document as `source` and the `variables`, and
/// the event of an error has its message as `error`. It also gives fields that are
/// scalars or enums a span.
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
    /// The extension that also tells what `options` allow.
    ///
    /// ```no_run
    /// use graphql_turbo::{
    ///     extensions::{TellOptions, Tracing},
    ///     *,
    /// };
    ///
    /// #[derive(SimpleObject)]
    /// struct Query {
    ///     value: i32,
    /// }
    ///
    /// // Trace all fields including scalars
    /// let options = TellOptions::new().with_scalars(true);
    /// let schema = Schema::build(Query { value: 100 }, EmptyMutation, EmptySubscription)
    ///     .extension(Tracing::with_options(options))
    ///     .finish().unwrap();
    /// ```
    #[must_use]
    pub fn with_options(options: TellOptions) -> impl ExtensionFactory {
        TracingFactory(options)
    }
}

impl ExtensionFactory for Tracing {
    fn create(&self) -> Arc<dyn Extension> {
        TracingFactory(TellOptions::new()).create()
    }

    fn is_enabled(&self) -> bool {
        is_taken()
    }

    fn event_sharing(&self) -> EventSharing {
        TracingFactory(TellOptions::new()).event_sharing()
    }
}

struct TracingFactory(TellOptions);

impl ExtensionFactory for TracingFactory {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(TracingExtension {
            options: self.0,
            fields: takes_fields(),
        })
    }

    fn is_enabled(&self) -> bool {
        is_taken()
    }

    /// The spans of the fields are where the resolvers run.
    fn event_sharing(&self) -> EventSharing {
        EventSharing::ResolveOnce
    }
}

/// Whether a subscriber takes any of the spans.
fn is_taken() -> bool {
    span_enabled!(target: "graphql_turbo::graphql", Level::INFO) || takes_fields()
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
    options: TellOptions,
    /// Whether a subscriber took the spans of fields when the request came.
    fields: bool,
}

fn tell_errors(options: TellOptions, response: &Response) {
    for err in response.all_errors() {
        tracing::info!(
            target: "graphql_turbo::graphql",
            code = err.code.map(crate::ErrorCode::as_str),
            path = err.path_text(),
            error = options.error_messages.then_some(err.message.as_str()),
            "error",
        );
    }
}

/// A stream that is polled in a span.
struct InSpan<'s> {
    stream: BoxStream<'s, Response>,
    span: Span,
}

impl Stream for InSpan<'_> {
    type Item = Response;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Response>> {
        let this = &mut *self;
        let _in_span = this.span.enter();
        this.stream.as_mut().poll_next(cx)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.stream.size_hint()
    }
}

impl Extension for TracingExtension {
    fn request<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        next: NextRequest<'a>,
    ) -> BoxFuture<'a, Response> {
        Box::pin(
            next.run(ctx)
                .inspect(|response| tell_errors(self.options, response))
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
        let options = self.options;
        let stream = next.run(ctx, stream);
        let told = stream.inspect(move |response| tell_errors(options, response));
        Box::pin(InSpan {
            stream: Box::pin(told),
            span: span!(
                target: "graphql_turbo::graphql",
                Level::INFO,
                "subscribe",
            ),
        })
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
            source = tracing::field::Empty,
            variables = tracing::field::Empty,
        );
        let parse = next.run(ctx, query, variables);
        if self.options.variables && !span.is_disabled() {
            span.record("variables", variables.to_string().as_str());
        }
        if !self.options.document || span.is_disabled() {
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
        let span = span!(
            target: "graphql_turbo::graphql",
            Level::DEBUG,
            "field",
            path = %info.path_node.shortened(),
            parent_type = info.parent_type,
            return_type = info.return_type,
        );
        Box::pin(next.run(ctx, info).instrument(span))
    }

    fn wants(&self, field: &FieldInfo<'_>) -> bool {
        !field.is_for_introspection && (self.options.scalars || !field.is_leaf())
    }

    fn has_resolve(&self) -> bool {
        self.fields
    }
}

#[cfg(all(test, feature = "resolvers"))]
mod tests {
    use std::sync::Mutex;

    use futures_util::StreamExt;
    use tracing::{
        Event, Metadata, Subscriber,
        span::{Attributes, Id, Record},
    };

    use crate::{EmptyMutation, Object, Schema, Subscription, Value, value};

    /// Knows which spans there were and which ones it is in.
    #[derive(Clone, Default)]
    struct Spans(Arc<Mutex<(Vec<&'static str>, Vec<usize>)>>);

    impl Spans {
        /// The span that the thread is in.
        fn now(&self) -> &'static str {
            let (names, entered) = &*self.0.lock().unwrap();
            entered.last().map_or("none", |index| names[*index])
        }
    }

    impl Subscriber for Spans {
        fn enabled(&self, metadata: &Metadata<'_>) -> bool {
            metadata.target().starts_with("graphql_turbo::")
        }

        fn new_span(&self, span: &Attributes<'_>) -> Id {
            let names = &mut self.0.lock().unwrap().0;
            names.push(span.metadata().name());
            Id::from_u64(names.len() as u64)
        }

        fn enter(&self, span: &Id) {
            self.0.lock().unwrap().1.push(span.into_u64() as usize - 1);
        }

        fn exit(&self, span: &Id) {
            let left = self.0.lock().unwrap().1.pop();
            assert_eq!(left, Some(span.into_u64() as usize - 1));
        }

        fn record(&self, _: &Id, _: &Record<'_>) {}

        fn record_follows_from(&self, _: &Id, _: &Id) {}

        fn event(&self, _: &Event<'_>) {}
    }

    use super::*;

    struct Root(Spans);

    #[Object(internal)]
    impl Root {
        async fn span(&self) -> &'static str {
            self.0.now()
        }
    }

    #[Subscription(internal, name = "Later")]
    impl Root {
        async fn spans(&self) -> impl Stream<Item = &'static str> {
            let spans = self.0.clone();
            futures_util::stream::repeat_with(move || spans.now()).take(2)
        }
    }

    fn answers<E: ExtensionFactory>(extension: E, query: &str) -> (Vec<Value>, Vec<&'static str>) {
        let spans = Spans::default();
        let schema = Schema::build(Root(spans.clone()), EmptyMutation, Root(spans.clone()))
            .extension(extension)
            .finish()
            .unwrap();
        let _another = tracing::Dispatch::new(Spans::default());
        let answers = tracing::subscriber::with_default(spans.clone(), || {
            let responses = schema.execute_stream(query);
            futures_util::FutureExt::now_or_never(responses.collect::<Vec<_>>()).unwrap()
        });
        assert_eq!(spans.now(), "none");
        let data = |response: Response| response.into_result().unwrap().data;
        let answers = answers.into_iter().map(data).collect();
        let names = spans.0.lock().unwrap().0.clone();
        (answers, names)
    }

    #[test]
    fn an_operation_runs_in_its_spans() {
        let (answer, spans) = answers(Tracing, "{ span }");
        assert_eq!(answer, [value!({ "span": "execute" })]);
        assert_eq!(spans, ["subscribe", "parse", "validation", "execute"]);

        let all = Tracing::with_options(TellOptions::new().with_scalars(true));
        let (answer, spans) = answers(all, "{ span }");
        assert_eq!(answer, [value!({ "span": "field" })]);
        assert_eq!(
            spans,
            ["subscribe", "parse", "validation", "execute", "field"]
        );
    }

    #[test]
    fn a_subscription_runs_in_its_span() {
        let (answer, spans) = answers(Tracing, "subscription { spans }");
        assert_eq!(
            answer,
            [
                value!({ "spans": "subscribe" }),
                value!({ "spans": "subscribe" })
            ]
        );
        assert_eq!(spans.first(), Some(&"subscribe"));
    }

    #[cfg(all(feature = "dataloader", feature = "tokio"))]
    #[test]
    fn a_loader_is_called_in_its_spans() {
        use crate::dataloader::{DataLoader, HashMapCache, Loader};

        struct Names(Spans);

        impl Loader<i32> for Names {
            type Value = &'static str;
            type Error = std::convert::Infallible;

            async fn load(&self, keys: &[i32]) -> Result<Vec<Option<&'static str>>, Self::Error> {
                Ok(keys.iter().map(|_| Some(self.0.now())).collect())
            }
        }

        let spans = Spans::default();
        // With a single one, a span that another thread is the first to come to is off
        // for all, as that thread has none.
        let _another = tracing::Dispatch::new(Spans::default());
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        tracing::subscriber::with_default(spans.clone(), || {
            runtime.block_on(async {
                let loader = DataLoader::with_cache(
                    Names(spans.clone()),
                    crate::runtime::TokioSpawner::current(),
                    crate::runtime::TokioTimer::default(),
                    HashMapCache::default(),
                );
                assert_eq!(loader.load_one(1).await, Ok(Some("start_fetch")));
                loader.feed_one(2, "fed").await;
                loader.feed_many([(3, "fed")]).await;
                let many = loader.load_many([2, 3]).await.unwrap();
                assert_eq!(many.get(&2).zip(many.get(&3)), Some((&"fed", &"fed")));
                let each = loader.load_each([Some(3), None]).await;
                assert_eq!(each, Ok(vec![Some("fed"), None]));
                loader.clear_one(&3);
                loader.clear::<i32>();
            });
        });
        assert_eq!(spans.now(), "none");
        let calls = spans.0.lock().unwrap().0.clone();
        assert_eq!(
            calls,
            [
                "start_fetch",
                "feed_one",
                "feed_many",
                "load_many",
                "load_each",
                "clear_one",
                "clear"
            ]
        );
    }
}
