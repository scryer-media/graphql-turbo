use std::{future::Future, pin::Pin};

use crate::{
    ContextSelectionSet, JsonWriter, Name, Positioned, ServerResult, Value,
    parser::types::Field,
    resolver_utils::{
        WriteScope,
        fields::{ResolveObject, write_object_now},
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
    let result = match start_view(view, ctx, field, ty) {
        Started::Done(result) => result,
        Started::Waits(future) => future.await,
    };
    match result {
        Err(err) if view.nullable => {
            ctx.add_error(ctx.complete_error_path(err));
            Ok(Value::Null)
        }
        result => result,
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

enum Started<'a> {
    Done(ServerResult<Value>),
    Waits(BoxValue<'a>),
}

fn start_view<'a>(
    view: &'a View<'a>,
    ctx: &'a ContextSelectionSet<'a>,
    field: &'a Positioned<Field>,
    ty: Option<&'a str>,
) -> Started<'a> {
    Started::Done(Ok(match &view.kind {
        Kind::Null => Value::Null,
        Kind::Bool(value) => Value::Boolean(*value),
        Kind::Int(value) => Value::from(*value),
        Kind::UInt(value) => Value::from(*value),
        Kind::Float(value) => Value::from(*value),
        Kind::Str(value) => Value::from(*value),
        Kind::Enum(name) => Value::Enum(Name::new(name)),
        Kind::Value(value) => value.clone(),
        Kind::Leaf(leaf) => leaf.value(),
        Kind::Object(object) => {
            return Started::Waits(Box::pin(ResolveObject::new(ctx, *object)));
        }
        Kind::OwnedObject(object) => {
            return Started::Waits(Box::pin(ResolveObject::new(ctx, &**object)));
        }
        Kind::List(list) => {
            return Started::Waits(resolve_items(Items::List(*list), ctx, field, ty));
        }
        Kind::Items(items) => {
            return Started::Waits(resolve_items(Items::Views(items), ctx, field, ty));
        }
        Kind::Owned(output) => {
            return Started::Waits(Box::pin(async move {
                resolve_view(&output.view(), ctx, field, ty).await
            }));
        }
        Kind::Borrowed(view) => {
            return Started::Waits(Box::pin(resolve_view(view, ctx, field, ty)));
        }
        Kind::Error(err) => {
            let err = Clone::clone(&**err).into_server_error(field.pos);
            return Started::Done(Err(ctx.set_error_path(err)));
        }
    }))
}

/// Writes a value as JSON if all of it is there already, as for scalars, enums,
/// and objects and lists of nothing else. Returns `false` when it has to wait
/// for something, or when it is an error: then the caller takes back what was
/// written and resolves the value, which reports the error.
pub(super) fn write_view(
    view: &View<'_>,
    scope: WriteScope<'_>,
    field: &Positioned<Field>,
    out: &mut JsonWriter,
) -> bool {
    match &view.kind {
        Kind::Null => out.null(),
        Kind::Bool(value) => out.bool(*value),
        Kind::Int(value) => out.int(*value),
        Kind::UInt(value) => out.uint(*value),
        Kind::Float(value) => out.float(*value),
        Kind::Str(value) => out.string(value),
        Kind::Enum(name) => out.string(name),
        Kind::Value(value) => out.value(value),
        Kind::Leaf(leaf) => leaf.write(out),
        Kind::Object(object) => return write_object_now(*object, scope, field, out),
        Kind::OwnedObject(object) => return write_object_now(&**object, scope, field, out),
        Kind::List(list) => return write_items(Items::List(*list), scope, field, out),
        Kind::Items(items) => return write_items(Items::Views(items), scope, field, out),
        Kind::Owned(output) => return write_view(&output.view(), scope, field, out),
        Kind::Borrowed(view) => return write_view(view, scope, field, out),
        Kind::Error(_) => return false,
    }
    true
}

fn write_items(
    items: Items<'_>,
    scope: WriteScope<'_>,
    field: &Positioned<Field>,
    out: &mut JsonWriter,
) -> bool {
    out.raw("[");
    for index in 0..items.len() {
        if index > 0 {
            out.raw(",");
        }
        if !write_view(&items.at(index), scope, field, out) {
            return false;
        }
    }
    out.raw("]");
    true
}
