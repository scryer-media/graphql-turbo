use std::{borrow::Cow, collections::HashSet, pin::Pin};

use futures_util::stream::{Stream, StreamExt};
use indexmap::{IndexMap, map::Entry};

use crate::{
    Context, ContextSelectionSet, ErrorCode, Name, PathSegment, Positioned, Response, ServerError,
    parser::types::{Field, Selection, SelectionSet},
    registry,
    registry::Registry,
};

/// A GraphQL subscription object
pub trait SubscriptionType: Send + Sync {
    /// Type the name.
    fn type_name() -> Cow<'static, str>;

    /// Qualified typename.
    fn qualified_type_name() -> String {
        crate::base::non_null(Self::type_name)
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
    let mut fields = IndexMap::new();
    collect_root_fields(
        ctx,
        &root.type_name(),
        &ctx.item.node,
        &mut HashSet::new(),
        &mut fields,
    );
    fields
        .into_values()
        .map(|field| -> BoxFieldStream<'a> {
            let ctx = ctx.clone();
            Box::pin(asynk_strim::stream_fn(move |mut yielder| async move {
                let ctx = ctx.with_field(&field);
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
            }))
        })
        .collect()
}

/// Finds the fields of the root, by the name each has in the response. The
/// selections of those with one name are merged. The checks of the document leave
/// one name.
fn collect_root_fields<'a>(
    ctx: &ContextSelectionSet<'a>,
    type_name: &str,
    selection_set: &'a SelectionSet,
    fragments: &mut HashSet<&'a str>,
    fields: &mut IndexMap<&'a Name, Cow<'a, Positioned<Field>>>,
) {
    for selection in &selection_set.items {
        let (condition, selection_set) = match &selection.node {
            Selection::Field(field) => {
                match fields.entry(&field.node.response_key().node) {
                    Entry::Occupied(mut entry) => {
                        let items = field.node.selection_set.node.items.iter().cloned();
                        let merged = &mut entry.get_mut().to_mut().node;
                        merged.selection_set.node.items.extend(items);
                    }
                    Entry::Vacant(entry) => {
                        entry.insert(Cow::Borrowed(field));
                    }
                }
                continue;
            }
            Selection::InlineFragment(fragment) => (
                fragment.node.type_condition.as_ref(),
                &fragment.node.selection_set,
            ),
            Selection::FragmentSpread(spread) => {
                let name = &spread.node.fragment_name.node;
                match ctx.query_env.prepared.fragments.get(name) {
                    Some(fragment) if fragments.insert(name) => (
                        Some(&fragment.node.type_condition),
                        &fragment.node.selection_set,
                    ),
                    _ => continue,
                }
            }
        };
        if condition.is_none_or(|condition| condition.node.on.node == type_name) {
            collect_root_fields(ctx, type_name, &selection_set.node, fragments, fields);
        }
    }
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
