use std::{
    collections::HashSet,
    hash::{Hash, Hasher},
    sync::atomic::{AtomicBool, AtomicUsize},
};

use graphql_turbo_value::Key;
use indexmap::IndexMap;

use crate::{
    Context, ContextBase, Data, Name, Positioned, QueryPathNode, QueryPathSegment, SchemaEnv,
    ServerError, ServerResult,
    context::QueryEnv,
    parser::types::{
        Field, Selection, SelectionSet, TypeCondition,
        plan::{Plan, PlannedField, Plans, Source},
    },
    resolver_utils::container::{ContainerType, Found, Located, ObjectName, locate},
};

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

    pub(super) fn add_error(&self, err: ServerError) {
        self.query_env.errors().lock().unwrap().push(err);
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
            path_node: Some(QueryPathNode {
                parent,
                segment: QueryPathSegment::Name(&field.node.response_key().node),
            }),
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
        let table = object.table();
        // Tables that are the same have the same name, unless it takes code to
        // tell it.
        if let ObjectName::Static(_) = table.name
            && let Some(plan) = selection_set.plans.of_table(table.address())
        {
            return Ok(plan);
        }
        self.named_plan(selection_set, object)
    }

    #[inline(never)]
    fn named_plan<'s>(
        &self,
        selection_set: &'s SelectionSet,
        object: &dyn ContainerType,
    ) -> ServerResult<&'s Plan> {
        let table = object.table();
        let type_name = table.type_name();
        selection_set
            .plans
            .get_or_build(&type_name, table.address(), || {
                self.build(selection_set, &type_name, object)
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
        let route = selection_set.plans.route;
        let mut selected = IndexMap::new();
        self.select(selection_set, type_name, &mut selected, &mut HashSet::new())?;

        let fields: Vec<_> = selected
            .into_iter()
            .map(|(key, mut field)| {
                field.node.selection_set.node.plans = Plans::at(hash(&(route, key.as_str())));
                plan_field(object, Key::new(&key), field)
            })
            .collect();
        let keys: usize = fields.iter().map(|field| field.key.heap_size()).sum();
        self.query_env
            .prepared
            .grew(size_of_val(fields.as_slice()) + keys);
        let any =
            |wanted: &dyn Fn(&Source) -> bool| fields.iter().any(|field| wanted(&field.source));
        let quick = any(&|source| matches!(source, Source::Quick(_)));
        Ok(Plan {
            type_name: type_name.into(),
            table: object.table().address(),
            // Once a resolver was called there is no way back, so nothing that
            // may have to wait can be beside one.
            immediate: AtomicBool::new(!any(&|source| match source {
                Source::Typename | Source::Now(_) | Source::Quick(_) => false,
                Source::Nested(_) => quick,
                _ => true,
            })),
            batches: any(&|source| matches!(source, Source::Batch(_))),
            quick,
            size: AtomicUsize::new(0),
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
                            first.extend(more.iter().cloned());
                            // The list is no longer the one in the query.
                            self.query_env
                                .prepared
                                .grew(2 * size_of_val(more.as_slice()));
                        })
                        .or_insert_with(|| field.clone());
                }
                Selection::FragmentSpread(found) => {
                    let name = &found.node.fragment_name.node;
                    let fragments = &self.query_env.prepared.fragments;
                    let (name, fragment) = fragments.get_key_value(name).ok_or_else(|| {
                        ServerError::new(format!(r#"Unknown fragment "{name}"."#), Some(found.pos))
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

/// Works out how an object's field is had.
fn plan_field(object: &dyn ContainerType, key: Key, field: Positioned<Field>) -> PlannedField {
    let mut planned = PlannedField {
        key,
        source: Source::Typename,
        parts: Box::default(),
        table: object.table().address(),
        guard: None,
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
        Found::Held if place.guard.is_some() || !plain => Source::Held(place.slot),
        Found::Held if field.selection_set.node.items.is_empty() => Source::Now(place.slot),
        Found::Held => Source::Nested(place.slot),
        Found::Quick
            if plain && place.guard.is_none() && field.selection_set.node.items.is_empty() =>
        {
            Source::Quick(place.slot)
        }
        Found::Call | Found::Quick => Source::Call(place.slot),
        Found::Batch if plain => Source::Batch(place.slot),
        Found::Batch => Source::BatchOfOne(place.slot),
    };
    planned.parts = place.parts.into();
    planned.table = place.table;
    planned.guard = place.guard;
    planned
}

fn hash(value: &impl Hash) -> u64 {
    let mut hasher = std::hash::DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}
