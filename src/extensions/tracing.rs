use std::sync::Arc;

use futures_util::{TryFutureExt, stream::BoxStream};
use tracing::{Level, span};
use tracing_futures::Instrument;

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
        Box::pin(next.run(ctx, stream).instrument(span!(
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
