// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{
    ops::Deref,
    pin::{Pin, pin},
    sync::atomic::AtomicU64,
};

use futures_util::{
    future::Either,
    stream::{StreamExt, select_all},
};
use indexmap::map::Entry;

use super::ahead::respond_ahead;
#[cfg(feature = "shared-subscriptions")]
use super::shared::run_shared;
use super::start::{EventKind, Message, Messages, NotStarted, RootSubscription, Start, Started};
use crate::{
    Context, ContextSelectionSet, Data, ErrorCode, JsonWriter, Name, Positioned, QueryPathNode,
    QueryPathSegment, Response, SchemaEnv, ServerError, ServerResult, Value,
    budget::connection::Answering,
    context::QueryEnv,
    extensions::ResolveInfo,
    hash::{HashSet, IndexMap},
    merged_fields::{difference, differing_root},
    parser::types::{Field, Selection, SelectionSet},
    resolver_utils::{Told, pin, resolve_event_with_hooks},
    response_stream::{ResponseStream, send},
};

impl<'a, K: EventKind> Start<'a, K> {
    /// Waits for the resolver to return its stream.
    async fn started(self, ctx: &Context<'_>) -> ServerResult<Started<'a, K>> {
        let err = match self {
            Self::Unknown => ServerError::coded(
                ErrorCode::ValidationFailed,
                format!(
                    r#"Cannot query field "{}" on type "{}"."#,
                    crate::echo(&ctx.item.node.name.node),
                    root_name(ctx.schema_env)
                ),
                Some(ctx.item.pos),
            ),
            Self::Failed(err) => *err,
            Self::Later(future) => match future.await {
                #[cfg(feature = "shared-subscriptions")]
                Ok(Started::Shared(mut source)) => {
                    let room = ctx.query_env.room();
                    let connection = room.map(|room| room.operation().connection());
                    match source.member.start(connection) {
                        Err(err) => err.into_server_error(ctx.item.pos),
                        Ok(()) => return Ok(Started::Shared(source)),
                    }
                }
                Ok(started) => return Ok(started),
                Err(NotStarted::Refused(err)) => err.into_server_error(ctx.item.pos),
                Err(NotStarted::Argument(err)) => *err,
            },
        };
        Err(ctx.set_error_path(err))
    }
}

/// The name of the root. A request that came this far has one.
pub(super) fn root_name(schema_env: &SchemaEnv) -> &str {
    let name = &schema_env.registry.subscription_type;
    name.as_deref().unwrap_or_default()
}

/// What a subscription needs until it ends. Each one that waits for a message holds
/// the state of this, so there is nothing in it that only a message needs.
pub(crate) fn run_subscription<'a, K: EventKind>(
    schema_env: &'a SchemaEnv,
    env: &'a QueryEnv,
    root: &'a dyn RootSubscription<K>,
) -> impl Future<Output = ()> + Send + 'a {
    let mut fields = root_fields(schema_env, env);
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

async fn run_together<K: EventKind>(
    schema_env: &SchemaEnv,
    env: &QueryEnv,
    root: &dyn RootSubscription<K>,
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
fn run_field<'a, K: EventKind>(
    schema_env: &'a SchemaEnv,
    env: &'a QueryEnv,
    root: &'a dyn RootSubscription<K>,
    field: RootField<'a>,
) -> impl Future<Output = ()> + Send + 'a {
    async move {
        let path = QueryPathNode {
            parent: None,
            segment: QueryPathSegment::Name(&field.node.response_key().node),
        };
        let ctx = env.create_context(schema_env, Some(path), &*field, None);
        // Each of these is there for as long as the subscription. So only one of them is waited
        // for, in one place, and the state has room for the largest and not for all.
        let rest = match pin(root.subscribe(&ctx).started(&ctx)).await {
            Ok(Started::Own(messages)) => {
                let told = told_of(&ctx, root_name(schema_env));
                let at_once = schema_env.events_at_once;
                if at_once > 1 {
                    Either::Right(pin(respond_ahead::<K>(&ctx, env, told, messages, at_once)))
                } else {
                    Either::Left(own(run_own::<K>(&ctx, env, told, messages)))
                }
            }
            #[cfg(feature = "shared-subscriptions")]
            Ok(Started::Shared(source)) => {
                Either::Left(Either::Right(run_shared::<K>(&ctx, *source)))
            }
            // There is no stream, so this is the only response.
            Err(err) => Either::Right(pin(async {
                let response = Response::from_request_errors(vec![err]);
                send(response).await;
            })),
        };
        rest.await;
    }
}

/// For a subscriber with events of its own, beside one of a hub.
#[cfg(feature = "shared-subscriptions")]
const fn own<O, S>(run: O) -> Either<O, S> {
    Either::Left(run)
}

/// There is no other one.
#[cfg(not(feature = "shared-subscriptions"))]
const fn own<O>(run: O) -> O {
    run
}

/// What a subscriber has for its answers.
///
/// The fields are dropped in this order. Nothing of an answer may be there when `answering` is
/// dropped, see [`Answering`], so that comes after `env`. Whoever makes an answer borrows this,
/// and is gone before.
pub(super) struct Running<'a> {
    /// With the answer to the event that is resolved.
    pub(super) env: QueryEnv,
    /// For a request of a WebSocket connection.
    pub(super) answering: Option<Answering<'a>>,
}

impl<'a> Running<'a> {
    pub(super) fn new(env: &'a QueryEnv) -> Self {
        Self {
            env: env.clone(),
            answering: env.room().is_some().then(|| env.answering()),
        }
    }
}

/// A subscriber with events of its own, with what it has until it ends. The fields are dropped
/// in this order. Code that has it in an `async` block uses all of it, as `&mut`, so that the
/// block has it as one value and not its fields.
struct Own<'a, M> {
    running: Running<'a>,
    messages: M,
}

/// Answers a subscriber that has its events for itself, one after the other.
// Not an `async fn`, as above.
fn run_own<'a, K: EventKind>(
    ctx: &'a Context<'a>,
    env: &'a QueryEnv,
    told: Told<'a>,
    messages: Messages<'a, K::Event<'a>>,
) -> impl Future<Output = ()> + Send + 'a {
    let mut own = Own {
        running: Running::new(env),
        messages,
    };
    async move {
        let own = &mut own;
        loop {
            let Some(Message { is_last, value }) = own.messages.next().await else {
                break;
            };
            let Running { env, answering } = &mut own.running;
            env.start_event();
            let env = &*env;
            let field = MessageField { ctx, env, told };
            // In memory that the thread uses again, for the time of one response.
            let mut respond = pin(field.respond::<K>(value));
            match answering {
                Some(answering) => answering.run(env, Pin::new(&mut respond)).await,
                None => (&mut respond).await,
            }
            if is_last {
                break;
            }
        }
    }
}

/// A field of the operation, or what several with one name in the response make
/// together.
pub(super) enum RootField<'a> {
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

pub(super) fn root_fields<'a>(
    schema_env: &SchemaEnv,
    env: &'a QueryEnv,
) -> ServerResult<Vec<RootField<'a>>> {
    let mut fields = IndexMap::default();
    collect_root_fields(
        env,
        root_name(schema_env),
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
pub(super) fn told_of<'a>(ctx: &Context<'a>, parent_type: &str) -> Told<'a> {
    let registry = &ctx.schema_env.registry;
    let ty = registry.types.get(parent_type);
    let field = ty.and_then(|ty| ty.field_by_name(&ctx.item.node.name.node));
    let extensions = &ctx.query_env.extensions;
    let known = AtomicU64::new(0);
    let unwanted = extensions.unwanted(&known, parent_type, &ctx.item.node.name.node, false);
    Told::as_one(field.map_or("", |field| field.ty()), unwanted)
}

/// A field of the root whose messages have a response each.
pub(super) struct MessageField<'a> {
    pub(super) ctx: &'a Context<'a>,
    /// With the errors of the message that is executed.
    pub(super) env: &'a QueryEnv,
    pub(super) told: Told<'a>,
}

impl MessageField<'_> {
    /// The response to a message, which is executed like a query of its own.
    pub(super) async fn respond<K: EventKind>(self, message: K::Event<'_>) {
        let (extensions, field) = (&self.env.extensions, self.ctx.item);
        let response = if !extensions.is_empty() {
            let (field, message) = (&self, &message);
            let run = |data: Option<Data>| async move {
                field.execute::<K>(message, data.as_ref()).await
            };
            extensions
                .execute(self.env.prepared.name.as_deref(), run)
                .await
        } else if !field.node.directives.is_empty() {
            self.execute::<K>(&message, None).await
        } else {
            // This is most of them. It has no future that the others have too, so what
            // is inlined here does not depend on them.
            let ctx = self.context(None);
            let result = K::resolve(&message, &ctx, field, &self.told).await;
            self.response(&ctx, result.map(Some))
        };
        send(response).await;
    }

    /// Resolves a message through the extensions and the directives of the field.
    pub(super) async fn execute<K: EventKind>(
        &self,
        message: &K::Event<'_>,
        execute_data: Option<&Data>,
    ) -> Response {
        let ctx = self.context(execute_data);
        let resolve = self.resolve_with_hooks::<K>(message, &ctx);
        let result = Box::pin(resolve).await;
        self.response(&ctx, result)
    }

    #[inline]
    pub(super) fn context<'c>(&'c self, execute_data: Option<&'c Data>) -> ContextSelectionSet<'c> {
        self.env.create_context(
            self.ctx.schema_env,
            self.ctx.path_node,
            &self.ctx.item.node.selection_set,
            execute_data,
        )
    }

    /// The response with what became of the field.
    #[inline]
    pub(super) fn response(
        &self,
        ctx: &ContextSelectionSet<'_>,
        result: ServerResult<Option<Value>>,
    ) -> Response {
        let result = match result {
            // The error is that of this event.
            Err(err) if !self.told.ty.ends_with('!') => {
                ctx.add_error(err);
                Ok(None)
            }
            result => result,
        };
        let key = &self.ctx.item.node.response_key().node;
        let mut response = match result {
            Ok(value) => Response::new(object(key, value.unwrap_or_default())),
            Err(err) => Response::from_errors(vec![err]),
        };
        let uncounted = response.data.take_uncharged();
        self.env.finish_event(&mut response, uncounted);
        response
    }

    pub(super) async fn resolve_with_hooks<K: EventKind>(
        &self,
        message: &K::Event<'_>,
        ctx: &ContextSelectionSet<'_>,
    ) -> ServerResult<Option<Value>> {
        let (field, told) = (self.ctx.item, self.told);
        let path_node = QueryPathNode {
            parent: None,
            segment: QueryPathSegment::Name(&field.node.response_key().node),
        };
        let info = ResolveInfo {
            path_node: &path_node,
            parent_type: root_name(self.ctx.schema_env),
            return_type: told.ty,
            name: field.node.name.node.as_str(),
            alias: field.node.alias.as_ref().map(|alias| alias.node.as_str()),
            is_for_introspection: false,
            field: &field.node,
        };
        let mut resolve =
            pin!(async { K::resolve(message, ctx, field, &self.told).await.map(Some) });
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

#[cfg(test)]
mod tests {
    use std::{
        future::pending,
        pin::pin,
        sync::{Arc, Mutex},
        task::{Context as TaskContext, Poll, Waker},
    };

    use futures_util::FutureExt;

    use super::{Own, Running};
    use crate::{
        Context, EmptyMutation, EmptySubscription, Request, Schema,
        budget::connection::{Answering, Connection, Operation},
        context::QueryEnv,
    };

    /// Notes how many wait of the connection when it is dropped.
    struct Probe {
        name: &'static str,
        connection: Arc<Connection>,
        dropped: Arc<Mutex<Vec<(&'static str, usize)>>>,
    }

    impl Drop for Probe {
        fn drop(&mut self) {
            let (waiting, ..) = self.connection.now();
            self.dropped.lock().unwrap().push((self.name, waiting));
        }
    }

    struct Query(Arc<Mutex<Option<QueryEnv>>>);

    #[crate::Object(internal)]
    impl Query {
        async fn keep(&self, ctx: &Context<'_>) -> bool {
            *self.0.lock().unwrap() = Some(ctx.query_env.clone());
            true
        }
    }

    /// A subscriber that goes in the middle of an event has its part of the connection until
    /// what it has of the answer is gone.
    #[test]
    fn the_part_of_an_answer_is_given_back_after_it_is_dropped() {
        let connection = Arc::default();
        let dropped = Arc::default();
        let probe = |name| Probe {
            name,
            connection: Arc::clone(&connection),
            dropped: Arc::clone(&dropped),
        };
        let kept = Arc::default();
        let schema =
            Schema::new(Query(Arc::clone(&kept)), EmptyMutation, EmptySubscription).unwrap();
        let request = Request::new("{ keep }").data(probe("env"));
        let response = schema.execute(request).now_or_never().unwrap();
        assert_eq!(response.errors, []);
        // The request is over, so nothing else has it.
        let env = kept.lock().unwrap().take().unwrap();
        assert_eq!(*dropped.lock().unwrap(), []);

        let operation = Operation::new(&connection, 5);
        let mut own = Own {
            running: Running {
                env,
                answering: Some(Answering::new(Some(&operation))),
            },
            messages: probe("messages"),
        };
        let running = &mut own.running;
        running.env.start_event();
        let waits = running.env.meter().waits(3);
        let answering = running.answering.as_mut().unwrap();
        let mut answer = pin!(pending::<()>());
        let mut run = pin!(answering.run(&running.env, answer.as_mut()));
        let mut cx = TaskContext::from_waker(Waker::noop());
        assert!(matches!(run.as_mut().poll(&mut cx), Poll::Pending));
        drop(waits);
        assert_eq!(connection.now().0, 3);

        drop(own);
        assert_eq!(*dropped.lock().unwrap(), [("env", 3), ("messages", 0)]);
    }
}
