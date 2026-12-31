// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::future::Future;

use graphql_turbo_value::__private::{Spot, TextRow, within_room};

use crate::{
    ContextSelectionSet, ErrorCode, IntWidth, JsonWriter, Name, Positioned, QueryPathNode,
    ServerError, ServerResult, Value,
    budget::{CHARGED_AT_ONCE, TOO_LARGE},
    context::QueryEnv,
    parser::types::Field,
    resolver_utils::{
        WriteScope,
        container::{Form, ObjectRef, OfRust, RustObject},
        fields::write_object_now,
        layout::{Shape, Slice},
        list::{Items, Told},
        output::{Kind, Leaf, Returned, View, Viewed, signed_fits, unsigned_fits},
        pinned::Pinned,
        stage::Staged,
    },
    validation::Limits,
};

pub(super) type BoxValue<'a> = Staged<Pinned<dyn Future<Output = ServerResult<Value>> + Send + 'a>>;

/// What there is to do for a value.
pub(super) enum Inside<'a> {
    Object(ObjectRef<'a>),
    Items(Items<'a>),
    /// There may be another one of these in it, and so on.
    Output(&'a (dyn Viewed + 'a)),
    /// Nothing has to be resolved for it.
    Plain,
}

impl<'a> Inside<'a> {
    /// What it is, and whether an error in it turns it into `null`.
    pub(super) fn of(view: &'a View<'a>) -> (Self, bool) {
        let nullable = view.nullable;
        let mut view = view;
        while let Kind::Borrowed(inner) = &view.kind {
            view = inner;
        }
        let inside = match &view.kind {
            Kind::Object(object) => Self::Object(*object),
            Kind::OwnedObject(object) => Self::Object(ObjectRef::Rust(RustObject::Dyn(&**object))),
            Kind::Owned(output) => Self::Output(output.get()),
            _ => match view.as_items() {
                Some(items) => Self::Items(items),
                None => Self::Plain,
            },
        };
        (inside, nullable)
    }
}

/// The object that an item is, if it is not in the view itself, and whether an error in
/// it turns it into `null`.
pub(super) fn object_of<'a>(item: &View<'a>) -> Option<(ObjectRef<'a>, bool)> {
    let nullable = item.nullable;
    let object = match &item.kind {
        Kind::Object(object) => *object,
        Kind::Borrowed(view) => view.as_object()?,
        _ => return None,
    };
    Some((object, nullable))
}

/// Resolves a value with the selection set of its field, see [`Told`] for `$told`.
///
/// Values are in one another as deep as a query is, and all that is between two of
/// them is on the stack once for each. So this is no function, and what is not for the
/// way down is in functions of its own: without optimizations the frame of one has room
/// for each value that it ever moves. With `apart` it has none for the futures either, see
/// [`apart`](crate::apart::apart()).
macro_rules! resolve_inside {
    // Awaited where they are: `await` would copy them, each time in the frame.
    (@future here $future:expr) => {
        std::pin::pin!($future)
    };
    (@future apart $future:expr) => {
        std::pin::pin!($crate::apart::apart(|| $future))
    };
    ($how:ident: $view:expr, $ctx:expr, $field:expr, $told:expr) => {{
        use $crate::resolver_utils::{container, fields, list, value};
        let (view, ctx, field, told) = ($view, $ctx, $field, $told);
        let (inside, nullable) = value::Inside::of(view);
        let result = match inside {
            value::Inside::Object(object) => {
                let object = value::resolve_inside!(
                    @future $how fields::resolve_object(ctx, object, None)
                );
                object.await
            }
            value::Inside::Items(items) => {
                let items = value::resolve_inside!(
                    @future $how list::resolve_items(items, None, ctx, field, told)
                );
                items.await
            }
            value::Inside::Output(output) => {
                container::resolve_output(output, ctx, field, told).await
            }
            value::Inside::Plain => value::plain_value(view, ctx, field),
        };
        value::or_null(result, nullable, ctx)
    }};
}
pub(super) use resolve_inside;

/// Resolves a value with the selection set of its field.
pub(super) async fn resolve_view<'a>(
    view: &'a View<'a>,
    ctx: &'a ContextSelectionSet<'a>,
    field: &'a Positioned<Field>,
    told: Option<&'a Told<'a>>,
) -> ServerResult<Value> {
    resolve_inside!(apart: view, ctx, field, told)
}

/// `null` for an error in a value that may be that.
#[inline]
pub(super) fn or_null(
    result: ServerResult<Value>,
    nullable: bool,
    ctx: &ContextSelectionSet<'_>,
) -> ServerResult<Value> {
    match result {
        Err(err) if nullable => {
            ctx.add_error_for_null(ctx.complete_error_path(err))?;
            Ok(Value::Null)
        }
        result => result,
    }
}

/// The value of something in which there is nothing to resolve.
#[inline(never)]
pub(super) fn plain_value(
    view: &View<'_>,
    ctx: &ContextSelectionSet<'_>,
    field: &Positioned<Field>,
) -> ServerResult<Value> {
    let mut view = view;
    let mut nullable = view.nullable;
    while let Kind::Borrowed(inner) = &view.kind {
        view = inner;
        nullable |= view.nullable;
    }
    let failed = |message| {
        let code = ErrorCode::InternalServerError;
        ctx.set_error_path(ServerError::coded(code, message, Some(field.pos)))
    };
    let value = match &view.kind {
        Kind::Null => return Ok(Value::Null),
        Kind::Error(err) => {
            let err = Clone::clone(&**err).into_server_error(field.pos);
            Err(ctx.set_error_path(err))
        }
        Kind::Leaf(leaf) => within_room(ctx.limits().response_bytes, || leaf.value())
            .ok_or_else(|| *scalar_too_long(ctx.query_env, ctx.limits()))?
            .map_err(|err| ctx.set_error_path(err.into_server_error(field.pos))),
        Kind::Short(scalar) => scalar
            .leaf()
            .value()
            .map_err(|err| ctx.set_error_path(err.into_server_error(field.pos))),
        kind if let Some(err) = out_of_range(kind, ctx.schema_env.registry.input.int_width) => {
            Err(failed(err))
        }
        kind => simple(kind).map_err(failed),
    }?;
    // A scalar may have no other value for what it is made of.
    if matches!(value, Value::Null) && !nullable {
        return Err(failed(NOT_NULLABLE.to_owned()));
    }
    Ok(value)
}

const NOT_NULLABLE: &str = "A value that is not nullable is null.";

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
    // It is what an event is, which is not in another value.
    let view = returned.as_view();
    resolve_inside!(here: &view, ctx, field, told)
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
        // The error is that of `plain_value`.
        Kind::Value(value) if matches!(**value, Value::Null) && !view.nullable => {
            return Wrote::Waits;
        }
        Kind::Value(value) => out.value(value),
        Kind::Object(ObjectRef::Rust(object)) => {
            return write_in::<OfRust>(object, view.nullable, scope, at, field, out);
        }
        #[cfg(feature = "dynamic-schema")]
        Kind::Object(ObjectRef::Named(object)) => {
            return write_in::<crate::resolver_utils::container::OfNames>(
                object,
                view.nullable,
                scope,
                at,
                field,
                out,
            );
        }
        Kind::OwnedObject(object) => {
            return write_in::<OfRust>(
                &RustObject::Dyn(&**object),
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
        Kind::Object(ObjectRef::Rust(object)) => {
            write_in::<OfRust>(&object, view.nullable, scope, None, field, out)
        }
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
        Kind::Leaf(leaf) => return write_scalar(*leaf, view.nullable, scope, out),
        _ => return false,
    }
    true
}

/// Writes a scalar, unless it is null and must not be that. What it is made of can be short
/// and its JSON long, so that is not to be made if it is more than there may be.
fn write_scalar(
    leaf: &dyn Leaf,
    nullable: bool,
    scope: &WriteScope<'_>,
    out: &mut JsonWriter,
) -> bool {
    let mark = out.mark();
    match within_room(scope.limits().response_bytes, || leaf.write(out)) {
        Some(true) => {}
        Some(false) => return false,
        None => {
            // The response ends with the error, whatever is in it.
            drop(scalar_too_long(scope.query_env, scope.limits()));
            out.rollback(mark);
            out.null();
            return true;
        }
    }
    if nullable || !out.is_null_since(mark) {
        return true;
    }
    out.rollback(mark);
    false
}

/// The error for a scalar that is longer than the whole response may be. It is noted as if it
/// was there, so the response is refused wherever this goes.
#[cold]
#[inline(never)]
fn scalar_too_long(env: &QueryEnv, limits: &Limits) -> Box<ServerError> {
    let meter = env.meter();
    meter.go_over(limits);
    let code = ErrorCode::ResponseTooLarge;
    let refused = meter.counters.noted(limits).err();
    refused.unwrap_or_else(|| Box::new(limits.refuse(code, TOO_LARGE, None, None)))
}

pub(super) fn write_in<F: Form>(
    object: &F::Object<'_>,
    nullable: bool,
    scope: &WriteScope<'_>,
    at: Option<&QueryPathNode<'_>>,
    field: &Positioned<Field>,
    out: &mut JsonWriter,
) -> Wrote {
    if !nullable {
        return write_object_now::<F>(object, scope, at, field, out);
    }
    let mark = out.mark();
    match write_object_now::<F>(object, scope, at, field, out) {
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
        let unused = scope.bytes_left().saturating_add(out.charged_ahead());
        let unused = unused.saturating_sub(out.uncharged());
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
        Items::Slice(items) if len > FEW && items.shape() == Shape::Number => {
            write_numbers(items, scope, field, out)
        }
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

/// Items of a list that are numbers and the like, from one on.
struct Numbers<'a> {
    items: Slice<'a>,
    from: usize,
    long: bool,
}

impl TextRow<'static, 1> for Numbers<'_> {
    type Value = usize;

    #[inline(always)]
    fn next(&mut self) -> Option<(&'static [u8; 1], usize, usize)> {
        let index = self.from;
        self.from += 1;
        Some((b",", 1, index))
    }

    #[inline(always)]
    fn write<S: Spot>(&self, index: usize, spot: S) -> S::Put {
        self.items.write(index, self.long, spot)
    }
}

/// Takes an integer from where it is, and writes nothing. There is none if the value is
/// another one, or is above what an `i64` may be.
struct Taken;

impl Spot for Taken {
    type Put = Option<i64>;

    #[inline(always)]
    fn none(self) -> Option<i64> {
        None
    }

    #[inline(always)]
    fn null(self) -> Option<i64> {
        None
    }

    #[inline(always)]
    fn bool(self, _value: bool) -> Option<i64> {
        None
    }

    #[inline(always)]
    fn int(self, value: i64) -> Option<i64> {
        Some(value)
    }

    #[inline(always)]
    fn uint(self, value: u64) -> Option<i64> {
        i64::try_from(value).ok()
    }

    #[inline(always)]
    fn float(self, _value: f64) -> Option<i64> {
        None
    }

    #[inline(always)]
    fn string(self, _value: &str) -> Option<i64> {
        None
    }
}

/// The next items of a list from one on, if all of so many are integers.
#[inline(always)]
fn integers(items: Slice<'_>, from: usize, long: bool) -> Option<[i64; JsonWriter::INTEGERS]> {
    let mut values = [0; JsonWriter::INTEGERS];
    for (index, value) in (from..).zip(&mut values) {
        *value = items.write(index, long, Taken)?;
    }
    Some(values)
}

/// The same as [`write_each`] for a list of numbers and the like, which are written many at
/// a time.
#[inline(never)]
fn write_numbers(
    items: Slice<'_>,
    scope: &WriteScope<'_>,
    field: &Positioned<Field>,
    out: &mut JsonWriter,
) -> Wrote {
    let long = scope.has_long_ints();
    let len = items.len();
    out.raw("[");
    let mut room = Room::new(out.len(), len);
    let mut from = 0;
    let mut all_integers = true;
    while from < len {
        if let Err(err) = room.make(out, from, scope) {
            return Wrote::Failed(err);
        }
        if from > 0 {
            if all_integers && len - from >= JsonWriter::INTEGERS {
                match integers(items, from, long) {
                    Some(values) if out.integers(&values) => {
                        from += values.len();
                        continue;
                    }
                    Some(_) => {}
                    // Asking for each few again would take longer than it saves.
                    None => all_integers = false,
                }
            }
            let wrote = out.narrow(len - from, &mut Numbers { items, from, long });
            from += wrote;
            if wrote > 0 {
                continue;
            }
            out.raw(",");
        }
        // The first one, one that there was no room for, or one that has no such text.
        if !write_now(items.at(from), scope, field, out) {
            return Wrote::Waits;
        }
        from += 1;
    }
    out.raw("]");
    Wrote::Done
}
