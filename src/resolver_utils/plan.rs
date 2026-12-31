// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, AtomicUsize},
};

use graphql_turbo_value::{__private::Key, Rendered};

use crate::parser::__private::plan::{
    Counted, Difference, Guards, IMMEDIATE, IMMEDIATE_CHECKED, IMMEDIATE_MIXED, IMMEDIATE_NUMBERS,
    Made, NOT_IMMEDIATE, Plan, PlannedField, Plans, Settled, Source,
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
    registry::{MetaField, MetaType, MetaTypeName, Text},
    resolver_utils::{
        container::{
            Form, Found, Located, ObjectRef, Places, RustObject, flattened_number, locate,
        },
        layout::Shape,
    },
    validation::{Limits, UniqueNames},
};

#[cfg(feature = "incremental-delivery")]
use crate::{
    budget::HeldMemory,
    parser::{
        __private::plan::{Group, Later, LaterDirective, Origin, Origins},
        types::Directive,
    },
    resolver_utils::{
        deferred::{Asked, From, Known, applied, split, too_deep},
        outbox::memory_at_least,
    },
};

/// All selections are from the object itself.
#[cfg(not(feature = "incremental-delivery"))]
type From = ();

/// Where the fields of a selection set are from: that of the set, and of each of its pieces
/// up to a place in it.
#[cfg(feature = "incremental-delivery")]
type OriginsOf<'a> = (&'a [Origin], &'a [(usize, Option<Origin>)]);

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

    /// Whether there is room for `count` values of at least `each` bytes, commas included. If
    /// not, the response is refused, before anything is made for each of them.
    pub(super) fn has_room_for(&self, count: usize, each: usize) -> bool {
        let has_room = count.saturating_mul(each) <= self.bytes_left();
        if !has_room {
            self.query_env.meter().go_over(self.limits);
        }
        has_room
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
            Some(plan) if self.query_env.tracks_plans() => {
                self.note_plan(plan, &|| selection_set.plans.counted(key), false)?;
                Ok(plan)
            }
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
        let mut is_made_here = false;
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
                    let plan = self.build(
                        of_all,
                        name,
                        object,
                        #[cfg(feature = "incremental-delivery")]
                        Later::MOST_IN_EACH_OTHER,
                    );
                    plan.map(|(plan, counted)| (Made::Shared(Arc::new(plan)), counted))
                })?;
                if let Made::Shared(plan) = plan {
                    if is_there {
                        self.count_planned(&mut Counted::default(), Selected::Fields, 1)?;
                    }
                    is_made_here = !is_there;
                    return Ok((Made::Shared(plan.clone()), of_all.plans.counted(table)));
                }
            }
            let plan = self.build(
                selection_set,
                name,
                object,
                #[cfg(feature = "incremental-delivery")]
                Later::MOST_IN_EACH_OTHER,
            );
            is_made_here = true;
            plan.map(|(plan, counted)| (Made::Here(plan), counted))
        })?;
        if self.query_env.tracks_plans() {
            let counted = || selection_set.plans.counted(table);
            self.note_plan(plan, &counted, is_made_here)?;
        }
        Ok(plan)
    }

    /// Counts a plan that another request made as if this one had, once for the request. Only
    /// if all that the operation can plan may be too much, see
    /// [`QueryEnvInner::tracks_plans`](crate::context::QueryEnvInner::tracks_plans).
    #[cold]
    #[inline(never)]
    fn note_plan(
        &self,
        plan: &Plan,
        counted: &dyn Fn() -> Counted,
        is_made_here: bool,
    ) -> ServerResult<()> {
        if !self.query_env.known_plans().insert(plan) || is_made_here {
            return Ok(());
        }
        let Counted { fields, merged } = counted();
        let ignored = &mut Counted::default();
        let noted = self
            .count_planned(ignored, Selected::Fields, fields as usize)
            .and_then(|()| self.count_planned(ignored, Selected::Merged, merged as usize));
        if noted.is_err() {
            // The next event is refused as well.
            self.query_env.known_plans().remove(plan);
        }
        noted
    }

    /// Notes what is planned before there is memory for it. An operation of which some is
    /// not planned is not kept: another request would go on with it. It is added to what the
    /// plan is counted as.
    fn count_planned(
        &self,
        counted: &mut Counted,
        selected: Selected,
        count: usize,
    ) -> ServerResult<()> {
        let so_far = match selected {
            Selected::Fields => &mut counted.fields,
            Selected::Merged => &mut counted.merged,
        };
        *so_far = so_far.saturating_add(u32::try_from(count).unwrap_or(u32::MAX));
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
        if !spread.node.directives.is_empty() || selection_set.plans.origins().is_some() {
            return None;
        }
        // An unknown one is an error of the place.
        let fragments = &self.query_env.prepared.fragments;
        let fragment = &fragments.get(&spread.node.fragment_name.node)?.node;
        let applies = self.applies(Some(&fragment.type_condition), type_name);
        applies.then_some(&fragment.selection_set.node)
    }

    /// Kept out of line: it runs once per type and selection set. With `room`, for groups that
    /// are at most so deep in each other.
    #[cold]
    #[inline(never)]
    fn build(
        self,
        selection_set: &SelectionSet,
        type_name: &str,
        object: ObjectRef<'_>,
        #[cfg(feature = "incremental-delivery")] room: usize,
    ) -> ServerResult<(Plan, Counted)> {
        #[cfg(feature = "incremental-delivery")]
        let origins = match selection_set.plans.origins() {
            Some(Origins::AtOnce) => return self.build_at_once(selection_set, type_name, object),
            Some(Origins::Known { here, pieces }) => Some((&**here, &**pieces)),
            None => None,
        };
        #[cfg(feature = "incremental-delivery")]
        let is_simple = origins.is_none() && only_fields(selection_set);
        #[cfg(not(feature = "incremental-delivery"))]
        let is_simple = only_fields(selection_set);
        let mut counted = Counted::default();
        let selected = if is_simple {
            None
        } else {
            let mut selected = Fields {
                fields: Vec::with_capacity(room_for(selection_set).max(Fields::FEW)),
                index: None,
                counted,
                #[cfg(feature = "incremental-delivery")]
                compared: crate::hash::HashSet::default(),
                #[cfg(feature = "incremental-delivery")]
                known: Known::default(),
            };
            let spread = &mut UniqueNames::default();
            #[cfg(not(feature = "incremental-delivery"))]
            self.select(&selection_set.items, type_name, &mut selected, spread, ())?;
            #[cfg(feature = "incremental-delivery")]
            self.select_pieces(selection_set, origins, type_name, &mut selected, spread)?;
            #[cfg(feature = "incremental-delivery")]
            if !selected.known.is_empty() {
                let here = origins.map_or(&[][..], |(here, _)| here);
                return self.build_groups((here, room), selected, type_name, object);
            }
            counted = selected.counted;
            Some(selected.fields)
        };
        let count = match &selected {
            Some(fields) => fields.len(),
            None => selection_set.items.len(),
        };
        self.count_planned(&mut counted, Selected::Fields, count.max(1))?;
        let mut planner = Planner::new(self, type_name, object, count);
        match selected {
            None => {
                for field in fields_of(selection_set) {
                    planner.add(None, field.clone(), None);
                }
            }
            Some(fields) => {
                let places = Places::for_many(object, fields.iter().map(Picked::name));
                for field in fields {
                    let conflict = field.conflict;
                    planner.add(places.as_ref(), field.into_field(), conflict);
                }
            }
        }
        Ok((planner.finish(), counted))
    }

    /// The plan of an object with nothing left for later: what fragments with `@defer` ask
    /// for is a part of it, and so is what they ask for of the objects in it.
    #[cfg(feature = "incremental-delivery")]
    fn build_at_once(
        self,
        selection_set: &SelectionSet,
        type_name: &str,
        object: ObjectRef<'_>,
    ) -> ServerResult<(Plan, Counted)> {
        let mut selected = Fields {
            fields: Vec::with_capacity(room_for(selection_set).max(Fields::FEW)),
            index: None,
            counted: Counted::default(),
            compared: crate::hash::HashSet::default(),
            known: Known::at_once(),
        };
        let spread = &mut UniqueNames::default();
        self.select(&selection_set.items, type_name, &mut selected, spread, None)?;
        let (count, mut counted) = (selected.fields.len(), selected.counted);
        self.count_planned(&mut counted, Selected::Fields, count.max(1))?;
        let places = Places::for_many(object, selected.fields.iter().map(Picked::name));
        let mut planner = Planner::new(self, type_name, object, count);
        for field in selected.fields {
            let conflict = field.conflict;
            let mut field = field.into_field();
            let selections = &mut field.node.selection_set.node;
            if !selections.items.is_empty() {
                selections.plans = Plans::at_once();
                self.query_env.prepared.grew(Plans::PLACE);
            }
            planner.add(places.as_ref(), field, conflict);
        }
        Ok((planner.finish(), counted))
    }

    /// The plan for `count` objects like this one, which has something left for later. Each
    /// that goes on keeps memory until all of it is sent, and cannot wait for room, as what
    /// it is in waits for its text. So once the request has as much as it may, the client
    /// gets the fields at once, which it has to be ready for. The same is so for those that
    /// would be in too many others.
    #[cfg(feature = "incremental-delivery")]
    #[cold]
    #[inline(never)]
    pub(super) fn plan_with_room<'s>(
        &self,
        plan: &'s Plan,
        selection_set: &SelectionSet,
        (object, count): (ObjectRef<'_>, usize),
    ) -> ServerResult<&'s Plan> {
        let Some(later) = &plan.later else {
            return Ok(plan);
        };
        let bytes = count.saturating_mul(memory_at_least(later));
        let room = if self.requested().has_room_for(bytes, self.limits()) {
            let room = self.query_env.room_for_parts();
            if later.depth <= room {
                return Ok(plan);
            }
            room
        } else {
            0
        };
        let mut is_made_here = false;
        let (plan, counted) = later.with_room(room, || {
            is_made_here = true;
            self.query_env
                .prepared
                .grew(size_of::<Plan>() + Later::PLACES);
            if room == 0 {
                self.build_at_once(selection_set, &plan.type_name, object)
            } else {
                self.build(selection_set, &plan.type_name, object, room)
            }
        })?;
        if self.query_env.tracks_plans() {
            self.note_plan(plan, &|| *counted, is_made_here)?;
        }
        Ok(plan)
    }

    /// Counts `count` objects of so many bytes that are resolved together, with their groups,
    /// whose paths are not known yet.
    #[cfg(feature = "incremental-delivery")]
    pub(super) fn hold_rows(
        &self,
        plan: &Plan,
        count: usize,
        each: usize,
    ) -> Option<HeldMemory<'a>> {
        self.query_env.later()?;
        let each = each + plan.later.as_deref().map_or(0, memory_at_least);
        Some(self.requested().hold_all(count.saturating_mul(each)))
    }

    /// Adds the fields of a selection set, each with the fragments that ask for it.
    #[cfg(feature = "incremental-delivery")]
    fn select_pieces<'s>(
        self,
        selection_set: &'s SelectionSet,
        origins: Option<OriginsOf<'_>>,
        type_name: &str,
        selected: &mut Fields<'s>,
        spread: &mut UniqueNames<'a>,
    ) -> ServerResult<()>
    where
        'a: 's,
    {
        let Some((_, pieces)) = origins else {
            return self.select(&selection_set.items, type_name, selected, spread, None);
        };
        let mut begin = 0;
        for (end, origin) in pieces {
            let piece = selection_set.items.get(begin..*end).unwrap_or_default();
            let from = origin.as_ref().map(|it| selected.known.number_of(it));
            self.select(piece, type_name, selected, spread, from)?;
            begin = *end;
        }
        Ok(())
    }

    /// The plan of an object with fields that only fragments with `@defer` ask for: one for
    /// what there is at once, and one for each group.
    #[cfg(feature = "incremental-delivery")]
    fn build_groups(
        self,
        (here, room): (&[Origin], usize),
        selected: Fields<'_>,
        type_name: &str,
        object: ObjectRef<'_>,
    ) -> ServerResult<(Plan, Counted)> {
        let Fields {
            mut fields,
            mut known,
            mut counted,
            ..
        } = selected;
        // Those that a fragment asks for were counted when they were found.
        let at_once = fields.iter().filter(|field| field.asked.is_at_once());
        self.count_planned(&mut counted, Selected::Fields, at_once.count().max(1))?;
        let pieces = fields.iter().map(|field| field.asked.size());
        let prepared = &self.query_env.prepared;
        let places = fields.len() * Plans::PLACE;
        prepared.grew(pieces.sum::<usize>() + known.size() + places);
        let mut here: Vec<_> = here.iter().map(|it| known.number_of(it)).collect();
        here.sort_unstable();
        let asked = fields.iter().map(|field| &field.asked);
        if let Some(instead) = too_deep(asked, &here, &known, room) {
            for field in &mut fields {
                field.asked.replace(&instead);
            }
        }
        let (at_once, sets) = split(fields, here, &known, |field| &field.asked);

        let plan = |set: &[u32], fields: Vec<Picked<'_>>, later: Later| {
            let places = Places::for_many(object, fields.iter().map(Picked::name));
            let mut planner = Planner::new(self, type_name, object, fields.len());
            for field in fields {
                let conflict = field.conflict;
                planner.add(places.as_ref(), field.into_part(set, &known), conflict);
            }
            let size = size_of_val(&*later.groups) + size_of_val(&*later.labels);
            self.query_env.prepared.grew(size);
            let is_empty = later.groups.is_empty() && later.labels.is_empty();
            planner.later = (!is_empty).then(|| Box::new(later));
            planner.finish()
        };
        let mut left: Vec<_> = sets.groups.into_iter().map(Some).collect();
        let mut inside: Vec<Vec<(usize, Group)>> = left.iter().map(|_| Vec::new()).collect();
        let mut top = Vec::new();
        // One that is in another one comes before that, which has it then.
        for (at, around) in sets.order {
            let Some((set, fields)) = left.get_mut(at).and_then(Option::take) else {
                continue;
            };
            let later = Later::new(Vec::new(), in_order(std::mem::take(&mut inside[at])));
            let plan = plan(&set, fields, later);
            let fragments = set.iter().map(|number| known.origin(*number).clone());
            let group = Group::new(fragments.collect(), plan);
            around
                .map_or(&mut top, |around| &mut inside[around])
                .push((at, group));
        }
        let later = Later::new(known.labels(), in_order(top));
        Ok((plan(&sets.here, at_once, later), counted))
    }

    /// Adds the fields a selection set asks of an object, those in fragments
    /// included. A field that is there already gets the new selections added to
    /// the ones it has, so it is only resolved once.
    ///
    /// `spread` has the fragments that are in already. What such a one asks for
    /// is there, so going over it again would only take time: twice as much for
    /// every level of fragments that each spread the next one twice.
    ///
    /// With `from`, they are what that fragment with `@defer` asks for.
    fn select<'s>(
        self,
        selections: &'s [Positioned<Selection>],
        type_name: &str,
        selected: &mut Fields<'s>,
        spread: &mut UniqueNames<'a>,
        from: From,
    ) -> ServerResult<()>
    where
        'a: 's,
    {
        for selection in selections {
            match &selection.node {
                Selection::Field(field) => {
                    // Many fragments may ask for the same fields, so each time counts.
                    #[cfg(feature = "incremental-delivery")]
                    if from.is_some() {
                        self.count_planned(&mut selected.counted, Selected::Fields, 1)?;
                    }
                    #[cfg(feature = "incremental-delivery")]
                    let is_compared = from.is_some() && selected.is_compared(&field.node);
                    #[cfg(not(feature = "incremental-delivery"))]
                    let is_compared = false;
                    let Some(first) = selected.first(&field.node.response_key().node) else {
                        selected.add(field, from);
                        continue;
                    };
                    #[cfg(feature = "incremental-delivery")]
                    first.ask(from);
                    // Even if there is nothing to add, an argument is not left out.
                    if first.conflict.is_none() && !is_compared {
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
                    let mut counted = Counted::default();
                    self.count_planned(&mut counted, Selected::Merged, copied + more.len())?;
                    let items = &mut first.merged().node.selection_set.node.items;
                    items.to_mut().extend(more.iter().cloned());
                    #[cfg(feature = "incremental-delivery")]
                    first.asked.grow(more.len());
                    let so_far = &mut selected.counted.merged;
                    *so_far = so_far.saturating_add(counted.merged);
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
                    if !self.applies(Some(&fragment.node.type_condition), type_name) {
                        continue;
                    }
                    let selections = &*fragment.node.selection_set.node.items;
                    #[cfg(feature = "incremental-delivery")]
                    let (from, is_new) = {
                        match selected.known.deferred(&found.node.directives) {
                            None => (from, selected.known.spread(name, from, spread)),
                            // All of it is there at once.
                            Some(_) if spread.contains(name) => (from, false),
                            Some(directive) => (self.defer(directive, selected, from)?, true),
                        }
                    };
                    #[cfg(not(feature = "incremental-delivery"))]
                    let is_new = spread.insert(name);
                    if is_new {
                        with_stack!(self.select(selections, type_name, selected, spread, from))?;
                    }
                }
                Selection::InlineFragment(fragment) => {
                    if !self.applies(fragment.node.type_condition.as_ref(), type_name) {
                        continue;
                    }
                    #[cfg(feature = "incremental-delivery")]
                    let from = {
                        match selected.known.deferred(&fragment.node.directives) {
                            None => from,
                            Some(directive) => self.defer(directive, selected, from)?,
                        }
                    };
                    let selections = &*fragment.node.selection_set.node.items;
                    with_stack!(self.select(selections, type_name, selected, spread, from))?;
                }
            }
        }
        Ok(())
    }

    /// Notes a fragment with `@defer`, and gives what is from it. It counts, as each is
    /// something to tell of.
    #[cfg(feature = "incremental-delivery")]
    fn defer(
        self,
        directive: &Directive,
        selected: &mut Fields<'_>,
        from: From,
    ) -> ServerResult<From> {
        self.count_planned(&mut selected.counted, Selected::Fields, 1)?;
        Ok(Some(selected.known.defer(directive, from)))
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

/// Makes the plan of an object, whose fields are counted, a field at a time.
struct Planner<'p, 'a> {
    scope: WriteScope<'a>,
    object: ObjectRef<'p>,
    type_name: &'p str,
    known: Option<(&'p Text, &'p MetaType)>,
    is_query: bool,
    fields: Vec<PlannedField>,
    #[cfg(feature = "incremental-delivery")]
    later: Option<Box<Later>>,
}

impl<'p, 'a: 'p> Planner<'p, 'a> {
    /// It is kept for as long as the document is, so there is only room for `count` fields.
    fn new(scope: WriteScope<'a>, type_name: &'p str, object: ObjectRef<'p>, count: usize) -> Self {
        let registry = &scope.schema_env.registry;
        Self {
            scope,
            object,
            type_name,
            known: registry.types.get_key_value(type_name),
            is_query: type_name == registry.query_type,
            fields: Vec::with_capacity(count),
            #[cfg(feature = "incremental-delivery")]
            later: None,
        }
    }

    fn add(
        &mut self,
        places: Option<&Places<'_>>,
        field: Positioned<Field>,
        conflict: Option<Difference>,
    ) {
        let registry = &self.scope.schema_env.registry;
        let key = Key::new(&field.node.response_key().node, self.fields.is_empty());
        let mut planned = plan_field(self.object, places, key, field);
        // These come before what the object has by the name.
        if self.is_query
            && let Some(field) = registry.query_field(&planned.field.node.name.node)
        {
            planned.source = Source::OfQuery(field);
            planned.guards = Guards::NONE;
        }
        if let Some(difference) = conflict {
            planned.source = Source::Conflict(difference);
            planned.guards = Guards::NONE;
        }
        let name = &planned.field.node.name.node;
        if planned.source == Source::Flattened {
            let number = flattened_number(self.object, registry, name);
            planned.parts = number.into_iter().collect();
        }
        let field = self.known.and_then(|(_, ty)| ty.field_by_name(name));
        planned.nullable = field.is_some_and(|field| !field.ty().ends_with('!'));
        planned.takes = field.is_none_or(MetaField::has_args);
        planned.types = field.map_or(0, |field| self.scope.types_in(field));
        if field.is_some_and(|field| registry.input_guards.guards(field)) {
            guard_inputs(&mut planned);
        }
        // The fields that every query has come as one, whatever resolves them. The
        // specification leaves it to the server whether a list is streamed.
        #[cfg(feature = "incremental-delivery")]
        {
            let stream = applied(&planned.field.node.directives, LaterDirective::Stream);
            planned.is_streamed = stream.is_some() && !matches!(planned.source, Source::OfQuery(_));
        }
        let last = self.fields.last().map_or(&[][..], |last| &last.parts);
        planned.moves = last != &*planned.parts;
        self.fields.push(planned);
    }

    fn finish(self) -> Plan {
        let Self {
            scope,
            object,
            type_name,
            fields,
            ..
        } = self;
        #[cfg(feature = "incremental-delivery")]
        let later = self.later;
        let query_env = scope.query_env;
        query_env
            .prepared
            .grew(size_of::<Plan>() + size_of_val(fields.as_slice()));
        let any =
            |wanted: &dyn Fn(&Source) -> bool| fields.iter().any(|field| wanted(&field.source));
        let calls = any(&|source| matches!(source, Source::Quick(_) | Source::Ready(_)));
        let is_checked = query_env.has_many_fields();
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
        let has_parts = later.is_some();
        #[cfg(feature = "incremental-delivery")]
        let immediate = if has_parts { NOT_IMMEDIATE } else { immediate };
        let keys = fields.iter().map(|field| field.key.json_len()).sum();
        let batches = any(&|source| matches!(source, Source::Batch(_)));
        #[cfg(feature = "incremental-delivery")]
        let batches = batches
            || later
                .iter()
                .any(|later| later.groups.iter().any(|group| group.plan.batches));
        Plan {
            type_name: match self.known {
                Some((name, _)) => name.clone(),
                None => type_name.to_owned().into(),
            },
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
        }
    }
}

/// The fields that were selected so far, each once.
struct Fields<'s> {
    fields: Vec<Picked<'s>>,
    /// Where they are, by the name that they have in the response. Only once there
    /// are many, a few are found sooner without.
    index: Option<HashMap<Name, usize>>,
    /// What was counted for them.
    counted: Counted,
    /// Where the fields are that were compared with the first ones of their names. A fragment
    /// that is deferred many times is gone through as often, and has the same fields.
    #[cfg(feature = "incremental-delivery")]
    compared: crate::hash::HashSet<*const Field>,
    /// The fragments with `@defer`.
    #[cfg(feature = "incremental-delivery")]
    known: Known<'s>,
}

/// Groups in the order of the document.
#[cfg(feature = "incremental-delivery")]
fn in_order(mut groups: Vec<(usize, Group)>) -> Vec<Group> {
    groups.sort_unstable_by_key(|(at, _)| *at);
    groups.into_iter().map(|(_, group)| group).collect()
}

/// A field that was selected.
struct Picked<'s> {
    /// The first one of the document with its name.
    field: &'s Positioned<Field>,
    /// The same with the selections of the others, if these have any.
    merged: Option<Box<Positioned<Field>>>,
    /// What is not the same for one of the others.
    conflict: Option<Difference>,
    /// What asks for it.
    #[cfg(feature = "incremental-delivery")]
    asked: Asked,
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

    /// Notes that it is asked for once more.
    #[cfg(feature = "incremental-delivery")]
    fn ask(&mut self, from: From) {
        let field = self.merged.as_deref().unwrap_or(self.field);
        let selections = field.node.selection_set.node.items.len();
        self.asked.once_more(from, selections);
    }

    /// The same as [`Self::into_field`] for a group of the fragments in `set`, or for the
    /// object itself.
    #[cfg(feature = "incremental-delivery")]
    fn into_part(mut self, set: &[u32], known: &Known<'_>) -> Positioned<Field> {
        let asked = std::mem::take(&mut self.asked);
        let mut field = self.into_field();
        // The items of a stream come after all that was asked for around it.
        if applied(&field.node.directives, LaterDirective::Stream).is_none()
            && let Some(origins) = asked.origins(set, known)
        {
            field.node.selection_set.node.plans = Plans::with_origins(origins);
        }
        field
    }
}

impl<'s> Fields<'s> {
    const FEW: usize = 16;

    /// Whether this very field was compared before. One without arguments and directives is
    /// as soon compared as looked for.
    #[cfg(feature = "incremental-delivery")]
    fn is_compared(&mut self, field: &Field) -> bool {
        let is_quick = field.arguments.is_empty() && field.directives.is_empty();
        !is_quick && !self.compared.insert(field)
    }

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
    fn add(&mut self, field: &'s Positioned<Field>, from: From) {
        #[cfg(not(feature = "incremental-delivery"))]
        let () = from;
        let field = Picked {
            field,
            merged: None,
            conflict: None,
            #[cfg(feature = "incremental-delivery")]
            asked: Asked::new(from, field.node.selection_set.node.items.len()),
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

/// Notes that there may be guards on what the arguments of a field have, so that it goes
/// the way of a field with a guard.
#[cold]
fn guard_inputs(planned: &mut PlannedField) {
    planned.source = match planned.source {
        Source::Now(slot) | Source::Nested(slot) => Source::Held(slot),
        Source::Quick(slot) | Source::Ready(slot) => Source::Call(slot),
        source @ (Source::Held(_)
        | Source::Call(_)
        | Source::Batch(_)
        | Source::BatchOfOne(_)
        | Source::Flattened) => source,
        // Nothing of the object is asked for these.
        Source::Typename | Source::OfQuery(_) | Source::Conflict(_) | Source::Unknown => return,
    };
    planned.guards = planned.guards.with_inputs(true);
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
        guards: Guards::NONE,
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
    let guarded = !place.guards.is_none();
    planned.source = match place.found {
        Found::Held if guarded || !plain => Source::Held(place.slot),
        Found::Held if field.selection_set.node.items.is_empty() => Source::Now(place.slot),
        Found::Held => Source::Nested(place.slot),
        Found::Quick if plain && !guarded && field.selection_set.node.items.is_empty() => {
            Source::Quick(place.slot)
        }
        Found::Quick if plain && !guarded => Source::Ready(place.slot),
        Found::Call | Found::Quick => Source::Call(place.slot),
        Found::Batch if only_later(field) => Source::Batch(place.slot),
        Found::Batch => Source::BatchOfOne(place.slot),
    };
    planned.parts = place.parts.into();
    planned.table = place.table;
    planned.guards = place.guards;
    planned
}
