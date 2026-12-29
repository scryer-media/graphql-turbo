// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{
    collections::VecDeque,
    future::poll_fn,
    ops::Range,
    pin::{Pin, pin},
    task::{Context, Poll, ready},
};

use graphql_turbo_value::Mark;

#[cfg(feature = "dynamic-schema")]
use crate::resolver_utils::container::OfNames;
use crate::{
    ContextSelectionSet, JsonWriter, Positioned, QueryPathNode, QueryPathSegment, ServerError,
    ServerResult, Value,
    budget::{
        Kept,
        side_by_side::{
            Begun, Children, Next, Order, Siblings, SideBySide, Turn, has_room_for_entries,
        },
    },
    custom_directive::BoxFuture,
    extensions::{ExtensionContext, NextFuture, ResolveFut, ResolveInfo},
    parser::types::{Field, plan::PlannedField},
    resolver_utils::{
        ObjectRef, WriteScope,
        container::OfRust,
        fields::{Owner, resolve_form, resolve_object},
        layout::Slice,
        output::{Kind, List, View},
        pinned::{Batch, Lender},
        rows::{may_batch, resolve_list_rows},
        stage::{Rests, Stage, Staged, Stays, Until},
        value::{
            BoxValue, FEW, Room, Wrote, object_of, or_null, resolve_inside, write_in, write_inner,
            write_leaf, write_view,
        },
    },
    validation::Limits,
};
#[cfg(feature = "incremental-delivery")]
use crate::{
    QueryEnv,
    delivery::PartContent,
    parser::types::plan::StreamPlan,
    resolver_utils::later::{Due, Later, Settled, Streamed, response_of, stay_list},
};

/// The items of a list, however it keeps them.
#[derive(Clone, Copy)]
pub(super) enum Items<'a> {
    List(&'a dyn List, usize),
    Slice(Slice<'a>),
    Views(&'a [View<'a>]),
}

impl<'a> Items<'a> {
    pub(super) fn len(self) -> usize {
        match self {
            Self::List(_, len) => len,
            Self::Slice(items) => items.len(),
            Self::Views(views) => views.len(),
        }
    }

    /// No more than the first `len` of them.
    #[cfg(feature = "incremental-delivery")]
    pub(super) fn first(self, len: usize) -> Self {
        match self {
            Self::List(list, all) => Self::List(list, all.min(len)),
            Self::Slice(items) => Self::Slice(items.first(len)),
            Self::Views(views) => Self::Views(views.get(..len).unwrap_or(views)),
        }
    }

    /// The item at `index`, which is less than `len`.
    pub(super) fn at(self, index: usize) -> View<'a> {
        match self {
            Self::List(list, _) => list.at(index),
            Self::Slice(items) => items.at(index),
            Self::Views(views) => match views.get(index) {
                Some(view) => View::borrowed(view),
                None => View::null(),
            },
        }
    }
}

/// What extensions are told of a value of a field.
#[derive(Clone, Copy)]
pub(crate) struct Told<'a> {
    /// The type of the value, as the schema has it.
    pub ty: &'a str,
    /// Which of the extensions are not told.
    pub unwanted: u32,
}

/// What there is to know of the value of a field that the value does not say.
#[derive(Clone, Copy, Default)]
pub(crate) struct About<'a> {
    /// What extensions are told of the items in it, if one wants to be.
    pub(super) told: Option<&'a Told<'a>>,
    /// How it is sent if it is a list. The lists in it are sent with their items.
    #[cfg(feature = "incremental-delivery")]
    pub(super) streamed: Option<&'a StreamPlan>,
}

impl<'a> About<'a> {
    /// Of a field, the value of which is sent as the query says.
    pub(super) fn of(planned: &'a PlannedField, told: Option<&'a Told<'a>>) -> Self {
        #[cfg(not(feature = "incremental-delivery"))]
        let _ = planned;
        Self {
            told,
            #[cfg(feature = "incremental-delivery")]
            streamed: planned.streamed.as_deref(),
        }
    }

    /// Of a value that is sent as one.
    pub(crate) fn told(told: &'a Told<'a>) -> Self {
        Self {
            told: Some(told),
            ..Self::default()
        }
    }
}

/// What extensions are told of the items of a list.
struct ToldItems<'a> {
    /// The type of the list.
    list: &'a str,
    of_item: Told<'a>,
}

impl<'a> ToldItems<'a> {
    fn of(told: Told<'a>) -> Self {
        Self {
            list: told.ty,
            of_item: Told {
                ty: item_of(told.ty),
                ..told
            },
        }
    }

    /// Lets the extensions resolve an item: `work` is what they are given to go on with.
    fn around<'b>(
        &'b self,
        ctx: &'b ContextSelectionSet<'b>,
        field: &'b Positioned<Field>,
        mut work: Pin<&'b mut (dyn Future<Output = ServerResult<Value>> + Send + 'b)>,
    ) -> BoxFuture<'b, ServerResult<Value>> {
        Box::pin(async move {
            let work = poll_fn(move |cx| {
                let result = ready!(work.as_mut().poll(cx));
                Poll::Ready(result.map(Some).map_err(|err| ctx.complete_error_path(err)))
            });
            let Some(path_node) = &ctx.path_node else {
                return work.await.map(Option::unwrap_or_default);
            };
            let mut work = Until::new(ctx.query_env, work);
            let of_schema = ctx.query_env.extensions.create_context();
            let result = self.through_extensions(ctx, path_node, field, &of_schema, &mut work);
            let mut result = self.end(result.await, ctx);
            match work.goes_on(&mut result) {
                Some(rest) => rest.await,
                None => result,
            }
        })
    }

    /// Has the extensions resolve an item. What they are told of it is made here, so that it
    /// is not on the stack below the item.
    #[inline(never)]
    fn through_extensions<'b>(
        &'b self,
        ctx: &'b ContextSelectionSet<'b>,
        path_node: &'b QueryPathNode<'b>,
        field: &'b Positioned<Field>,
        of_schema: &'b ExtensionContext<'b>,
        work: ResolveFut<'b>,
    ) -> NextFuture<'b, ServerResult<Option<Value>>> {
        let (field, told) = (&field.node, &self.of_item);
        let info = ResolveInfo {
            path_node,
            parent_type: self.list.strip_suffix('!').unwrap_or(self.list),
            return_type: told.ty,
            name: field.name.node.as_str(),
            alias: field.alias.as_ref().map(|alias| alias.node.as_str()),
            is_for_introspection: ctx.is_for_introspection,
            field,
        };
        let extensions = &ctx.query_env.extensions;
        extensions.resolve(of_schema, told.unwanted, info, work)
    }

    /// What becomes of an item once the extensions are done.
    #[inline(never)]
    fn end(
        &self,
        result: ServerResult<Option<Value>>,
        ctx: &ContextSelectionSet<'_>,
    ) -> ServerResult<Value> {
        let result = result
            .map(Option::unwrap_or_default)
            .map_err(|err| ctx.complete_error_path(err));
        // An error of the item itself is null by now if it may be that. This is one
        // of an extension.
        or_null(result, !self.of_item.ty.ends_with('!'), ctx)
    }
}

/// The type of the items of a list, both as the schema has them.
fn item_of(list: &str) -> &str {
    let list = list.strip_suffix('!').unwrap_or(list);
    list.strip_prefix('[')
        .and_then(|list| list.strip_suffix(']'))
        .unwrap_or(list)
}

/// Items whose place in the text is after one that waits, or that one.
enum Item<'a> {
    Waiting(BoxValue<'a>),
    /// Some that are next to each other are in the text beside.
    Beside(Beside),
    /// One that is long, or no text, or has places for other values.
    Done(Box<Kept>),
}

// A list has one for each item that waits, and may have one for each of those after them:
// rows of a few bytes, of which there may be millions.
const _: () = assert!(size_of::<Item<'_>>() <= 24);

/// Where the text of some items is.
#[derive(Clone, Copy)]
struct Beside {
    at: u32,
    len: u32,
    items: u32,
}

/// Text that is longer than this has its own memory, so that it need not be copied.
const LONG: usize = 16 * 1024;

/// A list being resolved: its text up to the first item that waits, and what
/// comes after. Not generic, so it is compiled once instead of once per item
/// type.
struct ItemTexts<'a> {
    /// The items of the list.
    all: Items<'a>,
    ctx: &'a ContextSelectionSet<'a>,
    field: &'a Positioned<Field>,
    told: Option<&'a ToldItems<'a>>,
    /// Whether extensions are told of the items, or of what is in them.
    hooks: bool,
    scope: WriteScope<'a>,
    /// The first item that was not written at once. It is known to wait.
    first: usize,
    /// The item that is begun next.
    next: usize,
    out: JsonWriter,
    /// How many items are in the text.
    in_text: usize,
    room: Room,
    /// The items from the first that waits.
    after: VecDeque<Item<'a>>,
    /// How many of these there were that are in the text now.
    passed: usize,
    /// The text of some of them.
    beside: Option<JsonWriter>,
    /// How many [`Item::Beside`] there are.
    runs: usize,
    /// What is left of items whose text is there. Each with the number of its entry in
    /// `after`, if it was not written at once.
    kept: Rests<'a, Option<usize>>,
}

impl<'a> ItemTexts<'a> {
    /// Writes the comma before an item. The text does not tell whether there is
    /// one before it: a long one is kept beside.
    fn separate(&mut self) {
        if self.in_text > 0 {
            self.out.raw(",");
        }
    }

    /// Writes the next `items`.
    fn write_with(
        &mut self,
        items: usize,
        put: impl FnOnce(&mut JsonWriter, &mut Option<JsonWriter>),
    ) -> Result<(), Box<ServerError>> {
        self.room.make(&mut self.out, self.in_text, &self.scope)?;
        self.separate();
        put(&mut self.out, &mut self.beside);
        self.in_text += items;
        // Long text does not go into this one, so there may be room for ever.
        self.scope.check(&mut self.out)
    }

    /// Adds the value of the next item.
    fn add(&mut self, value: Value) -> Result<(), Box<ServerError>> {
        if self.after.is_empty() {
            return self.write_with(1, |out, _| out.put(value));
        }
        let item = match self.set_beside(value)? {
            Item::Beside(text) => {
                self.add_beside(text);
                return Ok(());
            }
            item => item,
        };
        self.after.push_back(item);
        Ok(())
    }

    /// Keeps a value until the items before it are there.
    fn set_beside(&mut self, value: Value) -> Result<Item<'a>, Box<ServerError>> {
        let is_long = match &value {
            Value::Rendered(text) => text.size() > LONG,
            Value::List(_) | Value::Object(_) => true,
            _ => false,
        };
        if is_long {
            return Ok(Item::Done(Box::new(self.scope.keep(value)?)));
        }
        let out = self.beside.get_or_insert_with(new_text);
        // The comma is before each of them, but is not a part of the first of some.
        let from = out.apart();
        out.put(value);
        Self::end_beside(self.scope, out, from)
    }

    /// Keeps what was written beside from one place on.
    fn end_beside(
        scope: WriteScope<'a>,
        out: &mut JsonWriter,
        from: Mark,
    ) -> Result<Item<'a>, Box<ServerError>> {
        match from.plain(out.mark()) {
            Some((at, len)) if len as usize <= LONG => {
                scope.check_kept(out)?;
                Ok(Item::Beside(Beside { at, len, items: 1 }))
            }
            _ => {
                let text = out.split_off(from);
                out.rollback_apart(from);
                Ok(Item::Done(Box::new(scope.keep(text.finish())?)))
            }
        }
    }

    /// Adds what was written beside last, with what is before it if that is next to it in
    /// the list as well.
    fn add_beside(&mut self, text: Beside) {
        if let Some(Item::Beside(before)) = self.after.back_mut()
            && let Some(out) = &mut self.beside
            && before.at + before.len + 1 == text.at
            && let Some(len) = before.len.checked_add(1 + text.len)
        {
            out.join_apart();
            before.len = len;
            before.items += text.items;
        } else {
            self.runs += 1;
            self.after.push_back(Item::Beside(text));
        }
    }

    /// Writes an item, unless something in it has to wait: then it says `false`.
    #[inline(never)]
    fn write_now(
        &mut self,
        item: &View<'_>,
        at: &QueryPathNode<'_>,
    ) -> Result<bool, Box<ServerError>> {
        if self.after.is_empty() {
            self.room.make(&mut self.out, self.in_text, &self.scope)?;
            let mark = self.out.mark();
            self.separate();
            return match write_view(item, &self.scope, Some(at), self.field, &mut self.out) {
                Wrote::Done => {
                    self.in_text += 1;
                    Ok(true)
                }
                Wrote::Failed(err) => {
                    // Those before it may be sent.
                    self.out.rollback(mark);
                    Err(err)
                }
                Wrote::Waits => {
                    self.out.rollback(mark);
                    Ok(false)
                }
            };
        }
        let out = self.beside.get_or_insert_with(new_text);
        let from = out.apart();
        match write_view(item, &self.scope, Some(at), self.field, out) {
            Wrote::Done => {}
            Wrote::Failed(err) => return Err(err),
            Wrote::Waits => {
                out.rollback_apart(from);
                return Ok(false);
            }
        }
        match Self::end_beside(self.scope, out, from)? {
            Item::Beside(text) => self.add_beside(text),
            item => self.after.push_back(item),
        }
        Ok(true)
    }

    /// The future of the next item, unless the item was written. This is apart so that
    /// nothing it makes is on the stack below the item.
    #[inline(never)]
    fn begin_next(&mut self, batch: &mut Batch) -> Result<Option<BoxValue<'a>>, Box<ServerError>> {
        let index = self.next;
        self.next += 1;
        let item = self.all.at(index);
        // If the item before one waits, an object of the same type is not done at once
        // either.
        let may_be_done = !self.hooks
            && index > self.first
            && !(batch.waits() && is_same_type(&self.all.at(index - 1), &item));
        if may_be_done {
            let at = QueryPathNode {
                parent: self.ctx.path_node.as_ref(),
                segment: QueryPathSegment::Index(index),
            };
            if self.write_now(&item, &at)? {
                return Ok(None);
            }
        }
        let ctx = self.ctx.with_index(index);
        let left = self.all.len() - index;
        Ok(Some(box_item(
            item, ctx, self.field, self.told, batch, left,
        )))
    }

    /// Writes the items that are there after one that was the first to wait.
    fn write_done(&mut self) -> Result<(), Box<ServerError>> {
        while let Some(item) = self.after.pop_front() {
            match item {
                Item::Waiting(_) => {
                    self.after.push_front(item);
                    break;
                }
                Item::Beside(Beside { at, len, items }) => {
                    self.runs -= 1;
                    self.write_with(items as usize, |out, beside| {
                        if let Some(beside) = beside {
                            out.copy_plain(beside, at, len);
                        }
                    })?;
                }
                Item::Done(kept) => self.write_with(1, |out, _| kept.put(out))?,
            }
            self.passed += 1;
        }
        // All of it was copied.
        if self.runs == 0
            && let Some(beside) = self.beside.take()
        {
            beside.keep_memory();
        }
        Ok(())
    }

    /// Notes the text there is so far, as it is kept.
    fn check_kept(&mut self) -> ServerResult<()> {
        self.scope.check_kept(&mut self.out).map_err(|err| *err)?;
        if let Some(beside) = self.beside.as_mut() {
            self.scope.check_kept(beside).map_err(|err| *err)?;
        }
        Ok(())
    }
}

fn new_text() -> JsonWriter {
    JsonWriter::with_capacity(0)
}

impl Children for ItemTexts<'_> {
    type Error = ServerError;
    type Round = Batch;

    fn there(&self) -> Range<usize> {
        self.passed..self.passed + self.after.len()
    }

    fn has_room(&self, limits: &Limits) -> bool {
        has_room_for_entries(self.after.len(), limits)
    }

    fn begin(&mut self, next: &mut Next<'_>, batch: &mut Batch) -> ServerResult<Begun> {
        while self.next < self.all.len() {
            let Some(mut future) = self.begin_next(batch).map_err(|err| *err)? else {
                continue;
            };
            let waker = next.waker(self.passed + self.after.len());
            let mut cx = Context::from_waker(waker);
            match future.poll_with(self.scope.query_env, |future| {
                Lender::with(|lender| batch.poll(lender, future, &mut cx))
            }) {
                Stage::Done(value) => self.add(value?).map_err(|err| *err)?,
                Stage::Text(value, stays) => self.add_early(value, future, stays)?,
                Stage::Waits => {
                    if self.after.is_empty() {
                        // Items of one type usually all wait, or none do.
                        let left = self.all.len() - self.next + 1;
                        self.after.reserve_exact(left.min(MAX_RESERVED));
                    }
                    self.after.push_back(Item::Waiting(future));
                    return Ok(Begun::Waits);
                }
            }
        }
        Ok(Begun::All)
    }

    fn go_on(&mut self, number: usize, cx: &mut Context<'_>) -> ServerResult<Turn> {
        // Those before it may have been written since this turn began.
        let Some(at) = number.checked_sub(self.passed) else {
            return Ok(Turn::Not);
        };
        let Some(Item::Waiting(future)) = self.after.get_mut(at) else {
            return Ok(Turn::Not);
        };
        let value = match future.poll_stage(cx, self.scope.query_env) {
            Stage::Waits => return Ok(Turn::Waits),
            Stage::Done(value) => value?,
            Stage::Text(value, stays) => {
                self.keep(at, stays);
                value?
            }
        };
        self.take(at, value).map_err(|err| *err)?;
        Ok(Turn::Done)
    }
}

impl<'a> ItemTexts<'a> {
    /// Adds the next item, which is not done.
    // Not where it is polled: what is in it may be as deep as the query.
    #[cold]
    #[inline(never)]
    fn add_early(
        &mut self,
        value: ServerResult<Value>,
        future: BoxValue<'a>,
        stays: Stays,
    ) -> ServerResult<()> {
        let is_beside = !self.after.is_empty();
        self.add(value?).map_err(|err| *err)?;
        let number = is_beside.then(|| self.passed + self.after.len() - 1);
        self.kept.push(number, future.rest(stays));
        Ok(())
    }

    /// Keeps what is left of an item that waited, whose text is there.
    #[cold]
    #[inline(never)]
    fn keep(&mut self, at: usize, stays: Stays) {
        let empty = Item::Beside(Beside {
            at: 0,
            len: 0,
            items: 0,
        });
        if let Item::Waiting(future) = std::mem::replace(&mut self.after[at], empty) {
            self.kept.push(Some(self.passed + at), future.rest(stays));
        }
    }

    /// Takes the value of an item that waited. This is apart for the same reason.
    #[inline(never)]
    fn take(&mut self, at: usize, value: Value) -> Result<(), Box<ServerError>> {
        if at > 0 {
            let item = self.set_beside(value)?;
            self.runs += usize::from(matches!(item, Item::Beside(..)));
            self.after[at] = item;
            return Ok(());
        }
        self.after.pop_front();
        self.passed += 1;
        self.write_with(1, |out, _| out.put(value))?;
        self.write_done()
    }
}

/// How many items there is made room for at once, at most.
const MAX_RESERVED: usize = 1024;

/// The text of the first items of a list, and how many there are. The next one
/// has to wait.
pub(super) struct FirstItems {
    pub(super) out: JsonWriter,
    pub(super) items: usize,
}

/// Writes the items of a list up to the first that has to wait, and says how many
/// these are if there is one. `at` is the path of the list.
pub(super) fn begin_items(
    items: Items<'_>,
    scope: &WriteScope<'_>,
    at: Option<&QueryPathNode<'_>>,
    field: &Positioned<Field>,
    out: &mut JsonWriter,
) -> Result<Option<usize>, Box<ServerError>> {
    out.raw("[");
    let len = items.len();
    let mut room = Room::new(out.len(), len);
    let is_long = len > FEW;
    for index in 0..len {
        if is_long {
            room.make(out, index, scope)?;
        }
        let mark = out.mark();
        if index > 0 {
            out.raw(",");
        }
        let item = items.at(index);
        if write_leaf(&item, scope, out) {
            // There is nothing in it to drop, see `write_now`.
            std::mem::forget(item);
            continue;
        }
        let at = QueryPathNode {
            parent: at,
            segment: QueryPathSegment::Index(index),
        };
        let wrote = match item.kind {
            // These are most of them, and have nothing to drop either.
            Kind::Object(ObjectRef::Rust(object)) => {
                write_in::<OfRust>(&object, item.nullable, scope, Some(&at), field, out)
            }
            _ => write_inner(&item, scope, Some(&at), field, out),
        };
        match wrote {
            Wrote::Done => {}
            Wrote::Failed(err) => return Err(err),
            Wrote::Waits => {
                out.rollback(mark);
                return Ok(Some(index));
            }
        }
    }
    out.raw("]");
    scope.check(out)?;
    Ok(None)
}

/// Resolves the items of a list side by side. `begun` is what
/// [`begin_items`] wrote already.
///
/// Items that need nothing they do not hold are written directly, without a
/// future, unless extensions need to see each item resolve. The others are
/// polled as soon as they are made, so an item that does not have to wait is
/// written and gone before the next one is made. Only so many wait at once, see
/// [`SideBySide`]: the next ones are begun when some of these are done.
///
/// Objects with a `#[graphql(batch)]` resolver that the query selects are
/// resolved together instead.
pub(super) async fn resolve_items<'a>(
    items: Items<'a>,
    begun: Option<FirstItems>,
    ctx: &'a ContextSelectionSet<'a>,
    field: &'a Positioned<Field>,
    about: About<'a>,
) -> ServerResult<Value> {
    #[cfg(feature = "incremental-delivery")]
    let all = items;
    #[cfg(feature = "incremental-delivery")]
    let streamed = match &ctx.query_env.later {
        Some(_) => {
            let streamed = about.streamed.map(|it| Streamed::new(ctx.query_env, it));
            streamed.filter(|streamed| streamed.initial < all.len())
        }
        None => None,
    };
    #[cfg(feature = "incremental-delivery")]
    let items = match &streamed {
        Some(streamed) => all.first(streamed.initial),
        None => all,
    };
    let extensions = &ctx.query_env.extensions;
    let mut items_told = None;
    // Whether extensions are told of the items, or of what is in them.
    let hooks = extensions.has_resolve_hooks() && {
        let told = about.told.filter(|told| extensions.tells(told.unwanted));
        items_told = told.map(|told| Box::new(ToldItems::of(*told)));
        items_told.is_some() || !field.node.selection_set.node.items.is_empty()
    };
    let scope = WriteScope::new(ctx);
    #[cfg(not(feature = "incremental-delivery"))]
    if begun.is_none() && !hooks && may_batch(items, &scope, field) {
        return resolve_list_rows(ctx, field, items).inside().await;
    }
    #[cfg(feature = "incremental-delivery")]
    if begun.is_none() && !hooks && may_batch(all, &scope, field) {
        return resolve_list_rows(ctx, field, all, streamed).inside().await;
    }
    let begun = match begun {
        Some(begun) => begun,
        None => {
            let mut out = JsonWriter::with_capacity(0);
            let mut first = 0;
            // Its text is not all of it.
            #[cfg(feature = "incremental-delivery")]
            let hooks = hooks || streamed.is_some();
            if hooks {
                out.raw("[");
            } else {
                let at = ctx.path_node.as_ref();
                match begin_items(items, &scope, at, field, &mut out) {
                    Ok(Some(index)) => first = index,
                    Ok(None) => return scope.finish(out),
                    Err(err) => return Err(*err),
                }
            }
            FirstItems { out, items: first }
        }
    };
    let requested = scope.requested();
    // Dropped after the items.
    let mut level = SideBySide::new(requested, Siblings::Items, Order::Together);
    let mut texts = ItemTexts {
        all: items,
        ctx,
        field,
        told: items_told.as_deref(),
        hooks,
        scope,
        first: begun.items,
        next: begun.items,
        out: begun.out,
        in_text: begun.items,
        room: Room::new(1, items.len()),
        after: VecDeque::new(),
        passed: 0,
        beside: None,
        runs: 0,
        kept: Rests::new(),
    };
    poll_fn(|cx| {
        let polled = level.poll(cx, scope.limits(), &mut texts)?;
        if polled.is_pending() {
            texts.check_kept()?;
        }
        polled.map(ServerResult::Ok)
    })
    .await?;
    texts.out.raw("]");
    #[cfg(feature = "incremental-delivery")]
    if streamed.is_some() || !texts.kept.is_empty() {
        return stay(&mut texts, all, streamed).await;
    }
    scope.finish(texts.out)
}

/// Gives the text of a list, and goes on with what is left: items that are not done, and
/// those of a stream that were not begun.
#[cfg(feature = "incremental-delivery")]
#[cold]
#[inline(never)]
fn stay<'a>(
    texts: &mut ItemTexts<'a>,
    all: Items<'a>,
    streamed: Option<Streamed<'a>>,
) -> BoxFuture<'a, ServerResult<Value>> {
    let value = texts.scope.finish(std::mem::take(&mut texts.out));
    let next = ItemTexts {
        all,
        out: opened(),
        in_text: 0,
        after: VecDeque::new(),
        passed: 0,
        beside: None,
        runs: 0,
        kept: std::mem::take(&mut texts.kept),
        room: Room::new(1, all.len()),
        ..*texts
    };
    Box::pin(async move { go_on(value?, next, streamed).await })
}

#[cfg(feature = "incremental-delivery")]
async fn go_on<'a>(
    value: Value,
    texts: ItemTexts<'a>,
    streamed: Option<Streamed<'a>>,
) -> ServerResult<Value> {
    let ItemTexts {
        all,
        ctx,
        field,
        told,
        hooks,
        kept,
        ..
    } = texts;
    let mut later = Later::new(ctx.query_env);
    kept.into_all().for_each(|(_, item)| later.add(item));
    let due = stay_list(ctx, value, streamed.as_ref(), &mut later).await;
    let (Some(streamed), Some(due)) = (streamed, due) else {
        poll_fn(|cx| later.poll(cx)).await;
        return Ok(Value::Null);
    };
    // The errors of these are not those of the response.
    let env = ctx.query_env.part();
    let ctx = ContextSelectionSet {
        query_env: &env,
        ..ctx.clone()
    };
    let ctx = &ctx;
    let scope = WriteScope::new(ctx);
    let first = streamed.initial;
    let texts = ItemTexts {
        all,
        ctx,
        field,
        told,
        hooks,
        scope,
        first: first.saturating_sub(1),
        next: first,
        out: opened(),
        in_text: 0,
        room: Room::new(1, all.len() - first),
        after: VecDeque::new(),
        passed: 0,
        beside: None,
        runs: 0,
        kept: Rests::new(),
    };
    let level = SideBySide::new(scope.requested(), Siblings::Items, Order::Together);
    let mut of_items = Later::new(ctx.query_env);
    // Dropped in this order.
    let mut work = Some((texts, level));
    let mut due = Some(due);
    poll_fn(|cx| {
        if let Some((texts, level)) = &mut work {
            let polled = level.poll(cx, scope.limits(), texts);
            let sent = due
                .take()
                .map(|due| texts.send(&env, due, &mut of_items, cx));
            match (sent, polled) {
                (Some(Settled::Sent(stream)), Poll::Pending) => due = Some(stream),
                (Some(Settled::Sent(stream)), Poll::Ready(result)) => {
                    stream.complete(match result {
                        Ok(()) => Vec::new(),
                        Err(err) => response_of(&env, Err(err)).errors,
                    });
                }
                // Nothing that is left of it has a place.
                (Some(Settled::Refused) | None, _) => {}
            }
            if due.is_none() {
                work = None;
            }
        }
        let (first, others) = (later.poll(cx), of_items.poll(cx));
        if work.is_none() && first.is_ready() && others.is_ready() {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    })
    .await;
    Ok(Value::Null)
}

#[cfg(feature = "incremental-delivery")]
fn opened() -> JsonWriter {
    let mut out = JsonWriter::with_capacity(0);
    out.raw("[");
    out
}

#[cfg(feature = "incremental-delivery")]
impl<'a> ItemTexts<'a> {
    /// Sends the items that are there, and what these have to tell the client.
    fn send<'d>(
        &mut self,
        env: &QueryEnv,
        due: Due<'d>,
        later: &mut Later<'a>,
        cx: &mut Context<'_>,
    ) -> Settled<'d> {
        if self.in_text == 0 {
            return Settled::Sent(due);
        }
        let mut out = std::mem::replace(&mut self.out, opened());
        out.raw("]");
        self.in_text = 0;
        let response = response_of(env, Ok(out.finish()));
        let Settled::Sent(due) = due.settle(PartContent::Items, response) else {
            return Settled::Refused;
        };
        let passed = self.passed;
        let is_sent = |number: Option<usize>| number.is_none_or(|number| number < passed);
        for (number, item) in std::mem::take(&mut self.kept).into_all() {
            if !is_sent(number) {
                self.kept.push(number, item);
            } else if let Some(told) = item.announce(cx) {
                later.add_told(told);
            }
        }
        Settled::Sent(due)
    }
}

/// Whether these are objects of the same type.
fn is_same_type(one: &View<'_>, other: &View<'_>) -> bool {
    match (&one.kind, &other.kind) {
        (Kind::Object(one), Kind::Object(other)) => one.key() == other.key(),
        _ => false,
    }
}

/// The future of an item. Items may have lists in them, and so on.
fn box_item<'a>(
    item: View<'a>,
    ctx: ContextSelectionSet<'a>,
    field: &'a Positioned<Field>,
    told: Option<&'a ToldItems<'a>>,
    batch: &mut Batch,
    left: usize,
) -> BoxValue<'a> {
    let object = object_of(&item);
    if let Some(told) = told {
        return Staged::new(match object {
            Some((object, nullable)) => batch.pin(
                left,
                resolve_told_object(object, nullable, ctx, field, told),
            ),
            None => batch.pin(left, resolve_told_item(item, ctx, field, told)),
        });
    }
    let Some((object, nullable)) = object else {
        return Staged::new(batch.pin(left, resolve_item(item, ctx, field)));
    };
    let row = RowOf { ctx, nullable };
    Staged::new(match object {
        ObjectRef::Rust(object) => {
            batch.pin(left, resolve_form::<OfRust, _>(row, object, None).inside())
        }
        #[cfg(feature = "dynamic-schema")]
        ObjectRef::Named(object) => {
            batch.pin(left, resolve_form::<OfNames, _>(row, object, None).inside())
        }
    })
}

/// What an item that is an object has beside that. There may be very many that wait, so
/// all of it is one future.
struct RowOf<'a> {
    ctx: ContextSelectionSet<'a>,
    nullable: bool,
}

impl Owner for RowOf<'_> {
    #[inline]
    fn ctx(&self) -> &ContextSelectionSet<'_> {
        &self.ctx
    }

    fn end(&self, result: ServerResult<Value>) -> ServerResult<Value> {
        if result.is_ok() {
            return result;
        }
        or_null(result, self.nullable, &self.ctx).map_err(|err| self.ctx.complete_error_path(err))
    }
}

/// Any other item. An `async fn` would have room twice for what it is given.
#[allow(clippy::manual_async_fn)] // See above.
fn resolve_item<'a>(
    item: View<'a>,
    ctx: ContextSelectionSet<'a>,
    field: &'a Positioned<Field>,
) -> impl Future<Output = ServerResult<Value>> + Send + 'a {
    async move {
        resolve_inside!(here: &item, &ctx, field, About::default())
            .map_err(|err| ctx.complete_error_path(err))
    }
}

/// An item that is an object and that extensions are told of. They are called around what
/// resolves it, so that a row they are not told of has no room for them.
#[allow(clippy::manual_async_fn)] // See above.
fn resolve_told_object<'a>(
    object: ObjectRef<'a>,
    nullable: bool,
    ctx: ContextSelectionSet<'a>,
    field: &'a Positioned<Field>,
    told: &'a ToldItems<'a>,
) -> impl Future<Output = ServerResult<Value>> + Send + 'a {
    async move {
        let ctx = &ctx;
        let work = pin!(async move {
            let result = pin!(resolve_object(ctx, object, None).inside()).await;
            or_null(result, nullable, ctx)
        });
        told.around(ctx, field, work).await
    }
}

/// Any other item that extensions are told of.
#[allow(clippy::manual_async_fn)] // See above.
fn resolve_told_item<'a>(
    item: View<'a>,
    ctx: ContextSelectionSet<'a>,
    field: &'a Positioned<Field>,
    told: &'a ToldItems<'a>,
) -> impl Future<Output = ServerResult<Value>> + Send + 'a {
    async move {
        let work =
            pin!(async { resolve_inside!(here: &item, &ctx, field, About::told(&told.of_item)) });
        told.around(&ctx, field, work).await
    }
}
