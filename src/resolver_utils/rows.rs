// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{
    collections::hash_map::Entry,
    future::{Future, poll_fn},
    pin::Pin,
    task::{Context as TaskContext, Poll},
};

use graphql_turbo_value::Mark;

use crate::hash::HashMap;
use crate::{
    Context, ContextBase, ContextSelectionSet, ErrorCode, JsonWriter, Positioned, QueryPathNode,
    QueryPathSegment, ServerError, ServerResult, Value,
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
        turns::Turns,
        value::{BoxValue, Room, Wrote, resolve_view, write_view},
    },
};

/// A boxed future of a whole column.
type BoxColumn<'a> = Pin<Box<dyn Future<Output = Column> + Send + 'a>>;

/// Stands for `null` where a row says which value it has.
const NONE: u32 = u32::MAX;

/// Where rows are in the query.
#[derive(Clone)]
struct Place<'a> {
    base: ContextBase<'a, &'a Positioned<Field>>,
    /// The path of the field in each row.
    paths: &'a [QueryPathNode<'a>],
}

impl<'a> Place<'a> {
    fn scope(&self) -> WriteScope<'a> {
        WriteScope::new(&self.base)
    }

    /// The context to resolve the value of a row in.
    fn context(&self, row: u32) -> ContextSelectionSet<'a> {
        ContextBase {
            path_node: Some(self.paths[row as usize]),
            ..self
                .base
                .with_selection_set(&self.base.item.node.selection_set)
        }
    }

    fn error(&self, row: usize, err: ServerError) -> ServerError {
        self.context(row as u32).complete_error_path(err)
    }
}

/// The values one field has in many rows. Rows may share an object, which is
/// then resolved and written once.
struct Rows {
    /// The first row each value is in, whose path it is resolved with.
    first: Vec<u32>,
    /// Which value each row has.
    picks: Vec<u32>,
    /// Whether an error in a value turns it into `null`.
    nullable: bool,
}

/// Resolves the values one field has in many rows together.
fn resolve_rows<'a>(views: Vec<View<'a>>, place: Place<'a>) -> BoxColumn<'a> {
    Box::pin(async move {
        // What is made for a view has to be there at once, so all of it is made
        // first.
        if views.iter().any(|view| matches!(view.kind, Kind::Owned(_))) {
            let made = views.iter().map(View::opened).collect();
            return resolve_rows(made, place).await;
        }
        let mut rows = Rows {
            first: Vec::with_capacity(views.len()),
            picks: Vec::with_capacity(views.len()),
            nullable: views.iter().any(|view| view.nullable),
        };
        let mut values = Vec::with_capacity(views.len());
        let mut objects: Vec<ObjectRef<'_>> = Vec::with_capacity(views.len());
        let mut seen = HashMap::with_capacity_and_hasher(views.len(), Default::default());
        for (row, view) in (0..).zip(&views) {
            if matches!(view.kind, Kind::Null) {
                rows.picks.push(NONE);
                continue;
            }
            let next = values.len() as u32;
            let object = view.as_object();
            let at = match object.and_then(|object| Some((object.address()?, object))) {
                Some((address, object)) => match seen.entry((address, object.table().address())) {
                    Entry::Occupied(entry) => *entry.get(),
                    Entry::Vacant(entry) => *entry.insert(next),
                },
                None => next,
            };
            if at == next {
                values.push(view);
                objects.extend(object);
                rows.first.push(row);
            }
            rows.picks.push(at);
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
            first: &rows.first,
            place: &place,
        };
        let column = resolve_each(&each, &place.scope(), rows.first.len()).await;
        column.with_picks(rows.picks, rows.nullable, &place)
    })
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
    Value(Value),
    Null,
    Error(Box<ServerError>),
}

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
            Cell::Value(value) => out.copy_value(value),
            Cell::Null => out.null(),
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
            out.make_list();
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
        let paths: Vec<_> = (0..items.len())
            .map(|idx| QueryPathNode {
                parent: ctx.path_node.as_ref(),
                segment: QueryPathSegment::Index(idx),
            })
            .collect();
        let place = Place {
            base: with_field(ctx, field),
            paths: &paths,
        };
        let views = (0..items.len()).map(|index| items.at(index)).collect();
        let scope = place.scope();
        let mut rows = resolve_rows(views, place);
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

/// Calls a resolver that takes many objects at once, and resolves what it
/// returned: one value for each object. Its guard is asked once for all of them,
/// with the first object, before anything else is done.
async fn resolve_batch<'a>(
    objects: Vec<ObjectRef<'a>>,
    slot: u16,
    planned: &'a PlannedField,
    ctx: Context<'a>,
    paths: &'a [QueryPathNode<'a>],
) -> ServerResult<Column> {
    let Some(first) = objects.first() else {
        return Ok(Column::default());
    };
    if WriteScope::new(&ctx).is_over() {
        return Ok(Column::nulls(paths.len()));
    }
    if planned.guard {
        first
            .guard(slot, &ctx)
            .wait(&ctx)
            .await
            .map_err(without_path)?;
    }
    let values = first
        .batch(slot, &objects, &ctx)
        .wait(&ctx)
        .await
        .map_err(without_path)?;
    let values = values.as_view();
    let values = batch_values(&ctx, &values, paths.len())?;
    let views = (0..values.len()).map(|index| values.at(index)).collect();
    let place = Place {
        base: ctx.clone(),
        paths,
    };
    Ok(resolve_rows(views, place).await)
}

/// The column of a field that is `null` in every object for the same reason.
#[cold]
fn all_failed(ctx: &Context<'_>, err: &ServerError, paths: &[QueryPathNode<'_>]) -> Column {
    for path in paths {
        let ctx = ContextBase {
            path_node: Some(*path),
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
}

struct EachValue<'a> {
    values: Vec<&'a View<'a>>,
    first: &'a [u32],
    place: &'a Place<'a>,
}

impl<'a> Each<'a> for EachValue<'a> {
    fn write_now(&self, at: usize, out: &mut JsonWriter) -> Wrote {
        write_view(
            self.values[at],
            &self.place.scope(),
            Some(&self.place.paths[self.first[at] as usize]),
            self.place.base.item,
            out,
        )
    }

    fn start(&self, at: usize) -> BoxValue<'a> {
        let (value, field) = (self.values[at], self.place.base.item);
        let ctx = self.place.context(self.first[at]);
        pin(async move {
            resolve_view(value, &ctx, field, None)
                .await
                .map_err(|err| ctx.complete_error_path(err))
        })
    }
}

/// Resolves values one by one, side by side.
async fn resolve_each<'r>(each: &dyn Each<'r>, scope: &WriteScope<'_>, len: usize) -> Column {
    let mut out = JsonWriter::default();
    let mut cells = Vec::with_capacity(len);
    let mut waiting: Vec<(usize, BoxValue<'r>)> = Vec::new();
    for at in 0..len {
        let before = out.mark();
        out.raw(",");
        let from = out.mark();
        let cell = match each.write_now(at, &mut out) {
            Wrote::Done => Cell::Text(from, out.mark()),
            Wrote::Failed(err) => Cell::Error(err),
            Wrote::Waits => {
                waiting.push((at, each.start(at)));
                Cell::Null
            }
        };
        if !matches!(cell, Cell::Text(..)) {
            out.rollback(before);
        }
        let failed = matches!(cell, Cell::Error(_));
        cells.push(cell);
        if scope.check(&mut out).is_err() || (failed && scope.is_over()) {
            cells.resize_with(len, || Cell::Null);
            waiting.clear();
            break;
        }
    }
    let mut column = Column {
        out,
        cells,
        picks: Vec::new(),
    };
    if !waiting.is_empty() {
        let mut waiting = Waiting::new(waiting);
        poll_fn(|cx| waiting.poll(cx, &mut column.cells, scope)).await;
    }
    column
}

/// The response is refused already.
struct Over;

/// Futures of the values of a column.
struct Waiting<'r> {
    futures: Vec<Option<(usize, BoxValue<'r>)>>,
    left: usize,
    started: bool,
    turns: Turns,
}

impl<'r> Waiting<'r> {
    fn new(futures: Vec<(usize, BoxValue<'r>)>) -> Self {
        Self {
            left: futures.len(),
            futures: futures.into_iter().map(Some).collect(),
            started: false,
            turns: Turns::default(),
        }
    }

    fn poll(
        &mut self,
        cx: &mut TaskContext<'_>,
        cells: &mut [Cell],
        scope: &WriteScope<'_>,
    ) -> Poll<()> {
        let len = self.futures.len();
        let (futures, left) = (&mut self.futures, &mut self.left);
        let mut poll = |at: usize, cx: &mut TaskContext<'_>| {
            let Some((cell, future)) = &mut futures[at] else {
                return Ok(false);
            };
            let Poll::Ready(value) = future.as_mut().poll(cx) else {
                return Ok(true);
            };
            let cell = *cell;
            futures[at] = None;
            *left -= 1;
            cells[cell] = match value {
                Ok(value) => Cell::Value(value),
                Err(_) if scope.is_over() => return Err(Over),
                Err(err) => Cell::Error(Box::new(err)),
            };
            Ok(false)
        };
        if self.started {
            self.turns.begin(cx.waker());
            if let Err(Over) = self.turns.each(0, len, cx.waker(), poll) {
                return Poll::Ready(());
            }
        } else {
            self.started = true;
            for at in 0..len {
                let mut cx = TaskContext::from_waker(self.turns.waker(at, cx.waker()));
                if let Err(Over) = poll(at, &mut cx) {
                    return Poll::Ready(());
                }
            }
        }
        if self.left == 0 {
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
    paths: &'r [QueryPathNode<'r>],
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
                    path_node: Some(self.paths[at]),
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
            path_node: Some(self.paths[at]),
            ..self.base.clone()
        };
        let future = resolve_field(self.objects[at], self.planned, self.way, ctx);
        pin(async move { future.await.map(Option::unwrap_or_default) })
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
        first,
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
        query_root: false,
        closed: false,
    };
    let objects_at: Vec<_> = first.iter().map(|row| place.paths[*row as usize]).collect();
    let others: Vec<_> = plan
        .fields
        .iter()
        .filter(|planned| !matches!(planned.source, Source::Typename | Source::Now(_)))
        .map(|planned| {
            let name = &planned.field.node.response_key().node;
            let paths: Vec<_> = objects_at
                .iter()
                .map(|parent| QueryPathNode {
                    parent: Some(parent),
                    segment: QueryPathSegment::Name(name),
                })
                .collect();
            (planned, paths)
        })
        .collect();
    let mut columns = resolve_columns(objects, way, &place.base, &others).await;

    let mut out = JsonWriter::default();
    let mut room = Room::new(0, first.len());
    let mut cells = Vec::with_capacity(first.len());
    let mut late = Vec::new();
    for (at, path) in objects_at.iter().enumerate() {
        if room.make(&mut out, at, &scope).is_err() {
            return Column::nulls(picks.len());
        }
        let before = out.mark();
        out.raw(",");
        let from = out.mark();
        let late_before = late.len();
        let mut wait = |planned, hole| late.push(LateField { at, planned, hole });
        cells.push(
            match write_object(objects, at, plan, &scope, &mut columns, &mut out, &mut wait) {
                Ok(()) => Cell::Text(from, out.mark()),
                Err(err) => {
                    // The places of its late fields go with its text. The next
                    // object may get places with the same numbers.
                    out.rollback(before);
                    late.truncate(late_before);
                    let (planned, err) = *err;
                    // One of the whole column has no path yet.
                    let ctx = field_context(&place.base, path, planned);
                    Cell::Error(Box::new(ctx.complete_error_path(err)))
                }
            },
        );
        if scope.check(&mut out).is_err() {
            return Column::nulls(picks.len());
        }
    }
    note_size(plan, out.len() / first.len() + 1);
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
    let column = Column {
        out,
        cells,
        picks: Vec::new(),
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
        let futures = late.iter().map(|field| {
            let ctx = field_context(base, &objects_at[field.at], field.planned);
            resolve_field(objects[field.at], field.planned, way, ctx)
        });
        let values = futures_util::future::join_all(futures).await;
        for (field, value) in late.iter().zip(values) {
            match value {
                Ok(value) => out.fill(field.hole, value.unwrap_or_default()),
                Err(_) if matches!(cells[field.at], Cell::Error(_)) => {}
                Err(err) => cells[field.at] = Cell::Error(Box::new(err)),
            }
        }
    })
}

/// Resolves the fields that objects do not simply hold, side by side.
async fn resolve_columns<'r>(
    objects: &'r [ObjectRef<'r>],
    way: Way<'r>,
    base: &ContextBase<'r, &'r Positioned<Field>>,
    fields: &'r [(&'r PlannedField, Vec<QueryPathNode<'r>>)],
) -> Vec<ServerResult<Column>> {
    type BoxResult<'r> = Pin<Box<dyn Future<Output = ServerResult<Column>> + Send + 'r>>;
    let columns = fields.iter().map(|(planned, paths)| -> BoxResult<'r> {
        let ctx = ContextBase {
            path_node: Some(paths[0]),
            ..with_field(base, &planned.field)
        };
        if let Source::Batch(slot) = planned.source {
            // Objects of a type that cannot be told apart from others at run
            // time are resolved one by one.
            let same: Option<Vec<_>> = objects
                .iter()
                .map(|object| part_of(*object, planned))
                .map(|object| object.filter(|object| object.as_any().is_some()))
                .collect();
            if let Some(objects) = same {
                let nullable = planned.nullable;
                return Box::pin(async move {
                    let column = resolve_batch(objects, slot, planned, ctx.clone(), paths).await;
                    match column {
                        Err(err) if nullable => Ok(all_failed(&ctx, &err, paths)),
                        column => column,
                    }
                });
            }
        }
        let each = EachField {
            objects,
            planned,
            way,
            base: ctx,
            paths,
        };
        Box::pin(async move {
            let scope = WriteScope::new(&each.base);
            let mut column = resolve_each(&each, &scope, paths.len()).await;
            column.picks = (0..paths.len() as u32).collect();
            Ok(column)
        })
    });
    futures_util::future::join_all(columns).await
}

/// Writes one of the objects. An error comes with the field it is in.
fn write_object<'r>(
    objects: &[ObjectRef<'_>],
    at: usize,
    plan: &'r Plan,
    scope: &WriteScope<'_>,
    columns: &mut [ServerResult<Column>],
    out: &mut JsonWriter,
    wait: &mut dyn FnMut(&'r PlannedField, usize),
) -> Result<(), Box<(&'r PlannedField, ServerError)>> {
    let mut columns = columns.iter_mut();
    for planned in &plan.fields {
        begin_field(planned, out);
        match planned.source {
            Source::Typename => out.string(&plan.type_name),
            Source::Now(slot) => {
                let mark = out.mark();
                if !write_held(&objects[at], planned, slot, scope, out) {
                    out.rollback(mark);
                    wait(planned, out.hole());
                }
            }
            _ => match columns.next() {
                Some(Ok(column)) => column
                    .write(at, out)
                    .map_err(|err| Box::new((planned, err)))?,
                Some(Err(err)) => return Err(Box::new((planned, err.clone()))),
                None => out.null(),
            },
        }
    }
    end_object(plan, out);
    Ok(())
}
