use std::future::Future;

use crate::{
    ContextSelectionSet, ErrorCode, IntWidth, JsonWriter, Name, Positioned, QueryPathNode,
    ServerError, ServerResult, Value,
    parser::types::Field,
    resolver_utils::{
        WriteScope,
        container::{ObjectRef, resolve_output},
        fields::{resolve_object, write_object_now},
        list::{Items, Told, resolve_items},
        output::{Kind, Returned, View, signed_fits, unsigned_fits},
        pinned::Pinned,
        plan::CHARGED_AT_ONCE,
    },
};

pub(super) type BoxValue<'a> = Pinned<dyn Future<Output = ServerResult<Value>> + Send + 'a>;

/// Resolves a value with the selection set of its field. `told` is what extensions
/// are told of the items in it.
pub(super) async fn resolve_view<'a>(
    view: &'a View<'a>,
    ctx: &'a ContextSelectionSet<'a>,
    field: &'a Positioned<Field>,
    told: Option<&'a Told<'a>>,
) -> ServerResult<Value> {
    let nullable = view.nullable;
    let mut view = view;
    while let Kind::Borrowed(inner) = &view.kind {
        view = inner;
    }
    let result = match &view.kind {
        Kind::Object(object) => resolve_object(ctx, *object, None).await,
        Kind::OwnedObject(object) => resolve_object(ctx, ObjectRef::Dyn(&**object), None).await,
        Kind::List(list, len) => {
            resolve_items(Items::List(*list, *len), None, ctx, field, told).await
        }
        Kind::Slice(items) => resolve_items(Items::Slice(*items), None, ctx, field, told).await,
        Kind::Items(items) => resolve_items(Items::Views(items), None, ctx, field, told).await,
        // There may be another one of these in it, and so on.
        Kind::Owned(output) => resolve_output(output.get(), ctx, field, told).await,
        Kind::Error(err) => {
            let err = Clone::clone(&**err).into_server_error(field.pos);
            Err(ctx.set_error_path(err))
        }
        Kind::Leaf(leaf) => leaf
            .value()
            .map_err(|err| ctx.set_error_path(err.into_server_error(field.pos))),
        Kind::Short(scalar) => scalar
            .leaf()
            .value()
            .map_err(|err| ctx.set_error_path(err.into_server_error(field.pos))),
        kind if let Some(err) = out_of_range(kind, ctx.schema_env.registry.int_width) => {
            let code = ErrorCode::InternalServerError;
            Err(ctx.set_error_path(ServerError::coded(code, err, Some(field.pos))))
        }
        kind => simple(kind).map_err(|err| {
            let code = ErrorCode::InternalServerError;
            ctx.set_error_path(ServerError::coded(code, err, Some(field.pos)))
        }),
    };
    match result {
        Err(err) if nullable => {
            ctx.add_error_for_null(ctx.complete_error_path(err))?;
            Ok(Value::Null)
        }
        result => result,
    }
}

pub(crate) const INT_TOO_WIDE: &str = "Int cannot represent a value that does not fit in 32 bits.";

/// What is wrong with an integer that its scalar cannot represent.
fn out_of_range(kind: &Kind<'_>, int_width: IntWidth) -> Option<String> {
    match kind {
        Kind::WideInt(_) | Kind::WideUInt(_) if int_width == IntWidth::Bits64 => return None,
        Kind::WideInt(value) if !signed_fits(*value) => {}
        Kind::WideUInt(value) if !unsigned_fits(*value) => {}
        _ => return None,
    }
    Some(INT_TOO_WIDE.to_owned())
}

/// The value of something that has nothing in it, or what is wrong with it.
/// Others are not asked for.
fn simple(kind: &Kind<'_>) -> Result<Value, String> {
    Ok(match kind {
        Kind::Bool(value) => Value::Boolean(*value),
        Kind::Int(value) | Kind::WideInt(value) => Value::from(*value),
        Kind::UInt(value) | Kind::WideUInt(value) => Value::from(*value),
        Kind::Float(value) => Value::from_f64(*value)
            .ok_or_else(|| format!("Float cannot represent the value {value}."))?,
        Kind::Str(value) => Value::from(*value),
        Kind::Enum(name) => Value::Enum(Name::new(name)),
        Kind::Text(value) => Value::from(value.as_str()),
        Kind::Number(value) => Value::Number(*value),
        Kind::Value(value) => Value::clone(value),
        _ => Value::Null,
    })
}

/// Resolves what a resolver returned, as [`resolve_view`] does.
pub(crate) async fn resolve_returned(
    returned: &Returned<'_>,
    ctx: &ContextSelectionSet<'_>,
    field: &Positioned<Field>,
    told: Option<&Told<'_>>,
) -> ServerResult<Value> {
    resolve_view(&returned.as_view(), ctx, field, told).await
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
    if write_leaf(view, scope, out) {
        Wrote::Done
    } else {
        write_inner(view, scope, at, field, out)
    }
}

/// The same for what [`write_leaf`] does not write.
#[inline(never)]
pub(super) fn write_inner(
    view: &View<'_>,
    scope: &WriteScope<'_>,
    at: Option<&QueryPathNode<'_>>,
    field: &Positioned<Field>,
    out: &mut JsonWriter,
) -> Wrote {
    match &view.kind {
        Kind::Text(value) => out.string(value),
        Kind::Short(scalar) if scalar.leaf().write(out) => {}
        Kind::Number(value) => out.value(&Value::Number(*value)),
        Kind::Value(value) => out.value(value),
        Kind::Object(object) => return write_in(object, view.nullable, scope, at, field, out),
        Kind::OwnedObject(object) => {
            return write_in(
                &ObjectRef::Dyn(&**object),
                view.nullable,
                scope,
                at,
                field,
                out,
            );
        }
        Kind::List(list, len) => return write_items(Items::List(*list, *len), scope, field, out),
        Kind::Slice(items) => return write_items(Items::Slice(*items), scope, field, out),
        Kind::Items(items) => return write_items(Items::Views(items), scope, field, out),
        Kind::Owned(output) => {
            let inner = output.get().viewed();
            let nullable = view.nullable || inner.nullable;
            return write_view(&View { nullable, ..inner }, scope, at, field, out);
        }
        Kind::Borrowed(view) => return write_view(view, scope, at, field, out),
        // There is no text for the others that come to this.
        _ => return Wrote::Waits,
    }
    Wrote::Done
}

/// Writes a value that is not needed any more, and calls no resolver for it.
#[inline(always)]
pub(super) fn write_now(
    view: View<'_>,
    scope: &WriteScope<'_>,
    field: &Positioned<Field>,
    out: &mut JsonWriter,
) -> bool {
    if write_leaf(&view, scope, out) {
        // There is nothing in it to drop, and asking takes longer than writing
        // most of these does.
        std::mem::forget(view);
        return true;
    }
    write_now_inner(view, scope, field, out)
}

#[inline(never)]
fn write_now_inner(
    view: View<'_>,
    scope: &WriteScope<'_>,
    field: &Positioned<Field>,
    out: &mut JsonWriter,
) -> bool {
    let wrote = match view.kind {
        // These are most of them, and have nothing to drop either.
        Kind::Object(object) => write_in(&object, view.nullable, scope, None, field, out),
        Kind::List(list, len) => write_items(Items::List(list, len), scope, field, out),
        Kind::Slice(items) => write_items(Items::Slice(items), scope, field, out),
        _ => write_inner(&view, scope, None, field, out),
    };
    matches!(wrote, Wrote::Done)
}

/// Writes a value that has nothing in it and nothing to drop, which most are.
// Left to itself, the compiler makes this a call, for 1 in 16 instructions of a
// response that is all plain fields.
#[inline(always)]
pub(super) fn write_leaf(view: &View<'_>, scope: &WriteScope<'_>, out: &mut JsonWriter) -> bool {
    match &view.kind {
        Kind::Null => out.null(),
        Kind::Bool(value) => out.bool(*value),
        Kind::Int(value) => out.int(*value),
        Kind::UInt(value) => out.uint(*value),
        Kind::WideInt(value) if signed_fits(*value) || scope.has_long_ints() => out.int(*value),
        Kind::WideUInt(value) if unsigned_fits(*value) || scope.has_long_ints() => out.uint(*value),
        Kind::Float(value) => return out.float(*value).is_ok(),
        Kind::Str(value) => out.string(value),
        Kind::Enum(name) => out.string(name),
        Kind::Leaf(leaf) => return leaf.write(out),
        _ => return false,
    }
    true
}

pub(super) fn write_in(
    object: &ObjectRef<'_>,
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
            out.rollback(mark);
            out.null();
            match scope.add_error_for_null(*err) {
                Ok(()) => Wrote::Done,
                Err(err) => Wrote::Failed(err),
            }
        }
        wrote => wrote,
    }
}

/// The room in the text for a list.
///
/// Text that grows as it goes is copied each time, into twice as much memory as
/// there was. The items of a list are much alike, so when the memory runs out
/// those that are there tell how much the others need.
#[derive(Default)]
pub(super) struct Room {
    start: usize,
    len: usize,
    /// What there has to be before an item.
    want: usize,
}

/// What a string asks for beyond its length, at least.
const SPARE: usize = 32;

/// So much room may be made at once for items that are not written yet. Beyond this it
/// is three times the text there is: the first item may be the only long one, and there
/// may be thousands of such lists.
const FIRST_ROOM: usize = 4 * 1024;

/// A list that is no longer than this needs none of it: the text of an object has
/// room for about what the last one took.
pub(super) const FEW: usize = 4;

impl Room {
    pub(super) const fn new(start: usize, len: usize) -> Self {
        Self {
            start,
            len,
            want: 2 * SPARE,
        }
    }

    /// Call it before each item, with how many there are in the text. It is an
    /// error if the response is too long already.
    #[inline]
    pub(super) fn make(
        &mut self,
        out: &mut JsonWriter,
        done: usize,
        scope: &WriteScope<'_>,
    ) -> Result<(), Box<ServerError>> {
        if done == 1 {
            self.expect(out.len().saturating_sub(self.start));
        }
        if out.room() < self.want {
            return self.grow(out, done, scope);
        }
        Ok(())
    }

    /// Items are about `each` long. The next may be longer, and a string asks
    /// for more room than it takes.
    const fn expect(&mut self, each: usize) {
        self.want = each.saturating_add(SPARE).saturating_mul(2);
    }

    #[cold]
    #[inline(never)]
    fn grow(
        &mut self,
        out: &mut JsonWriter,
        done: usize,
        scope: &WriteScope<'_>,
    ) -> Result<(), Box<ServerError>> {
        scope.check(out)?;
        let written = out.len().saturating_sub(self.start);
        let each = written / done.max(1) + 1;
        self.expect(each);
        let left = each.saturating_mul(self.len.saturating_sub(done));
        // Some more, for items that are longer and for what comes after.
        let left = left.saturating_add(left / 8 + 64);
        // No more than what the response may have, and so that it can get longer than
        // that.
        let unused = scope.bytes_left().saturating_sub(out.uncharged());
        let most = unused.saturating_add(CHARGED_AT_ONCE);
        out.reserve_exact(
            left.min(FIRST_ROOM.max(written.saturating_mul(3)))
                .min(most.max(self.want)),
        );
        Ok(())
    }
}

fn write_items(
    items: Items<'_>,
    scope: &WriteScope<'_>,
    field: &Positioned<Field>,
    out: &mut JsonWriter,
) -> Wrote {
    let len = items.len();
    // Which kind of list it is does not have to be asked for each item.
    match items {
        Items::Slice(items) => write_each(len, |index| items.at(index), scope, field, out),
        items => write_each(len, |index| items.at(index), scope, field, out),
    }
}

#[inline]
fn write_each<'a>(
    len: usize,
    at: impl Fn(usize) -> View<'a>,
    scope: &WriteScope<'_>,
    field: &Positioned<Field>,
    out: &mut JsonWriter,
) -> Wrote {
    out.raw("[");
    let mut room = Room::new(out.len(), len);
    let is_long = len > FEW;
    for index in 0..len {
        if is_long && let Err(err) = room.make(out, index, scope) {
            return Wrote::Failed(err);
        }
        if index > 0 {
            out.raw(",");
        }
        if !write_now(at(index), scope, field, out) {
            return Wrote::Waits;
        }
    }
    out.raw("]");
    Wrote::Done
}
