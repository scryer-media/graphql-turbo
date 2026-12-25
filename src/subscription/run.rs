use std::borrow::Cow;

use futures_util::stream::StreamExt;
use indexmap::map::Entry;

use super::{BoxFieldStream, Messages, RootSubscription, Start, Subscribed};
use crate::{
    Context, ContextSelectionSet, Data, ErrorCode, JsonWriter, Name, Positioned, QueryPathNode,
    QueryPathSegment, Response, ServerError, ServerResult, Value,
    context::QueryEnv,
    error_order::sort_errors,
    extensions::ResolveInfo,
    hash::{HashSet, IndexMap},
    parser::types::{Field, Selection, SelectionSet},
    resolver_utils::{Returned, resolve_returned},
};

impl<'a> Subscribed<'a> {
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
                        // Other fields go on at the same time, and their errors
                        // are not of this one. Each response takes those that are
                        // there out, so the next message finds none.
                        let env = ctx.query_env.with_fresh_errors();
                        let return_type = return_type(&ctx, &type_name);
                        let field = MessageField {
                            ctx: &ctx,
                            env: &env,
                            parent_type: &type_name,
                            return_type,
                        };
                        while let Some(message) = messages.next().await {
                            let response = field.respond(message.value).await;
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

/// The type of the field in the schema.
fn return_type<'a>(ctx: &Context<'a>, parent_type: &str) -> &'a str {
    let types = &ctx.schema_env.registry.types;
    types
        .get(parent_type)
        .and_then(|ty| ty.field_by_name(&ctx.item.node.name.node))
        .map_or("", |field| &field.ty)
}

/// A field of the root whose messages have a response each.
struct MessageField<'a> {
    ctx: &'a Context<'a>,
    /// With the errors of the message that is executed.
    env: &'a QueryEnv,
    parent_type: &'a str,
    return_type: &'a str,
}

impl MessageField<'_> {
    /// The response to a message, which is executed like a query of its own.
    async fn respond(&self, message: Returned<'_>) -> Response {
        let (extensions, prepared) = (&self.env.extensions, &self.env.prepared);
        if extensions.is_empty() {
            // Without a future of its own for each message.
            return self.execute(message, None).await;
        }
        let run = |data: Option<Data>| async move { self.execute(message, data).await };
        extensions.execute(prepared.name.as_deref(), run).await
    }

    async fn execute(&self, message: Returned<'_>, execute_data: Option<Data>) -> Response {
        let (env, field, return_type) = (self.env, self.ctx.item, self.return_type);
        let key = &field.node.response_key().node;
        let path_node = QueryPathNode {
            parent: None,
            segment: QueryPathSegment::Name(key),
        };
        let ctx = env.create_context(
            self.ctx.schema_env,
            Some(path_node),
            &field.node.selection_set,
            execute_data.as_ref(),
        );
        let info = ResolveInfo {
            path_node: &path_node,
            parent_type: self.parent_type,
            return_type,
            name: field.node.name.node.as_str(),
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
            Ok(value) => Response::new(object(key, value.unwrap_or_default())),
            Err(err) => Response::from_errors(vec![err]),
        };
        response.errors.append(&mut env.errors().lock().unwrap());
        sort_errors(&mut response.errors, &env.prepared);
        response
    }
}

/// An object with one field, as text.
fn object(key: &Name, value: Value) -> Value {
    let mut out = JsonWriter::with_capacity(value.json_size_hint().max(16) + key.len() + 5);
    out.raw("{\"");
    out.raw(key);
    out.raw("\":");
    out.put(value);
    out.raw("}");
    out.finish()
}
