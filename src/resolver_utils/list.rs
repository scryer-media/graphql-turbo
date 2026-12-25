use std::{
    future::poll_fn,
    task::{Poll, Waker},
};

use graphql_turbo_value::Mark;

use crate::{
    ContextSelectionSet, JsonWriter, Positioned, QueryPathNode, QueryPathSegment, ServerError,
    ServerResult, Value,
    extensions::ResolveInfo,
    parser::types::Field,
    resolver_utils::{
        WriteScope,
        output::{List, View},
        pinned::pin,
        rows::{may_batch, resolve_list_rows},
        turns::Turns,
        value::{BoxValue, FEW, Room, Wrote, resolve_view, write_inner, write_leaf, write_view},
    },
};

/// The items of a list, however it keeps them.
#[derive(Clone, Copy)]
pub(super) enum Items<'a> {
    List(&'a dyn List, usize),
    Views(&'a [View<'a>]),
}

impl<'a> Items<'a> {
    pub(super) fn len(self) -> usize {
        match self {
            Self::List(_, len) => len,
            Self::Views(views) => views.len(),
        }
    }

    /// The item at `index`, which is less than `len`.
    pub(super) fn at(self, index: usize) -> View<'a> {
        match self {
            Self::List(list, _) => list.at(index),
            Self::Views(views) => match views.get(index) {
                Some(view) => View::borrowed(view),
                None => View::null(),
            },
        }
    }
}

/// The type of the items of a list, both as the schema has them.
pub(super) fn item_of(list: &str) -> &str {
    let list = list.strip_suffix('!').unwrap_or(list);
    list.strip_prefix('[')
        .and_then(|list| list.strip_suffix(']'))
        .unwrap_or(list)
}

/// An item whose place in the text is after one that waits.
enum Item<'a> {
    Waiting(BoxValue<'a>),
    Done(Value),
    Written,
}

/// A list being resolved: its text up to the first item that waits, and what
/// comes after. Not generic, so it is compiled once instead of once per item
/// type.
#[derive(Default)]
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

    /// Adds an item that needs a future, and polls it.
    #[inline(never)]
    fn start(
        &mut self,
        mut future: BoxValue<'a>,
        left: usize,
        task: &Waker,
        scope: &WriteScope<'_>,
    ) -> ServerResult<()> {
        let at = self.items.len();
        let waker = self.turns.waker(at, task);
        let polled = future
            .as_mut()
            .poll(&mut std::task::Context::from_waker(waker))?;
        match polled {
            Poll::Ready(value) if self.is_open() => self.write(value, scope)?,
            Poll::Ready(value) => self.items.push(Item::Done(value)),
            Poll::Pending => {
                if at == 0 {
                    // Items of one type usually all wait, or none do.
                    self.items.reserve_exact(left.min(MAX_RESERVED));
                }
                self.items.push(Item::Waiting(future));
            }
        }
        Ok(())
    }

    /// Polls the items that may go on, and writes those whose turn has come.
    #[inline(never)]
    fn poll(
        &mut self,
        task: &Waker,
        started: bool,
        scope: &WriteScope<'_>,
    ) -> Poll<ServerResult<Value>> {
        if !started {
            self.turns.begin(task);
            let mut turns = std::mem::take(&mut self.turns);
            turns.each(self.written, self.items.len(), task, |at, cx| {
                if let Item::Waiting(future) = &mut self.items[at]
                    && let Poll::Ready(value) = future.as_mut().poll(cx)?
                {
                    if at == self.written {
                        self.items[at] = Item::Written;
                        self.write(value, scope)?;
                        self.written += 1;
                    } else {
                        self.items[at] = Item::Done(value);
                    }
                }
                self.write_done(scope)
            })?;
            self.turns = turns;
        }
        self.write_done(scope)?;
        if self.is_open() {
            self.out.raw("]");
            Poll::Ready(scope.finish(std::mem::take(&mut self.out)))
        } else {
            Poll::Pending
        }
    }

    fn write_done(&mut self, scope: &WriteScope<'_>) -> ServerResult<()> {
        while let Some(item @ Item::Done(_)) = self.items.get_mut(self.written) {
            if let Item::Done(value) = std::mem::replace(item, Item::Written) {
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
        match write_inner(&item, scope, Some(&at), field, out) {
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
/// written and gone before the next one is made.
///
/// Objects with a `#[graphql(batch)]` resolver that the query selects are
/// resolved together instead.
pub(super) async fn resolve_items<'a>(
    items: Items<'a>,
    begun: Option<Begun>,
    ctx: &'a ContextSelectionSet<'a>,
    field: &'a Positioned<Field>,
    ty: Option<&'a str>,
) -> ServerResult<Value> {
    let hooks = ctx.query_env.extensions.has_resolve_hooks();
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
        in_text: begun.items,
        room: Room::new(1, items.len()),
        ..ItemTexts::default()
    };
    poll_fn(move |cx| {
        if started {
            return texts.poll(cx.waker(), false, &scope);
        }
        started = true;
        let len = items.len();
        // For the text of one that has to go beside, until there is some.
        let mut beside = None;
        for index in begun.items..len {
            let item = items.at(index);
            // The first of these is known to wait.
            if !hooks && index > begun.items {
                let at = QueryPathNode {
                    parent: ctx.path_node.as_ref(),
                    segment: QueryPathSegment::Index(index),
                };
                if texts.is_open() {
                    texts
                        .room
                        .make(&mut texts.out, texts.in_text, &scope)
                        .map_err(|err| *err)?;
                    let mark = texts.out.mark();
                    texts.separate();
                    match write_view(&item, &scope, Some(&at), field, &mut texts.out) {
                        Wrote::Done => {
                            texts.in_text += 1;
                            continue;
                        }
                        Wrote::Failed(err) => return Poll::Ready(Err(*err)),
                        Wrote::Waits => texts.out.rollback(mark),
                    }
                } else {
                    let mut out = beside.take().unwrap_or_default();
                    match write_view(&item, &scope, Some(&at), field, &mut out) {
                        Wrote::Done => {
                            texts.items.push(Item::Done(scope.finish(out)?));
                            continue;
                        }
                        Wrote::Failed(err) => return Poll::Ready(Err(*err)),
                        Wrote::Waits => {
                            out.rollback(Mark::default());
                            beside = Some(out);
                        }
                    }
                }
            }
            let ctx = ctx.with_index(index);
            let future = box_item(item, ctx, field, ty, hooks);
            texts.start(future, len - index, cx.waker(), &scope)?;
        }
        texts.poll(cx.waker(), true, &scope)
    })
    .await
}

/// The future of an item. Items may have lists in them, and so on.
fn box_item<'a>(
    item: View<'a>,
    ctx: ContextSelectionSet<'a>,
    field: &'a Positioned<Field>,
    ty: Option<&'a str>,
    hooks: bool,
) -> BoxValue<'a> {
    if hooks {
        pin(resolve_item_with_hooks(
            item,
            ctx,
            field,
            ty.unwrap_or_default(),
        ))
    } else {
        pin(resolve_item(item, ctx, field, None))
    }
}

async fn resolve_item<'a>(
    item: View<'a>,
    ctx: ContextSelectionSet<'a>,
    field: &'a Positioned<Field>,
    ty: Option<&'a str>,
) -> ServerResult<Value> {
    resolve_view(&item, &ctx, field, ty)
        .await
        .map_err(|err| ctx.complete_error_path(err))
}

/// Runs a list item through the request's extensions.
async fn resolve_item_with_hooks<'a>(
    item: View<'a>,
    ctx: ContextSelectionSet<'a>,
    field: &'a Positioned<Field>,
    list: &'a str,
) -> ServerResult<Value> {
    let ty = item_of(list);
    let Some(path_node) = &ctx.path_node else {
        return resolve_item(item, ctx, field, Some(ty)).await;
    };
    let mut future = Box::pin({
        let ctx = ctx.clone();
        async move { resolve_item(item, ctx, field, Some(ty)).await.map(Some) }
    });
    let resolve_info = ResolveInfo {
        path_node,
        parent_type: list.strip_suffix('!').unwrap_or(list),
        return_type: ty,
        name: field.node.name.node.as_str(),
        alias: field.node.alias.as_ref().map(|alias| alias.node.as_str()),
        is_for_introspection: ctx.is_for_introspection,
        field: &field.node,
    };
    ctx.query_env
        .extensions
        .resolve(resolve_info, &mut future)
        .await
        .map(Option::unwrap_or_default)
}
