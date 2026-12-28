// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{
    future::poll_fn,
    pin::Pin,
    task::{Poll, Waker},
};

use graphql_turbo_value::Mark;

use crate::{
    ContextSelectionSet, JsonWriter, Positioned, QueryPathNode, QueryPathSegment, ServerError,
    ServerResult, Value,
    budget::{Kept, Noted, Waits, turns::Turns},
    extensions::ResolveInfo,
    parser::types::Field,
    resolver_utils::{
        WriteScope,
        layout::Slice,
        output::{Kind, List, View},
        pinned::{Batch, Lender},
        rows::{may_batch, resolve_list_rows},
        value::{
            BoxValue, FEW, Room, Wrote, or_null, resolve_inside, write_in, write_inner, write_leaf,
            write_view,
        },
    },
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

/// What extensions are told of the items of a list.
#[derive(Clone, Copy)]
pub(crate) struct Told<'a> {
    /// The type of the list, as the schema has it.
    pub ty: &'a str,
    /// Which of the extensions are not told.
    pub unwanted: u32,
}

impl Told<'_> {
    pub(super) fn of_item(self) -> Self {
        Self {
            ty: item_of(self.ty),
            ..self
        }
    }
}

/// The type of the items of a list, both as the schema has them.
fn item_of(list: &str) -> &str {
    let list = list.strip_suffix('!').unwrap_or(list);
    list.strip_prefix('[')
        .and_then(|list| list.strip_suffix(']'))
        .unwrap_or(list)
}

/// An item whose place in the text is after one that waits.
enum Item<'a> {
    Waiting(BoxValue<'a>),
    Done(Value, Noted),
    Written,
}

/// A list being resolved: its text up to the first item that waits, and what
/// comes after. Not generic, so it is compiled once instead of once per item
/// type.
struct ItemTexts<'a> {
    out: JsonWriter,
    /// Every item from the first one that had to wait.
    items: Vec<Item<'a>>,
    /// How many of them are in the text.
    written: usize,
    /// How many items are in the text, with those before the first that waits.
    in_text: usize,
    room: Room,
    turns: Turns,
    /// The items that are done.
    kept: Kept,
    waits: Waits<'a>,
}

impl<'a> ItemTexts<'a> {
    /// Whether the next item goes straight into the text.
    fn is_open(&self) -> bool {
        self.written == self.items.len()
    }

    /// Writes the comma before an item. The text does not tell whether there is
    /// one before it: a long one is kept beside.
    fn separate(&mut self) {
        if self.in_text > 0 {
            self.out.raw(",");
        }
    }

    fn write(&mut self, value: Value, scope: &WriteScope<'_>) -> ServerResult<()> {
        self.room
            .make(&mut self.out, self.in_text, scope)
            .map_err(|err| *err)?;
        self.separate();
        self.out.put(value);
        self.in_text += 1;
        // Long text does not go into this one, so there may be room for ever.
        scope.check(&mut self.out).map_err(|err| *err)
    }

    /// Adds an item that needs a future, and polls it. Says whether the next one may be
    /// begun.
    #[inline(never)]
    fn start(
        &mut self,
        mut future: BoxValue<'a>,
        left: usize,
        (batch, lender): (&mut Batch, Lender<'_>),
        task: &Waker,
        scope: &WriteScope<'_>,
    ) -> ServerResult<bool> {
        let at = self.items.len();
        let waker = self.turns.waker(at, task);
        let mut cx = std::task::Context::from_waker(waker);
        match batch.poll(lender, &mut future, &mut cx)? {
            Poll::Ready(value) => self.add(value, scope).map(|()| true),
            Poll::Pending => {
                if at == 0 {
                    // Items of one type usually all wait, or none do.
                    self.items.reserve_exact(left.min(MAX_RESERVED));
                }
                self.items.push(Item::Waiting(future));
                self.waits.add();
                Ok(self.waits.has_room(scope.limits()))
            }
        }
    }

    /// Adds an item that is there.
    fn add(&mut self, value: Value, scope: &WriteScope<'_>) -> ServerResult<()> {
        if self.is_open() {
            return self.write(value, scope);
        }
        self.keep(value, scope).map_err(|err| *err)
    }

    /// Keeps the next item until those before it are there.
    fn keep(&mut self, value: Value, scope: &WriteScope<'_>) -> Result<(), Box<ServerError>> {
        let noted = self.kept.add(&value, scope.meter(), scope.limits())?;
        self.items.push(Item::Done(value, noted));
        Ok(())
    }

    /// Writes an item, unless something in it has to wait: then it says `false`.
    /// `beside` is for the text of one that has to go beside, until there is some.
    #[inline(never)]
    fn write_now(
        &mut self,
        item: &View<'_>,
        at: &QueryPathNode<'_>,
        field: &Positioned<Field>,
        scope: &WriteScope<'_>,
        beside: &mut Option<JsonWriter>,
    ) -> Result<bool, Box<ServerError>> {
        if self.is_open() {
            self.room.make(&mut self.out, self.in_text, scope)?;
            let mark = self.out.mark();
            self.separate();
            return match write_view(item, scope, Some(at), field, &mut self.out) {
                Wrote::Done => {
                    self.in_text += 1;
                    Ok(true)
                }
                Wrote::Failed(err) => Err(err),
                Wrote::Waits => {
                    self.out.rollback(mark);
                    Ok(false)
                }
            };
        }
        let mut out = beside
            .take()
            .unwrap_or_else(|| JsonWriter::with_capacity(0));
        match write_view(item, scope, Some(at), field, &mut out) {
            Wrote::Done => {
                self.keep(scope.finish(out)?, scope)?;
                Ok(true)
            }
            Wrote::Failed(err) => Err(err),
            Wrote::Waits => {
                out.rollback(Mark::default());
                *beside = Some(out);
                Ok(false)
            }
        }
    }

    /// Polls the items that may go on, and writes those whose turn has come.
    #[inline(never)]
    fn go_on(&mut self, task: &Waker, scope: &WriteScope<'_>) -> ServerResult<()> {
        self.turns.begin(task);
        let mut turns = std::mem::take(&mut self.turns);
        turns.each(self.written, self.items.len(), task, |at, cx| {
            if let Item::Waiting(future) = &mut self.items[at] {
                let Poll::Ready(value) = future.as_mut().poll(cx)? else {
                    return Ok(true);
                };
                self.waits.remove();
                if at == self.written {
                    self.items[at] = Item::Written;
                    self.write(value, scope)?;
                    self.written += 1;
                } else {
                    let noted = self
                        .kept
                        .add(&value, scope.meter(), scope.limits())
                        .map_err(|err| *err)?;
                    self.items[at] = Item::Done(value, noted);
                }
            }
            self.write_done(scope)?;
            Ok::<_, ServerError>(false)
        })?;
        self.turns = turns;
        Ok(())
    }

    /// Ends the text if all of the items are in it. All of them were begun, or one waits.
    #[inline(never)]
    fn end(&mut self, scope: &WriteScope<'_>) -> Poll<ServerResult<()>> {
        self.write_done(scope)?;
        if self.is_open() {
            self.out.raw("]");
            Poll::Ready(Ok(()))
        } else {
            scope.check_kept(&mut self.out, 0).map_err(|err| *err)?;
            Poll::Pending
        }
    }

    fn write_done(&mut self, scope: &WriteScope<'_>) -> ServerResult<()> {
        while let Some(item @ Item::Done(..)) = self.items.get_mut(self.written) {
            if let Item::Done(value, _) = std::mem::replace(item, Item::Written) {
                let noted = self.kept.take(&value);
                self.out.add_charged(noted);
                self.write(value, scope)?;
            }
            self.written += 1;
        }
        Ok(())
    }
}

/// How many items there is made room for at once, at most.
const MAX_RESERVED: usize = 1 << 16;

/// The text of the first items of a list, and how many there are. The next one
/// has to wait.
pub(super) struct Begun {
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
            Kind::Object(object) => write_in(&object, item.nullable, scope, Some(&at), field, out),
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
/// [`Waits`]: the next ones are begun when some of these are done.
///
/// Objects with a `#[graphql(batch)]` resolver that the query selects are
/// resolved together instead.
pub(super) async fn resolve_items<'a>(
    items: Items<'a>,
    begun: Option<Begun>,
    ctx: &'a ContextSelectionSet<'a>,
    field: &'a Positioned<Field>,
    told: Option<&'a Told<'a>>,
) -> ServerResult<Value> {
    let extensions = &ctx.query_env.extensions;
    let mut told = told;
    // Whether extensions are told of the items, or of what is in them.
    let hooks = extensions.has_resolve_hooks() && {
        told = told.filter(|told| extensions.tells(told.unwanted));
        told.is_some() || !field.node.selection_set.node.items.is_empty()
    };
    let scope = WriteScope::new(ctx);
    if begun.is_none() && !hooks && may_batch(items, &scope, field) {
        return resolve_list_rows(ctx, field, items).await;
    }
    let begun = match begun {
        Some(begun) => begun,
        None => {
            let mut out = JsonWriter::with_capacity(0);
            let mut first = 0;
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
            Begun { out, items: first }
        }
    };
    let mut started = false;
    let mut texts = ItemTexts {
        out: begun.out,
        items: Vec::new(),
        written: 0,
        in_text: begun.items,
        room: Room::new(1, items.len()),
        turns: Turns::default(),
        kept: Kept::default(),
        waits: Waits::new(scope.requested()),
    };
    let len = items.len();
    let mut next = begun.items;
    poll_fn(|cx| {
        if started {
            texts.go_on(cx.waker(), &scope)?;
            if next == len || !texts.waits.has_room(scope.limits()) {
                return texts.end(&scope);
            }
        }
        started = true;
        Lender::with(|lender| {
            let mut batch = Batch::default();
            let mut beside = None;
            // The future of an item, unless the item was written. This is apart so that
            // nothing it makes is on the stack below the item.
            let mut future_of = |texts: &mut ItemTexts<'a>, batch: &mut Batch, index| {
                let item = items.at(index);
                // The first of these is known to wait. If the item before one waits, an
                // object of the same type is not done at once either.
                let may_be_done = !hooks
                    && index > begun.items
                    && !(batch.waits() && is_same_type(&items.at(index - 1), &item));
                if may_be_done {
                    let at = QueryPathNode {
                        parent: ctx.path_node.as_ref(),
                        segment: QueryPathSegment::Index(index),
                    };
                    if texts.write_now(&item, &at, field, &scope, &mut beside)? {
                        return Ok(None);
                    }
                }
                let ctx = ctx.with_index(index);
                let future = box_item(item, ctx, field, told, batch, len - index);
                Ok::<_, Box<ServerError>>(Some(future))
            };
            while next < len {
                let index = next;
                next += 1;
                let future = future_of(&mut texts, &mut batch, index).map_err(|err| *err)?;
                if let Some(future) = future {
                    let batch = (&mut batch, lender);
                    if !texts.start(future, len - index, batch, cx.waker(), &scope)? {
                        break;
                    }
                }
            }
            Ok::<_, ServerError>(())
        })?;
        texts.end(&scope)
    })
    .await?;
    scope.finish(texts.out)
}

/// Whether these are objects with the same table.
fn is_same_type(one: &View<'_>, other: &View<'_>) -> bool {
    match (&one.kind, &other.kind) {
        (Kind::Object(one), Kind::Object(other)) => std::ptr::eq(one.table(), other.table()),
        _ => false,
    }
}

/// The future of an item. Items may have lists in them, and so on.
fn box_item<'a>(
    item: View<'a>,
    ctx: ContextSelectionSet<'a>,
    field: &'a Positioned<Field>,
    told: Option<&'a Told<'a>>,
    batch: &mut Batch,
    left: usize,
) -> BoxValue<'a> {
    if let Some(told) = told {
        batch.pin(left, resolve_item_with_hooks(item, ctx, field, told))
    } else {
        batch.pin(left, resolve_item(item, ctx, field, None))
    }
}

async fn resolve_item<'a>(
    item: View<'a>,
    ctx: ContextSelectionSet<'a>,
    field: &'a Positioned<Field>,
    told: Option<&'a Told<'a>>,
) -> ServerResult<Value> {
    resolve_inside!(&item, &ctx, field, told).map_err(|err| ctx.complete_error_path(err))
}

/// What extensions resolve an item with. This is apart so that nothing it makes is on
/// the stack below the item.
fn item_in_hooks<'a>(
    item: View<'a>,
    ctx: &'a ContextSelectionSet<'a>,
    field: &'a Positioned<Field>,
    told: &'a Told<'a>,
) -> Pin<Box<impl Future<Output = ServerResult<Option<Value>>> + Send + 'a>> {
    Box::pin(async move {
        resolve_inside!(&item, ctx, field, Some(told))
            .map(Some)
            .map_err(|err| ctx.complete_error_path(err))
    })
}

/// Runs a list item through the request's extensions.
async fn resolve_item_with_hooks<'a>(
    item: View<'a>,
    ctx: ContextSelectionSet<'a>,
    field: &'a Positioned<Field>,
    told: &'a Told<'a>,
) -> ServerResult<Value> {
    let of_item = &told.of_item();
    let mut future = item_in_hooks(item, &ctx, field, of_item);
    let Some(path_node) = &ctx.path_node else {
        return future.await.map(Option::unwrap_or_default);
    };
    let resolve_info = ResolveInfo {
        path_node,
        parent_type: told.ty.strip_suffix('!').unwrap_or(told.ty),
        return_type: of_item.ty,
        name: field.node.name.node.as_str(),
        alias: field.node.alias.as_ref().map(|alias| alias.node.as_str()),
        is_for_introspection: ctx.is_for_introspection,
        field: &field.node,
    };
    let extensions = &ctx.query_env.extensions;
    let result = std::pin::pin!(extensions.resolve(told.unwanted, resolve_info, &mut future)).await;
    // An error of the item itself is null by now if it may be that. This is one of an
    // extension.
    or_null(
        result
            .map(Option::unwrap_or_default)
            .map_err(|err| ctx.complete_error_path(err)),
        !of_item.ty.ends_with('!'),
        &ctx,
    )
}
