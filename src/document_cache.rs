use std::{
    collections::HashMap,
    num::NonZeroUsize,
    ops::Deref,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicUsize, Ordering},
    },
};

use graphql_turbo_value::ConstValue;
use lru::LruCache;

use crate::{
    ErrorCode, InputType, Name, Pos, Positioned, ServerError, Variables,
    parser::types::{
        Directive, DocumentOperations, ExecutableDocument, FragmentDefinition, OperationDefinition,
        Selection, SelectionSet, VariableDefinition,
    },
    validation::ValidationResult,
};

/// The longest query text kept, in bytes, so a few huge ones cannot fill the
/// memory.
const MAX_QUERY_LEN: usize = 128 * 1024;

/// How many ways to run one document are kept. A client picks between a few
/// with the variables of its `@skip` and `@include`.
const MAX_PREPARED: usize = 8;

/// How many bytes one document may keep for the ways to run it. A small query
/// can have a large plan: a fragment is planned again wherever it is used.
const MAX_PREPARED_SIZE: usize = 1024 * 1024;

/// The documents of the last requests that passed validation, by the query text
/// they were parsed from.
///
/// Clients send the same few queries over and over, and parsing and checking a
/// large one takes longer than running it.
pub(crate) struct DocumentCache(Mutex<LruCache<String, Arc<KnownDocument>>>);

impl DocumentCache {
    /// Keeps up to `capacity` documents. Room for them is made as they come.
    pub(crate) fn new(capacity: NonZeroUsize) -> Self {
        Self(Mutex::new(LruCache::sparse(capacity)))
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
    /// What each operation costs that was run, by where it is, unless a field works
    /// that out from its arguments.
    costs: Mutex<HashMap<Pos, ValidationResult>>,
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
            costs: Mutex::default(),
            document,
            conditions,
            prepared: Mutex::default(),
        }
    }

    pub(crate) fn costs(
        &self,
        operation: &Positioned<OperationDefinition>,
    ) -> Option<ValidationResult> {
        lock(&self.costs).get(&operation.pos).copied()
    }

    pub(crate) fn set_costs(
        &self,
        operation: &Positioned<OperationDefinition>,
        costs: ValidationResult,
    ) {
        lock(&self.costs).insert(operation.pos, costs);
    }

    /// The operation to run, made the first time.
    pub(crate) fn prepare(
        self: Arc<Self>,
        operation_name: Option<&str>,
        variables: &Variables,
    ) -> Result<Prepared, ServerError> {
        let operation = self.operation(operation_name, variables)?;
        Ok(Prepared {
            operation,
            known: Some(self),
        })
    }

    fn operation(
        &self,
        operation_name: Option<&str>,
        variables: &Variables,
    ) -> Result<Arc<PreparedOperation>, ServerError> {
        let definitions = selected_operation(&self.document, operation_name)
            .map_or(&[][..], |operation| &operation.node.variable_definitions);
        let key = PreparedKey {
            operation_name: operation_name.map(ToString::to_string),
            skipped: self
                .conditions
                .iter()
                .map(|condition| is_skipped(condition, variables, definitions))
                .collect(),
        };
        let mut prepared = lock(&self.prepared);
        if let Some(at) = prepared.iter().position(|(known, _)| *known == key) {
            let last = prepared.len() - 1;
            prepared[at..].rotate_left(1);
            return Ok(prepared[last].1.clone());
        }
        let document = ExecutableDocument::clone(&self.document);
        // Without conditions nothing is taken out, and all of it stays shared.
        let variables = (!self.conditions.is_empty()).then_some(variables);
        let operation = Arc::new(PreparedOperation::new(document, operation_name, variables)?);
        if prepared.len() == MAX_PREPARED {
            prepared.remove(0);
        }
        prepared.push((key, operation.clone()));
        Ok(operation)
    }

    /// Lets go of what was used longest ago while all of it is too large.
    fn trim(&self) {
        let mut prepared = lock(&self.prepared);
        let sizes = prepared.iter().map(|(_, operation)| operation.size());
        let mut size: usize = sizes.sum();
        let mut gone = 0;
        while size > MAX_PREPARED_SIZE {
            size -= prepared[gone].1.size();
            gone += 1;
        }
        prepared.drain(..gone);
    }
}

/// The operation of one request. The plans are made while it runs, so what is
/// too large to keep is let go of when the request is done with it.
#[doc(hidden)]
pub struct Prepared {
    operation: Arc<PreparedOperation>,
    known: Option<Arc<KnownDocument>>,
}

impl Prepared {
    /// An operation that no other request will ask for.
    pub(crate) fn once(operation: PreparedOperation) -> Self {
        Self {
            operation: Arc::new(operation),
            known: None,
        }
    }
}

impl Deref for Prepared {
    type Target = PreparedOperation;

    fn deref(&self) -> &Self::Target {
        &self.operation
    }
}

impl Drop for Prepared {
    fn drop(&mut self) {
        if let Some(known) = &self.known {
            known.trim();
        }
    }
}

/// An operation ready to run: what its variables skip is gone.
#[doc(hidden)]
pub struct PreparedOperation {
    /// Its name in the document, also when the request did not say it.
    pub name: Option<String>,
    pub operation: Positioned<OperationDefinition>,
    pub fragments: HashMap<Name, Positioned<FragmentDefinition>>,
    /// About how many bytes it takes beside the document it came from.
    size: AtomicUsize,
}

impl PreparedOperation {
    /// With `variables`, takes out what they skip.
    pub(crate) fn new(
        document: ExecutableDocument,
        operation_name: Option<&str>,
        variables: Option<&Variables>,
    ) -> Result<Self, ServerError> {
        let (name, mut operation) = if let Some(name) = operation_name {
            match document.operations {
                DocumentOperations::Single(_) => None,
                DocumentOperations::Multiple(mut operations) => operations
                    .remove(name)
                    .map(|operation| (Some(name.to_string()), operation)),
            }
            .ok_or_else(|| {
                ServerError::coded(
                    ErrorCode::OperationResolutionFailure,
                    format!(r#"Unknown operation named "{}""#, crate::echo(&name)),
                    None,
                )
            })?
        } else {
            match document.operations {
                DocumentOperations::Single(operation) => (None, operation),
                DocumentOperations::Multiple(map) if map.len() == 1 => {
                    let (name, operation) = map.into_iter().next().unwrap();
                    (Some(name.to_string()), operation)
                }
                DocumentOperations::Multiple(_) => {
                    return Err(ServerError::coded(
                        ErrorCode::OperationResolutionFailure,
                        "Operation name required in request.",
                        None,
                    ));
                }
            }
        };

        let mut fragments = document.fragments;
        let mut size = 0;
        if let Some(variables) = variables {
            let operation = &mut operation.node;
            let definitions = operation.variable_definitions.as_slice();
            for fragment in fragments.values_mut() {
                size += remove_skipped_selection(
                    &mut fragment.node.selection_set.node,
                    variables,
                    definitions,
                );
            }
            size +=
                remove_skipped_selection(&mut operation.selection_set.node, variables, definitions);
        }
        Ok(Self {
            name,
            operation,
            fragments,
            size: AtomicUsize::new(size),
        })
    }

    /// Counts what the executor keeps with it.
    pub(crate) fn grew(&self, bytes: usize) {
        self.size.fetch_add(bytes, Ordering::Relaxed);
    }

    fn size(&self) -> usize {
        self.size.load(Ordering::Relaxed)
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

/// The operation a request asks for. None if there is no such operation, or more
/// than one, which is an error once it is to be prepared.
pub(crate) fn selected_operation<'a>(
    document: &'a ExecutableDocument,
    operation_name: Option<&str>,
) -> Option<&'a Positioned<OperationDefinition>> {
    match (&document.operations, operation_name) {
        (DocumentOperations::Single(operation), None) => Some(operation),
        (DocumentOperations::Single(_), Some(_)) => None,
        (DocumentOperations::Multiple(operations), Some(name)) => operations.get(name),
        (DocumentOperations::Multiple(operations), None) => {
            let mut operations = operations.values();
            operations.next().filter(|_| operations.next().is_none())
        }
    }
}

/// Whether a directive takes out the selection it is on. A variable the request
/// leaves out has the default its operation gives it.
fn is_skipped(
    directive: &Directive,
    variables: &Variables,
    definitions: &[Positioned<VariableDefinition>],
) -> bool {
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
        .into_const_with(|name| {
            variables
                .get(&name)
                .cloned()
                .or_else(|| default_condition(definitions, &name))
                .ok_or(())
        })
        .ok();
    let value: bool = InputType::parse(value).unwrap_or_default();
    include != value
}

fn default_condition(
    definitions: &[Positioned<VariableDefinition>],
    name: &Name,
) -> Option<ConstValue> {
    let definition = definitions
        .iter()
        .find(|definition| definition.node.name.node == *name)?;
    match definition.node.default_value.as_ref()?.node {
        ConstValue::Boolean(value) => Some(ConstValue::Boolean(value)),
        _ => None,
    }
}

/// Returns the size of the lists of selections, which are copied for this.
fn remove_skipped_selection(
    selection_set: &mut SelectionSet,
    variables: &Variables,
    definitions: &[Positioned<VariableDefinition>],
) -> usize {
    if selection_set.items.is_empty() {
        return 0;
    }
    selection_set.items.retain(|selection| {
        !selection
            .node
            .directives()
            .iter()
            .any(|directive| is_skipped(&directive.node, variables, definitions))
    });

    let mut size = size_of_val(selection_set.items.as_slice());
    for selection in &mut selection_set.items {
        if !selection.node.directives().is_empty() {
            selection
                .node
                .directives_mut()
                .retain(|directive| !is_condition(&directive.node));
        }
        size += match &mut selection.node {
            Selection::Field(field) => {
                remove_skipped_selection(&mut field.node.selection_set.node, variables, definitions)
            }
            Selection::FragmentSpread(_) => 0,
            Selection::InlineFragment(inline_fragment) => remove_skipped_selection(
                &mut inline_fragment.node.selection_set.node,
                variables,
                definitions,
            ),
        };
    }
    size
}
