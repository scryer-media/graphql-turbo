use std::{borrow::Cow, future::Future};

use futures_util::TryFutureExt;

use crate::{
    ContextSelectionSet, JsonWriter, OutputType, Positioned, ServerResult, Value,
    extensions::{ResolveFut, ResolveInfo},
    parser::types::Field,
    resolver_utils::WriteScope,
};

type BoxValueFuture<'a> =
    std::pin::Pin<Box<dyn std::future::Future<Output = ServerResult<Value>> + Send + 'a>>;

/// Waits for the items that needed a future and puts each value in its place.
/// Not generic, so `try_join_all` is compiled once instead of once per item type.
#[inline(never)]
async fn join_list(
    mut out: JsonWriter,
    waiting: Vec<(usize, BoxValueFuture<'_>)>,
) -> ServerResult<Value> {
    if !waiting.is_empty() {
        let futures = waiting
            .into_iter()
            .map(|(hole, fut)| fut.map_ok(move |value| (hole, value)));
        for (hole, value) in futures_util::future::try_join_all(futures).await? {
            out.fill(hole, value);
        }
    }
    Ok(out.finish())
}

/// Resolve an list by executing each of the items concurrently.
///
/// Items that need nothing they do not hold are written directly, without a
/// future, unless extensions need to see each item resolve.
///
/// A plain function rather than an `async fn`: it starts every item before
/// returning, and the future it returns is the same type for every `T`, so no
/// state machine is generated per item type.
pub fn resolve_list<'b, T: OutputType + 'b>(
    ctx: &'b ContextSelectionSet<'_>,
    field: &'b Positioned<Field>,
    iter: impl IntoIterator<Item = T>,
    len: Option<usize>,
) -> impl Future<Output = ServerResult<Value>> + Send + 'b {
    let hooks = ctx.query_env.extensions.has_resolve_hooks();
    let scope = WriteScope::new(ctx);
    let mut out = JsonWriter::default();
    let mut waiting: Vec<(usize, BoxValueFuture<'_>)> = Vec::new();
    out.raw("[");
    for (idx, item) in iter.into_iter().enumerate() {
        if idx > 0 {
            out.raw(",");
        }
        if !hooks {
            let mark = out.mark();
            if item.write_now(scope, field, &mut out) {
                continue;
            }
            out.rollback(mark);
        }
        if waiting.capacity() == 0 {
            // Items of one type usually all need a future, or none do.
            waiting.reserve(len.unwrap_or_default());
        }
        let ctx_idx = ctx.with_index(idx);
        let resolve_fut: BoxValueFuture<'_> = Box::pin(async move {
            OutputType::resolve(&item, &ctx_idx, field)
                .await
                .map_err(|err| ctx_idx.set_error_path(err))
        });
        waiting.push((
            out.hole(),
            if hooks {
                resolve_boxed_item_with_hooks(
                    ctx.with_index(idx),
                    field,
                    Vec::<T>::type_name(),
                    T::qualified_type_name(),
                    resolve_fut,
                )
            } else {
                resolve_fut
            },
        ));
    }
    out.raw("]");
    join_list(out, waiting)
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
