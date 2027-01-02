// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Events that are resolved once for all subscribers that ask for the same, see
//! [`shared_subscriptions`](crate::shared_subscriptions).

use std::{
    fmt::Write,
    future::{Future, poll_fn},
    mem::take,
    pin::Pin,
    sync::{Arc, atomic::AtomicUsize},
    task::{Context as TaskContext, Poll, ready},
};

use super::{
    run::{MessageField, Running, root_fields, root_name, told_of},
    start::{EventKind, SharedSource},
};
use crate::{
    Context, Data, Error, ErrorCode, Name, Positioned, QueryPathNode, QueryPathSegment, Response,
    SchemaEnv, ServerError, Value, Variables,
    budget::{Answer, Counters, Requested},
    context::{QueryEnv, QueryEnvInner, Seldom, SharedData},
    document_cache::Prepared,
    extensions::{EventSharing, Extensions},
    hash::HashSet,
    int_width::OwnRules,
    parser::types::{Field, Selection, VariableDefinition},
    registry::{MetaField, MetaTypeName},
    resolver_utils::{Told, pin},
    response_stream::{leave_made, send},
    shared_subscriptions::{
        self, AnyEvent, ConflationKey, DataFactory, Distinct, GroupKey, Member, Next, NotShared,
        PerSubscriberCause, Resolve, ScopeValue, Skipped, Taken, Wait, What, Work,
    },
    validation::Limits,
};

/// What an event came to, for all members of a group.
pub(crate) struct Payload {
    /// The text is there once, see [`Value::share`].
    data: Value,
    errors: Vec<ServerError>,
    counters: Counters,
    /// By how many subscribers, see [`Distinct`].
    remembered: AtomicUsize,
}

impl shared_subscriptions::Answer for Payload {
    fn has_errors(&self) -> bool {
        !self.errors.is_empty()
    }

    fn is_same(&self, other: &Self) -> bool {
        self.data.is_same_text(&other.data)
    }

    fn len(&self) -> usize {
        self.data.json_len()
    }

    fn remembered(&self) -> &AtomicUsize {
        &self.remembered
    }
}

impl Payload {
    /// What one of the group gets.
    fn respond(&self) -> Response {
        let mut response = Response::new(self.data.clone());
        response.errors.clone_from(&self.errors);
        response
    }

    /// How long it is.
    pub(crate) fn bytes(&self) -> usize {
        self.counters.bytes()
    }
}

/// Makes the subscriber one of a group, by what it asks for. If it is in none, it resolves its
/// events itself.
fn join<K: EventKind>(member: &mut Member, view: K::View, ctx: &Context<'_>) {
    let env = ctx.query_env;
    let (Some(scope), Some(operation)) = (member.scope().cloned(), env.prepared.identity()) else {
        return;
    };
    let data = member.data_factory();
    let key = ctx.item.node.response_key().node.clone();
    let definitions = &env.prepared.operation.node.variable_definitions;
    #[cfg(feature = "dynamic-schema")]
    let is_unchecked = !env.is_checked();
    #[cfg(not(feature = "dynamic-schema"))]
    let is_unchecked = false;
    let group = GroupKey {
        scope: scope.clone(),
        operation,
        limits: Arc::as_ptr(&env.limits).addr(),
        key: key.clone(),
        variables: text_of(definitions, &env.variables, is_unchecked),
        is_unchecked,
    };
    member.join(group, move || {
        // The others may not have been sent by all of the group.
        let mut variables = Variables::default();
        for definition in definitions {
            let name = &definition.node.name.node;
            if let Some(value) = env.variables.get(name) {
                variables.insert(name.clone(), value.clone());
            }
        }
        Arc::new(GroupResolver::<K> {
            schema_env: ctx.schema_env.clone(),
            // It is one that others may have, as it has an identity.
            prepared: env.prepared.again(),
            variables,
            limits: env.limits.clone(),
            own_values: env.requested().own_values(),
            tracks_plans: env.tracks_plans(),
            has_many_fields: env.has_many_fields(),
            is_unchecked,
            key: key.clone(),
            scope: scope.clone(),
            data: data.clone(),
            view,
        })
    });
}

/// What a resolver finds of the scope of its subscriber, beside the data of the schema.
fn data_of(scope: &dyn ScopeValue, make: Option<&DataFactory>) -> Data {
    let mut data = make.map_or_else(Data::default, |make| make(scope));
    scope.put_into(&mut data);
    data
}

/// The values of the variables of an operation. Those that it does not declare are nothing to
/// it, and one that is not given is its default. An operation that was not checked may use some
/// of them, so there they count.
fn text_of(
    definitions: &[Positioned<VariableDefinition>],
    variables: &Variables,
    is_unchecked: bool,
) -> String {
    let mut out = String::new();
    for definition in definitions {
        let definition = &definition.node;
        let default = definition.default_value.as_ref().map(|value| &value.node);
        match variables.get(&definition.name.node).or(default) {
            Some(value) => {
                let value = value.to_string();
                // With the length, one cannot look like two.
                let _ = write!(out, "{}:{value}", value.len());
            }
            None => out.push('-'),
        }
    }
    if is_unchecked {
        for (name, value) in variables.iter() {
            let value = value.to_string();
            let _ = write!(out, "{}:{name}{}:{value}", name.len(), value.len());
        }
    }
    out
}

/// Whether all subscribers that send this get the same, as far as the schema and the request
/// say. It is linear: each fragment is looked at once.
fn may_share(
    schema_env: &SchemaEnv,
    env: &QueryEnv,
    field: &Positioned<Field>,
) -> Result<(), NotShared> {
    let mut extensions = schema_env.extensions.iter();
    if let Some(extension) = extensions.find(|it| it.event_sharing() == EventSharing::Never) {
        let name = extension.factory_type_name();
        return Err(NotShared::Extension { name });
    }
    if env.prepared.shared().is_none() {
        return Err(NotShared::DocumentNotKept);
    }
    if !env.uploads().is_empty() {
        return Err(NotShared::HasUploads);
    }
    let registry = &schema_env.registry;
    let type_of = |parent: &str, field: &Field| {
        let name = field.name.node.as_str();
        let coordinate = || format!("{parent}.{name}");
        let ty = registry.types.get(parent);
        let Some(meta) = ty.and_then(|ty| ty.field_by_name(name)) else {
            let field = coordinate();
            return Err(NotShared::UnknownField { field });
        };
        if let Some(by) = registry.unshared_by(meta) {
            let (field, cause) = (coordinate(), by.into());
            return Err(NotShared::PerSubscriber { field, cause });
        }
        Ok(MetaTypeName::concrete_typename(meta.ty()))
    };
    let no_directive = |parent: &str, field: &Field| {
        let mut directives = field.directives.iter().map(|it| &it.node.name.node);
        match directives.find(|name| !matches!(name.as_str(), "skip" | "include")) {
            Some(name) => Err(NotShared::PerSubscriber {
                field: format!("{parent}.{}", field.name.node),
                cause: PerSubscriberCause::Directive {
                    name: name.to_string(),
                },
            }),
            None => Ok(()),
        }
    };

    no_directive(root_name(schema_env), &field.node)?;
    // The guards of the field itself and of its arguments were asked for this subscriber.
    let root = registry.types.get(root_name(schema_env));
    let root = root.and_then(|root| root.field_by_name(&field.node.name.node));
    let ty = root.map_or("", |root| MetaTypeName::concrete_typename(root.ty()));
    let mut sets = vec![(ty, &field.node.selection_set.node)];
    let mut fragments = HashSet::default();
    while let Some((parent, set)) = sets.pop() {
        for selection in &set.items {
            match &selection.node {
                Selection::Field(field) => {
                    no_directive(parent, &field.node)?;
                    if field.node.name.node != "__typename" {
                        let ty = type_of(parent, &field.node)?;
                        sets.push((ty, &field.node.selection_set.node));
                    }
                }
                Selection::InlineFragment(fragment) => {
                    let condition = fragment.node.type_condition.as_ref();
                    let ty = condition.map_or(parent, |condition| &condition.node.on.node);
                    sets.push((ty, &fragment.node.selection_set.node));
                }
                Selection::FragmentSpread(spread) => {
                    let name = &spread.node.fragment_name.node;
                    if let Some(fragment) = env.prepared.fragments.get(name)
                        && fragments.insert(name)
                    {
                        let ty = &fragment.node.type_condition.node.on.node;
                        sets.push((ty, &fragment.node.selection_set.node));
                    }
                }
            }
        }
    }
    Ok(())
}

/// The same for a request that has not subscribed, whose field may not have a hub at all.
pub(crate) fn check_shared(schema_env: &SchemaEnv, env: &QueryEnv) -> Result<(), NotShared> {
    let fields = root_fields(schema_env, env).map_err(|err| NotShared::Refused(vec![err]))?;
    let [field] = &fields[..] else {
        return Err(NotShared::NoSubscription);
    };
    let (parent, name) = (root_name(schema_env), &field.node.name.node);
    let ty = schema_env.registry.types.get(parent);
    let meta = ty.and_then(|ty| ty.field_by_name(name));
    if !meta.is_some_and(MetaField::is_shared) {
        let field = format!("{parent}.{name}");
        return Err(NotShared::FieldNotShared { field });
    }
    may_share(schema_env, env, field)
}

/// Resolves the events of a group. It has all that this takes, and nothing of a subscriber but
/// what all of them have.
struct GroupResolver<K: EventKind> {
    schema_env: SchemaEnv,
    prepared: Option<Prepared>,
    variables: Variables,
    limits: Arc<Limits>,
    own_values: u32,
    tracks_plans: bool,
    has_many_fields: bool,
    is_unchecked: bool,
    /// The name of the field in the response.
    key: Name,
    scope: Arc<dyn ScopeValue>,
    data: Option<DataFactory>,
    view: K::View,
}

impl<K: EventKind> Resolve for GroupResolver<K> {
    fn start(self: Arc<Self>, event: AnyEvent) -> Work<Payload> {
        Box::pin(OwnRules::alone(async move { self.resolve(&event).await }))
    }
}

impl<K: EventKind> GroupResolver<K> {
    /// `None` cannot be, as the operation is that of a subscriber.
    async fn resolve(&self, event: &AnyEvent) -> Option<Payload> {
        let schema_env = &self.schema_env;
        let env = &self.env()?;
        let mut fields = root_fields(schema_env, env).ok()?.into_iter();
        let field = fields.find(|field| field.node.response_key().node == self.key)?;
        let path = QueryPathNode {
            parent: None,
            segment: QueryPathSegment::Name(&self.key),
        };
        let ctx = &env.create_context(schema_env, Some(path), &*field, None);
        let told = told_of(ctx, root_name(schema_env));
        let message = K::shared(self.view, schema_env, &field.node, &**event);
        let field = MessageField { ctx, env, told };
        let selection = field.context(None);
        let result = if env.extensions.has_resolve_hooks() {
            Box::pin(field.resolve_with_hooks::<K>(&message, &selection)).await
        } else {
            let result = K::resolve(&message, &selection, ctx.item, &told).await;
            result.map(Some)
        };
        let response = field.response(&selection, result);
        let counters = Counters::default();
        counters.count_as(env.counters());
        Some(Payload {
            data: response.data.share(),
            errors: response.errors,
            counters,
            remembered: AtomicUsize::new(0),
        })
    }

    /// An event of a request without session or data of its own. Of the extensions there are
    /// those that are told of the fields of such an event. None is told what it used of the
    /// limits, as each subscriber counts that.
    fn env(&self) -> Option<QueryEnv> {
        let data = data_of(&*self.scope, self.data.as_ref());
        let mut extensions = Extensions::of_group(self.schema_env.clone());
        extensions.attach_query_data(SharedData::from(data));
        let requested = Requested::default();
        requested.set_own_values(self.own_values);
        let has_seldom = self.has_many_fields || self.is_unchecked || self.tracks_plans;
        let seldom = has_seldom.then(|| {
            Box::new(Seldom {
                has_many_fields: self.has_many_fields,
                tracks_plans: self.tracks_plans,
                #[cfg(feature = "dynamic-schema")]
                is_unchecked: self.is_unchecked,
                ..Seldom::default()
            })
        });
        let mut env = QueryEnv::new(QueryEnvInner {
            extensions,
            variables: self.variables.clone(),
            prepared: self.prepared.as_ref()?.again()?,
            seldom,
            found: Default::default(),
            limits: self.limits.clone(),
            answer: Answer::default(),
            requested,
            peers: None,
        });
        env.start_event();
        Some(env)
    }
}

/// A subscriber of a hub, with what it has until it ends. The fields are dropped in this order,
/// see [`Running`].
struct Subscriber<'a> {
    step: Step,
    distinct: Option<Distinct<Payload>>,
    /// Most subscribers never need it.
    own: Option<Box<Own<'a>>>,
    member: Member,
}

/// What a subscriber has for the events that it does not only wait for.
struct Own<'a> {
    running: Running<'a>,
    told: Told<'a>,
}

impl<'a> Own<'a> {
    fn new(ctx: &'a Context<'a>) -> Box<Self> {
        Box::new(Self {
            running: Running::new(ctx.query_env),
            told: told_of(ctx, root_name(ctx.schema_env)),
        })
    }
}

/// Where a subscriber is with an event that is resolved for its group, and that it has nothing
/// to run for. It holds nothing meanwhile that a connection would have to count.
///
/// This is in the subscriber, as all of them are in the middle of an event at the same time. So
/// each would need memory of its own for a future, which the thread has not enough of.
#[derive(Default)]
enum Step {
    /// It waits for the next event.
    #[default]
    Next,
    Answer {
        wait: Wait<Payload>,
        key: Option<ConflationKey>,
    },
    /// Another response was sent in the same poll, so this one is for the next.
    Send(Arc<Payload>),
}

impl Subscriber<'_> {
    /// Sends the answers that the group has. Returns what is not as simple: an event that it
    /// resolves itself or that has no answer, an error, or any if an extension is to know of
    /// it, which is if it is not plain. `None` once nothing is sent any more.
    ///
    /// Cancel-safe: what was taken is in here until it is sent or returned.
    fn poll_next(&mut self, is_plain: bool, cx: &mut TaskContext<'_>) -> Poll<Option<Next>> {
        loop {
            match &mut self.step {
                Step::Next => match ready!(self.member.poll_next(cx)) {
                    Some(Next::Event(Taken {
                        what: What::Answer(wait),
                        key,
                    })) if is_plain => self.step = Step::Answer { wait, key },
                    next => return Poll::Ready(next),
                },
                Step::Answer { wait, key } => {
                    let Some(payload) = ready!(Pin::new(wait).poll(cx)) else {
                        // The error is made where the others are.
                        let Step::Answer { wait, key } = take(&mut self.step) else {
                            continue;
                        };
                        let what = What::Answer(wait);
                        return Poll::Ready(Some(Next::Event(Taken { what, key })));
                    };
                    let key = key.take();
                    self.step = Step::Next;
                    if before(&mut self.distinct, &mut self.member).is_new(key.as_ref(), &payload) {
                        self.step = Step::Send(payload);
                    }
                }
                Step::Send(payload) => {
                    let mut before = before(&mut self.distinct, &mut self.member);
                    if leave_made(cx, || before.notice(payload.respond())) {
                        // Whoever reads it has it now, so it is not kept until the next event.
                        self.step = Step::Next;
                    }
                    return Poll::Pending;
                }
            }
        }
    }
}

/// Answers a subscriber of a hub, whose events are resolved for all of its group if it is in
/// one.
///
/// To drop it strands nobody: the others go on to wait for the task that resolves the event,
/// which ends with the last of them.
// Not an `async fn`, which has its arguments twice: as they came, and as variables. There may
// be a great many that wait, so nothing is in the state of this that few events need.
pub(super) fn run_shared<'a, K: EventKind>(
    ctx: &'a Context<'a>,
    source: SharedSource<K>,
) -> impl Future<Output = ()> + Send + 'a {
    let SharedSource { mut member, view } = source;
    if may_share(ctx.schema_env, ctx.query_env, ctx.item).is_ok() {
        join::<K>(&mut member, view, ctx);
    }
    let extensions = &ctx.query_env.extensions;
    let mut subscriber = Subscriber {
        step: Step::Next,
        distinct: member.distinct(),
        // Extensions are asked at the start what they are to be told.
        own: (!extensions.is_empty()).then(|| Own::new(ctx)),
        member,
    };
    async move {
        loop {
            // The member has nothing after an error, so that is the last one.
            let Some(answer) = begin::<K>(
                poll_fn(|cx| subscriber.poll_next(ctx.query_env.extensions.is_empty(), cx)).await,
                ctx,
                view,
                &mut subscriber,
            ) else {
                break;
            };
            answer.await;
        }
    }
}

/// Begins to answer what [`Subscriber::poll_next`] returned. `None` if that was the end.
fn begin<'e, 'a: 'e, K: EventKind>(
    next: Option<Next>,
    ctx: &'a Context<'a>,
    view: K::View,
    subscriber: &'e mut Subscriber<'a>,
) -> Option<impl Future<Output = ()> + Send + 'e> {
    let next = next?;
    // In memory that the thread uses again, for the time of one response.
    Some(pin(answer::<K>(ctx, view, subscriber, next)))
}

/// Answers an event for which there is more to do than to wait for the answer of the group.
fn answer<'e, 'a: 'e, K: EventKind>(
    ctx: &'a Context<'a>,
    view: K::View,
    subscriber: &'e mut Subscriber<'a>,
    next: Next,
) -> impl Future<Output = ()> + Send + 'e {
    let Subscriber {
        distinct,
        own,
        member,
        ..
    } = subscriber;
    let Own { running, told } = &mut **own.get_or_insert_with(|| Own::new(ctx));
    let (Running { env, answering }, told) = (running, *told);
    env.start_event();
    async move {
        // For an event that it resolves itself.
        let (scope, make) = (member.scope().cloned(), member.data_factory());
        let data = || match &scope {
            Some(scope) => data_of(&**scope, make.as_ref()),
            None => Data::default(),
        };
        let env = &*env;
        let field = MessageField { ctx, env, told };
        let before = before(distinct, member);
        let mut respond = pin(field.respond_shared::<K>(next, view, &data, before));
        match answering {
            Some(answering) => answering.run(env, Pin::new(&mut respond)).await,
            None => (&mut respond).await,
        }
    }
}

/// What decides whether a subscriber gets an answer, and what it is told with it.
struct ToldBefore<'a> {
    distinct: Option<&'a mut Distinct<Payload>>,
    skipped: Option<&'a mut Skipped>,
}

fn before<'e>(
    distinct: &'e mut Option<Distinct<Payload>>,
    member: &'e mut Member,
) -> ToldBefore<'e> {
    ToldBefore {
        distinct: distinct.as_mut(),
        skipped: member.skipped(),
    }
}

impl ToldBefore<'_> {
    /// Whether the subscriber does not have the answer yet that its group has.
    fn is_new(&mut self, key: Option<&ConflationKey>, payload: &Arc<Payload>) -> bool {
        let Some(distinct) = &mut self.distinct else {
            return true;
        };
        if payload.errors.is_empty() {
            return distinct.changed(key, payload);
        }
        distinct.forget(key);
        true
    }

    /// Adds what the subscriber was not sent before this, if it is to be told.
    fn notice(&mut self, response: Response) -> Response {
        if let Some(skipped) = &mut self.skipped
            && let Some((name, value)) = skipped.entry()
        {
            **skipped = Skipped::default();
            return response.extension(name, value);
        }
        response
    }

    /// `None` if the subscriber has this answer already. `payload` is what it is made of, if
    /// the event was resolved for a group.
    fn tell(
        mut self,
        mut response: Response,
        key: Option<&ConflationKey>,
        payload: Option<Arc<Payload>>,
    ) -> Option<Response> {
        if let Some(distinct) = &mut self.distinct {
            if response.errors.is_empty() {
                // An extension may have put something else there.
                let payload = payload.filter(|payload| payload.data.is_same_text(&response.data));
                let payload = payload.unwrap_or_else(|| {
                    let data = std::mem::take(&mut response.data).share();
                    response.data = data.clone();
                    Arc::new(Payload {
                        data,
                        errors: Vec::new(),
                        counters: Counters::default(),
                        remembered: AtomicUsize::new(0),
                    })
                });
                if !distinct.changed(key, &payload) {
                    return None;
                }
            } else {
                distinct.forget(key);
            }
        }
        Some(self.notice(response))
    }
}

impl MessageField<'_> {
    /// `own_data` is for a subscriber that resolves the event itself.
    async fn respond_shared<K: EventKind>(
        self,
        next: Next,
        view: K::View,
        own_data: &(dyn Fn() -> Data + Sync),
        before: ToldBefore<'_>,
    ) {
        let (extensions, field) = (&self.env.extensions, &self);
        let key = match &next {
            Next::Event(taken) => taken.key.clone(),
            Next::Failed(_) => None,
        };
        let mut payload = None;
        let resolved = &mut payload;
        let response = if extensions.is_empty() {
            let answer = field.answer_shared::<K>(next, view, own_data, None, resolved);
            answer.await
        } else {
            let run = |data: Option<Data>| async move {
                let answer = field.answer_shared::<K>(next, view, own_data, data, resolved);
                answer.await
            };
            let name = self.env.prepared.name.as_deref();
            extensions.execute(name, run).await
        };
        if let Some(response) = before.tell(response, key.as_ref(), payload) {
            send(response).await;
        }
    }

    /// `resolved` gets what a group has together.
    async fn answer_shared<K: EventKind>(
        &self,
        next: Next,
        view: K::View,
        own_data: &(dyn Fn() -> Data + Sync),
        execute_data: Option<Data>,
        resolved: &mut Option<Arc<Payload>>,
    ) -> Response {
        let event = match next {
            Next::Failed(err) => return self.failed(err),
            Next::Event(Taken {
                what: What::Answer(wait),
                ..
            }) => {
                // It is not resolved again here. What the resolvers did before a panic would be
                // done once more for each member, only to panic again.
                let Some(payload) = wait.await else {
                    return self.failed(Error::coded(
                        ErrorCode::SharedEventFailed,
                        "The event could not be resolved.",
                    ));
                };
                let response = payload.respond();
                self.env.finish_shared(&payload.counters);
                *resolved = Some(payload);
                return response;
            }
            Next::Event(Taken {
                what: What::Event(event),
                ..
            }) => event,
        };
        // What the members of a group see is there here too, with the data of the request behind
        // it, which guards need.
        let mut data = own_data();
        if let Some(more) = execute_data {
            data.merge(more);
        }
        let message = K::shared(view, self.ctx.schema_env, &self.ctx.item.node, &*event);
        let own: Pin<Box<dyn Future<Output = Response> + Send + '_>> =
            Box::pin(self.execute::<K>(&message, Some(&data)));
        own.await
    }

    /// There is no event, only an error.
    fn failed(&self, err: Error) -> Response {
        let ctx = self.context(None);
        let err = ctx.set_error_path(err.into_server_error(self.ctx.item.pos));
        self.response(&ctx, Err(err))
    }
}
