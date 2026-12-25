use std::{future::Future, pin::Pin};

use crate::{
    ContextSelectionSet, JsonWriter, Name, Positioned, QueryPathNode, ServerError, ServerResult,
    Value,
    parser::types::Field,
    resolver_utils::{
        WriteScope,
        container::{ContainerType, resolve_output},
        fields::{resolve_object, write_object_now},
        list::{Items, resolve_items},
        output::{Kind, Returned, View},
    },
};

pub(super) type BoxValue<'a> = Pin<Box<dyn Future<Output = ServerResult<Value>> + Send + 'a>>;

/// Resolves a value with the selection set of its field. `ty` is the type it has
/// in the schema, when extensions are to be told.
pub(super) async fn resolve_view<'a>(
    view: &'a View<'a>,
    ctx: &'a ContextSelectionSet<'a>,
    field: &'a Positioned<Field>,
    ty: Option<&'a str>,
) -> ServerResult<Value> {
    let nullable = view.nullable;
    let mut view = view;
    while let Kind::Borrowed(inner) = &view.kind {
        view = inner;
    }
    let result = match &view.kind {
        Kind::Object(object) => resolve_object(ctx, *object, None).await,
        Kind::OwnedObject(object) => resolve_object(ctx, &**object, None).await,
        Kind::List(list) => resolve_items(Items::List(*list), ctx, field, ty).await,
        Kind::Items(items) => resolve_items(Items::Views(items), ctx, field, ty).await,
        // There may be another one of these in it, and so on.
        Kind::Owned(output) => resolve_output(&**output, ctx, field, ty).await,
        Kind::Error(err) => {
            let err = Clone::clone(&**err).into_server_error(field.pos);
            Err(ctx.set_error_path(err))
        }
        Kind::Float(value) if !value.is_finite() => {
            let err = ServerError::new(
                format!("Float cannot represent the value {value}."),
                Some(field.pos),
            );
            Err(ctx.set_error_path(err))
        }
        kind => Ok(leaf(kind)),
    };
    match result {
        Err(err) if nullable => {
            ctx.add_error(ctx.complete_error_path(err));
            Ok(Value::Null)
        }
        result => result,
    }
}

/// The value of something that has nothing in it. Others are not asked for.
fn leaf(kind: &Kind<'_>) -> Value {
    match kind {
        Kind::Bool(value) => Value::Boolean(*value),
        Kind::Int(value) => Value::from(*value),
        Kind::UInt(value) => Value::from(*value),
        Kind::Float(value) => Value::from(*value),
        Kind::Str(value) => Value::from(*value),
        Kind::Enum(name) => Value::Enum(Name::new(name)),
        Kind::Value(value) => value.clone(),
        Kind::Leaf(leaf) => leaf.value(),
        _ => Value::Null,
    }
}

/// Resolves what a resolver returned, as [`resolve_view`] does.
pub(crate) async fn resolve_returned(
    returned: &Returned<'_>,
    ctx: &ContextSelectionSet<'_>,
    field: &Positioned<Field>,
    ty: Option<&str>,
) -> ServerResult<Value> {
    resolve_view(&returned.as_view(), ctx, field, ty).await
}

/// What became of writing a value.
#[must_use]
pub(super) enum Wrote {
    Done,
    /// It has to wait for something, or an error in it has to be reported. The
    /// caller takes back what was written and resolves the value. No resolver
    /// was called.
    Waits,
    /// A resolver was called and there is an error, with its path.
    Failed(Box<ServerError>),
}

/// Writes a value as JSON if all of it is there already, as for scalars, enums,
/// and objects and lists of nothing else.
///
/// `at` is the path of the value. Without it, no resolver is called: a list that
/// has to wait in the end must not have called those of its first items.
pub(super) fn write_view(
    view: &View<'_>,
    scope: &WriteScope<'_>,
    at: Option<&QueryPathNode<'_>>,
    field: &Positioned<Field>,
    out: &mut JsonWriter,
) -> Wrote {
    if write_leaf(view, out) {
        return Wrote::Done;
    }
    match &view.kind {
        Kind::Value(value) => out.value(value),
        Kind::Object(object) => return write_in(*object, view.nullable, scope, at, field, out),
        Kind::OwnedObject(object) => {
            return write_in(&**object, view.nullable, scope, at, field, out);
        }
        Kind::List(list) => return write_items(Items::List(*list), scope, field, out),
        Kind::Items(items) => return write_items(Items::Views(items), scope, field, out),
        Kind::Owned(output) => {
            let inner = output.view();
            let nullable = view.nullable || inner.nullable;
            return write_view(&View { nullable, ..inner }, scope, at, field, out);
        }
        Kind::Borrowed(view) => return write_view(view, scope, at, field, out),
        _ => return Wrote::Waits,
    }
    Wrote::Done
}

/// Writes a value that has nothing in it and nothing to drop, which most are.
#[inline]
pub(super) fn write_leaf(view: &View<'_>, out: &mut JsonWriter) -> bool {
    match &view.kind {
        Kind::Null => out.null(),
        Kind::Bool(value) => out.bool(*value),
        Kind::Int(value) => out.int(*value),
        Kind::UInt(value) => out.uint(*value),
        Kind::Float(value) if value.is_finite() => out.float(*value),
        Kind::Str(value) => out.string(value),
        Kind::Enum(name) => out.string(name),
        Kind::Leaf(leaf) => leaf.write(out),
        _ => return false,
    }
    true
}

fn write_in(
    object: &dyn ContainerType,
    nullable: bool,
    scope: &WriteScope<'_>,
    at: Option<&QueryPathNode<'_>>,
    field: &Positioned<Field>,
    out: &mut JsonWriter,
) -> Wrote {
    if !nullable {
        return write_object_now(object, scope, at, field, out);
    }
    let mark = out.mark();
    match write_object_now(object, scope, at, field, out) {
        Wrote::Failed(err) => {
            scope.add_error(*err);
            out.rollback(mark);
            out.null();
            Wrote::Done
        }
        wrote => wrote,
    }
}

fn write_items(
    items: Items<'_>,
    scope: &WriteScope<'_>,
    field: &Positioned<Field>,
    out: &mut JsonWriter,
) -> Wrote {
    out.raw("[");
    for index in 0..items.len() {
        if index > 0 {
            out.raw(",");
        }
        if !matches!(
            write_view(&items.at(index), scope, None, field, out),
            Wrote::Done
        ) {
            return Wrote::Waits;
        }
    }
    out.raw("]");
    Wrote::Done
}
