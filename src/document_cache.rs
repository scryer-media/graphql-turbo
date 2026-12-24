use std::{
    collections::HashMap,
    num::NonZeroUsize,
    sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError},
};

use lru::LruCache;

use crate::{
    InputType, Name, Positioned, ServerError, Variables,
    parser::types::{
        Directive, DocumentOperations, ExecutableDocument, FragmentDefinition, OperationDefinition,
        Selection, SelectionSet,
    },
    validation::ValidationResult,
};

/// The longest query text kept, in bytes, so a few huge ones cannot fill the
/// memory.
const MAX_QUERY_LEN: usize = 128 * 1024;

/// How many ways to run one document are kept. A client picks between a few
/// with the variables of its `@skip` and `@include`.
const MAX_PREPARED: usize = 8;

/// The documents of the last requests that passed validation, by the query text
/// they were parsed from.
///
/// Clients send the same few queries over and over, and parsing and checking a
/// large one takes longer than running it.
pub(crate) struct DocumentCache(Mutex<LruCache<String, Arc<KnownDocument>>>);

impl DocumentCache {
    /// Keeps up to `capacity` documents.
    pub(crate) fn new(capacity: NonZeroUsize) -> Self {
        Self(Mutex::new(LruCache::new(capacity)))
    }

    /// The document of a query that passed validation before.
    pub(crate) fn get(&self, query: &str) -> Option<Arc<KnownDocument>> {
        lock(&self.0).get(query).cloned()
    }

    /// Remembers a document that passed validation.
    pub(crate) fn insert(
        &self,
        query: &str,
        document: Arc<ExecutableDocument>,
    ) -> Arc<KnownDocument> {
        let known = Arc::new(KnownDocument::new(document));
        if query.len() <= MAX_QUERY_LEN {
            lock(&self.0).put(query.to_string(), known.clone());
        }
        known
    }
}

/// A document that passed validation, and its operations as they were run, with
/// the plans the executor made for them.
pub(crate) struct KnownDocument {
    pub(crate) document: Arc<ExecutableDocument>,
    /// Whether any of its operations takes variables.
    pub(crate) has_variables: bool,
    /// What it costs to run, unless a field works that out from its arguments.
    pub(crate) costs: OnceLock<ValidationResult>,
    /// Every `@skip` and `@include` in the document.
    conditions: Vec<Directive>,
    /// From the one used longest ago to the last one.
    prepared: Mutex<Vec<(PreparedKey, Arc<PreparedOperation>)>>,
}

/// What decides how a document runs: the operation asked for, and which of the
/// conditions hold.
#[derive(PartialEq, Eq)]
struct PreparedKey {
    operation_name: Option<String>,
    skipped: Vec<bool>,
}

impl KnownDocument {
    fn new(document: Arc<ExecutableDocument>) -> Self {
        let mut conditions = Vec::new();
        for (_, operation) in document.operations.iter() {
            collect_conditions(&operation.node.selection_set.node, &mut conditions);
        }
        for fragment in document.fragments.values() {
            collect_conditions(&fragment.node.selection_set.node, &mut conditions);
        }
        Self {
            has_variables: document
                .operations
                .iter()
                .any(|(_, operation)| !operation.node.variable_definitions.is_empty()),
            costs: OnceLock::new(),
            document,
            conditions,
            prepared: Mutex::default(),
        }
    }

    /// The operation to run, made the first time.
    pub(crate) fn prepare(
        &self,
        operation_name: Option<&str>,
        variables: &Variables,
    ) -> Result<Arc<PreparedOperation>, ServerError> {
        let key = PreparedKey {
            operation_name: operation_name.map(ToString::to_string),
            skipped: self
                .conditions
                .iter()
                .map(|condition| is_skipped(condition, variables))
                .collect(),
        };
        let mut prepared = lock(&self.prepared);
        if let Some(at) = prepared.iter().position(|(known, _)| *known == key) {
            let last = prepared.len() - 1;
            prepared[at..].rotate_left(1);
            return Ok(prepared[last].1.clone());
        }
        let document = ExecutableDocument::clone(&self.document);
        let operation = Arc::new(PreparedOperation::new(document, operation_name, variables)?);
        if prepared.len() == MAX_PREPARED {
            prepared.remove(0);
        }
        prepared.push((key, operation.clone()));
        Ok(operation)
    }
}

/// An operation ready to run: what its variables skip is gone.
#[doc(hidden)]
pub struct PreparedOperation {
    /// Its name in the document, also when the request did not say it.
    pub name: Option<String>,
    pub operation: Positioned<OperationDefinition>,
    pub fragments: HashMap<Name, Positioned<FragmentDefinition>>,
}

impl PreparedOperation {
    pub(crate) fn new(
        document: ExecutableDocument,
        operation_name: Option<&str>,
        variables: &Variables,
    ) -> Result<Self, ServerError> {
        let (name, mut operation) = if let Some(name) = operation_name {
            match document.operations {
                DocumentOperations::Single(_) => None,
                DocumentOperations::Multiple(mut operations) => operations
                    .remove(name)
                    .map(|operation| (Some(name.to_string()), operation)),
            }
            .ok_or_else(|| {
                ServerError::new(format!(r#"Unknown operation named "{}""#, name), None)
            })?
        } else {
            match document.operations {
                DocumentOperations::Single(operation) => (None, operation),
                DocumentOperations::Multiple(map) if map.len() == 1 => {
                    let (name, operation) = map.into_iter().next().unwrap();
                    (Some(name.to_string()), operation)
                }
                DocumentOperations::Multiple(_) => {
                    return Err(ServerError::new(
                        "Operation name required in request.",
                        None,
                    ));
                }
            }
        };

        let mut fragments = document.fragments;
        for fragment in fragments.values_mut() {
            remove_skipped_selection(&mut fragment.node.selection_set.node, variables);
        }
        remove_skipped_selection(&mut operation.node.selection_set.node, variables);
        Ok(Self {
            name,
            operation,
            fragments,
        })
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The directives that decide whether a selection is there at all.
fn is_condition(directive: &Directive) -> bool {
    matches!(&*directive.name.node, "skip" | "include")
}

fn collect_conditions(selection_set: &SelectionSet, conditions: &mut Vec<Directive>) {
    for selection in &selection_set.items {
        conditions.extend(
            selection
                .node
                .directives()
                .iter()
                .filter(|directive| is_condition(&directive.node))
                .map(|directive| directive.node.clone()),
        );
        match &selection.node {
            Selection::Field(field) => {
                collect_conditions(&field.node.selection_set.node, conditions);
            }
            Selection::FragmentSpread(_) => {}
            Selection::InlineFragment(inline_fragment) => {
                collect_conditions(&inline_fragment.node.selection_set.node, conditions);
            }
        }
    }
}

/// Whether a directive takes out the selection it is on.
fn is_skipped(directive: &Directive, variables: &Variables) -> bool {
    let include = match &*directive.name.node {
        "skip" => false,
        "include" => true,
        _ => return false,
    };
    let Some(condition) = directive.get_argument("if") else {
        return false;
    };
    let value = condition
        .node
        .clone()
        .into_const_with(|name| variables.get(&name).cloned().ok_or(()))
        .unwrap_or_default();
    let value: bool = InputType::parse(Some(value)).unwrap_or_default();
    include != value
}

fn remove_skipped_selection(selection_set: &mut SelectionSet, variables: &Variables) {
    selection_set.items.retain(|selection| {
        !selection
            .node
            .directives()
            .iter()
            .any(|directive| is_skipped(&directive.node, variables))
    });

    for selection in &mut selection_set.items {
        selection
            .node
            .directives_mut()
            .retain(|directive| !is_condition(&directive.node));
        match &mut selection.node {
            Selection::Field(field) => {
                remove_skipped_selection(&mut field.node.selection_set.node, variables);
            }
            Selection::FragmentSpread(_) => {}
            Selection::InlineFragment(inline_fragment) => {
                remove_skipped_selection(&mut inline_fragment.node.selection_set.node, variables);
            }
        }
    }
}
