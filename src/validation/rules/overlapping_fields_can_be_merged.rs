// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{
    cmp::Reverse,
    ops::{Deref, DerefMut, Range},
    slice,
};

use crate::hash::{HashMap, HashSet};
use crate::{
    Positioned,
    budget::{Stepped, Steps},
    merged_fields::{conflict, same_arguments, same_directives},
    parser::types::{ExecutableDocument, Field, Selection, SelectionSet},
    registry::{MetaField, MetaType, MetaTypeName, Registry},
    validation::{
        usage::Definition,
        visitor::{RuleError, Visitor, VisitorContext},
    },
};

/// Checks that the fields with one name in a response can be one field.
///
/// They also need the same custom directives in the same order, which the specification
/// has no rule for: a field is resolved once, inside of its directives, so none of them
/// could be left out or added.
///
/// The rest is `FieldsInSetCanBeMerged` of the
/// [specification](https://spec.graphql.org/September2025/#sec-Field-Selection-Merging),
/// for all fields with one name at a time instead of for each pair of them.
///
/// The fields of each selection set, and those that a fragment leads to, are
/// collected once. What is in one of them is compared once, wherever in the
/// document it is used. Where several meet, only the names that the smaller ones
/// have are looked for in the largest one, and sets of them that met before are
/// not compared again.
///
/// The selections of fields that are equal are one selection set from then on.
///
/// None of this is done where no selection set has a fragment or a name twice, as
/// no two fields can meet then.
#[derive(Default)]
pub struct OverlappingFieldsCanBeMerged<'a> {
    /// How many there are in the document.
    selection_set_count: usize,
    selection_count: usize,
    /// Whether two fields may have one name in one object of the response.
    may_meet: bool,
    /// Those of the fragments are first, with the indices of these.
    parts: Vec<Part<'a>>,
    /// The selection sets of the parts.
    selection_sets: Vec<&'a SelectionSet>,
    /// The fields of the parts, by name.
    fields: Collected<'a>,
    /// The fragments that the parts spread.
    spreads: Vec<usize>,
    /// For each fragment the last part that was found to spread it, counted from 1.
    found: Vec<usize>,
    /// For each fragment the last search for all fields that reached it.
    reached: Vec<usize>,
    searches: usize,
    /// What is left to look at: the merged selections of fields, as the parts from
    /// an index of `pending_parts` on, up to those of the next one.
    pending: Vec<(Check, usize)>,
    pending_parts: Vec<usize>,
    /// The sets of members that were compared, each found from the one without its
    /// last member. The empty one is 0.
    compared: HashMap<(Check, usize, Member), usize>,
    errors: Vec<RuleError>,
    /// The pairs of fields in `errors`.
    reported: HashSet<(usize, usize)>,
    /// Whether two fields have the same of something, by their addresses. This has
    /// those that it took a while to find out for.
    same: HashMap<(Compared, usize, usize), bool>,
    /// Room that is used again.
    stack: Vec<(slice::Iter<'a, Positioned<Selection>>, Option<&'a MetaType>)>,
    group: Vec<FieldUse<'a>>,
    ranges: Vec<Fields>,
    /// How many more steps may be taken.
    steps: Steps,
}

/// The fields that were collected. Each one that is put here takes a step.
#[derive(Default)]
struct Collected<'a>(Vec<FieldUse<'a>>);

impl<'a> Collected<'a> {
    fn push(&mut self, field: FieldUse<'a>, _stepped: Stepped) {
        self.0.push(field);
    }

    /// Puts those of a range here once more.
    fn repeat(&mut self, fields: Range<usize>, _stepped: Stepped) {
        self.0.extend_from_within(fields);
    }

    fn truncate(&mut self, len: usize) {
        self.0.truncate(len);
    }
}

impl<'a> Deref for Collected<'a> {
    type Target = [FieldUse<'a>];

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl DerefMut for Collected<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

/// What the fields with one name in a response have to agree on.
#[derive(Copy, Clone, Eq, PartialEq, Hash)]
enum Check {
    /// The shape of what they return, `SameResponseShape`. All fields have to.
    Shape = 1,
    /// The field, its arguments and its directives. Those that one object can have have to.
    Field = 2,
    Both = 3,
}

/// What of two fields is compared.
#[derive(Copy, Clone, Eq, PartialEq, Hash)]
enum Compared {
    Arguments,
    Directives,
}

/// The selections of a field, or of equal fields, or of a fragment.
struct Part<'a> {
    selection_sets: Range<usize>,
    on_type: Option<&'a MetaType>,
    /// Which checks its fields were compared for, as the bits of [`Check`].
    checked: u8,
    /// What is in the selection sets, once it was collected.
    own: Option<Own>,
    /// The fields with those of the fragments it leads to, once they were
    /// collected.
    all: Option<Range<usize>>,
}

/// Fields, and the fragments that are spread next to them.
#[derive(Clone)]
struct Own {
    fields: Range<usize>,
    spreads: Range<usize>,
}

/// Fields that meet others.
#[derive(Copy, Clone, Eq, PartialEq, Ord, PartialOrd, Hash)]
struct Member {
    part: usize,
    /// Whether those of the fragments it leads to are with them.
    is_all: bool,
}

/// The fields of a member, by how many these are, and where they start.
type Fields = (Reverse<usize>, Member, usize);

#[derive(Copy, Clone)]
struct FieldUse<'a> {
    name: &'a str,
    /// The first bytes of the name, which most names differ in.
    start: u64,
    field: &'a Positioned<Field>,
    parent: Option<&'a MetaType>,
    /// What it selects, if it does.
    part: Option<usize>,
}

impl<'a> FieldUse<'a> {
    fn key(&self) -> (u64, &'a str) {
        (self.start, self.name)
    }

    fn parent_addr(&self) -> usize {
        self.parent.map_or(0, |ty| std::ptr::from_ref(ty).addr())
    }

    /// The type that the field returns, if it is known.
    fn ty(&self, ctx: &VisitorContext<'a>) -> Option<&'a str> {
        if self.field.node.name.node.as_str() == "__typename" {
            return Some("String!");
        }
        self.meta(ctx).map(MetaField::ty)
    }

    fn meta(&self, ctx: &VisitorContext<'a>) -> Option<&'a MetaField> {
        ctx.field_by_name(self.parent?, self.field.node.name.node.as_str())
    }

    /// The type of what the field selects.
    fn concrete_type(&self, ctx: &VisitorContext<'a>) -> Option<&'a MetaType> {
        self.meta(ctx)?.concrete_type(ctx.registry)
    }

    /// Whether the two only differ in their arguments, their directives and what they
    /// select.
    fn is_same_field(&self, other: &Self) -> bool {
        self.name == other.name
            && self.parent_addr() == other.parent_addr()
            && self.field.node.name.node == other.field.node.name.node
    }
}

/// Whether a field has a `@stream`. It is not one with any other then, not even with one
/// that is the same: a list is streamed once. A field with many directives is refused
/// before it gets here, as each has to be there once.
#[cfg(feature = "incremental-delivery")]
fn is_streamed(field: &Field) -> bool {
    let mut directives = field.directives.iter();
    directives.any(|directive| directive.node.name.node == "stream")
}

/// Compares like the name, as far as it goes.
fn start_of(name: &str) -> u64 {
    let mut start = [0; 8];
    let len = name.len().min(8);
    start[..len].copy_from_slice(&name.as_bytes()[..len]);
    u64::from_be_bytes(start)
}

/// Whether all of the selections are fields, each with a name of its own. This is
/// false for a long list, for which it is not looked at.
fn has_own_names(selection_set: &SelectionSet) -> bool {
    const LONG: usize = 24;

    let mut names = [""; LONG];
    let items = &*selection_set.items;
    if items.len() > LONG {
        return false;
    }
    for (index, item) in items.iter().enumerate() {
        let Selection::Field(field) = &item.node else {
            return false;
        };
        let name = field.node.response_key().node.as_str();
        if names[..index].contains(&name) {
            return false;
        }
        names[index] = name;
    }
    true
}

/// Puts equal fields next to each other, the first one in the document first.
fn sort_equal(fields: &mut [FieldUse<'_>]) {
    fields.sort_unstable_by(|a, b| {
        (a.key(), a.parent_addr(), a.field.pos).cmp(&(b.key(), b.parent_addr(), b.field.pos))
    });
}

impl<'a> Visitor<'a> for OverlappingFieldsCanBeMerged<'a> {
    fn enter_selection_set(
        &mut self,
        _ctx: &mut VisitorContext<'a>,
        selection_set: &'a Positioned<SelectionSet>,
    ) {
        self.selection_set_count += 1;
        self.selection_count += selection_set.node.items.len();
        self.may_meet = self.may_meet || !has_own_names(&selection_set.node);
    }

    fn exit_document(&mut self, ctx: &mut VisitorContext<'a>, _doc: &'a ExecutableDocument) {
        if !self.may_meet {
            return;
        }
        self.steps = std::mem::take(&mut ctx.comparisons);
        self.parts.reserve(self.selection_set_count);
        self.selection_sets.reserve(self.selection_set_count);
        self.fields.0.reserve(self.selection_count);
        let fragments = ctx.usage.fragments();
        self.found = vec![0; fragments.len()];
        self.reached = vec![0; fragments.len()];
        for index in fragments.clone() {
            if let Definition::Fragment(_, fragment) = ctx.usage.definition(index) {
                let on_type = ctx.type_by_name(&fragment.node.type_condition.node.on.node);
                self.add_part(&fragment.node.selection_set.node, on_type);
            }
        }
        for index in ctx.usage.operations() {
            let (_, operation) = ctx.usage.operation(index);
            let on_type = ctx.root_type(operation.node.ty);
            let part = self.add_part(&operation.node.selection_set.node, on_type);
            self.check(ctx, part);
        }
        // Those that no operation leads to. The ones that lead to others are first,
        // so that these are checked with them.
        let mut is_spread = vec![false; fragments.len()];
        for index in fragments
            .clone()
            .filter(|index| self.parts[*index].checked == 0)
        {
            for spread in ctx.usage.spreads(index) {
                if let Some(spread) = spread.fragment {
                    is_spread[spread] = true;
                }
            }
        }
        for index in fragments.clone().filter(|index| !is_spread[*index]) {
            self.check(ctx, index);
        }
        for index in fragments {
            self.check(ctx, index);
        }

        ctx.comparisons = std::mem::take(&mut self.steps);
        if ctx.comparisons.is_exhausted() {
            return;
        }
        let mut errors = std::mem::take(&mut self.errors);
        errors.sort_by(|a, b| a.locations.cmp(&b.locations));
        ctx.append_errors(errors);
    }
}

impl<'a> OverlappingFieldsCanBeMerged<'a> {
    fn add_part(
        &mut self,
        selection_set: &'a SelectionSet,
        on_type: Option<&'a MetaType>,
    ) -> usize {
        let start = self.selection_sets.len();
        self.selection_sets.push(selection_set);
        self.parts.push(Part {
            selection_sets: start..start + 1,
            on_type,
            checked: 0,
            own: None,
            all: None,
        });
        self.parts.len() - 1
    }

    /// Checks a part and all that it leads to.
    fn check(&mut self, ctx: &VisitorContext<'a>, part: usize) {
        self.push_part(Check::Both, part);
        let mut parts = Vec::new();
        let mut fields = Vec::new();
        let mut members = Vec::new();
        while let Some((check, start)) = self.pending.pop() {
            parts.clear();
            parts.extend(self.pending_parts.drain(start..));
            if self.steps.is_exhausted() || self.errors.len() > ctx.limits.errors {
                self.pending.clear();
                self.pending_parts.clear();
                return;
            }
            fields.clear();
            members.clear();
            if let [part] = parts[..] {
                self.expand(ctx, check, part, &mut fields, &mut members);
            } else {
                for part in parts.iter().copied() {
                    self.push_part(check, part);
                    let own = self.own(ctx, part);
                    if !self.spend(1 + own.spreads.len()) {
                        break;
                    }
                    if !own.fields.is_empty() {
                        members.push(Member {
                            part,
                            is_all: false,
                        });
                    }
                    for at in own.spreads {
                        let part = self.spreads[at];
                        self.push_part(check, part);
                        members.push(Member { part, is_all: true });
                    }
                }
            }
            self.check_members(ctx, check, &mut fields, &members);
        }
    }

    /// Finds the fields of a part with those of the fragments it leads to that were
    /// not checked yet. All of these are checked with it. The others are members.
    ///
    /// So a long chain of fragments is gone through once, and not again from each of
    /// them.
    fn expand(
        &mut self,
        ctx: &VisitorContext<'a>,
        check: Check,
        part: usize,
        fields: &mut Vec<FieldUse<'a>>,
        members: &mut Vec<Member>,
    ) {
        let bits = check as u8;
        self.searches += 1;
        let search = self.searches;
        if let Some(reached) = self.reached.get_mut(part) {
            *reached = search;
        }
        let mut left = vec![part];
        while let Some(part) = left.pop() {
            let own = self.own(ctx, part);
            if !self.spend(1 + own.spreads.len()) {
                return;
            }
            fields.extend_from_slice(&self.fields[own.fields]);
            for at in own.spreads {
                let part = self.spreads[at];
                if std::mem::replace(&mut self.reached[part], search) == search {
                    continue;
                }
                let checked = &mut self.parts[part].checked;
                if *checked & bits == bits {
                    members.push(Member { part, is_all: true });
                } else {
                    *checked |= bits;
                    left.push(part);
                }
            }
        }
    }

    /// Notes to look at a part alone, if that was not done yet.
    fn push_part(&mut self, check: Check, part: usize) {
        let bits = check as u8;
        let checked = &mut self.parts[part].checked;
        if *checked & bits != bits {
            *checked |= bits;
            self.pending.push((check, self.pending_parts.len()));
            self.pending_parts.push(part);
        }
    }

    /// Collects the fields of a part, without those of its fragments.
    fn own(&mut self, ctx: &VisitorContext<'a>, part: usize) -> Own {
        if let Some(own) = &self.parts[part].own {
            return own.clone();
        }
        let (fields, spreads) = (self.fields.len(), self.spreads.len());
        let on_type = self.parts[part].on_type;
        let mut stack = std::mem::take(&mut self.stack);
        stack.clear();
        for selection_set in self.parts[part].selection_sets.clone() {
            stack.push((self.selection_sets[selection_set].items.iter(), on_type));
            while let Some((items, on_type)) = stack.last_mut() {
                let on_type = *on_type;
                let Some(item) = items.next() else {
                    stack.pop();
                    continue;
                };
                let Some(stepped) = self.steps.take(1) else {
                    break;
                };
                match &item.node {
                    Selection::Field(field) => {
                        let name = field.node.response_key().node.as_str();
                        let field = FieldUse {
                            name,
                            start: start_of(name),
                            field,
                            parent: on_type,
                            part: None,
                        };
                        self.fields.push(field, stepped);
                    }
                    Selection::InlineFragment(fragment) => {
                        let on_type = match &fragment.node.type_condition {
                            Some(condition) => ctx.type_by_name(&condition.node.on.node),
                            None => on_type,
                        };
                        stack.push((fragment.node.selection_set.node.items.iter(), on_type));
                    }
                    Selection::FragmentSpread(spread) => {
                        if let Some(index) = ctx.usage.fragment(&spread.node.fragment_name.node)
                            && std::mem::replace(&mut self.found[index], part + 1) != part + 1
                        {
                            self.spreads.push(index);
                        }
                    }
                }
            }
        }
        self.stack = stack;
        self.merge_equal(ctx, fields);
        let own = Own {
            fields: fields..self.fields.len(),
            spreads: spreads..self.spreads.len(),
        };
        self.parts[part].own = Some(own.clone());
        own
    }

    /// Makes one of each of the equal fields from `start` on. That has the
    /// selections of all of them.
    fn merge_equal(&mut self, ctx: &VisitorContext<'a>, start: usize) {
        sort_equal(&mut self.fields[start..]);
        let mut end = start;
        for at in start..self.fields.len() {
            let mut field = self.fields[at];
            let selection_set = &field.field.node.selection_set.node;
            let last = self.fields[start..end].last().copied();
            if let Some(last) = last.filter(|last| self.is_same(last, &field)) {
                if selection_set.items.is_empty() {
                    continue;
                }
                match last.part {
                    Some(part) => {
                        self.selection_sets.push(selection_set);
                        self.parts[part].selection_sets.end += 1;
                    }
                    // Those before it have `{}`.
                    None => {
                        let on_type = field.concrete_type(ctx);
                        self.fields[end - 1].part = Some(self.add_part(selection_set, on_type));
                    }
                }
                continue;
            }
            if !selection_set.items.is_empty() {
                let on_type = field.concrete_type(ctx);
                field.part = Some(self.add_part(selection_set, on_type));
            }
            self.fields[end] = field;
            end += 1;
        }
        self.fields.truncate(end);
    }

    /// Collects the fields of a fragment and of those that it leads to.
    fn all(&mut self, ctx: &VisitorContext<'a>, part: usize) -> Range<usize> {
        if let Some(all) = &self.parts[part].all {
            return all.clone();
        }
        let own = self.own(ctx, part);
        let all = if own.spreads.is_empty() {
            own.fields
        } else {
            self.searches += 1;
            self.reached[part] = self.searches;
            let mut found = vec![part];
            let mut next = 0;
            // The rest of a chain of fragments, if that was collected before. It is
            // not used where there are other ways, which may lead to the same fields.
            let mut rest = None;
            while let Some(part) = found.get(next).copied() {
                next += 1;
                let spreads = self.own(ctx, part).spreads;
                if !self.spend(1 + spreads.len()) {
                    break;
                }
                if next == found.len() && spreads.len() == 1 {
                    rest = self.parts[self.spreads[spreads.start]].all.clone();
                    if rest.is_some() {
                        break;
                    }
                }
                for at in spreads {
                    let part = self.spreads[at];
                    if std::mem::replace(&mut self.reached[part], self.searches) != self.searches {
                        found.push(part);
                    }
                }
            }
            let start = self.fields.len();
            for part in found {
                let fields = self.own(ctx, part).fields;
                let Some(stepped) = self.steps.take(fields.len()) else {
                    break;
                };
                self.fields.repeat(fields, stepped);
            }
            if let Some(rest) = rest
                && let Some(stepped) = self.steps.take(rest.len())
            {
                self.fields.repeat(rest, stepped);
            }
            sort_equal(&mut self.fields[start..]);
            let mut end = start;
            for at in start..self.fields.len() {
                let field = self.fields[at];
                let last = self.fields[start..end].last().copied();
                if last.is_none_or(|last| {
                    !std::ptr::eq(last.field, field.field)
                        && (last.part.is_some()
                            || field.part.is_some()
                            || !self.is_same(&last, &field))
                }) {
                    self.fields[end] = field;
                    end += 1;
                }
            }
            self.fields.truncate(end);
            start..end
        };
        self.parts[part].all = Some(all.clone());
        all
    }

    /// Compares fields with each other and with those of members, and these with
    /// each other. Those of one member are, or will be, compared elsewhere.
    fn check_members(
        &mut self,
        ctx: &VisitorContext<'a>,
        check: Check,
        fields: &mut Vec<FieldUse<'a>>,
        members: &[Member],
    ) {
        if !self.spend(members.len()) || fields.is_empty() && members.len() < 2 {
            return;
        }
        let mut ranges = std::mem::take(&mut self.ranges);
        ranges.clear();
        for member in members {
            let fields = if member.is_all {
                self.all(ctx, member.part)
            } else {
                self.own(ctx, member.part).fields
            };
            if self.steps.is_exhausted() {
                break;
            }
            ranges.push((Reverse(fields.len()), *member, fields.start));
        }
        self.compare(ctx, check, fields, &mut ranges);
        self.ranges = ranges;
    }

    fn compare(
        &mut self,
        ctx: &VisitorContext<'a>,
        check: Check,
        fields: &mut Vec<FieldUse<'a>>,
        members: &mut Vec<Fields>,
    ) {
        if self.steps.is_exhausted() {
            return;
        }
        // Sets that share the large ones begin with the same.
        members.sort_unstable();
        members.dedup();

        let mut set = 0;
        let mut known = 0;
        for (_, member, _) in members.iter() {
            match self.compared.get(&(check, set, *member)) {
                Some(next) => set = *next,
                None => break,
            }
            known += 1;
        }
        if known == members.len() && fields.is_empty() {
            return;
        }
        for (_, member, _) in &members[known..] {
            let next = self.compared.len() + 1;
            self.compared.insert((check, set, *member), next);
            set = next;
        }

        // The names of the others are looked for either in each of those that were
        // compared with each other, or only in the largest.
        let count = |members: &[Fields]| -> usize {
            members.iter().map(|(Reverse(count), ..)| count).sum()
        };
        let first = members.len().min(1);
        let mut split = known.max(first);
        let looked_for = fields.len() + count(&members[split..]);
        if looked_for.saturating_mul(split) > fields.len() + count(&members[first..]) {
            split = first;
        }
        let (bases, others) = members.split_at_mut(split);
        if !self.spend(count(others)) {
            return;
        }
        fields.reserve(count(others));
        for (Reverse(count), _, start) in others.iter() {
            fields.extend_from_slice(&self.fields[*start..start + count]);
        }
        sort_equal(fields);
        let mut group = std::mem::take(&mut self.group);
        for same in fields.chunk_by(|a, b| a.name == b.name) {
            group.clear();
            group.extend_from_slice(same);
            let key = same[0].key();
            for (Reverse(count), _, start) in bases.iter_mut() {
                // The names before this one are done.
                let left = &self.fields[*start..*start + *count];
                let done = left.partition_point(|field| field.key() < key);
                group.extend(left[done..].iter().take_while(|field| field.key() == key));
                *start += done;
                *count -= done;
            }
            if !self.spend(bases.len()) || !self.check_group(ctx, check, &mut group) {
                break;
            }
        }
        self.group = group;
    }

    /// Checks fields that have one name in the response. Returns `false` if there
    /// is no use to go on.
    fn check_group(
        &mut self,
        ctx: &VisitorContext<'a>,
        check: Check,
        group: &mut Vec<FieldUse<'a>>,
    ) -> bool {
        if group.len() > 1 {
            if !self.spend(group.len()) {
                return false;
            }
            // The first one in the document is the one that is right.
            group.sort_unstable_by_key(|field| field.field.pos);
            group.dedup_by(|a, b| std::ptr::eq(a.field, b.field));
        }
        self.check_fields(ctx, check, group);
        !self.steps.is_exhausted() && self.errors.len() <= ctx.limits.errors
    }

    fn check_fields(&mut self, ctx: &VisitorContext<'a>, check: Check, group: &[FieldUse<'a>]) {
        if group.len() == 1 {
            return self.push_selections(check, group);
        }
        let object = |field: &FieldUse<'a>| {
            field
                .parent
                .filter(|ty| matches!(ty, MetaType::Object { .. }))
                .map(std::ptr::from_ref)
        };
        let first = group.iter().find_map(object);
        let is_one_object = group
            .iter()
            .all(|field| object(field).is_none_or(|object| Some(object) == first));

        if check != Check::Shape && is_one_object {
            self.check_same_field(group);
        } else if check != Check::Shape {
            // Fields of different objects are never in one response. Those of an
            // interface may be those of any object.
            let mut of_objects = Vec::<Vec<_>>::new();
            let mut of_any = Vec::new();
            let mut index = HashMap::default();
            for field in group {
                let Some(object) = object(field) else {
                    of_any.push(*field);
                    continue;
                };
                let idx = *index.entry(object).or_insert(of_objects.len());
                if idx == of_objects.len() {
                    of_objects.push(Vec::new());
                }
                of_objects[idx].push(*field);
            }
            for mut fields in of_objects {
                if !self.spend(of_any.len()) {
                    return;
                }
                fields.extend_from_slice(&of_any);
                self.check_same_field(&fields);
                self.push_selections(Check::Field, &fields);
            }
        }
        if check != Check::Field {
            self.check_same_shape(ctx, group);
        }

        match check {
            Check::Both if !is_one_object => self.push_selections(Check::Shape, group),
            Check::Field if !is_one_object => {}
            _ => self.push_selections(check, group),
        }
    }

    /// Notes to look at the merged selections of fields.
    fn push_selections(&mut self, check: Check, fields: &[FieldUse<'a>]) {
        let start = self.pending_parts.len();
        let parts = fields.iter().filter_map(|field| field.part);
        self.pending_parts.extend(parts);
        self.pending_parts[start..].sort_unstable();
        let (mut end, all) = (start, self.pending_parts.len());
        for at in start..all {
            let part = self.pending_parts[at];
            if end == start || self.pending_parts[end - 1] != part {
                self.pending_parts[end] = part;
                end += 1;
            }
        }
        self.pending_parts.truncate(end);
        match end - start {
            0 => {}
            1 => {
                if let Some(part) = self.pending_parts.pop() {
                    self.push_part(check, part);
                }
            }
            _ => self.pending.push((check, start)),
        }
    }

    /// Uses up some of the steps. Returns `false` if there are too few left.
    fn spend(&mut self, steps: usize) -> bool {
        self.steps.take(steps).is_some()
    }

    /// Whether two fields only differ in what they select.
    fn is_same(&mut self, a: &FieldUse<'a>, b: &FieldUse<'a>) -> bool {
        let (a_field, b_field) = (&a.field.node, &b.field.node);
        a.is_same_field(b)
            && self.has_same(Compared::Arguments, a_field, b_field)
            && self.has_same(Compared::Directives, a_field, b_field)
    }

    /// Whether two fields have the same arguments, in any order, or the same custom
    /// directives, in one order. This takes a step for each value that is compared, and
    /// says no once there are too few left.
    fn has_same(&mut self, what: Compared, a: &'a Field, b: &'a Field) -> bool {
        /// What takes more steps is not compared again.
        const LONG: usize = 16;

        let is_empty = match what {
            Compared::Arguments => a.arguments.is_empty() && b.arguments.is_empty(),
            Compared::Directives => a.directives.is_empty() && b.directives.is_empty(),
        };
        if is_empty || std::ptr::eq(a, b) {
            return true;
        }
        #[cfg(feature = "incremental-delivery")]
        if matches!(what, Compared::Directives) && (is_streamed(a) || is_streamed(b)) {
            return false;
        }
        let addr = |field: &Field| std::ptr::from_ref(field).addr();
        let key = (what, addr(a), addr(b));
        if let Some(same) = self.same.get(&key) {
            return *same;
        }
        let before = self.steps.left();
        let spend = &mut |steps| self.spend(steps);
        let same = match what {
            Compared::Arguments => same_arguments(&a.arguments, &b.arguments, spend),
            Compared::Directives => same_directives(a, b, spend),
        };
        if before - self.steps.left() > LONG {
            self.same.insert(key, same);
        }
        same
    }

    fn check_same_field(&mut self, fields: &[FieldUse<'a>]) {
        let first = &fields[0].field;
        for FieldUse { name, field, .. } in &fields[1..] {
            if first.node.name.node != field.node.name.node {
                self.report(name, first, field, || {
                    format!(
                        "\"{}\" and \"{}\" are different fields",
                        crate::echo(&first.node.name.node),
                        crate::echo(&field.node.name.node)
                    )
                });
                continue;
            }
            for (what, reason) in [
                (Compared::Arguments, "they have differing arguments"),
                (Compared::Directives, "they have differing directives"),
            ] {
                if self.has_same(what, &first.node, &field.node) {
                    continue;
                }
                if self.steps.is_exhausted() {
                    return;
                }
                #[cfg(feature = "incremental-delivery")]
                let reason = match what {
                    Compared::Directives
                        if is_streamed(&first.node) || is_streamed(&field.node) =>
                    {
                        "one of them is streamed"
                    }
                    _ => reason,
                };
                self.report(name, first, field, || reason.to_string());
                break;
            }
        }
    }

    fn check_same_shape(&mut self, ctx: &VisitorContext<'a>, fields: &[FieldUse<'a>]) {
        let mut fields = fields
            .iter()
            .filter_map(|field| Some((field.name, field.field, field.ty(ctx)?)));
        let Some((_, first, first_ty)) = fields.next() else {
            return;
        };
        for (name, field, ty) in fields {
            if ty != first_ty && !same_shape(ctx.registry, first_ty, ty) {
                self.report(name, first, field, || {
                    format!("they return conflicting types \"{first_ty}\" and \"{ty}\"")
                });
            }
        }
    }

    fn report(
        &mut self,
        name: &str,
        first: &'a Positioned<Field>,
        field: &'a Positioned<Field>,
        reason: impl FnOnce() -> String,
    ) {
        let addr = |field: &Positioned<Field>| std::ptr::from_ref(field).addr();
        if self.reported.insert((addr(first), addr(field))) {
            self.errors.push(RuleError::new(
                vec![first.pos, field.pos],
                conflict(name, &reason()),
            ));
        }
    }
}

/// Whether the values of two types look the same in a response, up to what is
/// selected of objects.
fn same_shape(registry: &Registry, a: &str, b: &str) -> bool {
    match (MetaTypeName::create(a), MetaTypeName::create(b)) {
        (MetaTypeName::NonNull(a), MetaTypeName::NonNull(b))
        | (MetaTypeName::List(a), MetaTypeName::List(b)) => same_shape(registry, a, b),
        (MetaTypeName::Named(a), MetaTypeName::Named(b)) => {
            let is_composite = |ty| registry.types.get(ty).is_some_and(MetaType::is_composite);
            a == b || (is_composite(a) && is_composite(b))
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn factory<'a>() -> OverlappingFieldsCanBeMerged<'a> {
        OverlappingFieldsCanBeMerged::default()
    }

    #[test]
    fn same_field_on_different_type() {
        expect_passes_rule!(
            factory,
            r#"
          {
           pet {
            ... on Dog {
                doesKnowCommand(dogCommand: SIT)
            }
            ... on Cat {
                doesKnowCommand(catCommand: JUMP)
            }
           }
          }
        "#,
        );
    }

    #[test]
    fn same_field_on_same_type() {
        expect_fails_rule!(
            factory,
            r#"
          {
           pet {
            ... on Dog {
                doesKnowCommand(dogCommand: SIT)
            }
            ... on Dog {
                doesKnowCommand(dogCommand: Heel)
            }
           }
          }
        "#,
        );
    }

    #[test]
    fn same_alias_on_different_type() {
        expect_passes_rule!(
            factory,
            r#"
          {
           pet {
            ... on Dog {
                volume: barkVolume
            }
            ... on Cat {
                volume: meowVolume
            }
           }
          }
        "#,
        );
    }

    struct Query;

    #[crate::Object(internal)]
    impl Query {
        async fn a(&self) -> Query {
            Query
        }

        async fn value(&self, number: Option<i32>) -> i32 {
            number.unwrap_or_default()
        }

        async fn sum(&self, of: Vec<i32>) -> i32 {
            of.iter().sum()
        }
    }

    /// How many steps the document takes, and how many conflicts it has.
    fn steps(query: &str) -> (usize, usize) {
        steps_within(query, crate::validation::Limits::DEFAULT.comparisons).unwrap()
    }

    /// The same, or `None` if the document takes more than `most` steps.
    fn steps_within(query: &str, most: usize) -> Option<(usize, usize)> {
        let schema =
            crate::Schema::new(Query, crate::EmptyMutation, crate::EmptySubscription).unwrap();
        let document = crate::parser::parse_query(query).unwrap();
        let mut ctx = VisitorContext::new(&schema.0.env.registry, &document, None, None);
        ctx.comparisons = Steps::new(most);
        let mut rule = OverlappingFieldsCanBeMerged::default();
        crate::validation::visitor::visit(&mut rule, &mut ctx, &document);
        (!ctx.comparisons.is_exhausted()).then(|| (most - ctx.comparisons.left(), ctx.errors.len()))
    }

    /// Each operation leads to another part of one chain of fragments.
    #[test]
    fn the_way_through_fragments_takes_steps() {
        const LONG: usize = 200;
        let chain = many(LONG, |i| {
            format!("fragment F{i} on Query {{ ...F{} }} ", i + 1)
        });
        let end = format!(
            "fragment F{LONG} on Query {{ value }} fragment C on Query {{ a {{ value }} }} "
        );
        let operation = |i| format!("query Q{i} {{ ...F{i} ...C }} ");
        let first_long = format!("{}{chain}{end}", many(LONG, operation));
        assert_eq!(steps_within(&first_long, 5_000), None);
        // What was found out for the end of the chain is used for the rest.
        let first_short = format!("{}{chain}{end}", many(LONG, |i| operation(LONG - 1 - i)));
        let steps = steps_within(&first_short, 5_000);
        assert!(matches!(steps, Some((_, 0))), "{steps:?}");
    }

    /// Two equal arguments, which meet again in each of many fragments.
    #[test]
    fn the_values_of_arguments_take_steps() {
        const LONG: usize = 1_000;
        const WRAPPERS: usize = 50;
        let list = "1 ".repeat(LONG);
        let wrappers = many(WRAPPERS, |i| {
            format!("fragment H{i} on Query {{ t{i}: __typename ...F ...G }} ")
        });
        let spreads = many(WRAPPERS, |i| format!("...H{i} "));
        let query = |last: &str| {
            format!(
                "query Warm {{ {spreads} }} query Cold {{ {spreads} }} {wrappers} \
                 fragment F on Query {{ sum(of: [{list} 1]) }} \
                 fragment G on Query {{ sum(of: [{list} {last}]) }}"
            )
        };
        assert_eq!(steps_within(&query("1"), LONG), None);
        // The two are compared once.
        let steps = steps_within(&query("1"), 5 * LONG);
        assert!(matches!(steps, Some((LONG.., 0))), "{steps:?}");
        // The last item is looked at.
        let steps = steps_within(&query("2"), 5 * LONG);
        assert!(matches!(steps, Some((LONG.., 1))), "{steps:?}");
    }

    #[test]
    fn equal_arguments_merge_in_any_order() {
        for (a, b, conflicts) in [
            (
                "x: 1, y: [{ p: 1, q: \"s\" }]",
                "y: [{ q: \"s\", p: 1 }], x: 1",
                0,
            ),
            (
                "x: 1, y: [{ p: 1, q: \"s\" }]",
                "y: [{ q: \"t\", p: 1 }], x: 1",
                1,
            ),
            ("x: 1, y: [1, 2]", "x: 1, y: [2, 1]", 1),
            ("x: $v", "x: $v", 0),
            ("x: $v", "x: $w", 1),
            ("x: 1", "x: 1, y: 1", 1),
            ("x: 1", "y: 1", 1),
        ] {
            let query = format!("{{ value({a}) value({b}) }}");
            assert_eq!(steps(&query).1, conflicts, "{query}");
        }
    }

    #[test]
    fn custom_directives_have_to_be_the_same() {
        for (a, b, conflicts) in [
            ("", "@x", 1),
            ("@x", "", 1),
            ("@x", "@x", 0),
            ("@x", "@y", 1),
            ("@x @y", "@x @y", 0),
            ("@x @y", "@y @x", 1),
            ("@x", "@x @x", 1),
            ("@x(a: 1, b: [2])", "@x(b: [2], a: 1)", 0),
            ("@x(a: 1)", "@x(a: 2)", 1),
            ("@x(a: 1)", "@x", 1),
            // These say whether each of the two is there.
            ("@include(if: $a)", "", 0),
            ("@include(if: $a) @x", "@x @skip(if: $b)", 0),
            ("@include(if: $a)", "@x @skip(if: $b)", 1),
        ] {
            for query in [
                format!("{{ value {a} value {b} }}"),
                format!("{{ value {a} ...F }} fragment F on Query {{ value {b} }}"),
                format!("{{ a {a} {{ value }} a {b} {{ value }} }}"),
                format!("{{ a {{ a {a} {{ value }} }} a {{ a {b} {{ value }} }} }}"),
            ] {
                assert_eq!(steps(&query).1, conflicts, "{query}");
            }
        }
        // The arguments of the field are looked at first, and one error is enough.
        assert_eq!(steps("{ value(number: 1) value @x }").1, 1);
        // Fields of different objects do not meet.
        expect_passes_rule!(
            factory,
            "{ pet { ... on Dog { name @x } ... on Cat { name } } }",
        );
    }

    /// Equal directives with a long argument, which meet again in many fragments.
    #[test]
    fn the_arguments_of_directives_take_steps() {
        const LONG: usize = 1_000;
        let list = "1 ".repeat(LONG);
        let wrappers = many(50, |i| {
            format!("fragment H{i} on Query {{ t{i}: __typename ...F ...G }} ")
        });
        let spreads = many(50, |i| format!("...H{i} "));
        let query = format!(
            "query Warm {{ {spreads} }} query Cold {{ {spreads} }} {wrappers} \
             fragment F on Query {{ value @x(of: [{list}]) }} \
             fragment G on Query {{ value @x(of: [{list}]) }}"
        );
        assert_eq!(steps_within(&query, LONG), None);
        // The two are compared once.
        let steps = steps_within(&query, 5 * LONG);
        assert!(matches!(steps, Some((LONG.., 0))), "{steps:?}");
    }

    fn many(count: usize, text: impl Fn(usize) -> String) -> String {
        (0..count).map(text).collect()
    }

    /// Documents that use a large fragment many times.
    #[test]
    fn the_steps_grow_with_the_document() {
        let values = |n| many(n, |i| format!("f{i}: value "));
        let shapes: [(&str, &dyn Fn(usize) -> String); 10] = [
            ("alone", &|n| {
                let uses = many(n, |i| format!("a{i}: a {{ ...F }} "));
                format!("{{ {uses} }} fragment F on Query {{ {} }}", values(n))
            }),
            ("next to a field", &|n| {
                let uses = many(n, |i| format!("a{i}: a {{ f{i}: value x: value ...F }} "));
                format!("{{ {uses} }} fragment F on Query {{ {} }}", values(n))
            }),
            ("next to two others", &|n| {
                let uses = many(n, |i| format!("a{i}: a {{ ...F ...G ...H{i} }} "));
                let small = many(n, |i| format!("fragment H{i} on Query {{ f{i}: value }} "));
                format!(
                    "{{ {uses} }} fragment F on Query {{ {0} x: value }} fragment G on Query {{ {0} }} {small}",
                    values(n)
                )
            }),
            ("in the selections of a field of both", &|n| {
                let uses = many(n, |i| format!("a{i}: a {{ a {{ y{i}: value }} ...F }} "));
                format!(
                    "{{ {uses} }} fragment F on Query {{ a {{ {} }} }}",
                    values(n)
                )
            }),
            ("in equal fields", &|n| {
                let uses = many(n, |i| format!("a {{ y{i}: value ...F }} "));
                format!("{{ {uses} }} fragment F on Query {{ {} }}", values(n))
            }),
            ("with equal fields", &|n| {
                let uses = many(n, |i| format!("a{i}: a {{ a {{ y{i}: value }} ...F }} "));
                let equal = "a { value } ".repeat(n);
                format!("{{ {uses} }} fragment F on Query {{ {equal} }}")
            }),
            ("over nested ones", &|n| {
                let uses = many(n, |i| format!("a{i}: a {{ ...N0 }} "));
                let nested = many(20, |i| {
                    let next = i + 1;
                    format!(
                        "fragment N{i} on Query {{ a {{ ...N{next} }} b: a {{ value ...N{next} }} }} "
                    )
                });
                format!(
                    "{{ {uses} }} {nested} fragment N20 on Query {{ {} }}",
                    values(n)
                )
            }),
            ("over fragments that spread each other", &|n| {
                let uses = many(n, |i| format!("a{i}: a {{ x: value ...N0 }} "));
                let nested = many(20, |i| {
                    let next = i + 1;
                    format!("fragment N{i} on Query {{ n{i}: value ...N{next} ...F }} ")
                });
                format!(
                    "{{ {uses} }} {nested} fragment N20 on Query {{ value }} fragment F on Query {{ {} }}",
                    values(n)
                )
            }),
            ("many in one set", &|n| {
                let uses = many(n, |i| format!("...F{i} "));
                let small = many(n, |i| {
                    format!("fragment F{i} on Query {{ f{i}: value value }} ")
                });
                format!("{{ {uses} {} }} {small}", values(n))
            }),
            ("not at all", &|n| {
                format!("{{ {} }}", "a { a { value } } ".repeat(n))
            }),
        ];
        for (name, shape) in shapes {
            let (small, medium, large) = (shape(50), shape(250), shape(1000));
            let [a, b, c] = [&small, &medium, &large].map(|query| steps(query));
            println!("{name}: {} {} {}", a.0, b.0, c.0);
            assert_eq!((a.1, b.1, c.1), (0, 0, 0), "{name}");
            // Five times, and then four times as much.
            assert!(b.0 <= 6 * a.0, "{name}: {} and {}", a.0, b.0);
            assert!(c.0 <= 5 * b.0, "{name}: {} and {}", b.0, c.0);
        }
    }

    struct X;

    #[crate::Object(internal)]
    impl X {
        async fn node(&self) -> Option<Node> {
            None
        }

        async fn value(&self, number: Option<i32>) -> i32 {
            number.unwrap_or_default()
        }

        async fn kind(&self) -> i32 {
            1
        }
    }

    struct Y;

    #[crate::Object(internal)]
    impl Y {
        async fn node(&self) -> Option<Node> {
            None
        }

        async fn value(&self, number: Option<i32>) -> i32 {
            number.unwrap_or_default()
        }

        async fn kind(&self) -> String {
            String::new()
        }
    }

    #[derive(crate::Interface)]
    #[graphql(
        internal,
        field(name = "node", ty = "Option<Node>"),
        field(name = "value", ty = "i32", arg(name = "number", ty = "Option<i32>"))
    )]
    enum Node {
        X(X),
        Y(Y),
    }

    type Fields<'a> = Vec<(Option<&'a MetaType>, &'a Field)>;

    /// The rule word for word, for each pair of fields and each way to them.
    struct Spec<'a, 'c>(&'c VisitorContext<'a>);

    impl<'a> Spec<'a, '_> {
        fn collect(
            &self,
            selection_set: &'a SelectionSet,
            on_type: Option<&'a MetaType>,
            visited: &mut Vec<&'a str>,
            fields: &mut Fields<'a>,
        ) {
            for item in &selection_set.items {
                match &item.node {
                    Selection::Field(field) => fields.push((on_type, &field.node)),
                    Selection::InlineFragment(fragment) => {
                        let on_type = match &fragment.node.type_condition {
                            Some(condition) => self.0.type_by_name(&condition.node.on.node),
                            None => on_type,
                        };
                        let selection_set = &fragment.node.selection_set.node;
                        self.collect(selection_set, on_type, visited, fields);
                    }
                    Selection::FragmentSpread(spread) => {
                        let name = spread.node.fragment_name.node.as_str();
                        if !visited.contains(&name) {
                            visited.push(name);
                            let fragment = &self.0.fragment(name).unwrap().node;
                            let on_type =
                                self.0.type_by_name(&fragment.type_condition.node.on.node);
                            self.collect(&fragment.selection_set.node, on_type, visited, fields);
                        }
                    }
                }
            }
        }

        fn ty(&self, (parent, field): (Option<&'a MetaType>, &'a Field)) -> &'a str {
            let field = parent.unwrap().field_by_name(&field.name.node);
            field.unwrap().ty()
        }

        fn merged(&self, fields: [(Option<&'a MetaType>, &'a Field); 2]) -> Fields<'a> {
            let (mut merged, mut visited) = (Vec::new(), Vec::new());
            for field in fields {
                let on_type = self.0.registry.concrete_type_by_name(self.ty(field));
                let selection_set = &field.1.selection_set.node;
                self.collect(selection_set, on_type, &mut visited, &mut merged);
            }
            merged
        }

        fn same_response_shape(
            &self,
            a: (Option<&'a MetaType>, &'a Field),
            b: (Option<&'a MetaType>, &'a Field),
        ) -> bool {
            let merged = self.merged([a, b]);
            same_shape(self.0.registry, self.ty(a), self.ty(b))
                && merged.iter().enumerate().all(|(at, a)| {
                    merged[at + 1..].iter().all(|b| {
                        a.1.response_key().node != b.1.response_key().node
                            || self.same_response_shape(*a, *b)
                    })
                })
        }

        fn fields_in_set_can_be_merged(&self, fields: &Fields<'a>) -> bool {
            fields.iter().enumerate().all(|(at, a)| {
                fields[at..].iter().enumerate().all(|(distance, b)| {
                    if distance == 0 {
                        // What it selects has to merge as well.
                        let mut own = Vec::new();
                        if !a.1.selection_set.node.items.is_empty() {
                            let on_type = self.0.registry.concrete_type_by_name(self.ty(*a));
                            let selection_set = &a.1.selection_set.node;
                            self.collect(selection_set, on_type, &mut Vec::new(), &mut own);
                        }
                        return self.fields_in_set_can_be_merged(&own);
                    }
                    if a.1.response_key().node != b.1.response_key().node {
                        return true;
                    }
                    let is_object =
                        |ty: Option<&MetaType>| matches!(ty, Some(MetaType::Object { .. }));
                    let is_same_parent = std::ptr::eq(a.0.unwrap(), b.0.unwrap());
                    self.same_response_shape(*a, *b)
                        && (!is_same_parent && is_object(a.0) && is_object(b.0)
                            || a.1.name.node == b.1.name.node
                                && same_arguments(&a.1.arguments, &b.1.arguments, &mut |_| true)
                                && self.fields_in_set_can_be_merged(&self.merged([*a, *b])))
                })
            })
        }
    }

    struct Random(u64);

    impl Random {
        fn below(&mut self, limit: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 11) as usize % limit
        }

        /// Selections on a type, which spread fragments from `first` on.
        fn selections(&mut self, on: &str, first: usize, depth: usize) -> String {
            const FRAGMENTS: usize = 4;
            let mut text = String::new();
            for _ in 0..1 + self.below(3) {
                text += &match self.below(9) {
                    0 | 1 if depth > 0 => {
                        let alias = ["node", "m: node"][self.below(2)];
                        format!(
                            "{alias} {{ {}}} ",
                            self.selections("Node", first, depth - 1)
                        )
                    }
                    2 | 3 if depth > 0 && on == "Node" => {
                        let on = ["X", "Y"][self.below(2)];
                        format!(
                            "... on {on} {{ {}}} ",
                            self.selections(on, first, depth - 1)
                        )
                    }
                    4 | 5 if first < FRAGMENTS => {
                        format!("...F{} ", first + self.below(FRAGMENTS - first))
                    }
                    6 if on != "Node" => "k: kind ".to_string(),
                    // Few of them differ, or nearly all documents have a conflict.
                    7 if self.below(3) == 0 => "value(number: 1) ".to_string(),
                    8 if self.below(3) == 0 => "k: value ".to_string(),
                    _ => "value ".to_string(),
                };
            }
            text
        }
    }

    #[test]
    fn as_the_specification_says() {
        struct Root;

        #[crate::Object(internal)]
        impl Root {
            async fn node(&self) -> Option<Node> {
                None
            }
        }

        let schema =
            crate::Schema::new(Root, crate::EmptyMutation, crate::EmptySubscription).unwrap();
        let mut random = Random(0x9e37_79b9_7f4a_7c15);
        let mut conflicts = 0;
        const COUNT: usize = 5_000;
        for _ in 0..COUNT {
            let mut query = format!("{{ node {{ {}}} }}", random.selections("Node", 0, 3));
            for i in 0..4 {
                let on = ["Node", "X", "Y"][random.below(3)];
                let selections = random.selections(on, i + 1, 2);
                query += &format!(" fragment F{i} on {on} {{ {selections}}}");
            }
            let document = crate::parser::parse_query(&query).unwrap();
            let registry = &schema.0.env.registry;
            let mut ctx = VisitorContext::new(registry, &document, None, None);
            let mut rule = OverlappingFieldsCanBeMerged::default();
            crate::validation::visitor::visit(&mut rule, &mut ctx, &document);

            let spec = Spec(&ctx);
            let roots = document
                .operations
                .iter()
                .map(|(_, operation)| (&operation.node.selection_set, registry.types.get("Root")))
                .chain(document.fragments.values().map(|fragment| {
                    let on_type = &fragment.node.type_condition.node.on.node;
                    let on_type = registry.types.get(on_type.as_str());
                    (&fragment.node.selection_set, on_type)
                }));
            let is_right = roots.into_iter().all(|(selection_set, on_type)| {
                let mut fields = Vec::new();
                spec.collect(&selection_set.node, on_type, &mut Vec::new(), &mut fields);
                spec.fields_in_set_can_be_merged(&fields)
            });
            assert_eq!(ctx.errors.is_empty(), is_right, "{query}\n{:?}", ctx.errors);
            conflicts += usize::from(!is_right);
        }
        // Both have to be common for this to say something.
        println!("{conflicts} of {COUNT} have a conflict");
        assert!((COUNT / 5..COUNT / 5 * 4).contains(&conflicts));
    }
}
