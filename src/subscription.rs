use std::{borrow::Cow, pin::Pin};

use futures_util::stream::{Stream, StreamExt};

use crate::{
    Context, ContextSelectionSet, ErrorCode, PathSegment, Response, ServerError,
    parser::types::Selection, registry, registry::Registry,
};

/// A GraphQL subscription object
pub trait SubscriptionType: Send + Sync {
    /// Type the name.
    fn type_name() -> Cow<'static, str>;

    /// Qualified typename.
    fn qualified_type_name() -> String {
        format!("{}!", Self::type_name())
    }

    /// Create type information in the registry and return qualified typename.
    fn create_type_info(registry: &mut registry::Registry) -> String;

    /// This function returns true of type `EmptySubscription` only.
    #[doc(hidden)]
    fn is_empty() -> bool {
        false
    }

    #[doc(hidden)]
    fn create_field_stream<'a>(
        &'a self,
        ctx: &'a Context<'_>,
    ) -> Option<Pin<Box<dyn Stream<Item = Response> + Send + 'a>>>;
}

pub(crate) type BoxFieldStream<'a> = Pin<Box<dyn Stream<Item = Response> + 'a + Send>>;

/// A subscription object, without its type. A schema holds its root as this.
pub(crate) trait RootSubscription: Send + Sync {
    fn type_name(&self) -> Cow<'static, str>;

    fn field_stream<'a>(&'a self, ctx: &'a Context<'_>) -> Option<BoxFieldStream<'a>>;
}

impl<T: SubscriptionType> RootSubscription for T {
    fn type_name(&self) -> Cow<'static, str> {
        T::type_name()
    }

    fn field_stream<'a>(&'a self, ctx: &'a Context<'_>) -> Option<BoxFieldStream<'a>> {
        self.create_field_stream(ctx)
    }
}

pub(crate) fn collect_subscription_streams<'a>(
    ctx: &ContextSelectionSet<'a>,
    root: &'a dyn RootSubscription,
) -> Vec<BoxFieldStream<'a>> {
    let mut streams: Vec<BoxFieldStream<'a>> = Vec::new();
    for selection in &ctx.item.node.items {
        if let Selection::Field(field) = &selection.node {
            streams.push(Box::pin({
                let ctx = ctx.clone();
                asynk_strim::stream_fn(move |mut yielder| async move {
                    let ctx = ctx.with_field(field);
                    let field_name = ctx.item.node.response_key().node.clone();
                    let stream = root.field_stream(&ctx);
                    if let Some(mut stream) = stream {
                        while let Some(resp) = stream.next().await {
                            yielder.yield_item(resp).await;
                        }
                    } else {
                        let err = ServerError::coded(
                            ErrorCode::ValidationFailed,
                            format!(
                                r#"Cannot query field "{}" on type "{}"."#,
                                crate::echo(&field_name),
                                root.type_name()
                            ),
                            Some(ctx.item.pos),
                        )
                        .with_path(vec![PathSegment::Field(field_name.to_string())]);
                        yielder
                            .yield_item(Response::from_request_errors(vec![err]))
                            .await;
                    }
                })
            }))
        }
    }
    streams
}

impl<T: SubscriptionType> SubscriptionType for &T {
    fn type_name() -> Cow<'static, str> {
        T::type_name()
    }

    fn create_type_info(registry: &mut Registry) -> String {
        T::create_type_info(registry)
    }

    fn create_field_stream<'a>(
        &'a self,
        ctx: &'a Context<'_>,
    ) -> Option<Pin<Box<dyn Stream<Item = Response> + Send + 'a>>> {
        T::create_field_stream(*self, ctx)
    }
}
