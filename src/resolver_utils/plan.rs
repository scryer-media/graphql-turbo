use std::{
    hash::{Hash, Hasher},
    sync::atomic::{AtomicBool, AtomicUsize},
};

use crate::{
    ContextBase, ErrorCode, Name, Positioned, SchemaEnv, ServerError, ServerResult,
    context::QueryEnv,
    hash::IndexMap,
    parser::types::{
        Field, Selection, SelectionSet, TypeCondition,
        plan::{Plan, PlannedField, Plans, Role, Source},
    },
    resolver_utils::ErasedContainer,
};

/// What writing a value needs to know about the request.
#[doc(hidden)]
#[derive(Clone, Copy)]
pub struct WriteScope<'a> {
    schema_env: &'a SchemaEnv,
    query_env: &'a QueryEnv,
}

impl<'a> WriteScope<'a> {
    pub(crate) fn new<T>(ctx: &ContextBase<'a, T>) -> Self {
        Self {
            schema_env: ctx.schema_env,
            query_env: ctx.query_env,
        }
    }

    /// How a selection set runs on `root`, which is an object.
    pub(crate) fn plan<'s>(
        self,
        selection_set: &'s SelectionSet,
        root: &dyn ErasedContainer<'_>,
    ) -> ServerResult<&'s Plan> {
        let type_name = root.erased_introspection_type_name();
        let now_fields = root.erased_now_fields();
        selection_set
            .plans
            .get_or_build(&type_name, now_fields, || {
                self.build(
                    selection_set,
                    &type_name,
                    &root.erased_type_name(),
                    now_fields,
                    root.erased_batch_fields(),
                )
            })
    }

    /// Kept out of line: it runs once per type and selection set.
    #[cold]
    #[inline(never)]
    fn build(
        self,
        selection_set: &SelectionSet,
        type_name: &str,
        static_type_name: &str,
        now_fields: &'static [&'static str],
        batch_fields: &'static [&'static str],
    ) -> ServerResult<Plan> {
        let route = selection_set.plans.route;
        let mut selected = IndexMap::default();
        self.select(selection_set, [type_name, static_type_name], &mut selected)?;

        let mut fields: Vec<_> = selected
            .into_iter()
            .map(|(key, mut field)| {
                field.node.selection_set.node.plans = Plans::at(hash(&(route, key.as_str())));
                let name = field.node.name.node.as_str();
                let source = if name == "__typename" {
                    Source::Typename
                } else {
                    let slot_in = |names: &[&str]| {
                        names
                            .iter()
                            .position(|it| *it == name)
                            .and_then(|slot| u16::try_from(slot).ok())
                            .filter(|_| field.node.directives.is_empty())
                    };
                    if let Some(slot) = slot_in(batch_fields) {
                        Source::Batch(slot)
                    } else if let Some(slot) = slot_in(now_fields) {
                        if field.node.selection_set.node.items.is_empty() {
                            Source::Now(slot)
                        } else {
                            Source::Nested(slot)
                        }
                    } else {
                        Source::Resolver
                    }
                };
                PlannedField {
                    // A name has nothing in it that JSON escapes.
                    key: format!(r#","{key}":"#).into(),
                    source,
                    role: match (key.as_str(), source) {
                        ("__typename", Source::Typename) => Role::Typename,
                        ("id", _) => Role::Id,
                        _ => Role::Other,
                    },
                    field,
                }
            })
            .collect();
        // It may be in the memory of the map, which has room for more.
        fields.shrink_to_fit();
        let keys: usize = fields.iter().map(|field| field.key.len()).sum();
        self.query_env
            .prepared
            .grew(size_of::<Plan>() + size_of_val(fields.as_slice()) + keys);
        let has = |role| fields.iter().any(|field| field.role == role);
        Ok(Plan {
            type_name: type_name.into(),
            now_fields,
            entity: (has(Role::Typename) && has(Role::Id)).then(|| hash(&(route, type_name))),
            immediate: AtomicBool::new(
                fields
                    .iter()
                    .all(|field| !matches!(field.source, Source::Resolver | Source::Batch(_))),
            ),
            batches: fields
                .iter()
                .any(|field| matches!(field.source, Source::Batch(_))),
            size: AtomicUsize::new(0),
            slots: fields
                .iter()
                .filter(|field| !matches!(field.source, Source::Typename | Source::Now(_)))
                .count(),
            nested_waits: AtomicBool::new(false),
            fields,
        })
    }

    /// Adds the fields a selection set asks of an object, those in fragments
    /// included. A field that is there already gets the new selections added to
    /// the ones it has, so it is only resolved once.
    fn select(
        self,
        selection_set: &SelectionSet,
        type_names: [&str; 2],
        selected: &mut IndexMap<Name, Positioned<Field>>,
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
                Selection::FragmentSpread(spread) => {
                    let name = &spread.node.fragment_name.node;
                    let fragment =
                        self.query_env.prepared.fragments.get(name).ok_or_else(|| {
                            ServerError::coded(
                                ErrorCode::ValidationFailed,
                                format!(r#"Unknown fragment "{name}"."#),
                                Some(spread.pos),
                            )
                        })?;
                    if self.applies(Some(&fragment.node.type_condition), type_names) {
                        self.select(&fragment.node.selection_set.node, type_names, selected)?;
                    }
                }
                Selection::InlineFragment(fragment) => {
                    if self.applies(fragment.node.type_condition.as_ref(), type_names) {
                        self.select(&fragment.node.selection_set.node, type_names, selected)?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Whether a fragment is about objects of a type: the type itself, an
    /// interface it implements, or a union it is in.
    fn applies(self, condition: Option<&Positioned<TypeCondition>>, type_names: [&str; 2]) -> bool {
        let Some(condition) = condition else {
            return true;
        };
        let condition = condition.node.on.node.as_str();
        let registry = &self.schema_env.registry;
        type_names.contains(&condition)
            || registry
                .implements
                .get(type_names[0])
                .is_some_and(|interfaces| interfaces.contains(condition))
            || registry
                .types
                .get(condition)
                .is_some_and(|ty| ty.is_possible_type(type_names[0]))
    }
}

fn hash(value: &impl Hash) -> u64 {
    let mut hasher = std::hash::DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}
