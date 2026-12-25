use std::{
    collections::{HashMap, HashSet},
    slice,
};

use crate::{
    Positioned,
    parser::types::{ExecutableDocument, Field, Selection, SelectionSet},
    registry::{MetaType, MetaTypeName, Registry},
    validation::visitor::{RuleError, Visitor, VisitorContext},
};

/// Checks that the fields with one name in a response can be one field.
///
/// This is `FieldsInSetCanBeMerged` of the
/// [specification](https://spec.graphql.org/September2025/#sec-Field-Selection-Merging),
/// for all fields with the same path at a time instead of for each pair of them.
/// Selection sets that are merged with each other are looked at once, wherever in
/// the document they meet.
#[derive(Default)]
pub struct OverlappingFieldsCanBeMerged<'a> {
    /// What is left to look at.
    pending: Vec<(Check, Vec<Source<'a>>)>,
    /// The sets that were looked at, by the addresses of their sources.
    seen: HashSet<(Check, Vec<(usize, usize)>)>,
    /// The fragments that were looked at.
    fragments: HashSet<&'a str>,
    errors: Vec<RuleError>,
    /// The pairs of fields in `errors`.
    reported: HashSet<(usize, usize)>,
    /// How many more fields may be looked at.
    steps: usize,
    is_exhausted: bool,
}

/// A bound for documents whose selection sets meet in ever new combinations, the
/// number of which doubles with each level. Others need a few steps for a
/// selection.
const MIN_STEPS: usize = 1_000_000;
const STEPS_PER_SELECTION: usize = 8;

/// What the fields with one name in a response have to agree on.
#[derive(Copy, Clone, Eq, PartialEq, Hash)]
enum Check {
    /// The shape of what they return, `SameResponseShape`. All fields have to.
    Shape,
    /// The field and its arguments. Those that one object can have have to.
    Field,
    Both,
}

/// A selection set, and the type it is on.
#[derive(Copy, Clone)]
struct Source<'a> {
    selection_set: &'a SelectionSet,
    on_type: Option<&'a MetaType>,
}

#[derive(Copy, Clone)]
struct FieldUse<'a> {
    name: &'a str,
    field: &'a Positioned<Field>,
    parent: Option<&'a MetaType>,
    /// The type that the field returns, if it is known.
    ty: Option<&'a str>,
}

impl<'a> Visitor<'a> for OverlappingFieldsCanBeMerged<'a> {
    fn enter_selection_set(
        &mut self,
        _ctx: &mut VisitorContext<'a>,
        selection_set: &'a Positioned<SelectionSet>,
    ) {
        self.steps += STEPS_PER_SELECTION * selection_set.node.items.len();
    }

    fn exit_document(&mut self, ctx: &mut VisitorContext<'a>, doc: &'a ExecutableDocument) {
        self.steps += MIN_STEPS;
        for (_, operation) in doc.operations.iter() {
            let on_type = ctx.root_type(operation.node.ty);
            self.check(ctx, &operation.node.selection_set, on_type);
        }
        // Those that no operation leads to.
        for (name, fragment) in &doc.fragments {
            if !self.fragments.contains(name.as_str()) {
                let on_type = &fragment.node.type_condition.node.on.node;
                let on_type = ctx.registry.types.get(on_type.as_str());
                self.check(ctx, &fragment.node.selection_set, on_type);
            }
        }

        let mut errors = std::mem::take(&mut self.errors);
        errors.sort_by(|a, b| a.locations.cmp(&b.locations));
        ctx.append_errors(errors);
    }
}

impl<'a> OverlappingFieldsCanBeMerged<'a> {
    fn check(
        &mut self,
        ctx: &VisitorContext<'a>,
        selection_set: &'a Positioned<SelectionSet>,
        on_type: Option<&'a MetaType>,
    ) {
        if self.is_exhausted {
            return;
        }
        self.push(
            Check::Both,
            vec![Source {
                selection_set: &selection_set.node,
                on_type,
            }],
        );
        let mut fields = Vec::new();
        while let Some((check, sources)) = self.pending.pop() {
            fields.clear();
            self.collect(ctx, sources, &mut fields);
            // Keeps the fields with one name in the order of the document.
            fields.sort_by_key(|field| field.name);
            for group in fields.chunk_by(|a, b| a.name == b.name) {
                self.check_group(ctx, check, group);
            }
            if self.is_exhausted {
                self.pending.clear();
                self.errors = vec![RuleError::new(
                    vec![selection_set.pos],
                    "Too many combinations of fields that are merged with each other.",
                )];
                return;
            }
        }
    }

    /// Adds a set to look at, if that was not done yet.
    fn push(&mut self, check: Check, mut sources: Vec<Source<'a>>) {
        if sources.is_empty() {
            return;
        }
        let key = |source: &Source<'_>| {
            (
                std::ptr::from_ref(source.selection_set).addr(),
                source.on_type.map_or(0, |ty| std::ptr::from_ref(ty).addr()),
            )
        };
        let mut keys = sources.iter().map(key).collect::<Vec<_>>();
        if keys.len() > 1 {
            // Stays in the order of the document.
            let mut seen = HashSet::with_capacity(keys.len());
            sources.retain(|source| seen.insert(key(source)));
            keys.sort_unstable();
            keys.dedup();
        }
        if self.seen.insert((check, keys)) {
            self.pending.push((check, sources));
        }
    }

    /// Finds the fields of selection sets, also those of their fragments.
    fn collect(
        &mut self,
        ctx: &VisitorContext<'a>,
        sources: Vec<Source<'a>>,
        fields: &mut Vec<FieldUse<'a>>,
    ) {
        type Items<'a> = slice::Iter<'a, Positioned<Selection>>;

        let mut fragments = HashSet::new();
        let mut stack: Vec<(Items<'a>, Option<&'a MetaType>)> = Vec::new();
        for Source {
            selection_set,
            on_type,
        } in sources
        {
            stack.push((selection_set.items.iter(), on_type));
            while let Some((items, on_type)) = stack.last_mut() {
                let on_type = *on_type;
                let Some(item) = items.next() else {
                    stack.pop();
                    continue;
                };
                if !self.spend(1) {
                    return;
                }
                match &item.node {
                    Selection::Field(field) => {
                        let name = field.node.name.node.as_str();
                        fields.push(FieldUse {
                            name: &field.node.response_key().node,
                            field,
                            parent: on_type,
                            ty: if name == "__typename" {
                                Some("String!")
                            } else {
                                on_type
                                    .and_then(|ty| ty.field_by_name(name))
                                    .map(|field| field.ty.as_str())
                            },
                        });
                    }
                    Selection::InlineFragment(fragment) => {
                        let on_type = match &fragment.node.type_condition {
                            Some(condition) => {
                                ctx.registry.types.get(condition.node.on.node.as_str())
                            }
                            None => on_type,
                        };
                        stack.push((fragment.node.selection_set.node.items.iter(), on_type));
                    }
                    Selection::FragmentSpread(spread) => {
                        let name = spread.node.fragment_name.node.as_str();
                        if let Some(fragment) = ctx.fragment(name)
                            && fragments.insert(name)
                        {
                            self.fragments.insert(name);
                            let condition = &fragment.node.type_condition.node.on.node;
                            stack.push((
                                fragment.node.selection_set.node.items.iter(),
                                ctx.registry.types.get(condition.as_str()),
                            ));
                        }
                    }
                }
            }
        }
    }

    /// Checks fields that have one name in the response.
    fn check_group(&mut self, ctx: &VisitorContext<'a>, check: Check, group: &[FieldUse<'a>]) {
        if group.len() == 1 {
            return self.push_selections(ctx, check, group);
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
            let mut index = HashMap::new();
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
                self.push_selections(ctx, Check::Field, &fields);
            }
        }
        if check != Check::Field {
            self.check_same_shape(ctx.registry, group);
        }

        match check {
            Check::Both if !is_one_object => self.push_selections(ctx, Check::Shape, group),
            Check::Field if !is_one_object => {}
            _ => self.push_selections(ctx, check, group),
        }
    }

    /// Notes to look at the merged selections of fields.
    fn push_selections(&mut self, ctx: &VisitorContext<'a>, check: Check, fields: &[FieldUse<'a>]) {
        let sources = fields
            .iter()
            .filter(|field| !field.field.node.selection_set.node.items.is_empty())
            .map(|field| Source {
                selection_set: &field.field.node.selection_set.node,
                on_type: field
                    .ty
                    .and_then(|ty| ctx.registry.concrete_type_by_name(ty)),
            })
            .collect();
        self.push(check, sources);
    }

    /// Uses up some of the steps. Returns `false` if there are too few left.
    fn spend(&mut self, steps: usize) -> bool {
        match self.steps.checked_sub(steps) {
            Some(left) => self.steps = left,
            None => self.is_exhausted = true,
        }
        !self.is_exhausted
    }

    fn check_same_field(&mut self, fields: &[FieldUse<'a>]) {
        let first = &fields[0].field;
        for FieldUse { name, field, .. } in &fields[1..] {
            if first.node.name.node != field.node.name.node {
                self.report(name, first, field, || {
                    format!(
                        "\"{}\" and \"{}\" are different fields",
                        first.node.name.node, field.node.name.node
                    )
                });
            } else if !same_arguments(&first.node, &field.node) {
                self.report(name, first, field, || {
                    "they have differing arguments".to_string()
                });
            }
        }
    }

    fn check_same_shape(&mut self, registry: &Registry, fields: &[FieldUse<'a>]) {
        let mut fields = fields
            .iter()
            .filter_map(|field| Some((field.name, field.field, field.ty?)));
        let Some((_, first, first_ty)) = fields.next() else {
            return;
        };
        for (name, field, ty) in fields {
            if ty != first_ty && !same_shape(registry, first_ty, ty) {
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
                format!(
                    "Fields \"{name}\" conflict because {}. Use different aliases on the fields to \
                     fetch both if this was intentional.",
                    reason()
                ),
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

fn same_arguments(a: &Field, b: &Field) -> bool {
    let (a, b) = (&a.arguments, &b.arguments);
    if a.len() != b.len() {
        return false;
    }
    if a.iter().zip(b).all(|(a, b)| a == b) {
        return true;
    }
    let b = b
        .iter()
        .map(|(name, value)| (&name.node, &value.node))
        .collect::<HashMap<_, _>>();
    a.iter()
        .all(|(name, value)| b.get(&name.node) == Some(&&value.node))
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
}
