use std::{
    borrow::Cow,
    future::Future,
    task::{Poll, Waker},
};

use futures_util::{TryFutureExt, future::Either};

use crate::{
    ContextSelectionSet, JsonWriter, OutputType, Positioned, ServerResult, Value,
    extensions::{ResolveFut, ResolveInfo},
    parser::types::Field,
    resolver_utils::{WriteScope, resolve_list_rows, turns::Turns},
};

type BoxValueFuture<'a> =
    std::pin::Pin<Box<dyn std::future::Future<Output = ServerResult<Value>> + Send + 'a>>;

/// An item whose place in the text is after one that waits.
enum Item<'a> {
    Waiting(BoxValueFuture<'a>),
    Done(Value),
    Written,
}

/// A list being resolved: its text up to the first item that waits, and what
/// comes after. Not generic, so it is compiled once instead of once per item
/// type.
#[derive(Default)]
struct Items<'a> {
    out: JsonWriter,
    /// Every item from the first one that had to wait.
    items: Vec<Item<'a>>,
    /// How many of them are in the text.
    written: usize,
    /// How many items are in the text, with those before the first that waits.
    in_text: usize,
    turns: Turns,
}

impl<'a> Items<'a> {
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

    fn write(&mut self, value: Value) {
        self.separate();
        self.out.put(value);
        self.in_text += 1;
    }

    /// Adds an item that needs a future, and polls it.
    #[inline(never)]
    fn start(
        &mut self,
        mut future: BoxValueFuture<'a>,
        left: usize,
        task: &Waker,
    ) -> ServerResult<()> {
        let at = self.items.len();
        let waker = self.turns.waker(at, task);
        let polled = future
            .as_mut()
            .poll(&mut std::task::Context::from_waker(waker))?;
        match polled {
            Poll::Ready(value) if self.is_open() => self.write(value),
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
    fn poll(&mut self, task: &Waker, started: bool) -> Poll<ServerResult<Value>> {
        if !started {
            self.turns.begin(task);
            let mut turns = std::mem::take(&mut self.turns);
            turns.each(self.written, self.items.len(), task, |at, cx| {
                if let Item::Waiting(future) = &mut self.items[at]
                    && let Poll::Ready(value) = future.as_mut().poll(cx)?
                {
                    if at == self.written {
                        self.items[at] = Item::Written;
                        self.write(value);
                        self.written += 1;
                    } else {
                        self.items[at] = Item::Done(value);
                    }
                }
                self.write_done();
                ServerResult::Ok(())
            })?;
            self.turns = turns;
        }
        self.write_done();
        if self.is_open() {
            self.out.raw("]");
            Poll::Ready(Ok(std::mem::take(&mut self.out).finish()))
        } else {
            Poll::Pending
        }
    }

    fn write_done(&mut self) {
        while let Some(item @ Item::Done(_)) = self.items.get_mut(self.written) {
            if let Item::Done(value) = std::mem::replace(item, Item::Written) {
                self.write(value);
            }
            self.written += 1;
        }
    }
}

/// A list may say it is longer than it is, so this is as much as is believed.
const MAX_RESERVED: usize = 1 << 16;

/// Resolve an list by executing each of the items concurrently.
///
/// Items that need nothing they do not hold are written directly, without a
/// future, unless extensions need to see each item resolve. The others are
/// polled as soon as they are made, so an item that does not have to wait is
/// written and gone before the next one is made.
///
/// Objects with a `#[graphql(batch)]` resolver that the query selects are
/// resolved together instead.
///
/// Little of it is in the function that is generated per item type.
pub fn resolve_list<'b, T: OutputType + 'b>(
    ctx: &'b ContextSelectionSet<'_>,
    field: &'b Positioned<Field>,
    iter: impl IntoIterator<Item = T, IntoIter: Send>,
    len: Option<usize>,
) -> impl Future<Output = ServerResult<Value>> + Send {
    if T::MAY_BATCH && !ctx.query_env.extensions.has_resolve_hooks() {
        let scope = WriteScope::new(ctx);
        let items: Vec<T> = iter.into_iter().collect();
        if items.iter().find_map(|item| item.batches(scope, field)) == Some(true) {
            return Either::Left(resolve_list_rows(ctx, field, items));
        }
        return Either::Right(Either::Left(resolve_items(ctx, field, items, len)));
    }
    Either::Right(Either::Right(resolve_items(ctx, field, iter, len)))
}

fn resolve_items<'b, T: OutputType + 'b>(
    ctx: &'b ContextSelectionSet<'_>,
    field: &'b Positioned<Field>,
    iter: impl IntoIterator<Item = T, IntoIter: Send>,
    len: Option<usize>,
) -> impl Future<Output = ServerResult<Value>> + Send {
    let hooks = ctx.query_env.extensions.has_resolve_hooks();
    let scope = WriteScope::new(ctx);
    let mut iter = iter.into_iter().enumerate();
    let mut started = false;
    let mut items = Items::default();
    std::future::poll_fn(move |cx| {
        if started {
            return items.poll(cx.waker(), false);
        }
        started = true;
        items.out.raw("[");
        for (idx, item) in iter.by_ref() {
            if !hooks {
                if items.is_open() {
                    let mark = items.out.mark();
                    items.separate();
                    if item.write_now(scope, field, &mut items.out) {
                        items.in_text += 1;
                        continue;
                    }
                    items.out.rollback(mark);
                } else {
                    let mut out = JsonWriter::default();
                    if item.write_now(scope, field, &mut out) {
                        items.items.push(Item::Done(out.finish()));
                        continue;
                    }
                }
            }
            let ctx_idx = ctx.with_index(idx);
            let resolve_fut: BoxValueFuture<'b> = Box::pin(async move {
                OutputType::resolve(&item, &ctx_idx, field)
                    .await
                    .map_err(|err| ctx_idx.complete_error_path(err))
            });
            let resolve_fut = if hooks {
                resolve_boxed_item_with_hooks(
                    ctx.with_index(idx),
                    field,
                    Vec::<T>::type_name(),
                    T::qualified_type_name(),
                    resolve_fut,
                )
            } else {
                resolve_fut
            };
            let left = len.unwrap_or_default().saturating_sub(idx);
            items.start(resolve_fut, left, cx.waker())?;
        }
        items.poll(cx.waker(), true)
    })
}

/// Writes a whole list if none of its items has to wait. When it returns
/// `false`, the caller takes back what was written.
#[doc(hidden)]
pub fn write_list_now<T: OutputType>(
    iter: impl IntoIterator<Item = T>,
    scope: WriteScope<'_>,
    field: &Positioned<Field>,
    out: &mut JsonWriter,
) -> bool {
    out.raw("[");
    for (idx, item) in iter.into_iter().enumerate() {
        if idx > 0 {
            out.raw(",");
        }
        if !item.write_now(scope, field, out) {
            return false;
        }
    }
    out.raw("]");
    true
}

/// Wraps a list item's boxed future so that it runs through the request's
/// extensions. Not generic, so the per-item future of each item type stays a
/// plain resolve with no hooks branch.
fn resolve_boxed_item_with_hooks<'a>(
    ctx_idx: ContextSelectionSet<'a>,
    field: &'a Positioned<Field>,
    parent_type: Cow<'static, str>,
    return_type: String,
    resolve_fut: BoxValueFuture<'a>,
) -> BoxValueFuture<'a> {
    Box::pin(async move {
        let mut resolve_fut = resolve_fut.map_ok(Some);
        resolve_item_with_hooks(&ctx_idx, field, parent_type, return_type, &mut resolve_fut).await
    })
}

/// Runs a list item's resolver through the request's extensions. Not generic,
/// so it is compiled once rather than once per item type.
async fn resolve_item_with_hooks(
    ctx_idx: &ContextSelectionSet<'_>,
    field: &Positioned<Field>,
    parent_type: Cow<'static, str>,
    return_type: String,
    resolve_fut: ResolveFut<'_>,
) -> ServerResult<Value> {
    let resolve_info = ResolveInfo {
        path_node: ctx_idx.path_node.as_ref().unwrap(),
        parent_type: &parent_type,
        return_type: &return_type,
        name: field.node.name.node.as_str(),
        alias: field.node.alias.as_ref().map(|alias| alias.node.as_str()),
        is_for_introspection: ctx_idx.is_for_introspection,
        field: &field.node,
    };
    ctx_idx
        .query_env
        .extensions
        .resolve(resolve_info, resolve_fut)
        .await
        .map(|value| value.expect("You definitely encountered a bug!"))
}
