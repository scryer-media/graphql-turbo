// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{
    future::{Future, poll_fn},
    pin::Pin,
    task::{Context as TaskContext, Poll},
};

use graphql_turbo_value::Mark;

use crate::hash::HashMap;
use crate::{
    Context, ContextBase, ContextSelectionSet, ErrorCode, JsonWriter, Positioned, QueryPathNode,
    QueryPathSegment, ServerError, ServerResult, Value,
    budget::{KeptText, Waits, turns::Turns},
    parser::types::{
        Field,
        plan::{Plan, PlannedField, Source},
    },
    resolver_utils::{
        WriteScope,
        container::{ObjectRef, Way, part_of, resolve_field},
        fields::{begin_field, end_object, note_size, write_held, write_quick},
        list::Items,
        output::{Kind, View},
        pinned::pin,
        value::{BoxValue, Room, Wrote, resolve_view, write_view},
    },
};

/// A boxed future of a whole column.
type BoxColumn<'a> = Pin<Box<dyn Future<Output = Column> + Send + 'a>>;

/// Stands for `null` where a row says which value it has.
const NONE: u32 = u32::MAX;

/// The paths of many values. Each is made when it is asked for: kept, they would take
/// memory for each field of each row before there is any value.
#[derive(Clone, Copy)]
enum Paths<'a> {
    /// Those of the items of a list.
    Items {
        list: Option<&'a QueryPathNode<'a>>,
        len: usize,
    },
    /// Those of one field in many objects.
    Field {
        objects: &'a [QueryPathNode<'a>],
        name: &'a str,
    },
    /// Some of others, by their places.
    Some { of: &'a Paths<'a>, at: &'a [u32] },
}

impl<'a> Paths<'a> {
    fn of_field(objects: &'a [QueryPathNode<'a>], planned: &'a PlannedField) -> Self {
        let name = &planned.field.node.response_key().node;
        Self::Field { objects, name }
    }

    fn len(&self) -> usize {
        match self {
            Self::Items { len, .. } => *len,
            Self::Field { objects, .. } => objects.len(),
            Self::Some { at, .. } => at.len(),
        }
    }

    fn at(&self, row: usize) -> QueryPathNode<'a> {
        match *self {
            Self::Items { list, .. } => QueryPathNode {
                parent: list,
                segment: QueryPathSegment::Index(row),
            },
            Self::Field { objects, name } => QueryPathNode {
                parent: Some(&objects[row]),
                segment: QueryPathSegment::Name(name),
            },
            Self::Some { of, at } => of.at(at[row] as usize),
        }
    }

    fn first(&self) -> Option<QueryPathNode<'a>> {
        (self.len() > 0).then(|| self.at(0))
    }
}

/// Where rows are in the query.
#[derive(Clone)]
struct Place<'a> {
    base: ContextBase<'a, &'a Positioned<Field>>,
    /// The path of the field in each row.
    paths: Paths<'a>,
}

impl<'a> Place<'a> {
    fn scope(&self) -> WriteScope<'a> {
        WriteScope::new(&self.base)
    }

    /// The context to resolve the value of a row in.
    fn context(&self, row: u32) -> ContextSelectionSet<'a> {
        ContextBase {
            path_node: Some(self.paths.at(row as usize)),
            ..self
                .base
                .with_selection_set(&self.base.item.node.selection_set)
        }
    }

    fn error(&self, row: usize, err: ServerError) -> ServerError {
        self.context(row as u32).complete_error_path(err)
    }
}

/// The values one field has in many rows. Each is resolved for its own row, even if rows
/// share an object: a resolver may ask for its path, and an error has one.
struct Rows {
    /// The row each value is in.
    rows: Vec<u32>,
    /// Which value each row has.
    picks: Vec<u32>,
    /// Whether an error in a value turns it into `null`.
    nullable: bool,
}

/// Resolves the values one field has in many rows together. `which` says which of the
/// views each row has, if several have the same.
fn resolve_rows<'a>(
    views: Vec<View<'a>>,
    which: Option<Vec<u32>>,
    place: Place<'a>,
) -> BoxColumn<'a> {
    Box::pin(async move {
        // What is made for a view has to be there at once, so all of it is made
        // first.
        if views.iter().any(|view| matches!(view.kind, Kind::Owned(_))) {
            let made = views.iter().map(View::opened).collect();
            return resolve_rows(made, which, place).await;
        }
        let count = place.paths.len();
        let mut rows = Rows {
            rows: Vec::with_capacity(count),
            picks: Vec::with_capacity(count),
            nullable: views.iter().any(|view| view.nullable),
        };
        let mut values = Vec::with_capacity(count);
        let mut objects: Vec<ObjectRef<'_>> = Vec::with_capacity(count);
        for row in 0..count {
            let view = match &which {
                Some(which) => &views[which[row] as usize],
                None => &views[row],
            };
            if matches!(view.kind, Kind::Null) {
                rows.picks.push(NONE);
                continue;
            }
            rows.picks.push(values.len() as u32);
            rows.rows.push(row as u32);
            values.push(view);
            objects.extend(view.as_object());
        }
        if let Some(first) = objects.first()
            && objects.len() == values.len()
            && objects
                .iter()
                .all(|object| object.table().address() == first.table().address())
            && selects_batch(*first, &place.scope(), place.base.item)
        {
            return resolve_objects(&objects, rows, &place).await;
        }
        let each = EachValue {
            values,
            rows: &rows.rows,
            place: &place,
        };
        let column = resolve_each(&each, &place.scope(), rows.rows.len()).await;
        column.with_picks(rows.picks, rows.nullable, &place)
    })
}

/// The objects that rows have, each once. A resolver that takes many objects is given
/// these.
struct Distinct {
    /// For each of them the first object that is the same.
    first: Vec<u32>,
    /// Which of them each object is.
    which: Vec<u32>,
}

impl Distinct {
    /// `None` if all of them are different. They are of one type.
    fn of(objects: &[ObjectRef<'_>]) -> Option<Self> {
        let mut seen = HashMap::with_capacity_and_hasher(objects.len(), Default::default());
        let mut first = Vec::new();
        let which = (0..).zip(objects).map(|(at, object)| {
            let next = first.len() as u32;
            let known = match object.address() {
                Some(address) => *seen.entry(address).or_insert(next),
                None => next,
            };
            if known == next {
                first.push(at);
            }
            known
        });
        let which: Vec<_> = which.collect();
        (first.len() < which.len()).then_some(Self { first, which })
    }

    /// The same for some of the objects, with the places of these among all.
    fn among(&self, some: &[u32]) -> Self {
        let mut number = vec![NONE; self.first.len()];
        let mut first = Vec::new();
        let which = some.iter().map(|at| {
            let number = &mut number[self.which[*at as usize] as usize];
            if *number == NONE {
                *number = first.len() as u32;
                first.push(*at);
            }
            *number
        });
        let which = which.collect();
        Self { first, which }
    }
}

/// Whether the query selects a field of an object that has a batch resolver.
fn selects_batch(object: ObjectRef<'_>, scope: &WriteScope<'_>, field: &Positioned<Field>) -> bool {
    scope
        .plan(&field.node.selection_set.node, object)
        .is_ok_and(|plan| plan.batches)
}

/// Whether the items of a list are to be resolved together. The first object
/// tells.
pub(super) fn may_batch(
    items: Items<'_>,
    scope: &WriteScope<'_>,
    field: &Positioned<Field>,
) -> bool {
    if field.node.selection_set.node.items.is_empty() {
        return false;
    }
    (0..items.len())
        .find_map(|index| item_batches(&items.at(index), scope, field))
        .unwrap_or_default()
}

/// The same for one item. `None` if it does not tell.
fn item_batches(
    item: &View<'_>,
    scope: &WriteScope<'_>,
    field: &Positioned<Field>,
) -> Option<bool> {
    match &item.kind {
        Kind::Null | Kind::Error(_) => None,
        Kind::Owned(output) => item_batches(&output.get().viewed(), scope, field),
        _ => Some(item.as_object().is_some_and(|object| {
            // Most types have no such resolver, and need no plan yet.
            has_batches(object) && selects_batch(object, scope, field)
        })),
    }
}

fn has_batches(object: ObjectRef<'_>) -> bool {
    let table = object.table();
    table.has_batches()
        || (0..table.parts).any(|part| {
            let part = object.part(part).into_object();
            part.is_ok_and(|part| part.is_some_and(has_batches))
        })
}

/// What became of one value.
enum Cell {
    /// Its text, from one place in the column's text to another.
    Text(Mark, Mark),
    /// Text of its own.
    Kept(KeptText),
    Null,
    /// The guard let the object through. No row has this.
    Allowed,
    Error(Box<ServerError>),
}

// There is one for each value of a column.
const _: () = assert!(size_of::<Cell>() <= 40);

/// The values of one field in many rows, as JSON.
#[derive(Default)]
struct Column {
    out: JsonWriter,
    cells: Vec<Cell>,
    picks: Vec<u32>,
}

impl Column {
    fn nulls(rows: usize) -> Self {
        Self {
            cells: vec![Cell::Null],
            picks: vec![0; rows],
            ..Self::default()
        }
    }

    /// Says which value each row has, and makes errors `null` if they may be.
    fn with_picks(mut self, picks: Vec<u32>, nullable: bool, place: &Place<'_>) -> Self {
        if nullable {
            for cell in &mut self.cells {
                if let Cell::Error(_) = cell
                    && let Cell::Error(err) = std::mem::replace(cell, Cell::Null)
                {
                    place.base.add_error(*err);
                    if place.scope().is_over() {
                        break;
                    }
                }
            }
        }
        self.picks = picks;
        self
    }

    /// Writes the value of a row. An error is the caller's to report.
    fn write(&mut self, row: usize, out: &mut JsonWriter) -> ServerResult<()> {
        let Some(cell) = self.cells.get_mut(self.picks[row] as usize) else {
            out.null();
            return Ok(());
        };
        match cell {
            Cell::Text(from, to) => out.copy(&mut self.out, *from, *to),
            Cell::Kept(text) => text.copy(out),
            Cell::Null | Cell::Allowed => out.null(),
            Cell::Error(err) => return Err((**err).clone()),
        }
        Ok(())
    }

    /// The column as a list, one item for each row.
    fn into_list(mut self, scope: &WriteScope<'_>) -> ServerResult<Value> {
        // Every text has a comma before it. So if each row has the next one,
        // the list is there already but for its brackets.
        let mut end = 0;
        let whole = self.picks.len() == self.cells.len()
            && self.picks.iter().zip(&self.cells).enumerate().all(
                |(row, (pick, cell))| match cell {
                    Cell::Text(from, to) if *pick as usize == row && from.at() == end + 1 => {
                        end = to.at();
                        true
                    }
                    _ => false,
                },
            );
        if whole && end > 0 {
            let mut out = self.out;
            out.make_list(self.cells.len());
            return scope.finish(out);
        }
        let mut out = JsonWriter::with_capacity(self.out.len() + 2);
        out.raw("[");
        for row in 0..self.picks.len() {
            if row > 0 {
                out.raw(",");
            }
            self.write(row, &mut out)?;
            scope.check(&mut out).map_err(|err| *err)?;
        }
        out.raw("]");
        scope.finish(out)
    }
}

/// Resolves the items of a list together.
pub(super) fn resolve_list_rows<'a>(
    ctx: &'a ContextSelectionSet<'a>,
    field: &'a Positioned<Field>,
    items: Items<'a>,
) -> BoxValue<'a> {
    pin(async move {
        let place = Place {
            base: with_field(ctx, field),
            paths: Paths::Items {
                list: ctx.path_node.as_ref(),
                len: items.len(),
            },
        };
        let views = (0..items.len()).map(|index| items.at(index)).collect();
        let scope = place.scope();
        let mut rows = resolve_rows(views, None, place);
        // Columns do not end with an error, so nothing in them goes on once the
        // response is refused, and what waits is not waited for.
        let column = poll_fn(|cx| {
            let column = rows.as_mut().poll(cx);
            if scope.is_over() {
                scope.check_over().map_err(|err| *err)?;
            }
            column.map(ServerResult::Ok)
        });
        column.await?.into_list(&scope)
    })
}

fn with_field<'a, T>(
    ctx: &ContextBase<'a, T>,
    field: &'a Positioned<Field>,
) -> ContextBase<'a, &'a Positioned<Field>> {
    ContextBase {
        path_node: ctx.path_node,
        is_for_introspection: ctx.is_for_introspection,
        item: field,
        schema_env: ctx.schema_env,
        query_env: ctx.query_env,
        execute_data: ctx.execute_data,
    }
}

/// A field with a resolver that takes many objects at once.
#[derive(Clone, Copy)]
struct Batch<'a> {
    slot: u16,
    planned: &'a PlannedField,
    /// The objects, or the parts of them that have the field.
    objects: &'a [ObjectRef<'a>],
    distinct: Option<&'a Distinct>,
    /// The path of the field in each object.
    paths: Paths<'a>,
}

/// Asks the guard of a field for each object, and calls its resolver once with those
/// that it let through. The resolver is not given the others, and not called if there
/// are none. Each of these has the error of the guard at its own path.
///
/// A guard whose expression does not mention `self` says the same for all objects. It is
/// asked once, with the path of the first one, and each object has its error.
async fn resolve_batch<'a>(batch: Batch<'a>, ctx: &'a Context<'a>) -> Column {
    let Batch {
        slot,
        planned,
        objects,
        paths,
        ..
    } = batch;
    let scope = WriteScope::new(ctx);
    let Some(first) = objects.first() else {
        return Column::default();
    };
    if scope.is_over() {
        return Column::nulls(paths.len());
    }
    if !planned.guard {
        return call_batch(batch, None, ctx).await;
    }
    if planned.guard_once {
        return match first.guard(slot, ctx).wait(ctx).await {
            Ok(_) => call_batch(batch, None, ctx).await,
            Err(err) => all_failed(ctx, planned.nullable, without_path(err), paths),
        };
    }
    let asked = EachGuard {
        objects,
        slot,
        base: ctx,
        paths,
    };
    let asked = resolve_each(&asked, &scope, objects.len()).await;
    if scope.is_over() {
        return Column::nulls(paths.len());
    }
    let is_allowed = |cell: &Cell| matches!(cell, Cell::Allowed);
    if asked.cells.iter().all(is_allowed) {
        return call_batch(batch, None, ctx).await;
    }

    let mut allowed = Vec::new();
    let mut refused = Vec::new();
    for (at, cell) in (0..).zip(asked.cells) {
        match cell {
            Cell::Allowed => allowed.push(at),
            Cell::Error(err) if planned.nullable => {
                ctx.add_error(*err);
                if scope.is_over() {
                    return Column::nulls(paths.len());
                }
            }
            Cell::Error(err) => refused.push((at, err)),
            // It was not asked, which only is so once the response is refused.
            Cell::Null | Cell::Text(..) | Cell::Kept(_) => {
                return Column::nulls(paths.len());
            }
        }
    }
    let mut column = if allowed.is_empty() {
        Column::default()
    } else {
        call_batch(batch, Some(&allowed), ctx).await
    };
    let mut picks = vec![NONE; paths.len()];
    for (at, pick) in allowed.into_iter().zip(&column.picks) {
        picks[at as usize] = *pick;
    }
    for (at, err) in refused {
        picks[at as usize] = column.cells.len() as u32;
        column.cells.push(Cell::Error(err));
    }
    column.picks = picks;
    column
}

/// Calls the resolver with the objects at the places in `some`, or with all, and
/// resolves what it returned: one value for each object.
async fn call_batch<'a>(batch: Batch<'a>, some: Option<&[u32]>, ctx: &'a Context<'a>) -> Column {
    let Batch {
        slot,
        planned,
        objects,
        distinct,
        paths,
    } = batch;
    let paths = match some {
        Some(at) => Paths::Some { of: &paths, at },
        None => paths,
    };
    let distinct_of_some;
    let distinct = match (distinct, some) {
        (Some(distinct), Some(some)) => {
            distinct_of_some = distinct.among(some);
            Some(&distinct_of_some)
        }
        (distinct, _) => distinct,
    };
    let given: Vec<_>;
    let objects = match distinct.map(|distinct| &*distinct.first).or(some) {
        Some(places) => {
            given = places.iter().map(|at| objects[*at as usize]).collect();
            &*given
        }
        None => objects,
    };
    let ctx = &ContextBase {
        path_node: paths.first(),
        ..ctx.clone()
    };
    let Some(first) = objects.first() else {
        return Column::default();
    };
    let failed = |err| all_failed(ctx, planned.nullable, without_path(err), paths);
    let values = match first.batch(slot, objects, ctx).wait(ctx).await {
        Ok(values) => values,
        Err(err) => return failed(err),
    };
    let values = values.as_view();
    let values = match batch_values(ctx, &values, objects.len()) {
        Ok(values) => values,
        Err(err) => return failed(err),
    };
    let views = (0..values.len()).map(|index| values.at(index)).collect();
    let which = distinct.map(|distinct| distinct.which.clone());
    let place = Place {
        base: ctx.clone(),
        paths,
    };
    resolve_rows(views, which, place).await
}

/// The column of a field that has the same error in every object, which has no path. If
/// the field may be `null`, it is reported for each. Otherwise each object fails with it.
#[cold]
fn all_failed(ctx: &Context<'_>, nullable: bool, err: ServerError, paths: Paths<'_>) -> Column {
    if !nullable {
        return Column {
            cells: vec![Cell::Error(Box::new(err))],
            ..Column::nulls(paths.len())
        };
    }
    for row in 0..paths.len() {
        let ctx = ContextBase {
            path_node: Some(paths.at(row)),
            ..ctx.clone()
        };
        ctx.add_error(ctx.complete_error_path(err.clone()));
        if WriteScope::new(&ctx).is_over() {
            break;
        }
    }
    Column::nulls(paths.len())
}

/// An error all of the objects have. Each one reports it at its own path.
fn without_path(err: ServerError) -> ServerError {
    err.with_path(Vec::new())
}

/// The value such a resolver returned when it was called for one object.
pub(super) fn single_batch_value<'a>(
    ctx: &Context<'_>,
    values: &'a View<'a>,
) -> ServerResult<View<'a>> {
    batch_values(ctx, values, 1).map(|values| values.at(0))
}

fn batch_values<'a>(
    ctx: &Context<'_>,
    values: &'a View<'a>,
    objects: usize,
) -> ServerResult<Items<'a>> {
    let values = match &values.kind {
        Kind::List(list, len) => Items::List(*list, *len),
        Kind::Slice(items) => Items::Slice(*items),
        Kind::Items(items) => Items::Views(items),
        Kind::Borrowed(view) => return batch_values(ctx, view, objects),
        _ => Items::Views(&[]),
    };
    if values.len() == objects {
        return Ok(values);
    }
    Err(ServerError::coded(
        ErrorCode::InternalServerError,
        format!(
            "The resolver returned {} values for {objects} objects.",
            values.len()
        ),
        Some(ctx.item.pos),
    ))
}

/// Many values that are resolved one by one.
trait Each<'r>: Sync {
    /// Writes a value if it is there already. Otherwise what was written is
    /// taken back.
    fn write_now(&self, at: usize, out: &mut JsonWriter) -> Wrote;
    fn start(&self, at: usize) -> BoxValue<'r>;
    /// Keeps a value, in the text of the `column` if it is no text yet. It is an error if
    /// the response is too long with it.
    fn keep(
        &self,
        value: Value,
        column: &mut JsonWriter,
        scope: &WriteScope<'_>,
    ) -> Result<Cell, Over> {
        if let Value::Rendered(text) = value {
            return scope.keep_text(text).map(Cell::Kept).map_err(|_| Over);
        }
        let from = column.apart();
        column.put(value);
        let cell = Cell::Text(from, column.mark());
        scope.check_kept(column).map(|()| cell).map_err(|_| Over)
    }
}

struct EachValue<'a> {
    values: Vec<&'a View<'a>>,
    rows: &'a [u32],
    place: &'a Place<'a>,
}

impl<'a> Each<'a> for EachValue<'a> {
    fn write_now(&self, at: usize, out: &mut JsonWriter) -> Wrote {
        write_view(
            self.values[at],
            &self.place.scope(),
            Some(&self.place.paths.at(self.rows[at] as usize)),
            self.place.base.item,
            out,
        )
    }

    fn start(&self, at: usize) -> BoxValue<'a> {
        let (value, field) = (self.values[at], self.place.base.item);
        let ctx = self.place.context(self.rows[at]);
        pin(async move {
            resolve_view(value, &ctx, field, None)
                .await
                .map_err(|err| ctx.complete_error_path(err))
        })
    }
}

/// Resolves values one by one, side by side.
async fn resolve_each<'r>(each: &dyn Each<'r>, scope: &WriteScope<'_>, len: usize) -> Column {
    if scope.is_over() {
        return Column::nulls(len);
    }
    let mut out = JsonWriter::default();
    let mut cells = Vec::with_capacity(len);
    let mut waiting: Vec<(usize, Option<BoxValue<'r>>)> = Vec::new();
    for at in 0..len {
        let from = out.apart();
        let cell = match each.write_now(at, &mut out) {
            Wrote::Done => Cell::Text(from, out.mark()),
            Wrote::Failed(err) => Cell::Error(err),
            Wrote::Waits => {
                waiting.push((at, None));
                Cell::Null
            }
        };
        if !matches!(cell, Cell::Text(..)) {
            out.rollback_apart(from);
        }
        let failed = matches!(cell, Cell::Error(_));
        cells.push(cell);
        if scope.check(&mut out).is_err() || (failed && scope.is_over()) {
            cells.resize_with(len, || Cell::Null);
            waiting.clear();
            break;
        }
    }
    // It is kept until the other fields of the objects are there.
    if scope.check_kept(&mut out).is_err() {
        waiting.clear();
    }
    let mut column = Column {
        out,
        cells,
        ..Column::default()
    };
    if !waiting.is_empty() {
        let mut waiting = Waiting::new(waiting, each, scope);
        poll_fn(|cx| waiting.poll(cx, &mut column, scope)).await;
    }
    column
}

/// The response is refused already.
struct Over;

/// Futures of the values of a column.
struct Waiting<'e, 'r> {
    each: &'e dyn Each<'r>,
    /// The cells of those that have to wait. A future is there from when it is begun until
    /// it is done.
    futures: Vec<(usize, Option<BoxValue<'r>>)>,
    /// How many were begun.
    begun: usize,
    turns: Turns,
    waits: Waits<'e>,
}

impl<'e, 'r> Waiting<'e, 'r> {
    fn new(
        futures: Vec<(usize, Option<BoxValue<'r>>)>,
        each: &'e dyn Each<'r>,
        scope: &WriteScope<'e>,
    ) -> Self {
        Self {
            each,
            futures,
            begun: 0,
            turns: Turns::default(),
            waits: Waits::new(scope.requested()),
        }
    }

    fn poll(
        &mut self,
        cx: &mut TaskContext<'_>,
        column: &mut Column,
        scope: &WriteScope<'_>,
    ) -> Poll<()> {
        let len = self.futures.len();
        let (futures, waits) = (&mut self.futures, &mut self.waits);
        let mut poll = |waits: &mut Waits<'_>, at: usize, is_new, cx: &mut TaskContext<'_>| {
            let (cell, slot) = &mut futures[at];
            let cell = *cell;
            if is_new {
                *slot = Some(self.each.start(cell));
            }
            let Some(future) = slot else {
                return Ok(false);
            };
            let Poll::Ready(value) = future.as_mut().poll(cx) else {
                if is_new {
                    waits.add();
                }
                return Ok(true);
            };
            *slot = None;
            if !is_new {
                waits.remove();
            }
            column.cells[cell] = match value {
                Ok(value) => self.each.keep(value, &mut column.out, scope)?,
                Err(_) if scope.is_over() => return Err(Over),
                Err(err) => Cell::Error(Box::new(err)),
            };
            Ok(false)
        };
        if self.begun > 0 {
            self.turns.begin(cx.waker());
            let all = self.turns.each(0, self.begun, cx.waker(), |at, cx| {
                poll(waits, at, false, cx)
            });
            if let Err(Over) = all {
                return Poll::Ready(());
            }
        }
        while self.begun < len && waits.has_room(scope.limits()) {
            let at = self.begun;
            self.begun += 1;
            let mut cx = TaskContext::from_waker(self.turns.waker(at, cx.waker()));
            if let Err(Over) = poll(waits, at, true, &mut cx) {
                return Poll::Ready(());
            }
        }
        if waits.is_empty() {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    }
}

/// One field of many objects that is resolved for each on its own.
struct EachField<'r> {
    objects: &'r [ObjectRef<'r>],
    planned: &'r PlannedField,
    way: Way<'r>,
    base: ContextBase<'r, &'r Positioned<Field>>,
    paths: Paths<'r>,
}

impl<'r> Each<'r> for EachField<'r> {
    fn write_now(&self, at: usize, out: &mut JsonWriter) -> Wrote {
        let (object, scope) = (self.objects[at], WriteScope::new(&self.base));
        match self.planned.source {
            Source::Now(slot) | Source::Nested(slot)
                if write_held(&object, self.planned, slot, &scope, out) =>
            {
                Wrote::Done
            }
            Source::Quick(slot) => {
                let ctx = ContextBase {
                    path_node: Some(self.paths.at(at)),
                    ..self.base.clone()
                };
                match write_quick(&object, self.planned, slot, &scope, &ctx, out) {
                    Ok(()) => Wrote::Done,
                    Err(err) => Wrote::Failed(err),
                }
            }
            _ => Wrote::Waits,
        }
    }

    fn start(&self, at: usize) -> BoxValue<'r> {
        let ctx = ContextBase {
            path_node: Some(self.paths.at(at)),
            ..self.base.clone()
        };
        let future = resolve_field(self.objects[at], self.planned, self.way, ctx);
        pin(async move { future.await.map(Option::unwrap_or_default) })
    }
}

/// The guard of a field, asked for each object on its own.
struct EachGuard<'r> {
    objects: &'r [ObjectRef<'r>],
    slot: u16,
    base: &'r Context<'r>,
    paths: Paths<'r>,
}

impl<'r> Each<'r> for EachGuard<'r> {
    fn write_now(&self, _at: usize, _out: &mut JsonWriter) -> Wrote {
        Wrote::Waits
    }

    /// There is only a value if the guard let the object through.
    fn keep(
        &self,
        _value: Value,
        _column: &mut JsonWriter,
        _scope: &WriteScope<'_>,
    ) -> Result<Cell, Over> {
        Ok(Cell::Allowed)
    }

    fn start(&self, at: usize) -> BoxValue<'r> {
        let (object, slot) = (self.objects[at], self.slot);
        let ctx = ContextBase {
            path_node: Some(self.paths.at(at)),
            ..self.base.clone()
        };
        pin(async move {
            match object.guard(slot, &ctx).wait(&ctx).await {
                Ok(_) => Ok(Value::Null),
                Err(err) => Err(ctx.complete_error_path(err)),
            }
        })
    }
}

/// Resolves objects of one type field by field: each field for all of them at
/// once, and then their text.
async fn resolve_objects<'a>(
    objects: &'a [ObjectRef<'a>],
    rows: Rows,
    place: &'a Place<'a>,
) -> Column {
    let Rows {
        rows,
        picks,
        nullable,
    } = rows;
    let scope = place.scope();
    let selection_set = &place.base.item.node.selection_set.node;
    let plan = match objects
        .first()
        .map(|first| scope.plan(selection_set, *first))
    {
        Some(Ok(plan)) => plan,
        Some(Err(err)) => {
            let column = Column {
                cells: vec![Cell::Error(Box::new(place.error(0, err)))],
                ..Column::default()
            };
            return column.with_picks(vec![0; picks.len()], nullable, place);
        }
        None => return Column::default(),
    };
    let way = Way {
        type_name: &plan.type_name,
        hooks: false,
        closed: false,
    };
    let serial = objects.first().is_some_and(|first| first.table().serial);
    let distinct = Distinct::of(objects);
    let objects_at: Vec<_> = rows
        .iter()
        .map(|row| place.paths.at(*row as usize))
        .collect();
    let others: Vec<_> = plan
        .fields
        .iter()
        .filter(|planned| !is_beside(planned, serial))
        .collect();
    // A column takes memory for each row. The keys of all the values are known to be in the
    // response, so they are noted before there is any: this many cells are never made for a
    // response that is too long with the keys alone.
    let keys: usize = others.iter().map(|planned| planned.key.json_len()).sum();
    let keys = keys.saturating_mul(rows.len());
    if scope.add_bytes(keys).is_err() {
        return Column::nulls(picks.len());
    }
    let mut columns = resolve_columns(
        objects,
        distinct.as_ref(),
        serial,
        way,
        &place.base,
        &objects_at,
        &others,
    )
    .await;

    let written = Written {
        objects,
        plan,
        serial,
        scope: &scope,
    };
    let mut out = JsonWriter::default();
    out.add_charged(keys);
    let mut room = Room::new(0, rows.len());
    let mut cells = Vec::with_capacity(rows.len());
    let mut late = Vec::new();
    for (at, path) in objects_at.iter().enumerate() {
        if room.make(&mut out, at, &scope).is_err() {
            return Column::nulls(picks.len());
        }
        let from = out.apart();
        let late_before = late.len();
        let mut wait = |planned, hole| late.push(LateField { at, planned, hole });
        cells.push(match written.write(at, &mut columns, &mut out, &mut wait) {
            Ok(()) => Cell::Text(from, out.mark()),
            Err(err) => {
                // The places of its late fields go with its text. The next
                // object may get places with the same numbers.
                out.rollback_apart(from);
                late.truncate(late_before);
                let (planned, err) = *err;
                // One of the whole column has no path yet.
                let ctx = field_context(&place.base, path, planned);
                Cell::Error(Box::new(ctx.complete_error_path(err)))
            }
        });
        if scope.check(&mut out).is_err() {
            return Column::nulls(picks.len());
        }
    }
    note_size(plan, out.len() / rows.len() + 1);
    if !late.is_empty() {
        resolve_late(
            objects,
            way,
            &place.base,
            &objects_at,
            late,
            &mut out,
            &mut cells,
        )
        .await;
    }
    // Whether it is too long is asked before anything else is done.
    let _ = scope.check_kept(&mut out);
    let column = Column {
        out,
        cells,
        ..Column::default()
    };
    column.with_picks(picks, nullable, place)
}

/// A field that could not be written with the others after all, most often
/// because it is an error. The text of its object is there, with a place for it.
struct LateField<'r> {
    at: usize,
    planned: &'r PlannedField,
    hole: usize,
}

/// The context of a field of an object.
fn field_context<'a>(
    base: &ContextBase<'a, &'a Positioned<Field>>,
    object: &'a QueryPathNode<'a>,
    planned: &'a PlannedField,
) -> Context<'a> {
    ContextBase {
        path_node: Some(QueryPathNode {
            parent: Some(object),
            segment: QueryPathSegment::Name(&planned.field.node.response_key().node),
        }),
        ..with_field(base, &planned.field)
    }
}

/// Resolves such fields. An error in one is the object's.
#[cold]
fn resolve_late<'r>(
    objects: &'r [ObjectRef<'r>],
    way: Way<'r>,
    base: &'r ContextBase<'r, &'r Positioned<Field>>,
    objects_at: &'r [QueryPathNode<'r>],
    late: Vec<LateField<'r>>,
    out: &'r mut JsonWriter,
    cells: &'r mut [Cell],
) -> Pin<Box<dyn Future<Output = ()> + Send + 'r>> {
    Box::pin(async move {
        let scope = WriteScope::new(base);
        let futures = late.iter().map(|field| {
            let ctx = field_context(base, &objects_at[field.at], field.planned);
            let field = resolve_field(objects[field.at], field.planned, way, ctx);
            async move {
                match field.await {
                    Err(_) if scope.is_over() => Err(Over),
                    value => Ok(value),
                }
            }
        });
        let Ok(values) = futures_util::future::try_join_all(futures).await else {
            return;
        };
        for (field, value) in late.iter().zip(values) {
            match value {
                Ok(value) => out.fill(field.hole, value.unwrap_or_default()),
                Err(_) if matches!(cells[field.at], Cell::Error(_)) => {}
                Err(err) => cells[field.at] = Cell::Error(Box::new(err)),
            }
        }
    })
}

/// Whether a field is written with the object, and has no column. The fields of a
/// `serial` object all have one, or what it holds would be read after the resolvers that
/// come later.
fn is_beside(planned: &PlannedField, serial: bool) -> bool {
    match planned.source {
        Source::Typename => true,
        Source::Now(_) => !serial,
        _ => false,
    }
}

/// Resolves the fields that objects do not simply hold: side by side, or one after the
/// other if they are `serial`.
async fn resolve_columns<'r>(
    objects: &'r [ObjectRef<'r>],
    distinct: Option<&'r Distinct>,
    serial: bool,
    way: Way<'r>,
    base: &ContextBase<'r, &'r Positioned<Field>>,
    objects_at: &'r [QueryPathNode<'r>],
    fields: &'r [&'r PlannedField],
) -> Vec<Column> {
    let columns = fields.iter().map(|planned| -> BoxColumn<'r> {
        let paths = Paths::of_field(objects_at, planned);
        let ctx = ContextBase {
            path_node: paths.first(),
            ..with_field(base, &planned.field)
        };
        Box::pin(async move {
            if let Source::Batch(slot) = planned.source {
                // Objects of a type that cannot be told apart from others at run
                // time are resolved one by one.
                let same: Option<Vec<_>> = objects
                    .iter()
                    .map(|object| part_of(*object, planned))
                    .map(|object| object.filter(|object| object.as_any().is_some()))
                    .collect();
                if let Some(objects) = same {
                    let batch = Batch {
                        slot,
                        planned,
                        objects: &objects,
                        distinct,
                        paths,
                    };
                    return resolve_batch(batch, &ctx).await;
                }
            }
            let each = EachField {
                objects,
                planned,
                way,
                base: ctx,
                paths,
            };
            let scope = WriteScope::new(&each.base);
            let mut column = resolve_each(&each, &scope, paths.len()).await;
            column.picks = (0..paths.len() as u32).collect();
            column
        })
    });
    if serial {
        let mut done = Vec::with_capacity(fields.len());
        for column in columns {
            done.push(column.await);
        }
        return done;
    }
    let mut all = futures_util::future::join_all(columns);
    let mut waits = Waits::new(base.query_env.requested());
    poll_fn(|cx| {
        let columns = Pin::new(&mut all).poll(cx);
        if columns.is_pending() {
            // Each may be the future of a resolver, for one of a lot of lists.
            waits.add_others(fields.len());
        }
        columns
    })
    .await
}

/// The objects that are written one after the other, and what is the same for them.
struct Written<'r, 'o> {
    objects: &'r [ObjectRef<'o>],
    plan: &'r Plan,
    serial: bool,
    scope: &'r WriteScope<'r>,
}

impl<'r> Written<'r, '_> {
    /// Writes one of the objects. An error comes with the field it is in.
    fn write(
        &self,
        at: usize,
        columns: &mut [Column],
        out: &mut JsonWriter,
        wait: &mut dyn FnMut(&'r PlannedField, usize),
    ) -> Result<(), Box<(&'r PlannedField, ServerError)>> {
        let mut columns = columns.iter_mut();
        for planned in &self.plan.fields {
            begin_field(planned, out);
            match planned.source {
                Source::Typename => out.string(&self.plan.type_name),
                Source::Now(slot) if !self.serial => {
                    let mark = out.mark();
                    if !write_held(&self.objects[at], planned, slot, self.scope, out) {
                        out.rollback(mark);
                        wait(planned, out.hole());
                    }
                }
                _ => match columns.next() {
                    Some(column) => column
                        .write(at, out)
                        .map_err(|err| Box::new((planned, err)))?,
                    None => out.null(),
                },
            }
        }
        end_object(self.plan, out);
        Ok(())
    }
}
