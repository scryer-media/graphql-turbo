// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What is left of a request after its first response: the parts of objects with `@defer`,
//! and the items of lists with `@stream`.
//!
//! An object or a list with some of it left gives its text and stays. It leaves the text
//! in the [`Outbox`] of the request and says that it waits, and whoever polls it takes
//! the text and keeps the future. From then on the future is polled
//!
//! - once, to tell the client what is still to come from it. Whatever is dropped before,
//!   as something around it is null, was never told of.
//! - then as any other that waits. What it comes to goes to the outbox.

use std::{
    collections::VecDeque,
    future::{Future, poll_fn},
    ops::Range,
    sync::{Mutex, MutexGuard, PoisonError},
    task::{Context, Poll},
};

use graphql_turbo_value::Value as Literal;

use crate::{
    ContextSelectionSet, ErrorCode, PathSegment, Positioned, QueryPathNode, QueryPathSegment,
    Response, ServerError, ServerResult, Value,
    budget::side_by_side::{Begun, Children, Next, Order, Siblings, SideBySide, Turn},
    context::QueryEnv,
    delivery::{CompletedPart, DeliveredPart, Delivery, PartContent, PartId, PendingPart},
    parser::types::{
        Directive, Field,
        plan::{Part, Plan},
    },
    resolver_utils::{
        container::{FieldFuture, Form},
        fields::{Owner, resolve_form},
        pinned::{Pinned, pin},
        value::BoxValue,
    },
};

/// What a request has to send after its first response.
#[derive(Default)]
pub(crate) struct Outbox(Mutex<Box<State>>);

#[derive(Default)]
struct State {
    /// The text of what stays, for who polls it.
    early: Option<Value>,
    next_id: u32,
    /// How many the client was told of that are not completed.
    open: u32,
    /// What it is to be told next.
    notes: Delivery,
}

impl Outbox {
    fn lock(&self) -> MutexGuard<'_, Box<State>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn announce(&self, path: Option<&QueryPathNode<'_>>, label: Option<&str>) -> PartId {
        let mut segments = Vec::new();
        if let Some(path) = path {
            path.for_each(|segment| {
                segments.push(match segment {
                    QueryPathSegment::Name(name) => PathSegment::Field((*name).to_owned()),
                    QueryPathSegment::Index(index) => PathSegment::Index(*index),
                });
            });
        }
        let mut state = self.lock();
        let id = PartId(state.next_id);
        state.next_id += 1;
        state.open += 1;
        state.notes.pending.push(PendingPart {
            id,
            path: segments,
            label: label.map(str::to_owned),
        });
        id
    }

    fn deliver(&self, id: PartId, content: PartContent, errors: Vec<ServerError>) {
        self.lock().notes.incremental.push(DeliveredPart {
            id,
            content,
            errors,
        });
    }

    fn complete(&self, id: PartId, errors: Vec<ServerError>) {
        let mut state = self.lock();
        state.open -= 1;
        state.notes.completed.push(CompletedPart { id, errors });
    }

    /// What to say next, if there is anything.
    pub(crate) fn take(&self) -> Option<Delivery> {
        let mut state = self.lock();
        if state.notes.is_empty() {
            return None;
        }
        let mut delivery = std::mem::take(&mut state.notes);
        delivery.has_next = state.open > 0;
        Some(delivery)
    }
}

/// The text of something that was polled just now and says that it waits, if it is there
/// and only some of it is left.
#[inline]
pub(crate) fn early(env: &QueryEnv) -> Option<Value> {
    env.later.as_ref()?.lock().early.take()
}

/// Waits for one poll.
async fn pause() {
    let mut is_over = false;
    poll_fn(|_| {
        if std::mem::replace(&mut is_over, true) {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    })
    .await;
}

/// Leaves the text for who polls this, see [`early`].
pub(super) fn give(outbox: &Outbox, value: Value) {
    outbox.lock().early = Some(value);
}

/// Something that is polled after the text around it is there.
pub(super) enum Run<'a> {
    Field(FieldFuture<'a>),
    Item(BoxValue<'a>),
    Part(Pinned<dyn Future<Output = ()> + Send + 'a>),
}

impl Run<'_> {
    pub(super) fn poll(&mut self, cx: &mut Context<'_>) -> Poll<()> {
        match self {
            Self::Field(future) => future.as_mut().poll(cx).map(drop),
            Self::Item(future) => future.as_mut().poll(cx).map(drop),
            Self::Part(future) => future.as_mut().poll(cx),
        }
    }
}

/// Makes the future of a part of an object, by its number.
type MakePart<'a> = Box<dyn Fn(usize, PartId) -> Run<'a> + Send + Sync + 'a>;

struct Runs<'a> {
    make: Option<MakePart<'a>>,
    parts: Range<usize>,
    /// The ids of the parts.
    ids: Vec<PartId>,
    kept: VecDeque<Run<'a>>,
    running: Vec<Option<Run<'a>>>,
    /// How many of these are not done.
    left: usize,
}

impl Children for Runs<'_> {
    type Error = ServerError;
    type Round = ();

    fn there(&self) -> Range<usize> {
        0..self.running.len()
    }

    fn begin(&mut self, next: &mut Next<'_>, (): &mut ()) -> ServerResult<Begun> {
        loop {
            let part = self.make.as_ref().and_then(|make| {
                let at = self.parts.next()?;
                Some(make(at, *self.ids.get(at)?))
            });
            let Some(mut run) = part.or_else(|| self.kept.pop_front()) else {
                return Ok(Begun::All);
            };
            let waker = next.waker(self.running.len());
            if run.poll(&mut Context::from_waker(waker)).is_pending() {
                self.running.push(Some(run));
                self.left += 1;
                return Ok(Begun::Waits);
            }
        }
    }

    fn go_on(&mut self, number: usize, cx: &mut Context<'_>) -> ServerResult<Turn> {
        let Some(run) = &mut self.running[number] else {
            return Ok(Turn::Not);
        };
        if run.poll(cx).is_pending() {
            return Ok(Turn::Waits);
        }
        self.running[number] = None;
        self.left -= 1;
        Ok(Turn::Done)
    }
}

/// All that is left of an object or a list, side by side.
pub(super) struct Later<'a> {
    /// Dropped before the level.
    runs: Runs<'a>,
    level: SideBySide<'a>,
    env: &'a QueryEnv,
}

impl<'a> Later<'a> {
    pub(super) fn new(env: &'a QueryEnv) -> Self {
        Self {
            runs: Runs {
                make: None,
                parts: 0..0,
                ids: Vec::new(),
                kept: VecDeque::new(),
                running: Vec::new(),
                left: 0,
            },
            level: SideBySide::new(env.requested(), Siblings::Fields, Order::Together),
            env,
        }
    }

    /// Adds something that the client was told of.
    pub(super) fn add(&mut self, run: Run<'a>) {
        self.runs.kept.push_back(run);
        self.level.has_more();
    }

    /// Tells the client of what was added so far.
    pub(super) fn announce(&mut self, cx: &mut Context<'_>) {
        for run in &mut self.runs.kept {
            let _ = run.poll(cx);
        }
    }

    pub(super) fn poll(&mut self, cx: &mut Context<'_>) -> Poll<()> {
        if self.runs.left == 0 {
            self.runs.running.clear();
            self.level.begin_again();
        }
        let polled = self.level.poll(cx, &self.env.limits, &mut self.runs);
        polled.map(drop)
    }
}

/// What is left of an object that gave its text.
pub(super) fn stay_object<'a, F: Form>(
    ctx: &'a ContextSelectionSet<'a>,
    object: F::Object<'a>,
    parts: &'a [Part],
    kept: Vec<Run<'a>>,
) -> FieldFuture<'a> {
    pin(async move {
        let env = ctx.query_env;
        let mut later = Later::new(env);
        later.runs.kept = kept.into();
        if let Some(outbox) = &env.later {
            let ids = parts
                .iter()
                .map(|part| outbox.announce(ctx.path_node.as_ref(), part.label.as_deref()));
            later.runs.ids = ids.collect();
        }
        if !parts.is_empty() {
            later.runs.parts = 0..parts.len();
            later.runs.make = Some(Box::new(move |at, id| {
                Run::Part(pin(resolve_part::<F>(ctx, object, &parts[at].plan, id)))
            }));
        }
        poll_fn(|cx| {
            later.announce(cx);
            Poll::Ready(())
        })
        .await;
        pause().await;
        poll_fn(|cx| later.poll(cx)).await;
        Ok(None)
    })
}

/// A part of an object, with a plan of its own.
struct PartOf<'a> {
    ctx: &'a ContextSelectionSet<'a>,
    plan: &'a Plan,
}

impl Owner for PartOf<'_> {
    fn ctx(&self) -> &ContextSelectionSet<'_> {
        self.ctx
    }

    fn end(&self, result: ServerResult<Value>) -> ServerResult<Value> {
        result.map_err(|err| self.ctx.complete_error_path(err))
    }

    fn plan(&self) -> Option<&Plan> {
        Some(self.plan)
    }
}

/// The first value of something that may stay, and whether it does.
pub(crate) async fn first_value(
    env: &QueryEnv,
    mut future: std::pin::Pin<&mut (dyn Future<Output = ServerResult<Value>> + Send + '_)>,
) -> (ServerResult<Value>, bool) {
    poll_fn(|cx| match future.as_mut().poll(cx) {
        Poll::Ready(result) => Poll::Ready((result, false)),
        Poll::Pending => match early(env) {
            Some(value) => Poll::Ready((Ok(value), true)),
            None => Poll::Pending,
        },
    })
    .await
}

/// The response of a part of the request, which has its own errors.
pub(crate) fn response_of(env: &QueryEnv, result: ServerResult<Value>) -> Response {
    let mut response = match result {
        Ok(value) => Response::new(value),
        Err(err) => Response::from_errors(vec![err]),
    };
    let uncounted = response.data.take_uncharged();
    env.finish(&mut response, uncounted);
    response
}

async fn resolve_part<'a, F: Form>(
    ctx: &'a ContextSelectionSet<'a>,
    object: F::Object<'a>,
    plan: &'a Plan,
    id: PartId,
) {
    let env = ctx.query_env.part();
    let ctx = ContextSelectionSet {
        query_env: &env,
        ..ctx.clone()
    };
    let owner = PartOf { ctx: &ctx, plan };
    let mut future = std::pin::pin!(resolve_form::<F, _>(owner, F::near(object), None));
    let (result, stays) = first_value(&env, future.as_mut()).await;
    let Response { data, errors, .. } = response_of(&env, result);
    if let Some(outbox) = &env.later {
        // It failed, or it was more than the limits of the schema allow.
        if data == Value::Null {
            outbox.complete(id, errors);
            return;
        }
        outbox.deliver(id, PartContent::Data(data), errors);
        outbox.complete(id, Vec::new());
    }
    if stays {
        let _ = future.await;
    }
}

/// A list that is sent bit by bit.
pub(super) struct Streamed<'a> {
    pub(super) initial: usize,
    pub(super) label: Option<&'a str>,
}

/// What `@stream` says about a list. It is about the outermost one of the field.
pub(super) fn streamed<'a>(
    ctx: &ContextSelectionSet<'a>,
    field: &'a Positioned<Field>,
) -> ServerResult<Option<Streamed<'a>>> {
    if ctx.query_env.later.is_none()
        || !matches!(
            ctx.path_node.as_ref().map(|node| node.segment),
            Some(QueryPathSegment::Name(_))
        )
    {
        return Ok(None);
    }
    let Some(directive) = applied(&field.node.directives, "stream") else {
        return Ok(None);
    };
    let count = match directive.get_argument("initialCount").map(|it| &it.node) {
        None => 0,
        Some(value) => number_of(ctx.query_env, value).unwrap_or(-1),
    };
    let initial = usize::try_from(count).map_err(|_| {
        ServerError::coded(
            ErrorCode::BadUserInput,
            "`initialCount` of `@stream` must not be negative.",
            Some(field.pos),
        )
    })?;
    Ok(Some(Streamed {
        initial,
        label: label_of(directive),
    }))
}

fn number_of(env: &QueryEnv, value: &Literal) -> Option<i64> {
    match value {
        Literal::Number(number) => number.as_i64(),
        Literal::Variable(name) => {
            let value = env.variables.get(name).or_else(|| {
                let default = &env.prepared.variable(name)?.node.default_value;
                default.as_ref().map(|it| &it.node)
            })?;
            match value {
                Value::Number(number) => number.as_i64(),
                _ => None,
            }
        }
        _ => None,
    }
}

/// The directive with a name. One whose condition is false is not there any more.
pub(crate) fn applied<'a>(
    directives: &'a [Positioned<Directive>],
    name: &str,
) -> Option<&'a Directive> {
    let mut all = directives.iter().map(|directive| &directive.node);
    all.find(|directive| directive.name.node == name)
}

pub(crate) fn label_of(directive: &Directive) -> Option<&str> {
    match &directive.get_argument("label")?.node {
        Literal::String(label) => Some(label),
        _ => None,
    }
}

/// What a stream tells the client. The list has the rest.
#[derive(Clone, Copy)]
pub(super) struct StreamId<'a> {
    outbox: &'a Outbox,
    id: PartId,
}

impl<'a> StreamId<'a> {
    fn announce(ctx: &ContextSelectionSet<'a>, streamed: &Streamed<'_>) -> Option<Self> {
        let outbox = ctx.query_env.later.as_deref()?;
        let id = outbox.announce(ctx.path_node.as_ref(), streamed.label);
        Some(Self { outbox, id })
    }

    pub(super) fn items(&self, response: Response) {
        let Response { data, errors, .. } = response;
        self.outbox
            .deliver(self.id, PartContent::Items(data), errors);
    }

    pub(super) fn complete(&self, errors: Vec<ServerError>) {
        self.outbox.complete(self.id, errors);
    }
}

/// Gives the text of a list, and tells the client what is left once it is asked to.
pub(super) async fn stay_list<'a>(
    ctx: &ContextSelectionSet<'a>,
    value: Value,
    streamed: Option<&Streamed<'_>>,
    later: &mut Later<'_>,
) -> Option<StreamId<'a>> {
    if let Some(outbox) = &ctx.query_env.later {
        give(outbox, value);
    }
    pause().await;
    let id = streamed.and_then(|streamed| StreamId::announce(ctx, streamed));
    poll_fn(|cx| {
        later.announce(cx);
        Poll::Ready(())
    })
    .await;
    pause().await;
    id
}
