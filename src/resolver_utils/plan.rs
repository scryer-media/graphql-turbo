use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize};

use graphql_turbo_value::Key;

use crate::hash::HashSet;
use crate::{
    Context, ContextBase, Data, ErrorCode, JsonWriter, Name, Positioned, QueryPathNode,
    QueryPathSegment, SchemaEnv, ServerError, ServerResult, Value,
    context::QueryEnv,
    hash::{IndexMap, IndexSet},
    parser::types::{
        Field, Selection, SelectionSet, TypeCondition,
        plan::{IMMEDIATE, IMMEDIATE_CHECKED, NOT_IMMEDIATE, Plan, PlannedField, Source},
    },
    registry::{MetaField, MetaType, MetaTypeName},
    resolver_utils::container::{ContainerType, Found, Located, locate},
};

/// How much text there is before it is noted. All threads that work on a batch
/// count together, so this is not done for each value.
pub(super) const CHARGED_AT_ONCE: usize = 64 * 1024;

/// The same for text that is kept on its own. There can be one for each item of a
/// list.
const CHARGED_ALONE: usize = 256;

/// What writing a value needs to know about the request.
#[derive(Clone, Copy)]
pub(crate) struct WriteScope<'a> {
    schema_env: &'a SchemaEnv,
    pub(super) query_env: &'a QueryEnv,
    execute_data: Option<&'a Data>,
    is_for_introspection: bool,
}

impl<'a> WriteScope<'a> {
    pub(crate) fn new<T>(ctx: &ContextBase<'a, T>) -> Self {
        Self {
            schema_env: ctx.schema_env,
            query_env: ctx.query_env,
            execute_data: ctx.execute_data,
            is_for_introspection: ctx.is_for_introspection,
        }
    }

    /// Whether any whole number is an `Int`.
    pub(super) fn has_long_ints(&self) -> bool {
        self.schema_env.registry.int_width == crate::IntWidth::Bits64
    }

    /// Reports an error of a value that is null because of it, see
    /// [`ContextBase::add_error_for_null`].
    #[cold]
    pub(super) fn add_error_for_null(&self, err: ServerError) -> Result<(), Box<ServerError>> {
        self.query_env.add_error(self.schema_env, err);
        self.check_over()
    }

    /// Whether the response is refused already.
    pub(super) fn is_over(&self) -> bool {
        self.query_env.spent().is_over(&self.schema_env.limits)
    }

    /// The error if it is.
    #[cold]
    pub(super) fn check_over(&self) -> Result<(), Box<ServerError>> {
        let spent = self.query_env.spent();
        spent.check(&self.schema_env.limits).map_err(Box::new)
    }

    /// How much longer the response may get.
    pub(super) fn bytes_left(&self) -> usize {
        self.query_env.spent().bytes_left(&self.schema_env.limits)
    }

    /// Notes how long the text is, once there is some more. It is an error if the
    /// response is too long with it.
    #[inline]
    pub(super) fn check(&self, out: &mut JsonWriter) -> Result<(), Box<ServerError>> {
        if out.uncharged() < CHARGED_AT_ONCE {
            return Ok(());
        }
        self.charge(out)
    }

    #[cold]
    #[inline(never)]
    fn charge(&self, out: &mut JsonWriter) -> Result<(), Box<ServerError>> {
        let len = out.uncharged();
        out.charge();
        self.add_bytes(len)
    }

    /// Notes some of the response that is no text yet.
    pub(crate) fn add_bytes(&self, len: usize) -> Result<(), Box<ServerError>> {
        self.query_env.spent().add_bytes(len);
        if self.is_over() {
            self.check_over()
        } else {
            Ok(())
        }
    }

    /// Ends a text that is kept until there is what goes before it.
    pub(super) fn finish(&self, mut out: JsonWriter) -> ServerResult<Value> {
        // What is less is noted with the text it goes into.
        if out.uncharged() >= CHARGED_ALONE {
            self.charge(&mut out).map_err(|err| *err)?;
        }
        Ok(out.finish())
    }

    /// The context of a field of the object at `parent`.
    #[inline]
    pub(super) fn context(
        &self,
        parent: Option<&'a QueryPathNode<'a>>,
        planned: &'a PlannedField,
    ) -> Context<'a> {
        let field = &planned.field;
        ContextBase {
            path_node: Some(field_path(parent, planned)),
            is_for_introspection: self.is_for_introspection,
            item: field,
            schema_env: self.schema_env,
            query_env: self.query_env,
            execute_data: self.execute_data,
        }
    }

    /// How a selection set runs on an object.
    #[inline]
    pub(super) fn plan<'s>(
        &self,
        selection_set: &'s SelectionSet,
        object: &dyn ContainerType,
    ) -> ServerResult<&'s Plan> {
        // A table has the name of its type, or the code that tells it, so the
        // name is only asked for once per table.
        let table = object.table();
        if let Some(plan) = selection_set.plans.of_table(table.address()) {
            return Ok(plan);
        }
        selection_set.plans.get_or_build(table.address(), || {
            let name = table.type_name();
            // Only the root that stands in for the query has none.
            let name = if name.is_empty() {
                &self.schema_env.registry.query_type
            } else {
                &*name
            };
            self.build(selection_set, name, object)
        })
    }

    /// Kept out of line: it runs once per type and selection set.
    #[cold]
    #[inline(never)]
    fn build(
        self,
        selection_set: &SelectionSet,
        type_name: &str,
        object: &dyn ContainerType,
    ) -> ServerResult<Plan> {
        let ty = self.schema_env.registry.types.get(type_name);
        let mut fields = Vec::with_capacity(selection_set.items.len());
        let mut add = |field: Positioned<Field>| {
            let key = Key::new(&field.node.response_key().node);
            let mut planned = plan_field(object, key, field);
            let field = ty.and_then(|ty| ty.field_by_name(&planned.field.node.name.node));
            planned.nullable = field.is_some_and(|field| !field.ty.ends_with('!'));
            planned.types = field.map_or(0, |field| self.types_in(field));
            fields.push(planned);
        };
        if only_fields(selection_set) {
            fields_of(selection_set).cloned().for_each(&mut add);
        } else {
            let mut selected = IndexMap::default();
            self.select(
                selection_set,
                type_name,
                &mut selected,
                &mut HashSet::default(),
            )?;
            selected.into_values().for_each(&mut add);
        }
        fields.shrink_to_fit();
        let keys: usize = fields.iter().map(|field| field.key.heap_size()).sum();
        self.query_env
            .prepared
            .grew(size_of::<Plan>() + size_of_val(fields.as_slice()) + keys);
        let any =
            |wanted: &dyn Fn(&Source) -> bool| fields.iter().any(|field| wanted(&field.source));
        let calls = any(&|source| matches!(source, Source::Quick(_) | Source::Ready(_)));
        let is_checked = self.query_env.has_many_fields;
        let immediate = !any(&|source| {
            !matches!(
                source,
                Source::Typename | Source::Now(_) | Source::Nested(_)
            )
        });
        Ok(Plan {
            type_name: type_name.into(),
            table: object.table().address(),
            immediate: AtomicU8::new(match (immediate, is_checked) {
                (false, _) => NOT_IMMEDIATE,
                (true, false) => IMMEDIATE,
                (true, true) => IMMEDIATE_CHECKED,
            }),
            is_checked,
            batches: any(&|source| matches!(source, Source::Batch(_))),
            calls,
            settled: AtomicU8::new(0),
            size: AtomicUsize::new(0),
            futures: AtomicUsize::new(0),
            slots: fields
                .iter()
                .filter(|field| !matches!(field.source, Source::Typename | Source::Now(_)))
                .count(),
            plain: fields.iter().filter(|field| field.is_plain()).count(),
            nested_waits: AtomicBool::new(false),
            waits: AtomicBool::new(false),
            fields,
        })
    }

    /// Adds the fields a selection set asks of an object, those in fragments
    /// included. A field that is there already gets the new selections added to
    /// the ones it has, so it is only resolved once.
    ///
    /// `spread` has the fragments that are in already. What such a one asks for
    /// is there, so going over it again would only take time: twice as much for
    /// every level of fragments that each spread the next one twice.
    fn select(
        self,
        selection_set: &SelectionSet,
        type_name: &str,
        selected: &mut IndexMap<Name, Positioned<Field>>,
        spread: &mut HashSet<&'a Name>,
    ) -> ServerResult<()> {
        for selection in &selection_set.items {
            match &selection.node {
                Selection::Field(field) => {
                    selected
                        .entry(field.node.response_key().node.clone())
                        .and_modify(|first| {
                            let more = &field.node.selection_set.node.items;
                            if more.is_empty() {
                                return;
                            }
                            let first = &mut first.node.selection_set.node.items;
                            first.to_mut().extend(more.iter().cloned());
                            // The list is no longer the one in the query.
                            self.query_env.prepared.grew(2 * size_of_val(&**more));
                        })
                        .or_insert_with(|| field.clone());
                }
                Selection::FragmentSpread(found) => {
                    let name = &found.node.fragment_name.node;
                    let fragments = &self.query_env.prepared.fragments;
                    let (name, fragment) = fragments.get_key_value(name).ok_or_else(|| {
                        ServerError::coded(
                            ErrorCode::ValidationFailed,
                            format!(r#"Unknown fragment "{}"."#, crate::echo(name)),
                            Some(found.pos),
                        )
                    })?;
                    if self.applies(Some(&fragment.node.type_condition), type_name)
                        && spread.insert(name)
                    {
                        self.select(
                            &fragment.node.selection_set.node,
                            type_name,
                            selected,
                            spread,
                        )?;
                    }
                }
                Selection::InlineFragment(fragment) => {
                    if self.applies(fragment.node.type_condition.as_ref(), type_name) {
                        self.select(
                            &fragment.node.selection_set.node,
                            type_name,
                            selected,
                            spread,
                        )?;
                    }
                }
            }
        }
        Ok(())
    }

    /// How many types of objects there may be in a field. Zero if there is no
    /// telling: if the objects may be of others, or if a name may stand for
    /// several Rust types.
    fn types_in(self, field: &MetaField) -> usize {
        let registry = &self.schema_env.registry;
        let name = MetaTypeName::concrete_typename(&field.ty);
        let shared = &registry.ignore_name_conflicts;
        if !field.sure || shared.contains(name) {
            return 0;
        }
        match registry.types.get(name) {
            Some(MetaType::Object { .. }) => 1,
            Some(ty) => ty
                .possible_types()
                .filter(|types| !types.iter().any(|name| shared.contains(name)))
                .map_or(0, IndexSet::len),
            None => 0,
        }
    }

    /// Whether a fragment is about objects of a type: the type itself, an
    /// interface it implements, or a union it is in.
    fn applies(self, condition: Option<&Positioned<TypeCondition>>, type_name: &str) -> bool {
        let Some(condition) = condition else {
            return true;
        };
        let condition = condition.node.on.node.as_str();
        let registry = &self.schema_env.registry;
        type_name == condition
            || registry
                .implements
                .get(type_name)
                .is_some_and(|interfaces| interfaces.contains(condition))
            || registry
                .types
                .get(condition)
                .is_some_and(|ty| ty.is_possible_type(type_name))
    }
}

fn fields_of(selection_set: &SelectionSet) -> impl Iterator<Item = &Positioned<Field>> {
    let items = selection_set.items.iter();
    items.filter_map(|selection| match &selection.node {
        Selection::Field(field) => Some(field),
        _ => None,
    })
}

/// Whether a selection set has nothing but a few fields, each once: then these
/// are the fields of the object.
fn only_fields(selection_set: &SelectionSet) -> bool {
    const FEW: usize = 16;
    let len = selection_set.items.len();
    len <= FEW
        && fields_of(selection_set).count() == len
        && fields_of(selection_set).enumerate().all(|(at, field)| {
            let key = &field.node.response_key().node;
            fields_of(selection_set)
                .take(at)
                .all(|other| other.node.response_key().node != *key)
        })
}

/// The path of a field of the object at `parent`.
#[inline]
pub(super) fn field_path<'a>(
    parent: Option<&'a QueryPathNode<'a>>,
    planned: &'a PlannedField,
) -> QueryPathNode<'a> {
    QueryPathNode {
        parent,
        segment: QueryPathSegment::Name(&planned.field.node.response_key().node),
    }
}

/// Works out how an object's field is had.
fn plan_field(object: &dyn ContainerType, key: Key, field: Positioned<Field>) -> PlannedField {
    let mut planned = PlannedField {
        key,
        source: Source::Typename,
        parts: Box::default(),
        table: object.table().address(),
        guard: false,
        nullable: false,
        types: 0,
        field,
    };
    let field = &planned.field.node;
    if field.name.node.as_str() == "__typename" {
        return planned;
    }
    let place = match locate(object, field.name.node.as_str()) {
        Located::Here(place) => place,
        Located::Later => {
            planned.source = Source::Flattened;
            return planned;
        }
        Located::Nowhere => {
            planned.source = Source::Unknown;
            return planned;
        }
    };
    let plain = field.directives.is_empty();
    planned.source = match place.found {
        Found::Held if place.guard || !plain => Source::Held(place.slot),
        Found::Held if field.selection_set.node.items.is_empty() => Source::Now(place.slot),
        Found::Held => Source::Nested(place.slot),
        Found::Quick if plain && !place.guard && field.selection_set.node.items.is_empty() => {
            Source::Quick(place.slot)
        }
        Found::Quick if plain && !place.guard => Source::Ready(place.slot),
        Found::Call | Found::Quick => Source::Call(place.slot),
        Found::Batch if plain => Source::Batch(place.slot),
        Found::Batch => Source::BatchOfOne(place.slot),
    };
    planned.parts = place.parts.into();
    planned.table = place.table;
    planned.guard = place.guard;
    planned
}
