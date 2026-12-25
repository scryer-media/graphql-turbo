use std::{
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
};

use futures_util::{Stream, TryFutureExt, stream::BoxStream};
use tracing::{Instrument, Level, Span, span};

use crate::{
    Response, ServerError, ServerResult, ValidationResult, Value, Variables,
    extensions::{
        BoxFuture, Extension, ExtensionContext, ExtensionFactory, NextExecute, NextParseQuery,
        NextRequest, NextResolve, NextSubscribe, NextValidation, ResolveInfo,
    },
    parser::types::ExecutableDocument,
    registry::MetaTypeName,
};

/// Tracing extension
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
        Arc::new(TracingExtension {
            trace_scalars: false,
        })
    }
}

/// Configuration for the [`Tracing`] extension.
#[cfg_attr(docsrs, doc(cfg(feature = "tracing")))]
#[derive(Clone, Copy, Debug, Default)]
pub struct TracingConfig {
    trace_scalars: bool,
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
    pub fn with_trace_scalars(mut self, trace_scalars: bool) -> Self {
        self.trace_scalars = trace_scalars;
        self
    }
}

impl ExtensionFactory for TracingConfig {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(TracingExtension {
            trace_scalars: self.trace_scalars,
        })
    }
}

struct TracingExtension {
    trace_scalars: bool,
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
        Box::pin(async move {
            next.run(ctx)
                .instrument(span!(
                    target: "graphql_turbo::graphql",
                    Level::INFO,
                    "request",
                ))
                .await
        })
    }

    fn subscribe<'s>(
        &self,
        ctx: &ExtensionContext<'_>,
        stream: BoxStream<'s, Response>,
        next: NextSubscribe<'_>,
    ) -> BoxStream<'s, Response> {
        Box::pin(InSpan {
            stream: next.run(ctx, stream),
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
        Box::pin(async move {
            let span = span!(
                target: "graphql_turbo::graphql",
                Level::INFO,
                "parse",
                source = tracing::field::Empty
            );
            async move {
                let res = next.run(ctx, query, variables).await;
                if let Ok(doc) = &res {
                    tracing::Span::current()
                        .record("source", ctx.stringify_execute_doc(doc, variables).as_str());
                }
                res
            }
            .instrument(span)
            .await
        })
    }

    fn validation<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        next: NextValidation<'a>,
    ) -> BoxFuture<'a, Result<ValidationResult, Vec<ServerError>>> {
        Box::pin(async move {
            let span = span!(
                target: "graphql_turbo::graphql",
                Level::INFO,
                "validation"
            );
            next.run(ctx).instrument(span).await
        })
    }

    fn execute<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        operation_name: Option<&'a str>,
        next: NextExecute<'a>,
    ) -> BoxFuture<'a, Response> {
        Box::pin(async move {
            let span = span!(
                target: "graphql_turbo::graphql",
                Level::INFO,
                "execute"
            );
            next.run(ctx, operation_name).instrument(span).await
        })
    }

    fn resolve<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        info: ResolveInfo<'a>,
        next: NextResolve<'a>,
    ) -> BoxFuture<'a, ServerResult<Option<Value>>> {
        Box::pin(async move {
            // Check if we should skip tracing for this field
            let should_trace = if info.is_for_introspection {
                false
            } else if !self.trace_scalars {
                // Check if the return type is a scalar or enum (leaf type)
                let concrete_type = MetaTypeName::concrete_typename(info.return_type);
                !ctx.schema_env
                    .registry
                    .types
                    .get(concrete_type)
                    .map(crate::registry::MetaType::is_leaf)
                    .unwrap_or(false)
            } else {
                true
            };

            let span = if should_trace {
                Some(span!(
                    target: "graphql_turbo::graphql",
                    Level::INFO,
                    "field",
                    path = %info.path_node,
                    parent_type = %info.parent_type,
                    return_type = %info.return_type,
                ))
            } else {
                None
            };

            let fut = next.run(ctx, info).inspect_err(|err| {
                tracing::info!(
                    target: "graphql_turbo::graphql",
                    error = %err.message,
                    "error",
                );
            });
            match span {
                Some(span) => fut.instrument(span).await,
                None => fut.await,
            }
        })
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

        let all = Tracing::config().with_trace_scalars(true);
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
        use std::collections::HashMap;

        use crate::dataloader::{DataLoader, HashMapCache, Loader};

        struct Names(Spans);

        impl Loader<i32> for Names {
            type Value = &'static str;
            type Error = std::convert::Infallible;

            async fn load(&self, keys: &[i32]) -> Result<HashMap<i32, &'static str>, Self::Error> {
                Ok(keys.iter().map(|key| (*key, self.0.now())).collect())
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
                assert_eq!(many, HashMap::from([(2, "fed"), (3, "fed")]));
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
                "load_one",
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
