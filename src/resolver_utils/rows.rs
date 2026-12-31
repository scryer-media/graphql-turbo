// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{
    convert::Infallible,
    future::{Future, poll_fn},
    pin::{Pin, pin as pin_here},
    sync::OnceLock,
    task::Poll,
};

use graphql_turbo_value::__private::Mark;

use crate::hash::HashMap;
use crate::parser::__private::plan::{Guards, Plan, PlannedField, Source};
#[cfg(all(feature = "incremental-delivery", feature = "dynamic-schema"))]
use crate::resolver_utils::container::OfNames;
use crate::{
    Context, ContextBase, ContextSelectionSet, ErrorCode, JsonWriter, Positioned, QueryPathNode,
    QueryPathSegment, ServerError, ServerResult, Value,
    budget::{
        KeptText,
        side_by_side::{Futures, Order, Siblings, SideBySide, resolve_all},
    },
    context::QueryEnv,
    parser::{
        types::{Field, SelectionSet},
        with_stack,
    },
    resolver_utils::{
        WriteScope,
        container::{FieldFuture, ObjectRef, OfRust, Way, any_part_of, ask_guards, resolve_field},
        fields::{begin_field, end_object, note_size, write_held, write_quick},
        list::{Items, Told as ToldOf},
        output::{Call, Kind, View},
        pinned::{Pinned, pin},
        stage::{Rests, Staged, Stays, ToPoll, Waited},
        value::{BoxValue, Room, Wrote, resolve_view, write_inner, write_leaf},
    },
};

/// A boxed future of a whole column.
pub(super) type BoxColumn<'a> = Staged<Pin<Box<dyn Future<Output = Column> + Send + 'a>>>;

#[cfg(feature = "incremental-delivery")]
use {
    crate::{
        PathSegment, Response,
        budget::{HeldMemory, Reserved},
        parser::__private::plan::Group,
        resolver_utils::{
            later::{Counted, ItemErrors, Later, Streamed, Told, resolve_group, stay_list, tell},
            outbox::{self, DueGroup, DueStream, Settled, note_told, while_wanted, within_groups},
            stage::{Announced, give, may_have_text},
        },
    },
    futures_util::future::BoxFuture,
    std::sync::atomic::{AtomicUsize, Ordering},
};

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
        /// Items from this one on are not sent, once that is known.
        #[cfg(feature = "incremental-delivery")]
        end: Option<&'a AtomicUsize>,
    },
    /// Those of one field in many objects.
    Field {
        objects: &'a dyn ObjectPaths,
        name: &'a str,
        len: usize,
    },
    /// Some of others, by their places.
    Some { of: &'a Paths<'a>, at: &'a [u32] },
}

impl<'a> Paths<'a> {
    fn len(&self) -> usize {
        match self {
            Self::Items { len, .. } | Self::Field { len, .. } => *len,
            Self::Some { at, .. } => at.len(),
        }
    }

    /// One of them, for something that waits. The paths of all of the objects may be kept
    /// from then on.
    fn at(&self, row: usize) -> QueryPathNode<'a> {
        match *self {
            Self::Items { list, .. } => QueryPathNode {
                parent: list,
                segment: QueryPathSegment::Index(row),
            },
            Self::Field { objects, name, .. } => QueryPathNode {
                parent: Some(objects.at(row)),
                segment: QueryPathSegment::Name(name),
            },
            Self::Some { of, at } => of.at(at[row] as usize),
        }
    }

    /// Calls `then` with one of them, which is gone after that.
    fn with(&self, row: usize, then: &mut dyn FnMut(QueryPathNode<'_>)) {
        match *self {
            Self::Items { .. } => then(self.at(row)),
            Self::Field { objects, name, .. } => objects.with(row, &mut |object| {
                then(QueryPathNode {
                    parent: Some(&object),
                    segment: QueryPathSegment::Name(name),
                });
            }),
            Self::Some { of, at } => of.with(at[row] as usize, then),
        }
    }

    /// Whether the value of a row is in something that turned out to be null, or that is
    /// not sent.
    #[cfg(feature = "incremental-delivery")]
    fn is_gone(&self, row: usize) -> bool {
        match *self {
            Self::Items { end, .. } => end.is_some_and(|end| row >= end.load(Ordering::Relaxed)),
            Self::Field { objects, .. } => objects.is_gone(row),
            Self::Some { of, at } => of.is_gone(at[row] as usize),
        }
    }

    fn first(&self) -> Option<QueryPathNode<'a>> {
        (self.len() > 0).then(|| self.at(0))
    }
}

/// The paths of many objects.
trait ObjectPaths: Sync {
    fn at(&self, object: usize) -> &QueryPathNode<'_>;
    fn with(&self, object: usize, then: &mut dyn FnMut(QueryPathNode<'_>));
    /// See [`Paths::is_gone`].
    #[cfg(feature = "incremental-delivery")]
    fn is_gone(&self, object: usize) -> bool;
}

/// Those of the objects in some rows.
struct InRows<'a> {
    paths: Paths<'a>,
    rows: &'a Rows,
    /// That of the first object, whose path a resolver for all of them gets.
    first: QueryPathNode<'a>,
    /// Those of all objects, once something has to wait that is in another one.
    all: OnceLock<Vec<QueryPathNode<'a>>>,
    /// Which objects have an error, once there is one and all of them are done.
    #[cfg(feature = "incremental-delivery")]
    failed: OnceLock<Box<[bool]>>,
}

impl InRows<'_> {
    /// Ends the column that has the text of the objects.
    fn end(&self, column: &mut Column, place: &Place<'_>) {
        // Whether it is too long is asked before anything else is done.
        let _ = place.scope().check_kept(&mut column.out);
        #[cfg(feature = "incremental-delivery")]
        if may_have_text(place.base.query_env) {
            self.note_failed(&column.cells);
        }
        column.make_nulls(self.rows.nullable, place);
    }

    /// Notes which of the objects have an error, if any has.
    #[cfg(feature = "incremental-delivery")]
    #[cold]
    #[inline(never)]
    fn note_failed(&self, cells: &Cells) {
        let is_error = |cell: &Cell| matches!(cell, Cell::Error(_));
        if let Some(cells) = &cells.any
            && cells.iter().any(is_error)
        {
            // It is set nowhere else.
            let _ = self.failed.set(cells.iter().map(is_error).collect());
        }
    }
}

impl ObjectPaths for InRows<'_> {
    fn at(&self, object: usize) -> &QueryPathNode<'_> {
        if object == 0 {
            return &self.first;
        }
        let all = self.all.get_or_init(|| {
            let objects = 0..self.rows.objects(self.paths.len());
            objects
                .map(|object| self.paths.at(self.rows.row(object)))
                .collect()
        });
        &all[object]
    }

    fn with(&self, object: usize, then: &mut dyn FnMut(QueryPathNode<'_>)) {
        self.paths.with(self.rows.row(object), then);
    }

    #[cfg(feature = "incremental-delivery")]
    fn is_gone(&self, object: usize) -> bool {
        let failed = self.failed.get().and_then(|failed| failed.get(object));
        failed.is_some_and(|failed| *failed) || self.paths.is_gone(self.rows.row(object))
    }
}

/// Where rows are in the query.
#[derive(Clone)]
struct Place<'a> {
    base: ContextBase<'a, &'a Positioned<Field>>,
    /// The path of the field in each row.
    paths: Paths<'a>,
    /// Whether the value of each row is a list with a `@stream`.
    #[cfg(feature = "incremental-delivery")]
    is_streamed: bool,
}

impl<'a> Place<'a> {
    /// Extensions are told of no field that is resolved for many rows.
    fn told(&self) -> Option<&'static ToldOf<'static>> {
        #[cfg(feature = "incremental-delivery")]
        if self.is_streamed {
            return Some(&ToldOf::STREAMED);
        }
        None
    }

    fn scope(&self) -> WriteScope<'a> {
        WriteScope::new(&self.base)
    }

    /// The context to resolve the value of a row in.
    fn context(&self, row: usize) -> ContextSelectionSet<'a> {
        ContextBase {
            path_node: Some(self.paths.at(row)),
            ..self
                .base
                .with_selection_set(&self.base.item.node.selection_set)
        }
    }

    fn error(&self, row: usize, err: ServerError) -> ServerError {
        self.context(row).complete_error_path(err)
    }
}

/// The rows that have an object. The others are `null`.
struct Rows {
    /// The row of each object. Without them that is the one of its number.
    some: Option<Vec<u32>>,
    /// Whether an error in an object turns it into `null`.
    nullable: bool,
}

impl Rows {
    fn objects(&self, rows: usize) -> usize {
        self.some.as_ref().map_or(rows, Vec::len)
    }

    fn row(&self, object: usize) -> usize {
        match &self.some {
            Some(rows) => rows[object] as usize,
            None => object,
        }
    }
}

/// Which item of a list a row has.
fn item_of(which: Option<&[u32]>, row: usize) -> usize {
    which.map_or(row, |which| which[row] as usize)
}

/// What the items of a list are, for a resolver that takes many objects.
enum Found<'a> {
    /// The last is the object of each row, unless it is the one of its number.
    Objects(Vec<ObjectRef<'a>>, Rows, Option<Vec<u32>>),
    /// Some are made when they are asked for, and have to be there at once.
    Made,
    /// They are resolved one by one.
    Others,
}

fn find_objects<'a>(items: Items<'a>, which: Option<&[u32]>, count: usize) -> Found<'a> {
    let mut objects: Vec<ObjectRef<'a>> = Vec::with_capacity(count);
    let mut some = None;
    let mut nullable = false;
    for row in 0..count {
        let view = items.at(item_of(which, row));
        nullable |= view.nullable;
        let next = objects.len() as u32;
        let object = match view.kind {
            Kind::Null
            | Kind::Borrowed(View {
                kind: Kind::Null, ..
            }) => {
                let (_, picks) =
                    some.get_or_insert_with(|| ((0..next).collect(), (0..next).collect()));
                let picks: &mut Vec<u32> = picks;
                picks.push(NONE);
                continue;
            }
            Kind::Object(object) => Some(object),
            Kind::Owned(_)
            | Kind::OwnedObject(_)
            | Kind::Borrowed(View {
                kind: Kind::Owned(_),
                ..
            }) => return Found::Made,
            Kind::Borrowed(view) => view.as_object(),
            _ => None,
        };
        let Some(object) = object else {
            return Found::Others;
        };
        if objects
            .first()
            .is_some_and(|first| first.key() != object.key())
        {
            return Found::Others;
        }
        if let Some((rows, picks)) = &mut some {
            let rows: &mut Vec<u32> = rows;
            rows.push(row as u32);
            picks.push(next);
        }
        objects.push(object);
    }
    let (some, picks) = some.unzip();
    Found::Objects(objects, Rows { some, nullable }, picks)
}

/// Resolves the values one field has in many rows together. `which` says which of the
/// items each row has, if several have the same. Each value is resolved for its own row,
/// even if rows share an object: a resolver may ask for its path, and an error has one.
///
/// An item is asked for when its value is written. Kept, the views of all of them would
/// take several times what they become.
fn resolve_rows<'a>(items: Items<'a>, which: Option<&'a [u32]>, place: Place<'a>) -> BoxColumn<'a> {
    Staged::new(Box::pin(async move {
        let scope = place.scope();
        let count = place.paths.len();
        // Items may take no memory, and here is some for each. They are a digit at least, or
        // two brackets.
        if !scope.has_room_for(count, 2) {
            return Column::default();
        }
        if may_batch(items, &scope, place.base.item) {
            if !scope.has_room_for(count, 3) {
                return Column::default();
            }
            match find_objects(items, which, count) {
                Found::Objects(objects, rows, picks) => {
                    return resolve_objects(
                        &objects,
                        rows,
                        picks,
                        &place,
                        |scope, selection_set, object| {
                            let plan = scope.plan_of(selection_set, object.key(), || *object)?;
                            #[cfg(feature = "incremental-delivery")]
                            let plan =
                                scope.plan_with_room(plan, selection_set, (*object, count))?;
                            Ok(plan)
                        },
                    )
                    .await;
                }
                Found::Made => {
                    let made: Vec<_> = (0..items.len()).map(|index| items.at(index)).collect();
                    let opened: Vec<_> = made
                        .iter()
                        .map(|view| match view.kind {
                            Kind::Borrowed(view) => view.opened(),
                            _ => view.opened(),
                        })
                        .collect();
                    return resolve_rows(Items::Views(&opened), which, place)
                        .inside()
                        .await;
                }
                Found::Others => {}
            }
        }
        let mut each = EachValue {
            items,
            which,
            place: &place,
            nullable: false,
        };
        let mut kept = Rests::new();
        let column = resolve_each(&mut each, &scope, count, &mut kept).await;
        let column = column.with_nulls(None, each.nullable, &place);
        #[cfg(feature = "incremental-delivery")]
        if !kept.is_empty() {
            return stay_cells(place.base.query_env, column, kept, &place.paths).await;
        }
        column
    }))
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
        .plan_of(&field.node.selection_set.node, object.key(), || object)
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
        Kind::Borrowed(view) => item_batches(view, scope, field),
        _ => Some(item.as_object().is_some_and(|object| {
            // Most types have no such resolver, and need no plan yet.
            object.has_batches() && selects_batch(object, scope, field)
        })),
    }
}

/// What became of one value.
enum Cell {
    /// Its text in that of the column: where it begins, and how long it is.
    Text(u32, u32),
    /// The same for text with places for other values, or far behind.
    Marked(Box<(Mark, Mark)>),
    /// Text of its own.
    Kept(KeptText),
    Null,
    /// The guard let the object through. No row has this.
    Allowed,
    Error(Box<ServerError>),
}

// There is one for each value of a column.
const _: () = assert!(size_of::<Cell>() <= 16);

impl Cell {
    fn text(from: Mark, to: Mark) -> Self {
        match from.plain(to) {
            Some((at, len)) => Self::Text(at, len),
            None => Self::Marked(Box::new((from, to))),
        }
    }

    /// Where its text begins and ends, if it is in that of the column.
    fn span(&self) -> Option<(usize, usize)> {
        match self {
            Self::Text(at, len) => Some((*at as usize, *at as usize + *len as usize)),
            Self::Marked(marks) => Some((marks.0.at(), marks.1.at())),
            Self::Kept(_) | Self::Null | Self::Allowed | Self::Error(_) => None,
        }
    }
}

/// What became of the values of a column.
#[derive(Default)]
struct Cells {
    /// Where each ends, as long as each is text that follows that of the one before it,
    /// with a comma between them. Most columns are nothing else.
    ends: Vec<u32>,
    any: Option<Vec<Cell>>,
}

impl Cells {
    fn with_capacity(len: usize) -> Self {
        Self {
            ends: Vec::with_capacity(len),
            any: None,
        }
    }

    fn one(cell: Cell) -> Self {
        Self {
            ends: Vec::new(),
            any: Some(vec![cell]),
        }
    }

    fn len(&self) -> usize {
        self.any.as_ref().map_or(self.ends.len(), Vec::len)
    }

    /// Where the text at `at` in `ends` begins.
    fn begin(ends: &[u32], at: usize) -> u32 {
        match at.checked_sub(1) {
            Some(before) => ends[before] + 1,
            None => 1,
        }
    }

    fn push(&mut self, cell: Cell) {
        match cell {
            Cell::Text(from, len)
                if self.any.is_none() && from == Self::begin(&self.ends, self.ends.len()) =>
            {
                self.ends.push(from + len);
            }
            cell => self.any().push(cell),
        }
    }

    /// All of them, so that they can become something else.
    fn any(&mut self) -> &mut Vec<Cell> {
        let ends = &mut self.ends;
        self.any.get_or_insert_with(|| {
            let ends = std::mem::take(ends);
            let mut cells = Vec::with_capacity(ends.capacity());
            cells.extend((0..ends.len()).map(|at| {
                let from = Self::begin(&ends, at);
                Cell::Text(from, ends[at] - from)
            }));
            cells
        })
    }

    /// Whether each is text that follows that of the one before it.
    fn are_in_order(&self) -> bool {
        let mut end = 0;
        self.any.iter().flatten().all(|cell| match cell.span() {
            Some((from, to)) if from == end + 1 => {
                end = to;
                true
            }
            _ => false,
        })
    }
}

/// The values of one field in many rows, as JSON.
#[derive(Default)]
pub(crate) struct Column {
    out: JsonWriter,
    cells: Cells,
    /// Which cell each row has. Without it that is the one of its number. A row whose
    /// cell is not there is `null`.
    picks: Option<Vec<u32>>,
}

impl Column {
    /// Says which value each row has, and makes errors `null` if they may be.
    fn with_nulls(mut self, picks: Option<Vec<u32>>, nullable: bool, place: &Place<'_>) -> Self {
        self.make_nulls(nullable, place);
        self.picks = picks;
        self
    }

    fn make_nulls(&mut self, nullable: bool, place: &Place<'_>) {
        if nullable && let Some(cells) = &mut self.cells.any {
            for cell in cells {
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
    }

    /// The cell of a row, or [`NONE`].
    fn pick(&self, row: usize) -> u32 {
        let pick = match &self.picks {
            Some(picks) => picks[row],
            None => row as u32,
        };
        if (pick as usize) < self.cells.len() {
            pick
        } else {
            NONE
        }
    }

    /// Writes the value of a row. An error is the caller's to report.
    fn write(&mut self, row: usize, out: &mut JsonWriter) -> ServerResult<()> {
        let pick = self.pick(row) as usize;
        let Cells { ends, any } = &mut self.cells;
        let Some(cells) = any else {
            match ends.get(pick) {
                Some(end) => {
                    let from = Cells::begin(ends, pick);
                    out.copy_plain(&mut self.out, from, end - from);
                }
                None => out.null(),
            }
            return Ok(());
        };
        match cells.get_mut(pick) {
            Some(Cell::Text(at, len)) => out.copy_plain(&mut self.out, *at, *len),
            Some(Cell::Marked(marks)) => out.copy(&mut self.out, marks.0, marks.1),
            Some(Cell::Kept(text)) => text.copy(out),
            Some(Cell::Null | Cell::Allowed) | None => out.null(),
            Some(Cell::Error(err)) => return Err((**err).clone()),
        }
        Ok(())
    }

    /// The column as a list, one item for each of the `rows`.
    fn into_list(mut self, rows: usize, scope: &WriteScope<'_>) -> ServerResult<Value> {
        // Every text has a comma before it. So if each row has the next one,
        // the list is there already but for its brackets.
        if rows > 0 && self.picks.is_none() && self.cells.len() == rows && self.cells.are_in_order()
        {
            let mut out = self.out;
            out.make_list(rows);
            return scope.finish(out);
        }
        let mut out = JsonWriter::with_capacity(self.out.len() + 2);
        out.raw("[");
        for row in 0..rows {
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

/// Resolves the items of a list together. The future is a part of the one of the list.
pub(super) fn resolve_list_rows<'a>(
    ctx: &'a ContextSelectionSet<'a>,
    field: &'a Positioned<Field>,
    items: Items<'a>,
    #[cfg(feature = "incremental-delivery")] streamed: Option<Box<Streamed<'a>>>,
) -> Pinned<dyn Future<Output = ServerResult<Value>> + Send + 'a> {
    let list = async move {
        let place = Place {
            base: with_field(ctx, field),
            paths: Paths::Items {
                list: ctx.path_node.as_ref(),
                len: items.len(),
                #[cfg(feature = "incremental-delivery")]
                end: None,
            },
            #[cfg(feature = "incremental-delivery")]
            is_streamed: false,
        };
        let scope = place.scope();
        let mut rows = resolve_rows(items, None, place);
        // Columns do not end with an error, so nothing in them goes on once the
        // response is refused, and what waits is not waited for.
        let mut stays = None;
        let column = poll_fn(|cx| {
            let (future, waited) = rows.to_poll();
            let mut column = with_stack!(Pin::new(future).poll(cx));
            if column.is_ready() {
                waited.done();
            } else if let Some(waited) = waited.may_have_text(ctx.query_env) {
                column = early_column(waited, ctx.query_env, &mut stays);
            }
            if scope.is_over() {
                scope.check_over().map_err(|err| *err)?;
            }
            column.map(ServerResult::Ok)
        })
        .await?;
        #[cfg_attr(not(feature = "incremental-delivery"), expect(unused_mut))]
        let mut list = column.into_list(items.len(), &scope);
        #[cfg(feature = "incremental-delivery")]
        if may_have_text(ctx.query_env)
            && let Some(rest) = stay_rows(ctx, field, &mut list, (rows, stays), streamed)
        {
            rest.await;
        }
        list
    };
    #[cfg(feature = "incremental-delivery")]
    let list = Counted::if_any_stays(ctx.query_env, 0, list);
    pin(list)
}

/// The text of a column that was polled just now.
#[cold]
#[inline(never)]
fn early_column(waited: Waited<Column>, env: &QueryEnv, stays: &mut Option<Stays>) -> Poll<Column> {
    let Some((text, left)) = waited.text(env) else {
        return Poll::Pending;
    };
    *stays = Some(left);
    Poll::Ready(text)
}

/// Resolves the items of a stream from one on, all of them together.
#[cfg(feature = "incremental-delivery")]
fn send_rows<'a>(
    ctx: &'a ContextSelectionSet<'a>,
    field: &'a Positioned<Field>,
    items: Items<'a>,
    first: usize,
    mut due: DueStream<'a>,
) -> Told<'a> {
    Told::part(
        ctx.query_env,
        pin(async move {
            // The errors of these are not those of the response.
            let env = ctx.query_env.part();
            let ctx = ContextSelectionSet {
                query_env: &env,
                ..ctx.clone()
            };
            // There may be too many to have a number for each.
            let scope = WriteScope::new(&ctx);
            let has_room = scope.has_room_for(items.len().saturating_sub(first), 2);
            let mut failed = (!has_room).then(|| scope.check_over().err()).flatten();
            let last = if has_room { items.len() } else { first };
            let at: Vec<_> = (first as u32..last as u32).collect();
            let end = AtomicUsize::new(usize::MAX);
            let paths = Paths::Items {
                list: ctx.path_node.as_ref(),
                len: items.len(),
                end: Some(&end),
            };
            let place = Place {
                base: with_field(&ctx, field),
                paths: Paths::Some {
                    of: &paths,
                    at: &at,
                },
                is_streamed: false,
            };
            let scope = place.scope();
            let rows = resolve_rows(items, Some(&at), place);
            let (mut column, rest) = rows.first(&env).await;
            let mut out = JsonWriter::with_capacity(column.out.len() + 2);
            out.raw("[");
            let mut sent = 0;
            for row in 0..at.len() {
                let mark = out.mark();
                if row > 0 {
                    out.raw(",");
                }
                let wrote = column.write(row, &mut out);
                if let Err(err) = wrote.and_then(|()| scope.check(&mut out).map_err(|err| *err)) {
                    out.rollback(mark);
                    end.store(first + row, Ordering::Relaxed);
                    failed = Some(Box::new(err));
                    break;
                }
                sent += 1;
            }
            out.raw("]");
            let mut errors = ItemErrors::new(&env, ctx.path_node.as_ref());
            if sent > 0 {
                let response = errors.response_of(scope.finish(out), first + sent);
                let Settled::Sent(sent) = due.settle(response) else {
                    return;
                };
                due = sent;
            }
            let told = tell(rest, |run| due.within(run)).await;
            due.complete(match failed {
                Some(err) => errors.at_end(*err),
                None => Vec::new(),
            });
            if let Some(told) = told {
                told.run().await;
            }
        }),
    )
}

/// A path, to find it among others.
#[cfg(feature = "incremental-delivery")]
fn place_of<'a>(path: Option<&QueryPathNode<'a>>) -> Vec<QueryPathSegment<'a>> {
    let mut place = Vec::new();
    if let Some(path) = path {
        path.for_each(|segment| place.push(*segment));
    }
    place
}

/// Gives a column, and goes on with those of its values that are not done.
#[cfg(feature = "incremental-delivery")]
#[cold]
#[inline(never)]
fn stay_cells<'a>(
    env: &'a QueryEnv,
    column: Column,
    kept: Rests<'a, usize>,
    paths: &'a Paths<'a>,
) -> BoxFuture<'a, Column> {
    let rest = async move {
        give(env, column).await;
        let mut later = Later::new(env, Siblings::Items);
        for (row, rest) in kept.into_all() {
            if !paths.is_gone(row) {
                later.add(rest);
            }
        }
        later.run().await;
        Column::default()
    };
    Box::pin(Counted::new(env, 0, rest))
}

/// Gives the text of a list, and goes on with what is left of its columns and with those
/// of its items that are not in the text. `None` if there is neither.
#[cfg(feature = "incremental-delivery")]
#[cold]
#[inline(never)]
fn stay_rows<'a>(
    ctx: &'a ContextSelectionSet<'a>,
    field: &'a Positioned<Field>,
    list: &mut ServerResult<Value>,
    (rows, stays): (BoxColumn<'a>, Option<Stays>),
    streamed: Option<Box<Streamed<'a>>>,
) -> Option<BoxFuture<'a, ()>> {
    if stays.is_none() && streamed.is_none() {
        return None;
    }
    let list = std::mem::take(list.as_mut().ok()?);
    let rest = stays.map(|stays| rows.rest(stays));
    let rest = async move {
        let mut later = Later::new(ctx.query_env, Siblings::Items);
        if let Some(rest) = rest {
            later.add(rest.any(ctx.query_env));
        }
        let due = stay_list(ctx, list, streamed.as_deref(), &mut later).await;
        if let (Some(streamed), Some(due)) = (streamed, due) {
            later.add_told(send_rows(ctx, field, streamed.all, streamed.initial, due));
        }
        poll_fn(|cx| later.poll(cx)).await;
    };
    Some(Box::pin(Counted::new(ctx.query_env, 0, rest)))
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
    /// See [`ask_guards`].
    inputs: Option<&'a str>,
    /// The objects, or the parts of them that have the field.
    objects: &'a [ObjectRef<'a>],
    distinct: Option<&'a Distinct>,
    /// The path of the field in each object.
    paths: Paths<'a>,
}

/// Asks the guards of a field for each object, and calls its resolver once with those
/// that it let through. The resolver is not given the others, and not called if there
/// are none. Each of these has the error of the guard at its own path.
///
/// A guard whose expression does not mention `self` says the same for all objects. It is
/// asked once, with the path of the first one, and each object has its error. One that comes
/// after a guard that is asked for each object is so as well, see [`Guards::split`].
async fn resolve_batch<'a>(batch: Batch<'a>, ctx: &'a Context<'a>) -> Column {
    let Batch {
        slot,
        planned,
        inputs,
        objects,
        paths,
        ..
    } = batch;
    let scope = WriteScope::new(ctx);
    let Some(first) = objects.first() else {
        return Column::default();
    };
    if scope.is_over() {
        return Column::default();
    }
    let (once, guards) = planned.guards.split();
    if !once.is_none()
        && let Err(err) = ask_guards(*first, slot, once, planned.takes, inputs, ctx).await
    {
        return all_failed(ctx, planned.nullable, without_path(err), paths);
    }
    // There is one place that calls the resolver with all of them, as each has room for it
    // in the frame of this.
    if !guards.is_none() {
        let mut asked = EachGuard {
            objects,
            slot,
            guards,
            takes: planned.takes,
            inputs,
            base: ctx,
            paths,
        };
        // None of them has a text.
        let mut kept = Rests::new();
        let mut asked = resolve_each(&mut asked, &scope, objects.len(), &mut kept).await;
        if scope.is_over() {
            return Column::default();
        }
        let is_allowed = |cell: &Cell| matches!(cell, Cell::Allowed);
        if !asked.cells.any().iter().all(is_allowed) {
            return resolve_allowed(batch, asked, ctx).await;
        }
    }
    call_batch(batch, None, ctx).await
}

/// The same once the guard refused some of the objects. `asked` has what it said of each.
#[cold]
fn resolve_allowed<'a>(
    batch: Batch<'a>,
    asked: Column,
    ctx: &'a Context<'a>,
) -> Pin<Box<dyn Future<Output = Column> + Send + 'a>> {
    Box::pin(async move {
        let Batch { planned, paths, .. } = batch;
        let (allowed, refused) = match allowed_of(asked, planned.nullable, ctx) {
            Some(both) => both,
            None => return Column::default(),
        };
        let call = pin_here!(call_batch(batch, Some(&allowed), ctx));
        let (mut column, rest) = if allowed.is_empty() {
            (Column::default(), None)
        } else {
            Staged::new(call).first(ctx.query_env).await
        };
        let mut picks = vec![NONE; paths.len()];
        for (row, at) in allowed.iter().enumerate() {
            picks[*at as usize] = column.pick(row);
        }
        for (at, err) in refused {
            picks[at as usize] = column.cells.len() as u32;
            column.cells.push(Cell::Error(err));
        }
        column.picks = Some(picks);
        match rest {
            Some(rest) => rest.goes_on(ctx.query_env, column).await,
            None => column,
        }
    })
}

/// Objects with the errors of their guards.
type Refused = Vec<(u32, Box<ServerError>)>;

/// The objects that the guard let through, and those it did not with their errors. One whose
/// field may be `null` has it reported here. `None` if the response is refused.
fn allowed_of(mut asked: Column, nullable: bool, ctx: &Context<'_>) -> Option<(Vec<u32>, Refused)> {
    let scope = WriteScope::new(ctx);
    let mut allowed = Vec::new();
    let mut refused = Vec::new();
    for (at, cell) in (0..).zip(asked.cells.any().drain(..)) {
        match cell {
            Cell::Allowed => allowed.push(at),
            Cell::Error(err) if nullable => {
                ctx.add_error(*err);
                if scope.is_over() {
                    return None;
                }
            }
            Cell::Error(err) => refused.push((at, err)),
            // It was not asked, which only is so once the response is refused.
            Cell::Null | Cell::Text(..) | Cell::Marked(_) | Cell::Kept(_) => {
                return None;
            }
        }
    }
    Some((allowed, refused))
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
        // Its guards were asked.
        inputs: _,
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
    let call = || first.batch(slot, objects, ctx);
    let call = if planned.takes {
        Call::holding(ctx, call)
    } else {
        call()
    };
    let values = match call.wait(ctx).await {
        Ok(values) => values,
        Err(err) => return failed(err),
    };
    let values = values.as_view();
    let values = match batch_values(ctx, &values, objects.len()) {
        Ok(values) => values,
        Err(err) => return failed(err),
    };
    let which = distinct.map(|distinct| &*distinct.which);
    let place = Place {
        base: ctx.clone(),
        paths,
        #[cfg(feature = "incremental-delivery")]
        is_streamed: planned.is_streamed,
    };
    resolve_rows(values, which, place).inside().await
}

/// The column of a field that has the same error in every object, which has no path. If
/// the field may be `null`, it is reported for each. Otherwise each object fails with it.
#[cold]
fn all_failed(ctx: &Context<'_>, nullable: bool, err: ServerError, paths: Paths<'_>) -> Column {
    if !nullable {
        return Column {
            cells: Cells::one(Cell::Error(Box::new(err))),
            picks: Some(vec![0; paths.len()]),
            ..Column::default()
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
    Column::default()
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

/// What a resolver returned for so many objects, one value for each.
pub(super) fn batch_values<'a>(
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
trait Each<'r>: Send + Sync {
    /// Writes a value if it is there already. Otherwise what was written is
    /// taken back.
    fn write_now(&mut self, at: usize, out: &mut JsonWriter) -> Wrote;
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
        let cell = Cell::text(from, column.mark());
        scope.check_kept(column).map(|()| cell).map_err(|_| Over)
    }
}

struct EachValue<'a> {
    items: Items<'a>,
    which: Option<&'a [u32]>,
    place: &'a Place<'a>,
    /// Whether an error in one of those so far turns it into `null`.
    nullable: bool,
}

impl<'a> Each<'a> for EachValue<'a> {
    fn write_now(&mut self, at: usize, out: &mut JsonWriter) -> Wrote {
        let view = self.items.at(item_of(self.which, at));
        self.nullable |= view.nullable;
        if let Kind::Null = view.kind {
            out.null();
            return Wrote::Done;
        }
        // Its text is not all of it.
        #[cfg(feature = "incremental-delivery")]
        if self.place.is_streamed {
            return Wrote::Waits;
        }
        let scope = self.place.scope();
        if write_leaf(&view, &scope, out) {
            return Wrote::Done;
        }
        let mut wrote = Wrote::Waits;
        self.place.paths.with(at, &mut |path| {
            wrote = write_inner(&view, &scope, Some(&path), self.place.base.item, out);
        });
        wrote
    }

    fn start(&self, at: usize) -> BoxValue<'a> {
        let (items, field) = (self.items, self.place.base.item);
        let index = item_of(self.which, at);
        let (ctx, told) = (self.place.context(at), self.place.told());
        Staged::new(pin(async move {
            let value = items.at(index);
            resolve_view(&value, &ctx, field, told)
                .await
                .map_err(|err| ctx.complete_error_path(err))
        }))
    }
}

/// Resolves values one by one, side by side.
async fn resolve_each<'r>(
    each: &mut dyn Each<'r>,
    scope: &WriteScope<'r>,
    len: usize,
    kept: &mut Rests<'r, usize>,
) -> Column {
    if scope.is_over() {
        return Column::default();
    }
    let mut out = JsonWriter::default();
    let mut cells = Cells::with_capacity(len);
    let mut waiting = Vec::new();
    for (at, number) in (0..len).zip(0u32..) {
        let from = out.apart();
        let cell = match each.write_now(at, &mut out) {
            Wrote::Done => Cell::text(from, out.mark()),
            Wrote::Failed(err) => Cell::Error(err),
            Wrote::Waits => {
                waiting.push(number);
                Cell::Null
            }
        };
        if !matches!(cell, Cell::Text(..) | Cell::Marked(_)) {
            out.rollback_apart(from);
        }
        let failed = matches!(cell, Cell::Error(_));
        cells.push(cell);
        if scope.check(&mut out).is_err() || (failed && scope.is_over()) {
            // Those that are missing are `null`.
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
        let len = waiting.len();
        let mut waiting = Waiting {
            each,
            cells: waiting,
            column: &mut column,
            scope,
            kept,
        };
        let level = SideBySide::new(scope.requested(), Siblings::Items, Order::Together);
        // Nobody asks for the values of a response that is refused.
        let (Ok(()) | Err(Over)) = resolve_all(level, scope.limits(), len, &mut waiting).await;
    }
    column
}

/// The response is refused already.
struct Over;

/// The values of a column that have to wait.
struct Waiting<'e, 'r> {
    each: &'e dyn Each<'r>,
    /// The cells that they go to.
    cells: Vec<u32>,
    column: &'e mut Column,
    scope: &'e WriteScope<'r>,
    /// What is left of some, each with its cell.
    kept: &'e mut Rests<'r, usize>,
}

impl<'r> Futures for Waiting<'_, 'r> {
    type Future = BoxValue<'r>;
    type Value = ServerResult<Value>;
    type Error = Over;

    fn begin(&mut self, at: usize) -> Result<Option<BoxValue<'r>>, Over> {
        Ok(Some(self.each.start(self.cells[at] as usize)))
    }

    fn take(&mut self, at: usize, value: ServerResult<Value>) -> Result<(), Over> {
        let (column, scope) = (&mut *self.column, self.scope);
        column.cells.any()[self.cells[at] as usize] = match value {
            Ok(value) => self.each.keep(value, &mut column.out, scope)?,
            Err(_) if scope.is_over() => return Err(Over),
            Err(err) => Cell::Error(Box::new(err)),
        };
        Ok(())
    }

    #[inline(always)]
    fn may_have_text(
        &self,
        waited: Waited<ServerResult<Value>>,
    ) -> Option<Waited<ServerResult<Value>>> {
        waited.may_have_text(self.scope.query_env)
    }

    fn keep(
        &mut self,
        at: usize,
        future: BoxValue<'r>,
        waited: Waited<ServerResult<Value>>,
    ) -> Result<Option<BoxValue<'r>>, Over> {
        let Some((text, stays)) = waited.text(self.scope.query_env) else {
            return Ok(Some(future));
        };
        self.kept.push(
            self.scope.query_env,
            self.cells[at] as usize,
            future.rest(stays),
        );
        self.take(at, text)?;
        Ok(None)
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
    fn write_now(&mut self, at: usize, out: &mut JsonWriter) -> Wrote {
        let scope = WriteScope::new(&self.base);
        // The others have no resolvers for many objects, and are not resolved here.
        let Some(object) = self.objects[at].as_rust() else {
            return Wrote::Waits;
        };
        match self.planned.source {
            Source::Now(slot) | Source::Nested(slot)
                if write_held::<OfRust>(object, self.planned, slot, &scope, out) =>
            {
                Wrote::Done
            }
            Source::Quick(slot) => {
                let mut wrote = Wrote::Waits;
                self.paths.with(at, &mut |path| {
                    let ctx = ContextBase {
                        path_node: Some(path),
                        ..self.base.clone()
                    };
                    wrote = match write_quick::<OfRust>(
                        object,
                        self.planned,
                        slot,
                        &scope,
                        &ctx,
                        out,
                    ) {
                        Ok(()) => Wrote::Done,
                        Err(err) => Wrote::Failed(err),
                    };
                });
                wrote
            }
            _ => Wrote::Waits,
        }
    }

    fn start(&self, at: usize) -> BoxValue<'r> {
        let ctx = ContextBase {
            path_node: Some(self.paths.at(at)),
            ..self.base.clone()
        };
        #[cfg_attr(not(feature = "incremental-delivery"), expect(unused_mut))]
        let mut future = resolve_field(self.objects[at], self.planned, self.way, ctx).inside();
        #[cfg(feature = "incremental-delivery")]
        let size = size_of_val(&*future.as_mut());
        let value = async move { future.await.map(Option::unwrap_or_default) };
        #[cfg(feature = "incremental-delivery")]
        let value = Counted::if_any_stays(self.base.query_env, size, value);
        Staged::new(pin(value))
    }
}

/// The guards of a field, asked for each object on its own.
struct EachGuard<'r> {
    objects: &'r [ObjectRef<'r>],
    slot: u16,
    guards: Guards,
    /// See [`PlannedField::takes`].
    takes: bool,
    inputs: Option<&'r str>,
    base: &'r Context<'r>,
    paths: Paths<'r>,
}

impl<'r> Each<'r> for EachGuard<'r> {
    fn write_now(&mut self, _at: usize, _out: &mut JsonWriter) -> Wrote {
        Wrote::Waits
    }

    /// There is only a value if the guards let the object through.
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
        let (guards, takes, inputs) = (self.guards, self.takes, self.inputs);
        let ctx = ContextBase {
            path_node: Some(self.paths.at(at)),
            ..self.base.clone()
        };
        Staged::new(pin(async move {
            match ask_guards(object, slot, guards, takes, inputs, &ctx).await {
                Ok(()) => Ok(Value::Null),
                Err(err) => Err(ctx.complete_error_path(err)),
            }
        }))
    }
}

/// What there is for each of the objects while something of them is left: it, its row, its
/// path, and which one it is.
#[cfg(feature = "incremental-delivery")]
const ROW: usize = size_of::<(ObjectRef<'_>, Cell, QueryPathNode<'_>, usize)>();

/// Resolves objects of one type field by field: each field for all of them at
/// once, and then their text.
async fn resolve_objects<'a>(
    objects: &'a [ObjectRef<'a>],
    rows: Rows,
    picks: Option<Vec<u32>>,
    place: &'a Place<'a>,
    // A group of fields of the objects has a plan of its own. This is a type for each, so that all of
    // it is in the one future that waits for it.
    plan: impl FnOnce(&WriteScope<'_>, &'a SelectionSet, &ObjectRef<'a>) -> ServerResult<&'a Plan>,
) -> Column {
    let Some(first) = objects.first() else {
        return Column::default();
    };
    let scope = place.scope();
    let selection_set = &place.base.item.node.selection_set.node;
    let plan = match plan(&scope, selection_set, first) {
        Ok(plan) => plan,
        Err(err) => {
            let column = Column {
                cells: Cells::one(Cell::Error(Box::new(place.error(0, err)))),
                ..Column::default()
            };
            let all = vec![0; place.paths.len()];
            return column.with_nulls(Some(all), rows.nullable, place);
        }
    };
    // What is left of their columns takes memory before the groups do.
    #[cfg(feature = "incremental-delivery")]
    let of_rows = scope.hold_rows(plan, objects.len(), ROW);
    let way = Way {
        type_name: &plan.type_name,
        hooks: false,
        closed: false,
    };
    let serial = first.is_serial();
    let mut objects_at = InRows {
        paths: place.paths,
        rows: &rows,
        first: place.paths.at(rows.row(0)),
        all: OnceLock::new(),
        #[cfg(feature = "incremental-delivery")]
        failed: OnceLock::new(),
    };
    let others: Vec<_> = plan
        .fields
        .iter()
        .filter(|planned| !is_beside(planned, serial))
        .collect();
    // A column takes memory for each row. The keys of all the values are known to be in the
    // response, so they are noted before there is any, or a table of the objects: these are
    // never made for a response that is too long with the keys alone.
    let keys: usize = others.iter().map(|planned| planned.key.json_len()).sum();
    let keys = keys.saturating_mul(objects.len());
    if scope.add_bytes(keys).is_err() {
        return Column::default();
    }
    let distinct = Distinct::of(objects);
    let order = if serial {
        Order::InTurn
    } else {
        Order::Together
    };
    // What the columns are made of is gone after this, and so is its place in the future.
    let (columns, mut kept) = {
        let mut columns = Columns {
            objects,
            distinct: distinct.as_ref(),
            way,
            base: &place.base,
            objects_at: &objects_at,
            fields: &others,
            columns: others.iter().map(|_| Column::default()).collect(),
            kept: Rests::new(),
        };
        // Each may be the future of a resolver, for one of a lot of lists.
        let level = SideBySide::new(scope.requested(), Siblings::Fields, order);
        let Ok(()) = resolve_all(level, scope.limits(), others.len(), &mut columns).await;
        (columns.columns, columns.kept)
    };
    // Nothing waits for these any more, unless something is left of a column and has them.
    if kept.is_empty() {
        kept.end();
        objects_at.all = OnceLock::new();
        kept = Rests::new();
    }
    let ended = OfObjects {
        objects,
        plan,
        way,
        objects_at: &objects_at,
        place,
        #[cfg(feature = "incremental-delivery")]
        of_rows,
    }
    .write(columns, kept, keys, picks);
    match ended {
        Ok(column) => column,
        Err(rest) => rest.await,
    }
}

/// Adds the groups of fields that some of the objects have, and what resolves them. One with
/// a field that is resolved for many objects at once is, too. Any other is done for each
/// object as soon as it is there.
#[cfg(feature = "incremental-delivery")]
fn add_groups<'a>(
    objects: &'a [ObjectRef<'a>],
    left: Vec<usize>,
    rows: &'a Rows,
    place: &'a Place<'a>,
    groups: &'a [Group],
    later: &mut Later<'a>,
) {
    let env = place.base.query_env;
    let mut dues: Vec<Vec<DueGroup<'a>>> = groups.iter().map(|_| Vec::new()).collect();
    for object in &left {
        place.paths.with(rows.row(*object), &mut |path| {
            let of_object = outbox::add_groups(env, Some(&path), groups);
            for (due, dues) in of_object.into_iter().zip(&mut dues) {
                dues.push(due);
            }
        });
    }
    let count = groups.iter().map(|group| match group.plan.batches {
        true => 1,
        false => left.len(),
    });
    let count = count.sum();
    let parts = groups.iter().zip(dues).flat_map(move |(group, dues)| {
        let (left, plan) = (left.clone(), &group.plan);
        let (together, each) = if plan.batches {
            let together = resolve_together(objects, left, dues, rows, place, plan);
            (Some(together), None)
        } else {
            let each = left.into_iter().zip(dues).map(move |(object, due)| {
                let row = rows.row(object);
                Told::part(
                    env,
                    pin(async move {
                        let ctx = place.context(row);
                        match objects[object] {
                            ObjectRef::Rust(object) => {
                                resolve_group::<OfRust>(&ctx, object, plan, due).await;
                            }
                            #[cfg(feature = "dynamic-schema")]
                            ObjectRef::Named(object) => {
                                resolve_group::<OfNames>(&ctx, object, plan, due).await;
                            }
                        }
                    }),
                )
            });
            (None, Some(each))
        };
        together.into_iter().chain(each.into_iter().flatten())
    });
    later.add_parts(count, parts);
}

/// Resolves a group of fields of many objects together. Each is done on its own.
#[cfg(feature = "incremental-delivery")]
fn resolve_together<'a>(
    objects: &'a [ObjectRef<'a>],
    left: Vec<usize>,
    dues: Vec<DueGroup<'a>>,
    rows: &'a Rows,
    place: &'a Place<'a>,
    plan: &'a Plan,
) -> Told<'a> {
    Told::part(
        place.base.query_env,
        pin(async move {
            let env = place.base.query_env.part();
            let objects: Vec<_> = left.iter().map(|at| objects[*at]).collect();
            let at: Vec<_> = left.iter().map(|at| rows.row(*at) as u32).collect();
            let place = Place {
                base: ContextBase {
                    query_env: &env,
                    ..place.base.clone()
                },
                paths: Paths::Some {
                    of: &place.paths,
                    at: &at,
                },
                is_streamed: false,
            };
            let all = Rows {
                some: None,
                nullable: false,
            };
            let column = resolve_objects(&objects, all, None, &place, |_, _, _| Ok(plan));
            let column: BoxColumn<'_> = Staged::new(Box::pin(column));
            if let Some(told) = finish_together(column, dues, &place).await {
                told.run().await;
            }
        }),
    )
}

/// Gives what a group came to in each of the objects, and what is left of it. This is not on
/// the stack any more below that.
#[cfg(feature = "incremental-delivery")]
async fn finish_together<P>(
    column: Staged<P>,
    dues: Vec<DueGroup<'_>>,
    place: &Place<'_>,
) -> Option<Announced<P>>
where
    P: Future<Output = Column> + Unpin,
{
    let env = place.base.query_env;
    let Some((mut texts, rest)) = while_wanted(&dues, column.first(env)).await else {
        for due in dues {
            due.finish(Response::default());
        }
        return None;
    };
    let scope = place.scope();
    let mut uncounted = 0;
    let values = (0..dues.len()).map(|at| {
        let mut out = JsonWriter::default();
        let written = texts.write(at, &mut out);
        let written = written.and_then(|()| scope.finish(out));
        let mut value = written.inspect_err(|err| env.note_failure(err))?;
        uncounted += value.take_uncharged();
        Ok(value)
    });
    let values: Vec<ServerResult<Value>> = values.collect();
    // The limits are for all of them.
    let mut whole = Response::new(Value::List(Vec::new()));
    env.finish(&mut whole, uncounted);
    if whole.data.is_null() {
        for due in dues {
            due.finish(Response::from_errors(whole.errors.clone()));
        }
        return None;
    }
    let told = tell(rest, |run| within_groups(&dues, run)).await;
    let ErrorsOf { each, mut others } = errors_of(&place.paths, whole.errors);
    for ((value, due), mut errors) in values.into_iter().zip(dues).zip(each) {
        // They go to the client with the first that it gets anything of.
        if !others.is_empty() && due.is_wanted() {
            errors.append(&mut others);
        }
        let value = value.map_err(|err| errors.push(err));
        let mut response = Response::new(value.unwrap_or_default());
        response.errors = errors;
        due.finish(response);
    }
    told
}

/// The errors of some objects that were resolved together.
#[cfg(feature = "incremental-delivery")]
struct ErrorsOf {
    each: Vec<Vec<ServerError>>,
    /// A resolver can add an error with no path, or with any other.
    others: Vec<ServerError>,
}

#[cfg(feature = "incremental-delivery")]
fn errors_of(paths: &Paths<'_>, errors: Vec<ServerError>) -> ErrorsOf {
    let mut each: Vec<_> = (0..paths.len()).map(|_| Vec::new()).collect();
    let mut others = Vec::new();
    if errors.is_empty() {
        return ErrorsOf { each, others };
    }
    let mut places = HashMap::with_capacity_and_hasher(paths.len(), Default::default());
    let mut depth = 0;
    for row in 0..paths.len() {
        let place = place_of(Some(&paths.at(row)));
        depth = place.len();
        places.insert(place, row);
    }
    for err in errors {
        let place = err.path().iter().take(depth).map(|segment| match segment {
            PathSegment::Field(name) => QueryPathSegment::Name(name),
            PathSegment::Index(index) => QueryPathSegment::Index(*index),
        });
        let row = places.get(&place.collect::<Vec<_>>());
        match row.and_then(|row| each.get_mut(*row)) {
            Some(errors) => errors.push(err),
            None => others.push(err),
        }
    }
    ErrorsOf { each, others }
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

/// Objects whose columns are there.
struct OfObjects<'a, 'r> {
    objects: &'a [ObjectRef<'a>],
    plan: &'a Plan,
    way: Way<'a>,
    objects_at: &'a InRows<'r>,
    place: &'a Place<'a>,
    /// Counted for the objects and their groups until the paths of the objects are looked at.
    #[cfg(feature = "incremental-delivery")]
    of_rows: Option<HeldMemory<'a>>,
}

impl<'a, 'r: 'a> OfObjects<'a, 'r> {
    /// Writes the objects. That is all for most. For others there is a future: it resolves
    /// the fields that are late, and if something is left of a field, or if the objects have
    /// parts, it gives the column and goes on with those.
    // Apart, as the frame of `resolve_objects` is on the stack below all that is in them.
    #[inline(never)]
    fn write(
        self,
        mut columns: Vec<Column>,
        kept_columns: Rests<'a>,
        keys: usize,
        picks: Option<Vec<u32>>,
    ) -> Result<Column, Pin<Box<dyn Future<Output = Column> + Send + 'a>>> {
        let scope = self.place.scope();
        let written = Written {
            objects: self.objects,
            plan: self.plan,
            serial: self.objects.first().is_some_and(|first| first.is_serial()),
            scope: &scope,
        };
        let mut out = JsonWriter::default();
        out.add_charged(keys);
        let mut cells = Cells::with_capacity(self.objects.len());
        let mut late = Vec::new();
        let texts = (&mut out, &mut cells, &mut late);
        let (base, objects_at) = (&self.place.base, self.objects_at);
        if written
            .write_all(&mut columns, base, objects_at, texts)
            .is_err()
        {
            return Ok(Column::default());
        }
        let mut column = Column { out, cells, picks };
        let is_done = late.is_empty() && kept_columns.is_empty();
        #[cfg(feature = "incremental-delivery")]
        let is_done = is_done && (self.plan.groups().is_empty() || !may_have_text(base.query_env));
        if is_done {
            objects_at.end(&mut column, self.place);
            return Ok(column);
        }
        Err(self.go_on(late, column, kept_columns))
    }

    #[cold]
    fn go_on(
        #[cfg_attr(not(feature = "incremental-delivery"), expect(unused_mut))] mut self,
        late: Vec<LateField<'a>>,
        mut column: Column,
        kept_columns: Rests<'a>,
    ) -> Pin<Box<dyn Future<Output = Column> + Send + 'a>> {
        #[cfg(feature = "incremental-delivery")]
        let env = self.place.base.query_env;
        let rest = async move {
            let mut kept = Rests::new();
            if !late.is_empty() {
                self.resolve_late(late, &mut column, &mut kept).await;
            }
            self.objects_at.end(&mut column, self.place);
            #[cfg(feature = "incremental-delivery")]
            if may_have_text(self.place.base.query_env)
                && !(kept_columns.is_empty() && kept.is_empty() && self.plan.groups().is_empty())
            {
                let of_rows = self.of_rows.take();
                return self.stay(column, kept_columns, kept, of_rows).await;
            }
            #[cfg(not(feature = "incremental-delivery"))]
            kept_columns.end();
            column
        };
        #[cfg(feature = "incremental-delivery")]
        let rest = Counted::if_any_stays(env, 0, rest);
        Box::pin(rest)
    }

    /// Resolves such fields. An error in one is the object's.
    async fn resolve_late(
        &self,
        late: Vec<LateField<'a>>,
        column: &mut Column,
        kept: &mut Rests<'a, usize>,
    ) {
        let base = &self.place.base;
        let scope = WriteScope::new(base);
        let len = late.len();
        let mut fields = Late {
            objects: self.objects,
            way: self.way,
            base,
            objects_at: self.objects_at,
            fields: late,
            out: &mut column.out,
            errors: Vec::new(),
            kept,
        };
        let level = SideBySide::new(scope.requested(), Siblings::Items, Order::Together);
        if let Err(Over) = resolve_all(level, scope.limits(), len, &mut fields).await {
            return;
        }
        // An object has the error of the first of its fields, not that of the first to end.
        let Late {
            fields, mut errors, ..
        } = fields;
        errors.sort_unstable_by_key(|(at, _)| *at);
        for (at, err) in errors {
            let cell = &mut column.cells.any()[fields[at].at];
            if !matches!(cell, Cell::Error(_)) {
                *cell = Cell::Error(err);
            }
        }
    }

    /// Gives the column, and goes on with the parts of the objects, and with what is left of
    /// their columns and of the fields that were late.
    #[cfg(feature = "incremental-delivery")]
    async fn stay(
        &self,
        column: Column,
        kept_columns: Rests<'a>,
        kept: Rests<'a, usize>,
        of_rows: Option<HeldMemory<'a>>,
    ) -> Column {
        let Self {
            objects,
            plan,
            objects_at,
            place,
            ..
        } = *self;
        let env = place.base.query_env;
        let left = (0..objects.len()).filter(|at| !objects_at.is_gone(*at));
        let left: Vec<_> = left.collect();
        // What has the first of them has room for some more.
        let mut memory = objects.len().saturating_add(3).saturating_mul(ROW);
        let mut at_end = Reserved::new(env.meter(), &env.limits);
        for object in &left {
            place.paths.with(objects_at.rows.row(*object), &mut |path| {
                let (labels, groups) = (plan.labels(), plan.groups());
                memory += note_told(env, &mut at_end, Some(&path), labels, groups);
            });
        }
        let _memory = env.requested().hold_all(memory);
        drop(of_rows);
        give(env, column).await;
        let mut later = Later::new(env, Siblings::Items);
        let (rows, groups) = (objects_at.rows, plan.groups());
        add_groups(objects, left, rows, place, groups, &mut later);
        kept_columns
            .into_all()
            .for_each(|((), rest)| later.add(rest));
        for (at, rest) in kept.into_all() {
            if !objects_at.is_gone(at) {
                later.add(rest);
            }
        }
        later.run().await;
        Column::default()
    }
}

/// Such fields while they are resolved.
struct Late<'e, 'r> {
    objects: &'r [ObjectRef<'r>],
    way: Way<'r>,
    base: &'r ContextBase<'r, &'r Positioned<Field>>,
    objects_at: &'r dyn ObjectPaths,
    fields: Vec<LateField<'r>>,
    out: &'e mut JsonWriter,
    /// Those of some of the fields.
    errors: Vec<(usize, Box<ServerError>)>,
    /// What is left of some, each with its cell.
    kept: &'e mut Rests<'r, usize>,
}

impl<'r> Futures for Late<'_, 'r> {
    type Future = FieldFuture<'r>;
    type Value = ServerResult<Option<Value>>;
    type Error = Over;

    fn begin(&mut self, at: usize) -> Result<Option<FieldFuture<'r>>, Over> {
        let LateField { at, planned, .. } = self.fields[at];
        let ctx = field_context(self.base, self.objects_at.at(at), planned);
        Ok(Some(resolve_field(
            self.objects[at],
            planned,
            self.way,
            ctx,
        )))
    }

    fn take(&mut self, at: usize, value: ServerResult<Option<Value>>) -> Result<(), Over> {
        let scope = WriteScope::new(self.base);
        match value {
            Ok(value) => {
                let hole = self.fields[at].hole;
                self.out.fill(hole, value.unwrap_or_default());
                scope.check(self.out).map_err(|_| Over)
            }
            Err(_) if scope.is_over() => Err(Over),
            Err(err) => {
                self.errors.push((at, Box::new(err)));
                Ok(())
            }
        }
    }

    #[inline(always)]
    fn may_have_text(
        &self,
        waited: Waited<ServerResult<Option<Value>>>,
    ) -> Option<Waited<ServerResult<Option<Value>>>> {
        waited.may_have_text(self.base.query_env)
    }

    fn keep(
        &mut self,
        at: usize,
        future: FieldFuture<'r>,
        waited: Waited<ServerResult<Option<Value>>>,
    ) -> Result<Option<FieldFuture<'r>>, Over> {
        let Some((text, stays)) = waited.text(self.base.query_env) else {
            return Ok(Some(future));
        };
        self.kept
            .push(self.base.query_env, self.fields[at].at, future.rest(stays));
        self.take(at, text)?;
        Ok(None)
    }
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

/// The fields that objects do not simply hold. Each is resolved for all of them at once.
struct Columns<'r> {
    objects: &'r [ObjectRef<'r>],
    distinct: Option<&'r Distinct>,
    way: Way<'r>,
    base: &'r ContextBase<'r, &'r Positioned<Field>>,
    objects_at: &'r dyn ObjectPaths,
    fields: &'r [&'r PlannedField],
    /// Those that are done.
    columns: Vec<Column>,
    /// What is left of some.
    kept: Rests<'r>,
}

impl<'r> Futures for Columns<'r> {
    type Future = BoxColumn<'r>;
    type Value = Column;
    /// Each has the errors of its field.
    type Error = Infallible;

    fn begin(&mut self, at: usize) -> Result<Option<BoxColumn<'r>>, Infallible> {
        let (objects, distinct, way) = (self.objects, self.distinct, self.way);
        let planned = self.fields[at];
        let paths = Paths::Field {
            objects: self.objects_at,
            name: &planned.field.node.response_key().node,
            len: objects.len(),
        };
        let ctx = ContextBase {
            path_node: paths.first(),
            ..with_field(self.base, &planned.field)
        };
        Ok(Some(Staged::new(Box::pin(async move {
            if let Source::Batch(slot) = planned.source {
                // Objects of a type that cannot be told apart from others at run
                // time are resolved one by one.
                let parts: Option<Vec<_>> = (!planned.parts.is_empty()).then(|| {
                    let parts = objects.iter().map(|object| any_part_of(*object, planned));
                    parts.collect::<Option<_>>().unwrap_or_default()
                });
                let given = parts.as_deref().unwrap_or(objects);
                if given.len() == objects.len()
                    && given.iter().all(|object| object.as_any().is_some())
                {
                    let batch = Batch {
                        slot,
                        planned,
                        inputs: way.guarded_inputs(planned),
                        objects: given,
                        distinct,
                        paths,
                    };
                    return resolve_batch(batch, &ctx).await;
                }
            }
            let mut kept = Rests::new();
            let mut each = EachField {
                objects,
                planned,
                way,
                base: ctx.clone(),
                paths,
            };
            let scope = WriteScope::new(&ctx);
            let column = resolve_each(&mut each, &scope, paths.len(), &mut kept).await;
            #[cfg(feature = "incremental-delivery")]
            if !kept.is_empty() {
                return stay_cells(ctx.query_env, column, kept, &paths).await;
            }
            column
        }))))
    }

    fn take(&mut self, at: usize, column: Column) -> Result<(), Infallible> {
        self.columns[at] = column;
        Ok(())
    }

    #[inline(always)]
    fn may_have_text(&self, waited: Waited<Column>) -> Option<Waited<Column>> {
        waited.may_have_text(self.base.query_env)
    }

    fn keep(
        &mut self,
        at: usize,
        future: BoxColumn<'r>,
        waited: Waited<Column>,
    ) -> Result<Option<BoxColumn<'r>>, Infallible> {
        let Some((text, stays)) = waited.text(self.base.query_env) else {
            return Ok(Some(future));
        };
        self.kept.push(self.base.query_env, (), future.rest(stays));
        self.take(at, text)?;
        Ok(None)
    }
}

/// The objects that are written one after the other, and what is the same for them.
struct Written<'r, 'o, 's> {
    objects: &'r [ObjectRef<'o>],
    plan: &'r Plan,
    serial: bool,
    scope: &'s WriteScope<'s>,
}

impl<'r> Written<'r, '_, '_> {
    /// Writes each of the objects. Fails once the response is refused.
    fn write_all(
        &self,
        columns: &mut [Column],
        base: &ContextBase<'_, &Positioned<Field>>,
        objects_at: &InRows<'_>,
        (out, cells, late): (&mut JsonWriter, &mut Cells, &mut Vec<LateField<'r>>),
    ) -> Result<(), Over> {
        let mut room = Room::new(0, self.objects.len());
        for at in 0..self.objects.len() {
            room.make(out, at, self.scope).map_err(|_| Over)?;
            let from = out.apart();
            let late_before = late.len();
            let mut wait = |planned, hole| late.push(LateField { at, planned, hole });
            cells.push(match self.write(at, columns, out, &mut wait) {
                Ok(()) => Cell::text(from, out.mark()),
                Err(err) => {
                    // The places of its late fields go with its text. The next
                    // object may get places with the same numbers.
                    out.rollback_apart(from);
                    late.truncate(late_before);
                    let (planned, err) = *err;
                    // One of the whole column has no path yet.
                    let ctx = field_context(base, objects_at.at(at), planned);
                    Cell::Error(Box::new(ctx.complete_error_path(err)))
                }
            });
            self.scope.check(out).map_err(|_| Over)?;
        }
        note_size(self.plan, out.len() / self.objects.len() + 1);
        Ok(())
    }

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
                    let object = self.objects[at].as_rust();
                    if !object.is_some_and(|object| {
                        write_held::<OfRust>(object, planned, slot, self.scope, out)
                    }) {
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
