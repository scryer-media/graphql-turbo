use std::{
    collections::{HashMap, hash_map::Entry},
    future::{Future, poll_fn},
    pin::Pin,
    task::{Context as TaskContext, Poll},
};

use graphql_turbo_value::Mark;
use rustc_hash::FxBuildHasher;

use super::{
    BoxFieldResult, ContainerType, GenericContainer, WriteScope,
    container::{begin_field, note_entity_field, note_size},
    turns::Turns,
};
use crate::{
    Context, ContextBase, ContextSelectionSet, ErrorCode, JsonWriter, MadeLate, MakeOutput,
    OutputType, Positioned, QueryPathNode, QueryPathSegment, ServerError, ServerResult, Value,
    parser::types::{
        Field,
        plan::{Plan, PlannedField, Source},
    },
};

/// A boxed future of a whole column.
#[doc(hidden)]
pub type BoxColumn<'a> = Pin<Box<dyn Future<Output = ServerResult<Column>> + Send + 'a>>;

type BoxValue<'a> = Pin<Box<dyn Future<Output = ServerResult<Value>> + Send + 'a>>;

/// Stands for `null` where a row says which value it has.
const NONE: u32 = u32::MAX;

/// The values one field has in many rows, to be resolved together.
///
/// Rows may share a value, which is then resolved and written once.
#[doc(hidden)]
pub struct Rows<'a, T: ?Sized> {
    values: Vec<&'a T>,
    /// The first row each value is in, whose path it is resolved with.
    first: Vec<u32>,
    /// Which value each row has.
    picks: Vec<u32>,
    /// Whether an error in a value turns it into `null`.
    nullable: bool,
    place: Place<'a>,
}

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

impl<'a, T: ?Sized> Rows<'a, T> {
    fn new(values: Vec<&'a T>, place: Place<'a>) -> Self {
        let all = 0..values.len() as u32;
        Self {
            first: all.clone().collect(),
            picks: all.collect(),
            values,
            nullable: false,
            place,
        }
    }

    /// The same rows with what is inside their values.
    pub(crate) fn map<U: ?Sized>(self, inner: impl Fn(&'a T) -> &'a U) -> Rows<'a, U> {
        Rows {
            values: self.values.into_iter().map(inner).collect(),
            first: self.first,
            picks: self.picks,
            nullable: self.nullable,
            place: self.place,
        }
    }

    /// The same rows, those without a value `null`.
    pub(crate) fn some<U: ?Sized>(self, inner: impl Fn(&'a T) -> Option<&'a U>) -> Rows<'a, U> {
        self.pick_again(|value, next| inner(value).map(|value| (next, value)))
    }

    /// The same rows, with values at one address made one.
    pub(crate) fn shared<U: ?Sized>(self, inner: impl Fn(&'a T) -> &'a U) -> Rows<'a, U> {
        let mut seen = HashMap::with_capacity_and_hasher(self.values.len(), FxBuildHasher);
        let nullable = self.nullable;
        let mut rows = self.pick_again(|value, next| {
            let value = inner(value);
            let at = match seen.entry(std::ptr::from_ref(value).cast::<()>() as usize) {
                Entry::Occupied(entry) => *entry.get(),
                Entry::Vacant(entry) => *entry.insert(next),
            };
            Some((at, value))
        });
        rows.nullable = nullable;
        rows
    }

    /// Goes over the values. `pick` is told which number a new value would get,
    /// and says which one it is.
    fn pick_again<U: ?Sized>(
        self,
        mut pick: impl FnMut(&'a T, u32) -> Option<(u32, &'a U)>,
    ) -> Rows<'a, U> {
        let mut values = Vec::with_capacity(self.values.len());
        let mut first = Vec::with_capacity(self.values.len());
        let mut now = Vec::with_capacity(self.values.len());
        for (value, row) in self.values.into_iter().zip(self.first) {
            let next = values.len() as u32;
            now.push(match pick(value, next) {
                Some((at, value)) => {
                    if at == next {
                        values.push(value);
                        first.push(row);
                    }
                    at
                }
                None => NONE,
            });
        }
        let mut picks = self.picks;
        for pick in &mut picks {
            // `NONE` is not in there.
            *pick = now.get(*pick as usize).copied().unwrap_or(NONE);
        }
        Rows {
            values,
            first,
            picks,
            nullable: true,
            place: self.place,
        }
    }

    /// Resolves the values one by one, side by side: what types do that have no
    /// fields to resolve for many objects at once.
    #[doc(hidden)]
    pub fn resolve_each(self) -> BoxColumn<'a>
    where
        T: OutputType,
    {
        let Self {
            values,
            first,
            picks,
            nullable,
            place,
        } = self;
        let each = EachValue {
            values,
            first,
            place,
        };
        Box::pin(async move {
            let len = each.values.len();
            let column = resolve_each(&each, len, 0).await;
            Ok(column.with_picks(picks, nullable, &each.place))
        })
    }

    /// Resolves objects with the fields that are the same for all of them side
    /// by side.
    #[doc(hidden)]
    pub fn resolve_objects(self) -> BoxColumn<'a>
    where
        T: ContainerType,
    {
        let Self {
            values,
            first,
            picks,
            nullable,
            place,
        } = self;
        if values.is_empty() {
            let column = Column::default().with_picks(picks, nullable, &place);
            return Box::pin(std::future::ready(Ok(column)));
        }
        Box::pin(resolve_objects(
            Box::new(Objects(values)),
            first,
            picks,
            nullable,
            place,
        ))
    }
}

/// Resolves values that are made when they are written. Here they have to be
/// there at once, so all of them are made first.
pub(crate) fn resolve_made_rows<'a, M: MakeOutput>(rows: Rows<'a, MadeLate<M>>) -> BoxColumn<'a> {
    let Rows {
        values,
        first,
        picks,
        nullable,
        place,
    } = rows;
    Box::pin(async move {
        let made: Vec<_> = values.into_iter().map(|value| value.0.make()).collect();
        M::Output::resolve_rows(Rows {
            values: made.iter().collect(),
            first,
            picks,
            nullable,
            place,
        })
        .await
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
#[doc(hidden)]
#[derive(Default)]
pub struct Column {
    out: JsonWriter,
    cells: Vec<Cell>,
    picks: Vec<u32>,
}

impl Column {
    /// Says which value each row has, and makes errors `null` if they may be.
    fn with_picks(mut self, picks: Vec<u32>, nullable: bool, place: &Place<'_>) -> Self {
        if nullable {
            for cell in &mut self.cells {
                if let Cell::Error(_) = cell
                    && let Cell::Error(err) = std::mem::replace(cell, Cell::Null)
                {
                    place.base.add_error(*err);
                }
            }
        }
        self.picks = picks;
        self
    }

    /// Writes the value of a row. An error is the caller's to report.
    fn write(&self, row: usize, out: &mut JsonWriter) -> ServerResult<()> {
        let Some(cell) = self.cells.get(self.picks[row] as usize) else {
            out.null();
            return Ok(());
        };
        match cell {
            Cell::Text(from, to) => out.copy(&self.out, *from, *to),
            Cell::Value(value) => out.copy_value(value),
            Cell::Null => out.null(),
            Cell::Error(err) => return Err((**err).clone()),
        }
        Ok(())
    }

    /// The column as a list, one item for each row.
    fn into_list(self) -> ServerResult<Value> {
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
            return Ok(out.finish());
        }
        let mut out = JsonWriter::with_capacity(self.out.len() + 2);
        out.raw("[");
        for row in 0..self.picks.len() {
            if row > 0 {
                out.raw(",");
            }
            self.write(row, &mut out)?;
        }
        out.raw("]");
        Ok(out.finish())
    }
}

/// Resolves the items of a list together.
#[doc(hidden)]
pub fn resolve_list_rows<'a, T: OutputType + 'a>(
    ctx: &'a ContextSelectionSet<'a>,
    field: &'a Positioned<Field>,
    items: Vec<T>,
) -> BoxValue<'a> {
    Box::pin(async move {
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
        T::resolve_rows(Rows::new(items.iter().collect(), place))
            .await?
            .into_list()
    })
}

/// Whether the query selects a field of an object that has a batch resolver.
#[doc(hidden)]
pub fn selects_batch<T: ContainerType>(
    object: &T,
    scope: WriteScope<'_>,
    field: &Positioned<Field>,
) -> bool {
    scope
        .plan(&field.node.selection_set.node, &GenericContainer(object))
        .is_ok_and(|plan| plan.batches)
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

/// Resolves what a `#[graphql(batch)]` resolver returned: one value for each
/// object it was called with. The derive macros call it.
#[doc(hidden)]
pub async fn resolve_batch_values<V: OutputType>(
    ctx: &Context<'_>,
    paths: &[QueryPathNode<'_>],
    values: Vec<V>,
) -> ServerResult<Column> {
    check_batch_len(ctx, values.len(), paths.len())?;
    let place = Place {
        base: ctx.clone(),
        paths,
    };
    V::resolve_rows(Rows::new(values.iter().collect(), place)).await
}

/// What a `#[graphql(batch)]` resolver gives when its guard refuses a field that
/// may be null: `null` for each object. The guard is asked once for all of them,
/// so there is one error, at the first one's path. The derive macros call it.
#[doc(hidden)]
pub fn null_batch_values(
    ctx: &Context<'_>,
    paths: &[QueryPathNode<'_>],
    err: ServerError,
) -> Column {
    let ctx = ContextBase {
        path_node: paths.first().copied().or(ctx.path_node),
        ..ctx.clone()
    };
    ctx.add_error(ctx.set_error_path(err));
    Column {
        out: JsonWriter::default(),
        cells: vec![Cell::Null],
        picks: vec![0; paths.len()],
    }
}

/// Resolves the value a `#[graphql(batch)]` resolver returned for one object.
/// The derive macros call it.
#[doc(hidden)]
pub fn single_batch_value<V>(ctx: &Context<'_>, mut values: Vec<V>) -> ServerResult<V> {
    check_batch_len(ctx, values.len(), 1)?;
    Ok(values.remove(0))
}

fn check_batch_len(ctx: &Context<'_>, values: usize, objects: usize) -> ServerResult<()> {
    if values == objects {
        return Ok(());
    }
    Err(ServerError::coded(
        ErrorCode::InternalServerError,
        format!("The resolver returned {values} values for {objects} objects."),
        Some(ctx.item.pos),
    ))
}

/// Many values that are resolved one by one.
trait Each<'r>: Sync {
    /// Writes a value if it is there already. Otherwise what was written is
    /// taken back.
    fn write_now(&self, at: usize, out: &mut JsonWriter) -> bool;
    fn start(&self, at: usize) -> BoxValue<'r>;
}

struct EachValue<'a, T: ?Sized> {
    values: Vec<&'a T>,
    first: Vec<u32>,
    place: Place<'a>,
}

impl<'a, T: OutputType + ?Sized> Each<'a> for EachValue<'a, T> {
    fn write_now(&self, at: usize, out: &mut JsonWriter) -> bool {
        self.values[at].write_now(self.place.scope(), self.place.base.item, out)
    }

    fn start(&self, at: usize) -> BoxValue<'a> {
        let (value, field) = (self.values[at], self.place.base.item);
        let ctx = self.place.context(self.first[at]);
        Box::pin(async move {
            OutputType::resolve(value, &ctx, field)
                .await
                .map_err(|err| ctx.complete_error_path(err))
        })
    }
}

/// Resolves values one by one, side by side. `size` is about how long the text
/// of one is.
async fn resolve_each<'r>(each: &dyn Each<'r>, len: usize, size: usize) -> Column {
    let mut out = JsonWriter::with_capacity(size * len);
    let mut cells = Vec::with_capacity(len);
    let mut waiting: Vec<(usize, BoxValue<'r>)> = Vec::new();
    for at in 0..len {
        let before = out.mark();
        out.raw(",");
        let from = out.mark();
        if each.write_now(at, &mut out) {
            cells.push(Cell::Text(from, out.mark()));
        } else {
            out.rollback(before);
            cells.push(Cell::Null);
            waiting.push((at, each.start(at)));
        }
    }
    let mut column = Column {
        out,
        cells,
        picks: Vec::new(),
    };
    if !waiting.is_empty() {
        let mut waiting = Waiting::new(waiting);
        poll_fn(|cx| waiting.poll(cx, &mut column.cells)).await;
    }
    column
}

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

    fn poll(&mut self, cx: &mut TaskContext<'_>, cells: &mut [Cell]) -> Poll<()> {
        let len = self.futures.len();
        let (futures, left) = (&mut self.futures, &mut self.left);
        let mut poll = |at: usize, cx: &mut TaskContext<'_>| {
            if let Some((cell, future)) = &mut futures[at]
                && let Poll::Ready(value) = future.as_mut().poll(cx)
            {
                cells[*cell] = match value {
                    Ok(value) => Cell::Value(value),
                    Err(err) => Cell::Error(Box::new(err)),
                };
                futures[at] = None;
                *left -= 1;
            }
        };
        if self.started {
            self.turns.begin(cx.waker());
            let _ = self.turns.each(0, len, cx.waker(), |at, cx| {
                poll(at, cx);
                Ok::<_, std::convert::Infallible>(())
            });
        } else {
            self.started = true;
            for at in 0..len {
                poll(
                    at,
                    &mut TaskContext::from_waker(self.turns.waker(at, cx.waker())),
                );
            }
        }
        if self.left == 0 {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    }
}

/// Objects of one type.
trait ObjectSet: Send + Sync {
    fn plan<'s>(
        &self,
        scope: WriteScope<'_>,
        field: &'s Positioned<Field>,
    ) -> ServerResult<&'s Plan>;
    fn write_now(
        &self,
        at: usize,
        slot: u16,
        scope: WriteScope<'_>,
        field: &Positioned<Field>,
        out: &mut JsonWriter,
    ) -> bool;
    fn resolve_field<'r>(&'r self, at: usize, ctx: Context<'r>, hooks: bool) -> BoxFieldResult<'r>;
    fn resolve_batch<'r>(
        &'r self,
        slot: u16,
        ctx: Context<'r>,
        paths: &'r [QueryPathNode<'r>],
    ) -> BoxColumn<'r>;
}

struct Objects<'a, T: ?Sized>(Vec<&'a T>);

impl<T: ContainerType + ?Sized> ObjectSet for Objects<'_, T> {
    fn plan<'s>(
        &self,
        scope: WriteScope<'_>,
        field: &'s Positioned<Field>,
    ) -> ServerResult<&'s Plan> {
        scope.plan(&field.node.selection_set.node, &GenericContainer(self.0[0]))
    }

    fn write_now(
        &self,
        at: usize,
        slot: u16,
        scope: WriteScope<'_>,
        field: &Positioned<Field>,
        out: &mut JsonWriter,
    ) -> bool {
        self.0[at].write_field_now(slot, scope, field, out)
    }

    fn resolve_field<'r>(&'r self, at: usize, ctx: Context<'r>, hooks: bool) -> BoxFieldResult<'r> {
        super::ErasedContainer::erased_resolve_field(&GenericContainer(self.0[at]), ctx, hooks)
    }

    fn resolve_batch<'r>(
        &'r self,
        slot: u16,
        ctx: Context<'r>,
        paths: &'r [QueryPathNode<'r>],
    ) -> BoxColumn<'r> {
        T::resolve_batch(&self.0, slot, ctx, paths)
    }
}

/// One field of many objects that is resolved for each on its own.
struct EachField<'r> {
    objects: &'r dyn ObjectSet,
    planned: &'r PlannedField,
    base: ContextBase<'r, &'r Positioned<Field>>,
    paths: &'r [QueryPathNode<'r>],
}

impl<'r> Each<'r> for EachField<'r> {
    fn write_now(&self, at: usize, out: &mut JsonWriter) -> bool {
        match self.planned.source {
            Source::Now(slot) | Source::Nested(slot) => self.objects.write_now(
                at,
                slot,
                WriteScope::new(&self.base),
                &self.planned.field,
                out,
            ),
            _ => false,
        }
    }

    fn start(&self, at: usize) -> BoxValue<'r> {
        let ctx = ContextBase {
            path_node: Some(self.paths[at]),
            ..self.base.clone()
        };
        let hooks = !self.planned.field.node.directives.is_empty();
        let future = self.objects.resolve_field(at, ctx, hooks);
        Box::pin(async move { future.await.map(Option::unwrap_or_default) })
    }
}

/// Resolves objects of one type field by field: each field for all of them at
/// once, and then their text.
async fn resolve_objects<'a>(
    objects: Box<dyn ObjectSet + 'a>,
    first: Vec<u32>,
    picks: Vec<u32>,
    nullable: bool,
    place: Place<'a>,
) -> ServerResult<Column> {
    let objects = &*objects;
    let scope = place.scope();
    let plan = objects
        .plan(scope, place.base.item)
        .map_err(|err| place.error(0, err))?;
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
    let columns = resolve_columns(objects, &place.base, &others).await;

    let size = plan.size.load(std::sync::atomic::Ordering::Relaxed);
    let mut out = JsonWriter::with_capacity((size + 1) * first.len());
    let mut cells = Vec::with_capacity(first.len());
    let mut late = Vec::new();
    for (at, path) in objects_at.iter().enumerate() {
        let before = out.mark();
        out.raw(",");
        let from = out.mark();
        let mut wait = |planned, hole| late.push(LateField { at, planned, hole });
        cells.push(
            match write_object(objects, at, plan, scope, &columns, &mut out, &mut wait) {
                Ok(()) => Cell::Text(from, out.mark()),
                Err(err) => {
                    out.rollback(before);
                    let (planned, err) = *err;
                    // One of the whole column has no path yet.
                    let ctx = field_context(&place.base, path, planned);
                    Cell::Error(Box::new(ctx.complete_error_path(err)))
                }
            },
        );
    }
    note_size(plan, out.len() / first.len() + 1);
    if !late.is_empty() {
        resolve_late(
            objects,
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
    Ok(column.with_picks(picks, nullable, &place))
}

/// A field that could not be written with the others after all, most often
/// because it is an error.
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
    objects: &'r dyn ObjectSet,
    base: &'r ContextBase<'r, &'r Positioned<Field>>,
    objects_at: &'r [QueryPathNode<'r>],
    late: Vec<LateField<'r>>,
    out: &'r mut JsonWriter,
    cells: &'r mut [Cell],
) -> Pin<Box<dyn Future<Output = ()> + Send + 'r>> {
    Box::pin(async move {
        let futures = late.iter().map(|field| {
            let ctx = field_context(base, &objects_at[field.at], field.planned);
            objects.resolve_field(field.at, ctx, false)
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
    objects: &'r dyn ObjectSet,
    base: &ContextBase<'r, &'r Positioned<Field>>,
    fields: &'r [(&'r PlannedField, Vec<QueryPathNode<'r>>)],
) -> Vec<ServerResult<Column>> {
    let columns = fields.iter().map(|(planned, paths)| {
        let ctx = ContextBase {
            path_node: Some(paths[0]),
            ..with_field(base, &planned.field)
        };
        if let Source::Batch(slot) = planned.source {
            return objects.resolve_batch(slot, ctx, paths);
        }
        let each = EachField {
            objects,
            planned,
            base: ctx,
            paths,
        };
        Box::pin(async move {
            let mut column = resolve_each(&each, paths.len(), 0).await;
            column.picks = (0..paths.len() as u32).collect();
            Ok(column)
        })
    });
    futures_util::future::join_all(columns).await
}

/// Writes one of the objects. An error comes with the field it is in.
fn write_object<'r>(
    objects: &dyn ObjectSet,
    at: usize,
    plan: &'r Plan,
    scope: WriteScope<'_>,
    columns: &[ServerResult<Column>],
    out: &mut JsonWriter,
    wait: &mut dyn FnMut(&'r PlannedField, usize),
) -> Result<(), Box<(&'r PlannedField, ServerError)>> {
    let entity = plan.entity.map(|kind| out.begin_entity(kind));
    out.raw("{");
    let mut columns = columns.iter();
    for planned in &plan.fields {
        let start = begin_field(planned, out);
        let value = out.len();
        match planned.source {
            Source::Typename => out.string(&plan.type_name),
            Source::Now(slot) => {
                let mark = out.mark();
                if !objects.write_now(at, slot, scope, &planned.field, out) {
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
        if let Some(entity) = entity {
            note_entity_field(planned, entity, start, value, out);
        }
    }
    out.raw("}");
    if let Some(entity) = entity {
        out.end_entity(entity);
    }
    Ok(())
}
