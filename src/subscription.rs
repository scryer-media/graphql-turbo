use std::{borrow::Cow, future::Future, pin::Pin};

use futures_util::stream::{Stream, StreamExt};
use indexmap::map::Entry;

use crate::hash::{HashSet, IndexMap};
use crate::{
    Context, ContextSelectionSet, Data, Error, ErrorCode, Name, OutputType, Positioned,
    QueryPathNode, QueryPathSegment, Response, ServerError, ServerResult, Value,
    error_order::sort_errors,
    extensions::ResolveInfo,
    parser::types::{Field, Selection, SelectionSet},
    registry,
    registry::Registry,
    resolver_utils::{Output, Returned, resolve_returned},
};

/// A GraphQL subscription object
pub trait SubscriptionType: Send + Sync {
    /// Type the name.
    fn type_name() -> Cow<'static, str>;

    /// Qualified typename.
    fn qualified_type_name() -> registry::Text {
        crate::base::non_null(Self::type_name)
    }

    /// Create type information in the registry and return qualified typename.
    fn create_type_info(registry: &mut registry::Registry) -> registry::Text;

    /// This function returns true of type `EmptySubscription` only.
    #[doc(hidden)]
    fn is_empty() -> bool {
        false
    }

    /// Subscribes to a field.
    #[doc(hidden)]
    fn subscribe<'a>(&'a self, ctx: &'a Context<'a>) -> Subscribed<'a>;
}

type Messages<'a> = Pin<Box<dyn Stream<Item = Message<'a>> + Send + 'a>>;

struct Message<'a> {
    /// Whether it is an error of the stream, which ends with it.
    is_last: bool,
    value: Returned<'a>,
}

/// What became of subscribing to a field. The code the macros generate makes
/// these.
#[doc(hidden)]
#[must_use]
pub struct Subscribed<'a>(Start<'a>);

enum Start<'a> {
    /// There is no such field.
    Unknown,
    /// Something was wrong with an argument.
    Failed(Box<ServerError>),
    Later(Pin<Box<dyn Future<Output = Result<Messages<'a>, Error>> + Send + 'a>>),
}

impl<'a> Subscribed<'a> {
    /// There is no such field.
    pub const fn none() -> Self {
        Self(Start::Unknown)
    }

    /// Whether there is no such field.
    #[must_use]
    pub const fn is_none(&self) -> bool {
        matches!(self.0, Start::Unknown)
    }

    /// An argument could not be read.
    pub fn fail(err: ServerError) -> Self {
        Self::stop(Box::new(err))
    }

    /// The same for an error that is boxed already.
    pub const fn stop(err: Box<ServerError>) -> Self {
        Self(Start::Failed(err))
    }

    /// Waits for the resolver to return its stream.
    async fn messages(self, ctx: &Context<'_>, type_name: &str) -> ServerResult<Messages<'a>> {
        let err = match self.0 {
            Start::Unknown => ServerError::coded(
                ErrorCode::ValidationFailed,
                format!(
                    r#"Cannot query field "{}" on type "{type_name}"."#,
                    crate::echo(&ctx.item.node.name.node)
                ),
                Some(ctx.item.pos),
            ),
            Start::Failed(err) => *err,
            Start::Later(future) => match future.await {
                Ok(messages) => return Ok(messages),
                Err(err) => err.into_server_error(ctx.item.pos),
            },
        };
        Err(ctx.set_error_path(err))
    }
}

fn messages<'a, S>(stream: S) -> Messages<'a>
where
    S: Stream + Send + 'a,
    S::Item: OutputType + 'a,
{
    Box::pin(stream.map(|item| Message {
        is_last: item.is_error(),
        value: item.into_returned(),
    }))
}

/// The resolver returns a stream.
#[doc(hidden)]
pub fn subscribe<'a, F>(future: F) -> Subscribed<'a>
where
    F: Future + Send + 'a,
    F::Output: Stream + Send + 'a,
    <F::Output as Stream>::Item: OutputType + 'a,
{
    Subscribed(Start::Later(Box::pin(
        async move { Ok(messages(future.await)) },
    )))
}

/// The resolver returns a stream or an error.
#[doc(hidden)]
pub fn try_subscribe<'a, S, E, F>(future: F) -> Subscribed<'a>
where
    S: Stream + Send + 'a,
    S::Item: OutputType + 'a,
    E: Into<Error>,
    F: Future<Output = Result<S, E>> + Send + 'a,
{
    Subscribed(Start::Later(Box::pin(async move {
        match future.await {
            Ok(stream) => Ok(messages(stream)),
            Err(err) => Err(err.into()),
        }
    })))
}

pub(crate) type BoxFieldStream<'a> = Pin<Box<dyn Stream<Item = Response> + 'a + Send>>;

/// A subscription object, without its type. A schema holds its root as this.
pub(crate) trait RootSubscription: Send + Sync {
    fn type_name(&self) -> Cow<'static, str>;

    fn is_empty(&self) -> bool;

    fn subscribe<'a>(&'a self, ctx: &'a Context<'a>) -> Subscribed<'a>;
}

impl<T: SubscriptionType> RootSubscription for T {
    fn type_name(&self) -> Cow<'static, str> {
        T::type_name()
    }

    fn is_empty(&self) -> bool {
        T::is_empty()
    }

    fn subscribe<'a>(&'a self, ctx: &'a Context<'a>) -> Subscribed<'a> {
        SubscriptionType::subscribe(self, ctx)
    }
}

pub(crate) fn collect_subscription_streams<'a>(
    ctx: &ContextSelectionSet<'a>,
    root: &'a dyn RootSubscription,
) -> Vec<BoxFieldStream<'a>> {
    if root.is_empty() {
        let err = ServerError::coded(
            ErrorCode::OperationNotSupported,
            "Schema is not configured for subscription.",
            None,
        );
        let response = Response::from_request_errors(vec![err]);
        return vec![Box::pin(futures_util::stream::iter([response]))];
    }
    let mut fields = IndexMap::default();
    collect_root_fields(
        ctx,
        &root.type_name(),
        &ctx.item.node,
        &mut HashSet::default(),
        &mut fields,
    );
    fields
        .into_values()
        .map(|field| -> BoxFieldStream<'a> {
            let ctx = ctx.clone();
            Box::pin(asynk_strim::stream_fn(move |mut yielder| async move {
                let ctx = ctx.with_field(&field);
                let type_name = root.type_name();
                match root.subscribe(&ctx).messages(&ctx, &type_name).await {
                    Ok(mut messages) => {
                        while let Some(message) = messages.next().await {
                            let response = respond(&ctx, &type_name, message.value).await;
                            yielder.yield_item(response).await;
                            if message.is_last {
                                break;
                            }
                        }
                    }
                    // There is no stream, so this is the only response.
                    Err(err) => {
                        yielder
                            .yield_item(Response::from_request_errors(vec![err]))
                            .await;
                    }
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
                        merged.selection_set.node.items.to_mut().extend(items);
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

/// The response to a message, which is executed like a query of its own.
async fn respond(ctx: &Context<'_>, parent_type: &str, message: Returned<'_>) -> Response {
    let (schema_env, query_env, field) = (ctx.schema_env, ctx.query_env, ctx.item);
    let name = field.node.name.node.as_str();
    let return_type = schema_env
        .registry
        .types
        .get(parent_type)
        .and_then(|ty| ty.field_by_name(name))
        .map_or("", |field| &field.ty);

    let run = |execute_data: Option<Data>| async move {
        // Other fields go on at the same time, and their errors are not of this
        // message.
        let env = query_env.with_fresh_errors();
        let key = &field.node.response_key().node;
        let path_node = QueryPathNode {
            parent: None,
            segment: QueryPathSegment::Name(key),
        };
        let ctx = env.create_context(
            schema_env,
            Some(path_node),
            &field.node.selection_set,
            execute_data.as_ref(),
        );
        let info = ResolveInfo {
            path_node: &path_node,
            parent_type,
            return_type,
            name,
            alias: field.node.alias.as_ref().map(|alias| alias.node.as_str()),
            is_for_introspection: false,
            field: &field.node,
        };
        let mut resolve = std::pin::pin!(async {
            resolve_returned(&message, &ctx, field, Some(return_type))
                .await
                .map(Some)
        });
        let result = match env.extensions.resolve(info, &mut resolve).await {
            // The error is that of this event.
            Err(err) if !return_type.ends_with('!') => {
                ctx.add_error(err);
                Ok(None)
            }
            result => result,
        };
        let mut response = match result {
            Ok(value) => Response::new(Value::Object(IndexMap::from_iter([(
                key.clone(),
                value.unwrap_or_default(),
            )]))),
            Err(err) => Response::from_errors(vec![err]),
        };
        response.errors.append(&mut env.errors().lock().unwrap());
        sort_errors(&mut response.errors, &env.prepared);
        response
    };
    query_env
        .extensions
        .execute(query_env.prepared.name.as_deref(), run)
        .await
}

impl<T: SubscriptionType> SubscriptionType for &T {
    fn type_name() -> Cow<'static, str> {
        T::type_name()
    }

    fn qualified_type_name() -> registry::Text {
        T::qualified_type_name()
    }

    fn create_type_info(registry: &mut Registry) -> registry::Text {
        T::create_type_info(registry)
    }

    fn is_empty() -> bool {
        T::is_empty()
    }

    fn subscribe<'a>(&'a self, ctx: &'a Context<'a>) -> Subscribed<'a> {
        T::subscribe(self, ctx)
    }
}
