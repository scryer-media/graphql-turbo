// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{ops::Deref, sync::atomic::AtomicU64};

use futures_util::{
    future::Either,
    stream::{StreamExt, select_all},
};
use indexmap::map::Entry;

use super::start::{Message, Messages, RootSubscription, Start, Subscribed};
use crate::{
    Context, ContextSelectionSet, Data, ErrorCode, JsonWriter, Name, Positioned, QueryPathNode,
    QueryPathSegment, Response, SchemaEnv, ServerError, ServerResult, Value,
    context::QueryEnv,
    extensions::ResolveInfo,
    hash::{HashSet, IndexMap},
    merged_fields::{difference, differing_root},
    parser::types::{Field, Selection, SelectionSet},
    resolver_utils::{Returned, Told, pin, resolve_event_with_hooks, resolve_returned},
    response_stream::{ResponseStream, send},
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

/// What a subscription needs until it ends. Each one that waits for a message holds
/// the state of this, so there is nothing in it that only a message needs.
pub(crate) fn run_subscription<'a>(
    schema_env: &'a SchemaEnv,
    env: &'a QueryEnv,
    root: &'a dyn RootSubscription,
) -> impl Future<Output = ()> + Send + 'a {
    let mut fields = root_fields(env, root);
    // An operation that passed the checks has one field.
    let single = match &mut fields {
        Ok(fields) if fields.len() == 1 => fields.pop(),
        _ => None,
    };
    match single {
        Some(field) => Either::Left(run_field(schema_env, env, root, field)),
        None => Either::Right(pin(run_together(schema_env, env, root, fields))),
    }
}

async fn run_together(
    schema_env: &SchemaEnv,
    env: &QueryEnv,
    root: &dyn RootSubscription,
    fields: ServerResult<Vec<RootField<'_>>>,
) {
    let fields = match fields {
        Ok(fields) => fields,
        Err(err) => {
            let response = Response::from_request_errors(vec![err]);
            return send(response).await;
        }
    };
    let mut responses = select_all(
        fields
            .into_iter()
            .map(|field| Box::pin(ResponseStream::new(run_field(schema_env, env, root, field)))),
    );
    while let Some(response) = responses.next().await {
        send(response).await;
    }
}

// Not an `async fn`, which has its arguments twice: as they came, and as variables.
#[expect(
    clippy::manual_async_fn,
    reason = "an `async fn` holds its arguments twice"
)]
fn run_field<'a>(
    schema_env: &'a SchemaEnv,
    env: &'a QueryEnv,
    root: &'a dyn RootSubscription,
    field: RootField<'a>,
) -> impl Future<Output = ()> + Send + 'a {
    async move {
        let path = QueryPathNode {
            parent: None,
            segment: QueryPathSegment::Name(&field.node.response_key().node),
        };
        let ctx = env.create_context(schema_env, Some(path), &*field, None);
        let mut messages = {
            let started = pin(start(root, &ctx)).await;
            match started {
                Ok(messages) => messages,
                Err(err) => {
                    // There is no stream, so this is the only response.
                    let send = pin(async {
                        let response = Response::from_request_errors(vec![err]);
                        send(response).await;
                    });
                    return send.await;
                }
            }
        };
        // Other fields go on at the same time, and their errors are not of this one.
        let env = env.with_fresh_answer();
        let told = told_of(&ctx, &root.type_name());
        loop {
            let (is_last, respond) = {
                let Some(Message { is_last, value }) = messages.next().await else {
                    break;
                };
                env.restart_answer();
                let (ctx, env) = (&ctx, &env);
                // In memory that the thread uses again, for the time of one response.
                let respond = pin(MessageField {
                    ctx,
                    env,
                    root,
                    told,
                }
                .respond(value));
                (is_last, respond)
            };
            respond.await;
            if is_last {
                break;
            }
        }
    }
}

/// Waits for the resolver to return its stream.
async fn start<'a>(
    root: &'a dyn RootSubscription,
    ctx: &'a Context<'a>,
) -> ServerResult<Messages<'a>> {
    let type_name = root.type_name();
    root.subscribe(ctx).messages(ctx, &type_name).await
}

/// A field of the operation, or what several with one name in the response make
/// together.
enum RootField<'a> {
    Written(&'a Positioned<Field>),
    Merged(Box<Positioned<Field>>),
}

impl Deref for RootField<'_> {
    type Target = Positioned<Field>;

    fn deref(&self) -> &Self::Target {
        match self {
            Self::Written(field) => field,
            Self::Merged(field) => field,
        }
    }
}

impl RootField<'_> {
    fn merge(&mut self, other: &Field) {
        if let Self::Written(field) = self {
            *self = Self::Merged(Box::new(field.clone()));
        }
        if let Self::Merged(field) = self {
            let items = other.selection_set.node.items.iter().cloned();
            field.node.selection_set.node.items.to_mut().extend(items);
        }
    }
}

fn root_fields<'a>(
    env: &'a QueryEnv,
    root: &dyn RootSubscription,
) -> ServerResult<Vec<RootField<'a>>> {
    let mut fields = IndexMap::default();
    collect_root_fields(
        env,
        &root.type_name(),
        &env.prepared.operation.node.selection_set.node,
        &mut HashSet::default(),
        &mut fields,
    )?;
    Ok(fields.into_values().collect())
}

/// Finds the fields of the root, by the name each has in the response. The
/// selections of those with one name are merged, for which they need the same custom
/// directives. The checks of the document leave one name.
fn collect_root_fields<'a>(
    env: &'a QueryEnv,
    type_name: &str,
    selection_set: &'a SelectionSet,
    fragments: &mut HashSet<&'a str>,
    fields: &mut IndexMap<&'a Name, RootField<'a>>,
) -> ServerResult<()> {
    for selection in &selection_set.items {
        let (condition, selection_set) = match &selection.node {
            Selection::Field(field) => {
                match fields.entry(&field.node.response_key().node) {
                    Entry::Occupied(mut entry) => {
                        if let Some(difference) = difference(&entry.get().node, &field.node) {
                            return Err(differing_root(entry.get(), difference));
                        }
                        entry.get_mut().merge(&field.node);
                    }
                    Entry::Vacant(entry) => {
                        entry.insert(RootField::Written(field));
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
                match env.prepared.fragments.get(name) {
                    Some(fragment) if fragments.insert(name) => (
                        Some(&fragment.node.type_condition),
                        &fragment.node.selection_set,
                    ),
                    _ => continue,
                }
            }
        };
        if condition.is_none_or(|condition| condition.node.on.node == type_name) {
            collect_root_fields(env, type_name, &selection_set.node, fragments, fields)?;
        }
    }
    Ok(())
}

/// The type of the field in the schema, and which extensions do not want it.
fn told_of<'a>(ctx: &Context<'a>, parent_type: &str) -> Told<'a> {
    let registry = &ctx.schema_env.registry;
    let ty = registry.types.get(parent_type);
    let field = ty.and_then(|ty| ty.field_by_name(&ctx.item.node.name.node));
    let extensions = &ctx.query_env.extensions;
    let known = AtomicU64::new(0);
    let unwanted = extensions.unwanted(&known, parent_type, &ctx.item.node.name.node, false);
    Told {
        ty: field.map_or("", |field| &field.ty),
        unwanted,
    }
}

/// A field of the root whose messages have a response each.
struct MessageField<'a> {
    ctx: &'a Context<'a>,
    /// With the errors of the message that is executed.
    env: &'a QueryEnv,
    root: &'a dyn RootSubscription,
    told: Told<'a>,
}

impl<'a> MessageField<'a> {
    /// The response to a message, which is executed like a query of its own.
    async fn respond(self, message: Returned<'a>) {
        let extensions = &self.env.extensions;
        let response = if extensions.is_empty() {
            // Without a future of its own for each message.
            self.execute(&message, None).await
        } else {
            let (field, message) = (&self, &message);
            let run =
                |data: Option<Data>| async move { field.execute(message, data.as_ref()).await };
            extensions
                .execute(self.env.prepared.name.as_deref(), run)
                .await
        };
        send(response).await;
    }

    async fn execute(&self, message: &Returned<'_>, execute_data: Option<&Data>) -> Response {
        let (env, field) = (self.env, self.ctx.item);
        let ctx = env.create_context(
            self.ctx.schema_env,
            self.ctx.path_node,
            &field.node.selection_set,
            execute_data,
        );
        let return_type = self.told.ty;
        let result = if env.extensions.is_empty() && field.node.directives.is_empty() {
            resolve_returned(message, &ctx, field, Some(&self.told))
                .await
                .map(Some)
        } else {
            let resolve = self.resolve_with_hooks(message, &ctx);
            Box::pin(resolve).await
        };
        let result = match result {
            // The error is that of this event.
            Err(err) if !return_type.ends_with('!') => {
                ctx.add_error(err);
                Ok(None)
            }
            result => result,
        };
        let key = &field.node.response_key().node;
        let mut response = match result {
            Ok(value) => Response::new(object(key, value.unwrap_or_default())),
            Err(err) => Response::from_errors(vec![err]),
        };
        let uncounted = response.data.take_uncharged();
        env.finish(self.ctx.schema_env, &mut response, uncounted);
        response
    }

    async fn resolve_with_hooks(
        &self,
        message: &Returned<'_>,
        ctx: &ContextSelectionSet<'_>,
    ) -> ServerResult<Option<Value>> {
        let (field, told) = (self.ctx.item, self.told);
        let path_node = QueryPathNode {
            parent: None,
            segment: QueryPathSegment::Name(&field.node.response_key().node),
        };
        let info = ResolveInfo {
            path_node: &path_node,
            parent_type: &self.root.type_name(),
            return_type: told.ty,
            name: field.node.name.node.as_str(),
            alias: field.node.alias.as_ref().map(|alias| alias.node.as_str()),
            is_for_introspection: false,
            field: &field.node,
        };
        let mut resolve = std::pin::pin!(async {
            resolve_returned(message, ctx, field, Some(&self.told))
                .await
                .map(Some)
        });
        let ctx_field = self.env.create_context(
            self.ctx.schema_env,
            self.ctx.path_node,
            field,
            ctx.execute_data,
        );
        resolve_event_with_hooks(&ctx_field, told.unwanted, info, &mut resolve).await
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
