// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

#[cfg(feature = "incremental-delivery")]
use std::borrow::Cow;
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, AtomicUsize},
};

use graphql_turbo_value::{__private::Key, Rendered};

use crate::parser::__private::plan::{
    Difference, IMMEDIATE, IMMEDIATE_CHECKED, IMMEDIATE_MIXED, IMMEDIATE_NUMBERS, Made,
    NOT_IMMEDIATE, Plan, PlannedField, Plans, Settled, Source,
};
use crate::{
    Context, ContextBase, Data, ErrorCode, JsonWriter, Name, Positioned, QueryPathNode,
    QueryPathSegment, SchemaEnv, ServerError, ServerResult, Value,
    budget::{CHARGED_ALONE, CHARGED_AT_ONCE, Counters, Kept, KeptText, Requested, Selected},
    context::{QueryEnv, is_same_name},
    hash::HashMap,
    merged_fields::difference,
    parser::{
        types::{Field, Selection, SelectionSet, TypeCondition},
        with_stack,
    },
    registry::{MetaField, MetaType, MetaTypeName},
    resolver_utils::{
        container::{Form, Found, Located, ObjectRef, Places, RustObject, locate},
        layout::Shape,
    },
    validation::{Limits, UniqueNames},
};

#[cfg(feature = "incremental-delivery")]
use crate::{
    parser::{
        __private::plan::{LaterDirective, Part},
        types::InlineFragment,
    },
    resolver_utils::later::{applied, label_of},
};

/// An object with fewer fields gains nothing from writing them together.
const FEW_FIELDS: usize = 4;

/// How the fields of an object are written many at a time, if they are:
/// [`IMMEDIATE_NUMBERS`] or [`IMMEDIATE_MIXED`]. The object has to hold all of them, and at
/// least half of them have to be read without a view: a list or an object ends a row.
fn in_rows(object: ObjectRef<'_>, fields: &[PlannedField]) -> Option<u8> {
    let ObjectRef::Rust(RustObject::Plain(object)) = object else {
        return None;
    };
    if fields.len() < FEW_FIELDS {
        return None;
    }
    let (mut numbers, mut texts) = (0, 0);
    for field in fields {
        let shape = match field.source {
            Source::Now(slot) if field.parts.is_empty() => object.shape(slot),
            Source::Typename => Shape::Text,
            _ => return None,
        };
        match shape {
            Shape::Number => numbers += 1,
            Shape::Text => texts += 1,
            Shape::Other => {}
        }
    }
    if numbers == fields.len() {
        Some(IMMEDIATE_NUMBERS)
    } else if 2 * (numbers + texts) >= fields.len() {
        Some(IMMEDIATE_MIXED)
    } else {
        None
    }
}

/// What writing a value needs to know about the request.
#[derive(Clone, Copy)]
pub(crate) struct WriteScope<'a> {
    schema_env: &'a SchemaEnv,
    pub(super) query_env: &'a QueryEnv,
    /// Those of the request, which are looked at for each value.
    limits: &'a Limits,
    execute_data: Option<&'a Data>,
    is_for_introspection: bool,
}

impl<'a> WriteScope<'a> {
    pub(crate) fn new<T>(ctx: &ContextBase<'a, T>) -> Self {
        Self {
            schema_env: ctx.schema_env,
            query_env: ctx.query_env,
            limits: ctx.limits(),
            execute_data: ctx.execute_data,
            is_for_introspection: ctx.is_for_introspection,
        }
    }

    /// Whether any whole number is an `Int`.
    pub(super) fn has_long_ints(&self) -> bool {
        self.schema_env.registry.input.int_width == crate::IntWidth::Bits64
    }

    /// Whether an extension is told of a field of an object with this type.
    pub(super) fn tells(&self, type_name: &str, planned: &PlannedField) -> bool {
        let extensions = &self.query_env.extensions;
        extensions.tells(extensions.unwanted(
            &planned.unwanted,
            type_name,
            &planned.field.node.name.node,
            self.is_for_introspection,
        ))
    }

    /// Reports an error of a value that is null because of it, see
    /// [`ContextBase::add_error_for_null`].
    #[cold]
    pub(super) fn add_error_for_null(&self, err: ServerError) -> Result<(), Box<ServerError>> {
        self.query_env.add_error(err);
        self.check_over()
    }

    /// Whether the response is refused already.
    pub(super) fn is_over(&self) -> bool {
        self.query_env.counters().is_over(self.limits)
    }

    /// The error if it is.
    #[cold]
    pub(super) fn check_over(&self) -> Result<(), Box<ServerError>> {
        let counters = self.query_env.counters();
        counters.check(self.limits).map_err(Box::new)
    }

    /// What the answer has used up.
    #[inline]
    pub(super) fn counters(&self) -> &'a Counters {
        self.query_env.counters()
    }

    /// What the request counts for as long as it goes on.
    #[inline]
    pub(crate) fn requested(&self) -> &'a Requested {
        self.query_env.requested()
    }

    /// What it may use up.
    pub(super) fn limits(&self) -> &'a Limits {
        self.limits
    }

    /// How much longer the response may get.
    pub(super) fn bytes_left(&self) -> usize {
        self.query_env.counters().bytes_left(self.limits)
    }

    /// Notes how long the text is, once there is some more. It is an error if the
    /// response is too long with it, or was without it: what resolvers look at counts too,
    /// also where they give next to no text.
    #[inline]
    pub(super) fn check(&self, out: &mut JsonWriter) -> Result<(), Box<ServerError>> {
        if out.uncharged() < CHARGED_AT_ONCE && !self.is_over() {
            return Ok(());
        }
        self.charge(out)
    }

    #[cold]
    #[inline(never)]
    fn charge(&self, out: &mut JsonWriter) -> Result<(), Box<ServerError>> {
        self.add_bytes(out.charge())
    }

    /// Notes some of the response that is no text yet.
    pub(crate) fn add_bytes(&self, len: usize) -> Result<(), Box<ServerError>> {
        let meter = self.query_env.meter();
        meter.add_bytes(len);
        meter.counters.noted(self.limits)
    }

    /// Notes text that is kept while something is waited for: there may be many that are
    /// kept so.
    #[inline]
    pub(super) fn check_kept(&self, out: &mut JsonWriter) -> Result<(), Box<ServerError>> {
        if out.uncharged() < CHARGED_ALONE {
            return Ok(());
        }
        self.charge(out)
    }

    /// Notes text, to keep it until all it goes into is there.
    pub(super) fn keep_text(&self, text: Rendered) -> Result<KeptText, Box<ServerError>> {
        let meter = self.query_env.meter();
        meter.keep_text(text, self.limits)
    }

    /// Notes a value, to keep it until there is what goes before it.
    pub(super) fn keep(&self, value: Value) -> Result<Kept, Box<ServerError>> {
        self.query_env.meter().keep(value, self.limits)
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
    pub(super) fn plan<'s, F: Form>(
        &self,
        selection_set: &'s SelectionSet,
        object: F::Object<'_>,
    ) -> ServerResult<&'s Plan> {
        self.plan_of(selection_set, F::key(object), || F::any(object))
    }

    /// The same for an object of any form, with its [`ObjectRef::key`].
    #[inline]
    pub(super) fn plan_of<'s, 'o>(
        &self,
        selection_set: &'s SelectionSet,
        key: usize,
        object: impl FnOnce() -> ObjectRef<'o>,
    ) -> ServerResult<&'s Plan> {
        // A table has the name of its type, or the code that tells it, so the
        // name is only asked for once per table.
        match selection_set.plans.of_table(key) {
            Some(plan) => Ok(plan),
            None => self.first_plan(selection_set, object()),
        }
    }

    /// The same for the first object with this table. It is not in [`Self::plan`],
    /// which is only inlined everywhere if it is small.
    #[cold]
    #[inline(never)]
    fn first_plan<'s>(
        &self,
        selection_set: &'s SelectionSet,
        object: ObjectRef<'_>,
    ) -> ServerResult<&'s Plan> {
        let table = object.key();
        let plan = selection_set.plans.get_or_build(table, || {
            let name = object.type_name();
            // Only the root that stands in for the query has none.
            let name = if name.is_empty() {
                &self.schema_env.registry.query_type
            } else {
                &*name
            };
            self.query_env.prepared.grew(Plans::PLACE);
            if let Some(of_all) = self.only_fragment(selection_set, name) {
                let mut is_there = true;
                let plan = of_all.plans.get_or_build(table, || {
                    is_there = false;
                    self.query_env.prepared.grew(Plans::PLACE);
                    let plan = self.build(of_all, name, object);
                    plan.map(|plan| Made::Shared(Arc::new(plan)))
                })?;
                if let Made::Shared(plan) = plan {
                    if is_there {
                        self.count_planned(Selected::Fields, 1)?;
                    }
                    return Ok(Made::Shared(plan.clone()));
                }
            }
            self.build(selection_set, name, object).map(Made::Here)
        });
        plan.map(|plan| &**plan)
    }

    /// Notes what is planned before there is memory for it. An operation of which some is
    /// not planned is not kept: another request would go on with it.
    fn count_planned(&self, selected: Selected, count: usize) -> ServerResult<()> {
        let counted = self.query_env.meter().plan(selected, count, self.limits);
        counted.map_err(|err| {
            self.query_env.prepared.let_go();
            *err
        })
    }

    /// The selection set of a fragment if another one is nothing but that. It has the
    /// plans for all places where this is so: each would have a copy of all its fields.
    fn only_fragment(
        &self,
        selection_set: &SelectionSet,
        type_name: &str,
    ) -> Option<&'a SelectionSet> {
        let [only] = &*selection_set.items else {
            return None;
        };
        let Selection::FragmentSpread(spread) = &only.node else {
            return None;
        };
        #[cfg(feature = "incremental-delivery")]
        if !spread.node.directives.is_empty() {
            return None;
        }
        // An unknown one is an error of the place.
        let fragments = &self.query_env.prepared.fragments;
        let fragment = &fragments.get(&spread.node.fragment_name.node)?.node;
        let applies = self.applies(Some(&fragment.type_condition), type_name);
        applies.then_some(&fragment.selection_set.node)
    }

    /// Kept out of line: it runs once per type and selection set.
    #[cold]
    #[inline(never)]
    fn build(
        self,
        selection_set: &SelectionSet,
        type_name: &str,
        object: ObjectRef<'_>,
    ) -> ServerResult<Plan> {
        let ty = self.schema_env.registry.types.get_key_value(type_name);
        let (known_name, ty) = ty.unzip();
        let registry = &self.schema_env.registry;
        let is_query = type_name == registry.query_type;
        let add = |fields: &mut Vec<PlannedField>,
                   places: Option<&Places<'_>>,
                   field: Positioned<Field>,
                   conflict: Option<Difference>| {
            let key = Key::new(&field.node.response_key().node, fields.is_empty());
            let mut planned = plan_field(object, places, key, field);
            // These come before what the object has by the name.
            if is_query && let Some(field) = registry.query_field(&planned.field.node.name.node) {
                planned.source = Source::OfQuery(field);
                planned.guard = false;
            }
            if let Some(difference) = conflict {
                planned.source = Source::Conflict(difference);
                planned.guard = false;
            }
            let field = ty.and_then(|ty| ty.field_by_name(&planned.field.node.name.node));
            planned.nullable = field.is_some_and(|field| !field.ty().ends_with('!'));
            planned.takes = field.is_none_or(MetaField::has_args);
            planned.types = field.map_or(0, |field| self.types_in(field));
            // The fields that every query has come as one, whatever resolves them. The
            // specification leaves it to the server whether a list is streamed.
            #[cfg(feature = "incremental-delivery")]
            {
                let stream = applied(&planned.field.node.directives, LaterDirective::Stream);
                planned.is_streamed =
                    stream.is_some() && !matches!(planned.source, Source::OfQuery(_));
            }
            planned.moves = fields.last().map_or(&[][..], |last| &last.parts) != &*planned.parts;
            fields.push(planned);
        };
        let mut fields;
        #[cfg(feature = "incremental-delivery")]
        let mut later = Vec::new();
        if only_fields(selection_set) {
            self.count_planned(Selected::Fields, selection_set.items.len().max(1))?;
            fields = Vec::with_capacity(selection_set.items.len());
            fields_of(selection_set).for_each(|field| add(&mut fields, None, field.clone(), None));
        } else {
            let mut selected = Fields {
                fields: Vec::with_capacity(room_for(selection_set).max(Fields::FEW)),
                index: None,
                #[cfg(feature = "incremental-delivery")]
                later: Vec::new(),
            };
            self.select(
                selection_set,
                type_name,
                &mut selected,
                &mut UniqueNames::default(),
            )?;
            #[cfg(feature = "incremental-delivery")]
            {
                later = self.parts(&mut selected, type_name, object)?;
            }
            self.count_planned(Selected::Fields, selected.fields.len().max(1))?;
            // It is kept for as long as the document is, so there is no room to spare.
            fields = Vec::with_capacity(selected.fields.len());
            let names = selected.fields.iter().map(Picked::name);
            let places = Places::for_many(object, names);
            for field in selected.fields {
                let conflict = field.conflict;
                add(&mut fields, places.as_ref(), field.into_field(), conflict);
            }
        }
        self.query_env
            .prepared
            .grew(size_of::<Plan>() + size_of_val(fields.as_slice()));
        let any =
            |wanted: &dyn Fn(&Source) -> bool| fields.iter().any(|field| wanted(&field.source));
        let calls = any(&|source| matches!(source, Source::Quick(_) | Source::Ready(_)));
        let is_checked = self.query_env.has_many_fields();
        let immediate = !any(&|source| {
            !matches!(
                source,
                Source::Typename | Source::Now(_) | Source::Nested(_)
            )
        });
        let immediate = match (immediate, in_rows(object, &fields), is_checked) {
            (false, ..) => NOT_IMMEDIATE,
            (true, Some(rows), _) => rows,
            (true, None, false) => IMMEDIATE,
            (true, None, true) => IMMEDIATE_CHECKED,
        };
        #[cfg(feature = "incremental-delivery")]
        let has_parts = !later.is_empty();
        #[cfg(feature = "incremental-delivery")]
        let immediate = if has_parts { NOT_IMMEDIATE } else { immediate };
        let keys = fields.iter().map(|field| field.key.json_len()).sum();
        let batches = any(&|source| matches!(source, Source::Batch(_)));
        #[cfg(feature = "incremental-delivery")]
        let batches = batches || later.iter().any(|part| part.plan.batches);
        Ok(Plan {
            type_name: known_name
                .cloned()
                .unwrap_or_else(|| type_name.to_owned().into()),
            table: object.key(),
            immediate: AtomicU8::new(immediate),
            is_checked,
            batches,
            calls,
            #[cfg(not(feature = "incremental-delivery"))]
            settled: Settled::default(),
            #[cfg(feature = "incremental-delivery")]
            settled: if has_parts {
                Settled::waits()
            } else {
                Settled::default()
            },
            keys,
            // The first object has to do with a guess.
            size: AtomicUsize::new(keys + 8 * fields.len()),
            futures: AtomicUsize::new(0),
            beside: AtomicUsize::new(0),
            slots: fields
                .iter()
                .filter(|field| !matches!(field.source, Source::Typename | Source::Now(_)))
                .count(),
            plain: fields.iter().filter(|field| field.is_plain()).count(),
            nested_waits: AtomicBool::new(false),
            waits: AtomicU32::new(0),
            #[cfg(feature = "incremental-delivery")]
            later,
            fields,
        })
    }

    /// The parts of an object that are deferred, without the fields that it has anyway.
    #[cfg(feature = "incremental-delivery")]
    fn parts(
        self,
        selected: &mut Fields<'_>,
        type_name: &str,
        object: ObjectRef<'_>,
    ) -> ServerResult<Vec<Part>> {
        let mut parts = Vec::new();
        for deferred in std::mem::take(&mut selected.later) {
            let mut own = Fields {
                fields: Vec::new(),
                index: None,
                later: Vec::new(),
            };
            let set = &deferred.fragment.node.selection_set.node;
            self.select(set, type_name, &mut own, &mut UniqueNames::default())?;
            let mut left = Vec::new();
            for field in own.fields {
                let field = field.into_field();
                let Some(first) = selected.first(&field.node.response_key().node) else {
                    let pos = field.pos;
                    left.push(Positioned::new(Selection::Field(field), pos));
                    continue;
                };
                if first.conflict.is_none() {
                    first.conflict = difference(&first.field.node, &field.node);
                }
                let more = &field.node.selection_set.node.items;
                if !more.is_empty() && first.conflict.is_none() {
                    let items = &mut first.merged().node.selection_set.node.items;
                    items.to_mut().extend(more.iter().cloned());
                }
            }
            for nested in own.later {
                let fragment = nested.fragment.into_owned();
                let pos = fragment.pos;
                left.push(Positioned::new(Selection::InlineFragment(fragment), pos));
            }
            if !left.is_empty() {
                parts.push(Part {
                    label: deferred.label,
                    plan: self.build(&SelectionSet::new(left), type_name, object)?,
                });
            }
        }
        Ok(parts)
    }

    /// Adds the fields a selection set asks of an object, those in fragments
    /// included. A field that is there already gets the new selections added to
    /// the ones it has, so it is only resolved once.
    ///
    /// `spread` has the fragments that are in already. What such a one asks for
    /// is there, so going over it again would only take time: twice as much for
    /// every level of fragments that each spread the next one twice.
    fn select<'s>(
        self,
        selection_set: &'s SelectionSet,
        type_name: &str,
        selected: &mut Fields<'s>,
        spread: &mut UniqueNames<'a>,
    ) -> ServerResult<()>
    where
        'a: 's,
    {
        for selection in &selection_set.items {
            match &selection.node {
                Selection::Field(field) => {
                    let Some(first) = selected.first(&field.node.response_key().node) else {
                        selected.add(field);
                        continue;
                    };
                    // Even if there is nothing to add, an argument is not left out.
                    if first.conflict.is_none() {
                        first.conflict = difference(&first.field.node, &field.node);
                    }
                    let more = &field.node.selection_set.node.items;
                    if more.is_empty() || first.conflict.is_some() {
                        continue;
                    }
                    // The first ones are copied with the second ones.
                    let copied = match &first.merged {
                        Some(_) => 0,
                        None => first.field.node.selection_set.node.items.len(),
                    };
                    self.count_planned(Selected::Merged, copied + more.len())?;
                    let first = &mut first.merged().node.selection_set.node.items;
                    first.to_mut().extend(more.iter().cloned());
                    // The list is no longer the one in the query.
                    self.query_env.prepared.grew(2 * size_of_val(&**more));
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
                    #[cfg(feature = "incremental-delivery")]
                    if let Some(directive) = applied(&found.node.directives, LaterDirective::Defer)
                    {
                        if self.applies(Some(&fragment.node.type_condition), type_name) {
                            let fragment = InlineFragment {
                                type_condition: None,
                                directives: found.node.directives.clone(),
                                selection_set: fragment.node.selection_set.clone(),
                            };
                            selected.later.push(Deferred {
                                label: label_of(directive).map(str::to_owned),
                                fragment: Cow::Owned(Positioned::new(fragment, found.pos)),
                            });
                        }
                        continue;
                    }
                    if self.applies(Some(&fragment.node.type_condition), type_name)
                        && spread.insert(name)
                    {
                        with_stack!(self.select(
                            &fragment.node.selection_set.node,
                            type_name,
                            selected,
                            spread,
                        ))?;
                    }
                }
                Selection::InlineFragment(fragment) => {
                    #[cfg(feature = "incremental-delivery")]
                    if let Some(directive) =
                        applied(&fragment.node.directives, LaterDirective::Defer)
                    {
                        if self.applies(fragment.node.type_condition.as_ref(), type_name) {
                            selected.later.push(Deferred {
                                label: label_of(directive).map(str::to_owned),
                                fragment: Cow::Borrowed(fragment),
                            });
                        }
                        continue;
                    }
                    if self.applies(fragment.node.type_condition.as_ref(), type_name) {
                        with_stack!(self.select(
                            &fragment.node.selection_set.node,
                            type_name,
                            selected,
                            spread,
                        ))?;
                    }
                }
            }
        }
        Ok(())
    }

    /// How many types of objects there may be in a field. Zero if there is no
    /// telling: if the objects may be of others, or if a name may stand for
    /// several Rust types.
    fn types_in(self, field: &MetaField) -> u32 {
        let registry = &self.schema_env.registry;
        let name = MetaTypeName::concrete_typename(field.ty());
        let shared = &registry.ignore_name_conflicts;
        if !field.is_sure() || shared.contains(name) {
            return 0;
        }
        match field.concrete_type(registry) {
            Some(MetaType::Object { .. }) => 1,
            Some(ty) => ty
                .possible_types()
                .filter(|types| !types.iter().any(|name| shared.contains(name)))
                .and_then(|types| u32::try_from(types.len()).ok())
                .unwrap_or(0),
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
        self.schema_env.registry.covers(condition, type_name)
    }
}

/// The fields that were selected so far, each once.
struct Fields<'s> {
    fields: Vec<Picked<'s>>,
    /// Where they are, by the name that they have in the response. Only once there
    /// are many, a few are found sooner without.
    index: Option<HashMap<Name, usize>>,
    /// The fragments that are deferred.
    #[cfg(feature = "incremental-delivery")]
    later: Vec<Deferred<'s>>,
}

/// A fragment that is deferred, as if it was in the place that spreads it.
#[cfg(feature = "incremental-delivery")]
struct Deferred<'s> {
    label: Option<String>,
    fragment: Cow<'s, Positioned<InlineFragment>>,
}

/// A field that was selected.
struct Picked<'s> {
    /// The first one of the document with its name.
    field: &'s Positioned<Field>,
    /// The same with the selections of the others, if these have any.
    merged: Option<Box<Positioned<Field>>>,
    /// What is not the same for one of the others.
    conflict: Option<Difference>,
}

impl<'s> Picked<'s> {
    fn response_key(&self) -> &'s Name {
        &self.field.node.response_key().node
    }

    fn name(&self) -> &'s str {
        &self.field.node.name.node
    }

    fn merged(&mut self) -> &mut Positioned<Field> {
        let field = self.field;
        self.merged.get_or_insert_with(|| Box::new(field.clone()))
    }

    fn into_field(self) -> Positioned<Field> {
        match self.merged {
            Some(field) => *field,
            None => self.field.clone(),
        }
    }
}

impl<'s> Fields<'s> {
    const FEW: usize = 16;

    /// The field that has the name in the response already.
    fn first(&mut self, key: &Name) -> Option<&mut Picked<'s>> {
        let at = match &self.index {
            Some(index) => *index.get(key)?,
            None => self
                .fields
                .iter()
                .position(|field| is_same_name(field.response_key(), key))?,
        };
        self.fields.get_mut(at)
    }

    /// Adds a field whose name is not there.
    fn add(&mut self, field: &'s Positioned<Field>) {
        let field = Picked {
            field,
            merged: None,
            conflict: None,
        };
        let key = |field: &Picked<'s>| field.response_key().clone();
        if let Some(index) = &mut self.index {
            index.insert(key(&field), self.fields.len());
        } else if self.fields.len() == Self::FEW {
            let all = self.fields.iter().chain([&field]).map(key);
            self.index = Some(all.zip(0..).collect());
        }
        self.fields.push(field);
    }
}

fn fields_of(selection_set: &SelectionSet) -> impl Iterator<Item = &Positioned<Field>> {
    let items = selection_set.items.iter();
    items.filter_map(|selection| match &selection.node {
        Selection::Field(field) => Some(field),
        _ => None,
    })
}

/// How many fields a selection set most likely comes to, going one level deep.
fn room_for(selection_set: &SelectionSet) -> usize {
    let of = |selection: &Positioned<Selection>| match &selection.node {
        Selection::InlineFragment(fragment) => fragment.node.selection_set.node.items.len(),
        _ => 1,
    };
    selection_set.items.iter().map(of).sum()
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

/// Whether nothing is to run around the resolver of a field: it has no directive, or none
/// but those that leave something for later.
fn only_later(field: &Field) -> bool {
    #[cfg(feature = "incremental-delivery")]
    let is_later = |name: &str| LaterDirective::named(name).is_some();
    #[cfg(not(feature = "incremental-delivery"))]
    let is_later = |_: &str| false;
    let mut directives = field.directives.iter();
    directives.all(|directive| is_later(&directive.node.name.node))
}

/// Works out how an object's field is had.
fn plan_field(
    object: ObjectRef<'_>,
    places: Option<&Places<'_>>,
    key: Key,
    field: Positioned<Field>,
) -> PlannedField {
    let mut planned = PlannedField {
        key,
        source: Source::Typename,
        parts: Box::default(),
        moves: false,
        table: object.key(),
        guard: false,
        guard_once: false,
        nullable: false,
        takes: true,
        types: 0,
        settled: Settled::default(),
        unwanted: AtomicU64::new(0),
        #[cfg(feature = "incremental-delivery")]
        is_streamed: false,
        field,
    };
    let field = &planned.field.node;
    if field.name.node.as_str() == "__typename" {
        return planned;
    }
    let name = field.name.node.as_str();
    let place = match places.map_or_else(|| locate(object, name), |places| places.locate(name)) {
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
        Found::Batch if only_later(field) => Source::Batch(place.slot),
        Found::Batch => Source::BatchOfOne(place.slot),
    };
    planned.parts = place.parts.into();
    planned.table = place.table;
    planned.guard = place.guard;
    planned.guard_once = place.guard_once;
    planned
}
