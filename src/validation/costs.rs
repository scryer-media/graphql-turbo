// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What the operation of a request costs, and whether that is within the limits.
//!
//! One walk of the operation finds all of it. A fragment is gone into once for
//! each type it is spread on: spreads that lead to the same one can multiply with
//! every fragment on the way, so to go every way takes exponential time.

use crate::{
    CacheControl, ErrorCode, Pos, Positioned, ServerError, ServerResult,
    budget::Steps,
    hash::HashMap,
    parser::{
        types::{
            Directive, Field, FragmentDefinition, OperationDefinition, Selection, SelectionSet,
            TypeCondition,
        },
        with_stack,
    },
    registry::{MetaField, MetaType},
    validation::{
        Limits, ValidationResult,
        visitor::{RuleError, VisitorContext},
    },
};

/// The most that the complexity expression of a field is given for its selections. It is
/// the user's, and multiplies what a request can make as large as it likes: so half of the
/// bits of a number are left for the rest of it, whatever the width of a pointer.
const MOST_FOR_EXPRESSION: usize = usize::MAX >> (usize::BITS / 2);

impl Limits {
    /// Checks what is known when the walk is done.
    ///
    /// `is_exact` is `false` if the complexity depends on variables that are wrong.
    pub(super) fn check(&self, costs: &ValidationResult, is_exact: bool) -> ServerResult<()> {
        if let Some(limit) = self.complexity
            && is_exact
            && costs.complexity > limit
        {
            let (code, actual) = (ErrorCode::QueryTooComplex, Some(costs.complexity));
            return Err(self.refuse(code, "Query is too complex.", None, actual));
        }
        if let Some(limit) = self.depth
            && costs.depth > limit
        {
            let (code, actual) = (ErrorCode::QueryTooDeep, Some(costs.depth));
            return Err(self.refuse(code, "Query is nested too deep.", None, actual));
        }
        Ok(())
    }
}

/// What the limits of a document are compared with, beside what is in the
/// [`ValidationResult`]. Each number is refused if it is larger than the limit.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Measured {
    pub(crate) aliases: usize,
    pub(crate) recursive_depth: usize,
    pub(crate) nested_selections: usize,
    /// The most in one place.
    pub(crate) directives: usize,
    pub(crate) nested_directives: usize,
    pub(crate) introspection_depth: usize,
    /// The steps of [`Limits::comparisons`] that were taken.
    pub(crate) comparisons: usize,
}

pub(super) struct Costs {
    pub(super) result: ValidationResult,
    pub(super) measured: Measured,
    /// Whether a field computed its complexity, which may read variables.
    pub(super) computed: bool,
    /// What it left of [`Limits::comparisons`].
    pub(super) steps: Steps,
    /// What kept fields from computing their complexity.
    pub(super) errors: Vec<RuleError>,
    /// How many selections were visited.
    #[cfg(test)]
    visited: usize,
}

/// Finds out what an operation costs.
///
/// # Errors
///
/// Returns the first limit that it does not keep, but for those that
/// [`Limits::check`] is for.
pub(super) fn calculate<'a>(
    ctx: &VisitorContext<'a>,
    operation: &'a Positioned<OperationDefinition>,
    limits: &Limits,
) -> ServerResult<Costs> {
    let mut walk = Walk {
        ctx,
        operation: &operation.node,
        limits,
        fragments: HashMap::default(),
        aliases: 0,
        selections: 0,
        most_directives: 0,
        refused_directives: None,
        refused_nested: None,
        refused_aliases: None,
        cache_control: CacheControl::default(),
        computed: false,
        steps: ctx.comparisons.clone(),
        errors: Vec::new(),
        #[cfg(test)]
        visited: 0,
    };
    walk.directives(&operation.node.directives, operation.pos, || {
        "the operation".to_owned()
    });
    for variable in &operation.node.variable_definitions {
        walk.directives(&variable.node.directives, variable.pos, || {
            format!("the variable `${}`", crate::echo(&variable.node.name.node))
        });
    }
    let place = Place {
        ty: ctx.root_type(operation.node.ty),
        is_entity: false,
        may_exempt: limits.exempt_introspection,
    };
    let measure = walk.selection_set(&operation.node.selection_set, place, Level::default())?;
    if let Some(err) = walk.refused_directives {
        return Err(err);
    }
    if let Some(pos) = walk.refused_nested {
        let limit = limits.nested_directives;
        return Err(limits.refuse(
            ErrorCode::TooManyNestedDirectives,
            format!(
                "The number of directives on fields inside of each other cannot be greater than \
                 `{limit}`"
            ),
            Some(pos),
            Some(measure.directives),
        ));
    }
    if let (Some(pos), Some(limit)) = (walk.refused_aliases, limits.aliases) {
        return Err(limits.refuse(
            ErrorCode::AliasLimitExceeded,
            format!("The amount of aliases of the query cannot be greater than `{limit}`"),
            Some(pos),
            Some(measure.aliases),
        ));
    }

    if ctx.registry.uses_cache_control && !walk.cache_control.has_max_age() {
        walk.cache_control.max_age = CacheControl::NO_STORE;
    }
    Ok(Costs {
        result: ValidationResult {
            cache_control: walk.cache_control,
            complexity: measure.complexity,
            depth: measure.depth,
            selections: measure.selections,
        },
        measured: Measured {
            aliases: measure.aliases,
            recursive_depth: measure.inside.fields,
            nested_selections: measure.inside.all,
            directives: walk.most_directives,
            nested_directives: measure.directives,
            introspection_depth: measure.introspection_lists,
            comparisons: ctx.comparisons.left() - walk.steps.left(),
        },
        computed: walk.computed,
        steps: walk.steps,
        errors: walk.errors,
        #[cfg(test)]
        visited: walk.visited,
    })
}

/// What a selection set is on.
#[derive(Copy, Clone)]
struct Place<'a> {
    ty: Option<&'a MetaType>,
    /// Whether it is in the field `_entities`, whose objects answer for how long
    /// it may be cached.
    is_entity: bool,
    /// Whether what is below `__schema` and `__type` costs nothing here: only at the root, as
    /// a field in between can be a list, and multiply it. Always `false` without
    /// [`Limits::exempt_introspection`].
    may_exempt: bool,
}

/// How many selection sets are in each other.
#[derive(Copy, Clone, Default)]
struct Level {
    /// Those of fields.
    fields: usize,
    /// Those of fields and of fragments.
    all: usize,
}

impl Level {
    /// With the selection set of one more field.
    const fn in_field(self) -> Self {
        Self {
            fields: self.fields + 1,
            all: self.all + 1,
        }
    }

    /// With the selection set of one more fragment.
    const fn in_fragment(self) -> Self {
        Self {
            all: self.all + 1,
            ..self
        }
    }

    fn max(self, other: Self) -> Self {
        Self {
            fields: self.fields.max(other.fields),
            all: self.all.max(other.all),
        }
    }
}

/// What is in a selection set, with its fragments.
#[derive(Copy, Clone, Default)]
struct Measure {
    /// How many selection sets are in each other below this one. The two may be of
    /// different ways down.
    inside: Level,
    aliases: usize,
    selections: usize,
    /// How many lists of the types of a schema are in each other.
    introspection_lists: usize,
    /// How many custom directives run inside of each other.
    directives: usize,
    complexity: usize,
    /// How many fields are in each other.
    depth: usize,
}

/// A fragment, the type its fields are of, [`Place::is_entity`] and [`Place::may_exempt`].
type FragmentKey = (
    *const FragmentDefinition,
    Option<*const MetaType>,
    bool,
    bool,
);

struct Walk<'a, 'w> {
    ctx: &'w VisitorContext<'a>,
    operation: &'a OperationDefinition,
    limits: &'w Limits,
    fragments: HashMap<FragmentKey, Measure>,
    /// How many aliases there are so far.
    aliases: usize,
    /// How many selections there are so far.
    selections: usize,
    /// How many directives there are in the place with the most of them.
    most_directives: usize,
    refused_directives: Option<ServerError>,
    /// Where there are more directives inside of each other than the limit.
    refused_nested: Option<Pos>,
    /// Where there are more aliases than the limit.
    refused_aliases: Option<Pos>,
    /// The lowest max age, and the scope, that were met.
    cache_control: CacheControl,
    computed: bool,
    /// One for each complexity that is calculated for a further object of an interface.
    steps: Steps,
    errors: Vec<RuleError>,
    #[cfg(test)]
    visited: usize,
}

/// The error for the selection sets that are nested deeper than the limit, whether the
/// parser finds them or this walk. The parser does not go by fragments that are spread.
#[cold]
pub(crate) fn too_many_nested_selections(limits: &Limits, pos: Pos) -> ServerError {
    let limit = limits.nested_selections;
    limits.refuse(
        ErrorCode::TooManyNestedSelections,
        format!("The selection sets of the query cannot be nested deeper than `{limit}`"),
        Some(pos),
        None,
    )
}

/// The complexity of a field that has no other.
fn default_complexity(child: usize) -> usize {
    child.saturating_add(1)
}

impl<'a> Walk<'a, '_> {
    /// `level` is how many selection sets this one is in.
    fn selection_set(
        &mut self,
        selection_set: &'a Positioned<SelectionSet>,
        place: Place<'a>,
        level: Level,
    ) -> ServerResult<Measure> {
        let max_level = self.limits.recursive_depth;
        if level.fields > max_level {
            return Err(self.limits.refuse(
                ErrorCode::RecursionLimitExceeded,
                format!("The recursion depth of the query cannot be greater than `{max_level}`"),
                Some(selection_set.pos),
                None,
            ));
        }
        if level.all > self.limits.nested_selections {
            return Err(too_many_nested_selections(self.limits, selection_set.pos));
        }
        self.cache_object(place);
        if selection_set.node.items.is_empty()
            && self.ctx.registry.uses_cache_control
            && let Some(ty) = place.ty
        {
            // No field says what the objects do that an interface can be.
            self.cache(self.ctx.registry.cache_control_of_objects(ty, "__typename"));
        }

        let aliases_before = self.aliases;
        let selections_before = self.selections;
        let mut sum = Measure::default();
        for selection in &selection_set.node.items {
            #[cfg(test)]
            {
                self.visited += 1;
            }
            self.count_selections(1, selection.pos)?;
            let measure = match &selection.node {
                Selection::Field(field) => self.field(field, place, level)?,
                Selection::InlineFragment(fragment) => {
                    let pos = fragment.pos;
                    let fragment = &fragment.node;
                    self.directives(&fragment.directives, pos, || {
                        "an inline fragment".to_owned()
                    });
                    let place = match &fragment.type_condition {
                        Some(condition) => self.narrow(place, &condition.node),
                        None => place,
                    };
                    let mut measure = with_stack!(self.selection_set(
                        &fragment.selection_set,
                        place,
                        level.in_fragment()
                    ))?;
                    measure.inside = measure.inside.in_fragment();
                    measure
                }
                Selection::FragmentSpread(spread) => {
                    let name = &spread.node.fragment_name.node;
                    self.directives(&spread.node.directives, spread.pos, || {
                        format!("a spread of the fragment `{}`", crate::echo(name))
                    });
                    match self.ctx.fragment(name) {
                        Some(fragment) => {
                            self.directives(&fragment.node.directives, fragment.pos, || {
                                format!("the fragment `{}`", crate::echo(name))
                            });
                            self.fragment(&fragment.node, place, level, spread.pos)?
                        }
                        None => continue,
                    }
                }
            };
            sum.inside = sum.inside.max(measure.inside);
            sum.depth = sum.depth.max(measure.depth);
            sum.introspection_lists = sum.introspection_lists.max(measure.introspection_lists);
            sum.directives = sum.directives.max(measure.directives);
            // Fragments that spread others more than once double it with each.
            sum.complexity = sum.complexity.saturating_add(measure.complexity);

            if self.refused_aliases.is_none()
                && self.limits.aliases.is_some_and(|max| self.aliases > max)
            {
                self.refused_aliases = Some(selection_set.pos);
            }
        }
        sum.aliases = self.aliases - aliases_before;
        sum.selections = self.selections - selections_before;
        Ok(sum)
    }

    fn fragment(
        &mut self,
        fragment: &'a FragmentDefinition,
        place: Place<'a>,
        level: Level,
        pos: Pos,
    ) -> ServerResult<Measure> {
        let place = self.narrow(place, &fragment.type_condition.node);
        let key = (
            std::ptr::from_ref(fragment),
            place.ty.map(std::ptr::from_ref),
            place.is_entity,
            place.may_exempt,
        );
        if let Some(measure) = self.fragments.get(&key).copied() {
            let aliases = self.aliases.saturating_add(measure.aliases);
            let is_refused = self.limits.aliases.is_some_and(|max| aliases > max)
                && self.refused_aliases.is_none();
            // If it does not fit here, it is gone into for where that is.
            let fits = level.fields + measure.inside.fields <= self.limits.recursive_depth
                && level.all + measure.inside.all <= self.limits.nested_selections;
            if fits && !is_refused {
                self.count_selections(measure.selections, pos)?;
                self.aliases = aliases;
                return Ok(measure);
            }
        }
        // One that spreads itself is never done, and ends at the limit.
        let mut measure =
            with_stack!(self.selection_set(&fragment.selection_set, place, level.in_fragment()))?;
        measure.inside = measure.inside.in_fragment();
        self.fragments.insert(key, measure);
        Ok(measure)
    }

    /// `place` is what the directives are on, for the error.
    fn directives(
        &mut self,
        directives: &[Positioned<Directive>],
        pos: Pos,
        place: impl FnOnce() -> String,
    ) {
        self.most_directives = self.most_directives.max(directives.len());
        let max_directives = self.limits.directives;
        if directives.len() > max_directives && self.refused_directives.is_none() {
            self.refused_directives = Some(self.limits.refuse(
                ErrorCode::DirectiveLimitExceeded,
                format!(
                    "The number of directives on {} cannot be greater than `{max_directives}`",
                    place()
                ),
                Some(pos),
                Some(directives.len()),
            ));
        }
    }

    /// Counts the custom directives of a field, which run around those `inside`.
    fn nested_directives(&mut self, field: &Positioned<Field>, inside: usize) -> usize {
        // The two that are not run are the ones that every query may have many of.
        let own = field
            .node
            .directives
            .iter()
            .filter(|it| !matches!(it.node.name.node.as_str(), "include" | "skip"))
            .count();
        let count = inside.saturating_add(own);
        if count > self.limits.nested_directives && self.refused_nested.is_none() {
            self.refused_nested = Some(field.pos);
        }
        count
    }

    fn count_selections(&mut self, more: usize, pos: Pos) -> ServerResult<()> {
        self.selections = self.selections.saturating_add(more);
        let limit = self.limits.selections;
        if self.selections <= limit {
            return Ok(());
        }
        Err(self.limits.refuse(
            ErrorCode::TooManySelections,
            format!("The query has more than `{limit}` selections with its fragments written out"),
            Some(pos),
            None,
        ))
    }

    /// Counts the lists that lead from a type of the schema to others, and so back
    /// to itself. Each one in another multiplies the types there are.
    fn introspection_lists(
        &self,
        field: &Positioned<Field>,
        place: Place<'_>,
        inside: usize,
    ) -> ServerResult<usize> {
        let is_list = matches!(
            field.node.name.node.as_str(),
            "fields" | "interfaces" | "possibleTypes" | "inputFields"
        ) && place.ty.is_some_and(|ty| ty.name() == "__Type");
        let limit = self.limits.introspection_depth;
        if !is_list {
            return Ok(inside);
        }
        if inside < limit {
            return Ok(inside + 1);
        }
        Err(self.limits.refuse(
            ErrorCode::IntrospectionTooDeep,
            format!("The lists of an introspection query cannot be nested deeper than `{limit}`"),
            Some(field.pos),
            None,
        ))
    }

    fn field(
        &mut self,
        field: &'a Positioned<Field>,
        place: Place<'a>,
        level: Level,
    ) -> ServerResult<Measure> {
        let node = &field.node;
        self.directives(&node.directives, field.pos, || {
            format!("the field `{}`", crate::echo(&node.name.node))
        });
        if node.alias.is_some() {
            self.aliases = self.aliases.saturating_add(1);
        }

        let has_selections = node.selection_set.node.is_given();
        let is_typename = node.name.node == "__typename";
        let meta_field = place
            .ty
            .filter(|_| !is_typename)
            .and_then(|ty| self.ctx.field_by_name(ty, &node.name.node));
        let uses_cache_control = self.ctx.registry.uses_cache_control;
        let ty = meta_field
            .filter(|_| has_selections)
            .and_then(|field| field.concrete_type(self.ctx.registry));
        if uses_cache_control && let Some(parent) = place.ty {
            if let Some(meta_field) = meta_field {
                self.cache(self.ctx.registry.field_cache_control(parent, meta_field));
            }
            let name = &node.name.node;
            self.cache(self.ctx.registry.cache_control_of_objects(parent, name));
        }

        let mut measure = Measure::default();
        if has_selections {
            let inside = Place {
                ty,
                is_entity: ty.is_some_and(MetaType::is_entity_union),
                may_exempt: false,
            };
            measure =
                with_stack!(self.selection_set(&node.selection_set, inside, level.in_field()))?;
            measure.inside = measure.inside.in_field();
            measure.introspection_lists =
                self.introspection_lists(field, place, measure.introspection_lists)?;
            // No other field has these types, as no name of a schema begins like this.
            if place.may_exempt && ty.is_some_and(|ty| matches!(ty.name(), "__Schema" | "__Type")) {
                measure.depth = 0;
                measure.complexity = 0;
            }
        }
        measure.directives = self.nested_directives(field, measure.directives);
        if is_typename {
            measure.complexity = 0;
            measure.depth = 0;
            return Ok(measure);
        }
        measure.depth += 1;
        let computed = match (place.ty, meta_field) {
            (Some(MetaType::Object { .. }), Some(meta_field)) => {
                self.compute(meta_field, node, measure.complexity)
            }
            (Some(ty @ MetaType::Interface { .. }), Some(_)) => {
                self.compute_of_objects(ty, node, measure.complexity)?
            }
            _ => None,
        };
        measure.complexity = match computed {
            // None of the others may read its arguments either.
            Some(Err(err)) if self.ctx.values.is_used_up() => return Err(err),
            Some(computed) => {
                self.computed = true;
                computed.unwrap_or_else(|err| {
                    // One more than are kept shows that there are too many.
                    if self.errors.len() <= self.ctx.limits.errors {
                        self.errors.push(RuleError {
                            code: err.code.unwrap_or(ErrorCode::ValidationFailed),
                            ..RuleError::new(vec![field.pos], err.message)
                        });
                    }
                    0
                })
            }
            _ => default_complexity(measure.complexity),
        };
        Ok(measure)
    }

    /// The complexity of a field that is selected on an interface: the greatest that it
    /// has for one of the objects, if one of them has a way to calculate it.
    fn compute_of_objects(
        &mut self,
        interface: &MetaType,
        node: &Field,
        child: usize,
    ) -> ServerResult<Option<ServerResult<usize>>> {
        let registry = self.ctx.registry;
        let name = &node.name.node;
        let Some((fields, has_default)) = registry.costs_of_objects(interface, name) else {
            return Ok(None);
        };
        let mut greatest = if has_default {
            default_complexity(child)
        } else {
            0
        };
        for (at, meta_field) in fields.enumerate() {
            // The first one is what a field of an object takes as well.
            if at > 0 && self.steps.take(1).is_none() {
                return Err(self.limits.refuse(
                    ErrorCode::TooManyComplexityCalculations,
                    "Too many objects calculate the complexity of the fields of interfaces.",
                    None,
                    None,
                ));
            }
            match self.compute(meta_field, node, child) {
                Some(Ok(complexity)) => greatest = greatest.max(complexity),
                Some(Err(err)) => return Ok(Some(Err(err))),
                None => {}
            }
        }
        Ok(Some(Ok(greatest)))
    }

    /// The complexity of a field that the schema has a way to calculate it for.
    fn compute(
        &self,
        meta_field: &MetaField,
        node: &Field,
        child: usize,
    ) -> Option<ServerResult<usize>> {
        let variables = &self.operation.variable_definitions;
        let child = child.min(MOST_FOR_EXPRESSION);
        let complexity = meta_field.complexity()?;
        Some(complexity.compute(self.ctx, variables, node, child))
    }

    /// The place under a type condition. An object stays what it is under that of
    /// an interface or a union.
    fn narrow(&self, place: Place<'a>, condition: &'a TypeCondition) -> Place<'a> {
        if let Some(ty) = place.ty
            && ty.name() == condition.on.node.as_str()
        {
            return place;
        }
        let condition = self.ctx.type_by_name(&condition.on.node);
        let stays = matches!(place.ty, Some(MetaType::Object { .. }))
            && condition.is_some_and(MetaType::is_abstract);
        Place {
            ty: if stays { place.ty } else { condition },
            ..place
        }
    }

    fn cache_object(&mut self, place: Place<'a>) {
        let registry = self.ctx.registry;
        let Some(ty) = place.ty.filter(|_| registry.uses_cache_control) else {
            return;
        };
        if let MetaType::Object { cache_control, .. } = ty {
            self.cache(*cache_control);
        }
        // The objects of `_entities` answer for the field.
        if place.is_entity && !ty.is_entity_union() && ty.lacks_max_age() {
            self.cache(registry.max_age_if_unset());
        }
    }

    fn cache(&mut self, met: CacheControl) {
        self.cache_control = self.cache_control.merge(&met);
    }
}

#[cfg(test)]
#[allow(clippy::diverging_sub_expression)]
mod tests {
    use std::{sync::mpsc, thread, time::Duration};

    use futures_util::stream::BoxStream;

    use super::*;
    use crate::{
        EmptyMutation, Object, Schema, SimpleObject, Subscription,
        document_cache::selected_operation, parser::parse_query,
    };

    struct Query;

    #[derive(SimpleObject)]
    #[graphql(internal)]
    struct MySimpleObj {
        #[graphql(complexity = 0)]
        a: i32,
        #[graphql(complexity = 0)]
        b: String,
        #[graphql(complexity = 5)]
        c: i32,
    }

    #[derive(Copy, Clone)]
    struct MyObj;

    #[Object(internal)]
    #[allow(unreachable_code)]
    impl MyObj {
        async fn a(&self) -> i32 {
            todo!()
        }

        async fn b(&self) -> i32 {
            todo!()
        }

        async fn c(&self) -> MyObj {
            todo!()
        }
    }

    #[Object(internal)]
    #[allow(unreachable_code)]
    impl Query {
        async fn value(&self) -> i32 {
            todo!()
        }

        async fn simple_obj(&self) -> MySimpleObj {
            todo!()
        }

        #[graphql(complexity = "count * child_complexity + 2")]
        #[allow(unused_variables)]
        async fn simple_objs(
            &self,
            #[graphql(default_with = "5")] count: usize,
        ) -> Vec<MySimpleObj> {
            todo!()
        }

        async fn obj(&self) -> MyObj {
            todo!()
        }

        #[graphql(complexity = "5 * child_complexity")]
        async fn obj2(&self) -> MyObj {
            todo!()
        }

        #[graphql(complexity = "count * child_complexity")]
        #[allow(unused_variables)]
        async fn objs(&self, #[graphql(default_with = "5")] count: usize) -> Vec<MyObj> {
            todo!()
        }

        #[graphql(complexity = 3)]
        async fn d(&self) -> MyObj {
            todo!()
        }
    }

    struct Subscription;

    #[Subscription(internal)]
    impl Subscription {
        async fn value(&self) -> BoxStream<'static, i32> {
            todo!()
        }

        async fn obj(&self) -> BoxStream<'static, MyObj> {
            todo!()
        }

        #[graphql(complexity = "count * child_complexity")]
        #[allow(unused_variables)]
        async fn objs(
            &self,
            #[graphql(default_with = "5")] count: usize,
        ) -> BoxStream<'static, Vec<MyObj>> {
            todo!()
        }

        #[graphql(complexity = 3)]
        async fn d(&self) -> BoxStream<'static, MyObj> {
            todo!()
        }
    }

    const NO_LIMITS: Limits = Limits {
        errors: Limits::DEFAULT.errors,
        comparisons: usize::MAX,
        recursive_depth: 1000,
        nested_selections: 1000,
        selections: usize::MAX,
        document_items: usize::MAX,
        introspection_depth: usize::MAX,
        execution_errors: usize::MAX,
        input_values: usize::MAX,
        input_reads: usize::MAX,
        response_bytes: usize::MAX,
        directives: usize::MAX,
        nested_directives: usize::MAX,
        waiting: usize::MAX,
        held: usize::MAX,
        ahead: usize::MAX,
        looked_at: u32::MAX,
        walk_least: usize::MAX,
        walk_per_entry: usize::MAX,
        exempt_introspection: false,
        #[cfg(feature = "incremental-delivery")]
        label_bytes: usize::MAX,
        aliases: None,
        complexity: None,
        depth: None,
        input: crate::int_width::InputRules::DEFAULT,
    };

    #[track_caller]
    fn costs_of(query: &str, operation: Option<&str>, limits: &Limits) -> ServerResult<Costs> {
        let registry =
            Schema::<Query, EmptyMutation, Subscription>::create_registry(Default::default());
        let doc = parse_query(query).unwrap();
        let mut ctx = VisitorContext::new(&registry, &doc, None, operation);
        ctx.limits.errors = limits.errors;
        let operation = selected_operation(&doc, operation).unwrap();
        calculate(&ctx, operation, limits)
    }

    #[test]
    fn no_more_errors_are_kept_than_show_that_there_are_too_many() {
        let fields = (0..500)
            .map(|n| format!("a{n}: simpleObjs(count: \"x\") {{ a }} "))
            .collect::<String>();
        let limits = Limits {
            errors: 3,
            ..NO_LIMITS
        };
        let costs = costs_of(&format!("{{ {fields} }}"), None, &limits).unwrap();
        assert_eq!(costs.errors.len(), 4);
        assert_eq!(costs.result.selections, 1000);
    }

    #[track_caller]
    fn check_complexity(query: &str, expect_complexity: usize) {
        let costs = costs_of(query, None, &NO_LIMITS).unwrap();
        assert_eq!(costs.result.complexity, expect_complexity);
    }

    #[track_caller]
    fn check_depth(query: &str, expect_depth: usize) {
        let costs = costs_of(query, None, &NO_LIMITS).unwrap();
        assert_eq!(costs.result.depth, expect_depth);
    }

    #[test]
    fn simple_object() {
        check_complexity(
            r#"{
                simpleObj { a b }
            }"#,
            1,
        );

        check_complexity(
            r#"{
                simpleObj { a b c }
            }"#,
            6,
        );

        check_complexity(
            r#"{
                simpleObjs(count: 7) { a b c }
            }"#,
            7 * 5 + 2,
        );
    }

    #[test]
    fn an_empty_selection_set_is_a_level() {
        check_complexity("{ obj {} }", 1);
        check_complexity("{ simpleObjs(count: 7) {} }", 2);
        check_complexity("{}", 0);
        check_depth("{ obj { c {} } }", 2);
        check_depth("{}", 0);
        let limits = Limits {
            recursive_depth: 1,
            ..NO_LIMITS
        };
        assert!(costs_of("{ obj {} }", None, &limits).is_ok());
        let err = costs_of("{ obj { c {} } }", None, &limits).err().unwrap();
        assert_eq!(err.code, Some(ErrorCode::RecursionLimitExceeded));
    }

    #[test]
    fn complex_object() {
        check_complexity(
            r#"
        {
            value #1
        }"#,
            1,
        );

        check_complexity(
            r#"
        {
            value #1
            d #3
        }"#,
            4,
        );

        check_complexity(
            r#"
        {
            value obj { #2
                a b #2
            }
        }"#,
            4,
        );

        check_complexity(
            r#"
        {
            value obj { #2
                a b obj { #3
                    a b obj { #3
                        a #1
                    }
                }
            }
        }"#,
            9,
        );

        check_complexity(
            r#"
        fragment A on MyObj {
            a b ... A2 #2
        }

        fragment A2 on MyObj {
            obj { # 1
                a # 1
            }
        }

        query {
            obj { # 1
                ... A
            }
        }"#,
            5,
        );

        check_complexity(
            r#"
        {
            obj { # 1
                ... on MyObj {
                    a b #2
                    ... on MyObj {
                        obj { #1
                            a #1
                        }
                    }
                }
            }
        }"#,
            5,
        );

        check_complexity(
            r#"
        {
            objs(count: 10) {
                a b
            }
        }"#,
            20,
        );

        check_complexity(
            r#"
        {
            objs {
                a b
            }
        }"#,
            10,
        );

        check_complexity(
            r#"
        fragment A on MyObj {
            a b
        }

        query {
            objs(count: 10) {
                ... A
            }
        }"#,
            20,
        );
    }

    /// A chain of fragments, each of which spreads the next one twice, so there are
    /// `2 ^ (length - 1)` ways to the last one.
    fn doubling(length: usize, last: &str) -> String {
        let mut query = "{ obj { ...F1 } }\n".to_owned();
        for n in 1..length {
            let next = n + 1;
            query += &format!("fragment F{n} on MyObj {{ a ...F{next} ...F{next} }}\n");
        }
        query + &format!("fragment F{length} on MyObj {{ {last} }}")
    }

    /// Runs what takes no time unless it goes every way.
    fn costs_in_time(query: String, limits: Limits) -> Result<Costs, (String, Vec<Pos>)> {
        let (sender, receiver) = mpsc::channel();
        thread::spawn(move || sender.send(costs_of(&query, None, &limits)));
        receiver
            .recv_timeout(Duration::from_secs(60))
            .expect("the walk to finish")
            .map_err(|err| (err.message.clone(), err.locations().to_vec()))
    }

    #[test]
    fn a_selection_is_visited_once_for_all_limits() {
        let limits = Limits {
            directives: 1,
            aliases: Some(1 << 9),
            complexity: Some(1 << 10),
            depth: Some(2),
            recursive_depth: 32,
            ..NO_LIMITS
        };
        let costs = costs_in_time(doubling(10, "x: a @skip(if: false)"), limits).unwrap();
        assert_eq!(costs.result.complexity, 1 << 10);
        assert_eq!(costs.result.depth, 2);
        // The field and the spread of the operation, a field and two spreads in
        // each fragment, and a field in the last one.
        assert_eq!(costs.visited, 2 + 9 * 3 + 1);
    }

    #[test]
    fn only_the_operation_and_its_fragments_are_visited() {
        let query = r#"
        query A { value ...F }
        query B { value value value }
        fragment F on Query { value }
        fragment G on Query { value value }
        "#;
        assert_eq!(costs_of(query, Some("A"), &NO_LIMITS).unwrap().visited, 3);
        assert_eq!(costs_of(query, Some("B"), &NO_LIMITS).unwrap().visited, 3);
    }

    #[test]
    fn complexity_does_not_overflow() {
        let costs = costs_in_time(doubling(100, "a"), NO_LIMITS).unwrap();
        assert_eq!(costs.result.complexity, usize::MAX);
        let query = doubling(100, "a").replacen("obj", "obj2", 1);
        let costs = costs_in_time(query, NO_LIMITS).unwrap();
        // The expression is given no more than this, and has room for five times as much.
        let most = if usize::BITS == 64 {
            4_294_967_295
        } else {
            65_535
        };
        assert_eq!(costs.result.complexity, 5 * most);
    }

    #[test]
    fn nesting_of_chained_fragments() {
        let limits = Limits {
            errors: Limits::DEFAULT.errors,
            comparisons: usize::MAX,
            nested_selections: 41,
            ..NO_LIMITS
        };
        assert!(costs_in_time(doubling(40, "a"), limits).is_ok());
        let (message, _) = costs_in_time(doubling(40, "c { a }"), limits)
            .err()
            .unwrap();
        assert_eq!(
            message,
            "The selection sets of the query cannot be nested deeper than `41`"
        );
    }

    #[test]
    fn a_cycle_ends_at_the_limit() {
        let limits = Limits {
            errors: Limits::DEFAULT.errors,
            comparisons: usize::MAX,
            nested_selections: 128,
            ..NO_LIMITS
        };
        let query = "{ obj { ...F } } fragment F on MyObj { ...F ...F }";
        assert!(costs_in_time(query.to_string(), limits).is_err());
    }

    #[test]
    fn a_fragment_that_fits_once_may_not_fit_deeper() {
        let query = "{ obj { ...F c { c { ...F } } } } fragment F on MyObj { c { a } }";
        let fields = |recursive_depth| Limits {
            recursive_depth,
            ..NO_LIMITS
        };
        let all = |nested_selections| Limits {
            nested_selections,
            ..NO_LIMITS
        };
        for (fits, too_deep) in [(fields(4), fields(3)), (all(5), all(4))] {
            assert!(costs_of(query, None, &fits).is_ok());
            let err = costs_of(query, None, &too_deep).err().unwrap();
            // The selections of `c` in the fragment.
            assert_eq!(
                err.locations(),
                [Pos {
                    line: 1,
                    column: 59
                }]
            );
        }
    }

    #[test]
    fn directives_of_chained_fragments() {
        let limits = Limits {
            directives: 1,
            ..NO_LIMITS
        };
        assert!(costs_in_time(doubling(40, "a @x"), limits).is_ok());
        let err = costs_in_time(doubling(40, "a @x @y"), limits)
            .err()
            .unwrap();
        assert_eq!(
            err,
            (
                "The number of directives on the field `a` cannot be greater than `1`".to_string(),
                vec![Pos {
                    line: 41,
                    column: 25
                }]
            )
        );
    }

    #[test]
    fn aliases_of_chained_fragments() {
        // Far more than can be counted one by one, and one more bit is still a number.
        const BITS: usize = if usize::BITS == 64 { 39 } else { 30 };
        let limits = Limits {
            aliases: Some(1 << BITS),
            ..NO_LIMITS
        };
        assert!(costs_in_time(doubling(BITS + 1, "a"), limits).is_ok());
        // One alias for each way to the last fragment.
        assert!(costs_in_time(doubling(BITS + 1, "b: a"), limits).is_ok());
        let (message, _) = costs_in_time(doubling(BITS + 2, "b: a"), limits)
            .err()
            .unwrap();
        assert_eq!(
            message,
            format!(
                "The amount of aliases of the query cannot be greater than `{}`",
                1_u64 << BITS
            )
        );
    }

    #[test]
    fn an_alias_error_is_where_the_limit_is_passed() {
        let query = "{ obj { ...F\n...F } }\nfragment F on MyObj { x: a y: b }";
        let limits = |aliases| Limits {
            aliases: Some(aliases),
            ..NO_LIMITS
        };
        assert!(costs_of(query, None, &limits(4)).is_ok());
        let err = costs_of(query, None, &limits(3)).err().unwrap();
        assert_eq!(
            err.locations(),
            [Pos {
                line: 3,
                column: 21
            }]
        );
    }

    #[test]
    fn a_fragment_on_two_types() {
        // What a field costs is a matter of the type it is selected on.
        check_complexity(
            r#"
        fragment A on MyObj { a b }
        { obj { ...A c { ...A } } d { ...A } }
        "#,
            (1 + 2 + 1 + 2) + 3,
        );
    }

    #[test]
    fn a_fragment_at_two_depths() {
        let fragment = "fragment A on MyObj { c { a } }";
        check_depth(
            &format!("{fragment} {{ obj {{ ...A c {{ c {{ ...A }} }} }} }}"),
            5,
        );
        check_depth(
            &format!("{fragment} {{ obj {{ c {{ c {{ ...A }} }} ...A }} }}"),
            5,
        );
        check_depth(
            &format!("{fragment} {{ obj {{ c {{ c {{ c {{ a }} }} }} ...A }} }}"),
            5,
        );
    }

    #[test]
    fn depth() {
        check_depth(
            r#"{
            value #1
        }"#,
            1,
        );

        check_depth(
            r#"
        {
            obj { #1
                a b #2
            }
        }"#,
            2,
        );

        check_depth(
            r#"
        {
            obj { # 1
                a b c { # 2
                    a b c { # 3
                        a b # 4
                    }
                }
            }
        }"#,
            4,
        );

        check_depth(
            r#"
        fragment A on MyObj {
            a b ... A2 #2
        }

        fragment A2 on MyObj {
            obj {
                a #3
            }
        }

        query {
            obj { # 1
                ... A
            }
        }"#,
            3,
        );

        check_depth(
            r#"
        {
            obj { # 1
                ... on MyObj {
                    a b #2
                    ... on MyObj {
                        obj {
                            a #3
                        }
                    }
                }
            }
        }"#,
            3,
        );
    }

    #[test]
    fn complex_subscription() {
        check_complexity(
            r#"
        subscription {
            value #1
        }"#,
            1,
        );

        check_complexity(
            r#"
        subscription {
            value #1
            d #3
        }"#,
            4,
        );

        check_complexity(
            r#"
        subscription {
            value obj { #2
                a b #2
            }
        }"#,
            4,
        );

        check_complexity(
            r#"
        subscription {
            value obj { #2
                a b obj { #3
                    a b obj { #3
                        a #1
                    }
                }
            }
        }"#,
            9,
        );

        check_complexity(
            r#"
        fragment A on MyObj {
            a b ... A2 #2
        }

        fragment A2 on MyObj {
            obj { # 1
                a # 1
            }
        }

        subscription query {
            obj { # 1
                ... A
            }
        }"#,
            5,
        );

        check_complexity(
            r#"
        subscription {
            obj { # 1
                ... on MyObj {
                    a b #2
                    ... on MyObj {
                        obj { #1
                            a #1
                        }
                    }
                }
            }
        }"#,
            5,
        );

        check_complexity(
            r#"
        subscription {
            objs(count: 10) {
                a b
            }
        }"#,
            20,
        );

        check_complexity(
            r#"
        subscription {
            objs {
                a b
            }
        }"#,
            10,
        );

        check_complexity(
            r#"
        fragment A on MyObj {
            a b
        }

        subscription query {
            objs(count: 10) {
                ... A
            }
        }"#,
            20,
        );

        check_complexity(
            r#"
            query {
                obj2 { a b }
            }"#,
            10,
        );
    }
}
