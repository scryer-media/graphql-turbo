// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{
    ops::Deref,
    sync::{
        Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

use graphql_turbo_value::{ConstValue, Node, Seen, Value};

use crate::{
    ErrorCode, Name, Pos, Positioned, ServerError, Variables,
    hash::{HashMap, HashSet, IndexMap},
    parser::types::{
        Directive, DocumentOperations, ExecutableDocument, FragmentDefinition, OperationDefinition,
        OperationType, Selection, SelectionSet, VariableDefinition,
    },
    validation::{
        DefinitionIndex, Definitions, LimitMode, Measured, Misfits, PerMode, ValidationResult,
    },
};

#[cfg(feature = "incremental-delivery")]
use crate::{
    parser::__private::plan::LaterDirective,
    resolver_utils::{InitialCount, count_of, initial_count},
};

mod conditions;
mod kept;
#[cfg(feature = "resolvers")]
mod live;
mod size;

use conditions::ConditionIndex;

pub(crate) use kept::DocumentCache;
#[cfg(feature = "resolvers")]
pub(crate) use live::LiveDocuments;
#[cfg(feature = "persisted-queries")]
pub(crate) use size::of_text as size_of_text;
pub(crate) use size::{RequestSize, request as size_of_request};

/// How many ways to run one document are kept. A client picks between a few
/// with the variables of its `@skip` and `@include`.
const MAX_PREPARED: usize = 8;

/// How many bytes one document may keep for the ways to run it. A small query
/// can have a large plan: a fragment is planned again wherever it is used.
const MAX_PREPARED_SIZE: usize = 1024 * 1024;

/// What a schema keeps of the documents that passed the validation. See
/// [`SchemaBuilder::document_cache`](crate::SchemaBuilder::document_cache).
///
/// ```
/// use graphql_turbo::DocumentCacheOptions;
///
/// let options = DocumentCacheOptions {
///     entries: 200,
///     ..Default::default()
/// };
/// ```
#[derive(Clone, Copy, Debug)]
pub struct DocumentCacheOptions {
    /// The most documents that are kept. By default 1,024.
    pub entries: usize,
    /// About the most bytes they take, with their texts and with what the
    /// executor keeps to run them again. By default 32 MiB.
    ///
    /// A document that takes more than an eighth of this is not kept.
    pub bytes: usize,
    /// The longest text of a query that is kept, in bytes. By default 128 KiB.
    pub query_bytes: usize,
    /// How long a document is kept at most, from when it was checked. By default
    /// until others need its place.
    pub time_to_live: Option<Duration>,
}

impl Default for DocumentCacheOptions {
    fn default() -> Self {
        Self {
            entries: 1024,
            bytes: 32 * 1024 * 1024,
            query_bytes: 128 * 1024,
            time_to_live: None,
        }
    }
}

/// A document that passed validation, and what is known from that.
pub(crate) struct Passed {
    pub(crate) document: Arc<ExecutableDocument>,
    /// Which values of its variables have to be looked for.
    pub(crate) misfits: Misfits,
    /// Which limits it passed.
    pub(crate) mode: LimitMode,
    /// How many items the parser counted in it.
    pub(crate) items: usize,
    /// How many steps the rules took to compare its fields.
    pub(crate) compared: usize,
}

/// A document that passed validation, and its operations as they were run, with
/// the plans the executor made for them.
pub(crate) struct KnownDocument {
    pub(crate) document: Arc<ExecutableDocument>,
    /// Which values of its variables have to be looked for.
    pub(crate) misfits: Misfits,
    /// How many items the parser counted in it.
    pub(crate) items: usize,
    /// How many steps the rules took to compare its fields.
    pub(crate) compared: usize,
    /// Whether it passed the limits of a mode. It is checked as a new one with those that
    /// it did not pass yet.
    passed: PerMode<AtomicBool>,
    /// What each operation costs that was run, by where it is, unless a field works
    /// that out from its arguments. It is there for a mode only if the document passed its
    /// limits, so nothing else has to say that it did.
    costs: Mutex<HashMap<Pos, OperationCosts>>,
    /// What the `@skip` and `@include` in the document depend on.
    conditions: ConditionIndex,
    /// About how many bytes it takes without what is in `prepared`. Zero if
    /// nothing counts it.
    base_size: usize,
    account: Mutex<Account>,
    /// From the one used longest ago to the last one.
    prepared: Mutex<Vec<(PreparedKey, Arc<PreparedOperation>)>>,
    /// Where it is among those of the subscriptions that run, once it was.
    #[cfg(feature = "resolvers")]
    live: OnceLock<live::Entry>,
}

type OperationCosts = PerMode<Option<(ValidationResult, Measured)>>;

/// Where the size of a document is counted, while it is in a table.
#[derive(Default)]
struct Account {
    table: Option<Arc<AtomicUsize>>,
    counted: usize,
}

/// What decides how a document runs: the operation asked for, and the values of the
/// variables in its conditions.
struct PreparedKey {
    /// Shared with the document, as a client may make it long.
    operation_name: Option<Name>,
    values: Vec<Given>,
}

/// What a request says about a variable that a condition asks for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Given {
    Is(bool),
    /// Which a variable with a default may be, but no condition.
    Null,
    /// Neither the request nor the operation has a value.
    Absent,
}

impl KnownDocument {
    pub(crate) fn new(passed: Passed) -> Self {
        let Passed {
            document,
            misfits,
            mode,
            items,
            compared,
        } = passed;
        let known = Self {
            misfits,
            items,
            compared,
            passed: PerMode::default(),
            costs: Mutex::default(),
            conditions: ConditionIndex::new(&document),
            document,
            base_size: 0,
            account: Mutex::default(),
            prepared: Mutex::default(),
            #[cfg(feature = "resolvers")]
            live: OnceLock::new(),
        };
        known.set_passed(mode);
        known
    }

    /// One that knows its size, with `beside` more bytes.
    #[cfg(feature = "resolvers")]
    fn measured(document: Passed, beside: usize) -> Self {
        let operations = document.document.operations.iter().count();
        let size = beside
            + size_of::<Self>()
            + size::document(&document.document)
            + operations * size_of::<(Pos, OperationCosts)>();
        let known = Self::new(document);
        Self {
            base_size: size + known.conditions.size(MAX_PREPARED),
            ..known
        }
    }

    /// Whether it passed with the limits of this mode.
    pub(crate) fn has_passed(&self, mode: LimitMode) -> bool {
        self.passed.of(mode).load(Ordering::Relaxed)
    }

    pub(crate) fn set_passed(&self, mode: LimitMode) {
        self.passed.of(mode).store(true, Ordering::Relaxed);
    }

    pub(crate) fn costs(
        &self,
        operation: &Positioned<OperationDefinition>,
        mode: LimitMode,
    ) -> Option<ValidationResult> {
        let known = lock(&self.costs);
        known.get(&operation.pos)?.of(mode).map(|(costs, _)| costs)
    }

    /// What else was found with these costs.
    pub(crate) fn measured_costs(
        &self,
        operation: &Positioned<OperationDefinition>,
        mode: LimitMode,
    ) -> Option<Measured> {
        let known = lock(&self.costs);
        let costs = known.get(&operation.pos)?.of(mode);
        costs.map(|(_, measured)| measured)
    }

    /// With the steps of the rules, which are those of all operations together.
    pub(crate) fn with_compared(&self, measured: Measured) -> Measured {
        Measured {
            comparisons: measured.comparisons.saturating_add(self.compared),
            ..measured
        }
    }

    pub(crate) fn set_costs(
        &self,
        operation: &Positioned<OperationDefinition>,
        mode: LimitMode,
        costs: ValidationResult,
        measured: Measured,
    ) {
        let mut known = lock(&self.costs);
        *known.entry(operation.pos).or_default().of_mut(mode) = Some((costs, measured));
    }

    /// Counts it in a table that it is in from now on.
    #[cfg(feature = "resolvers")]
    fn enter(&self, table: &Arc<AtomicUsize>) {
        let mut account = lock(&self.account);
        account.counted = self.base_size;
        table.fetch_add(account.counted, Ordering::Relaxed);
        account.table = Some(table.clone());
    }

    /// The table does not have it any more. A request may still use it.
    #[cfg(feature = "resolvers")]
    fn leave(&self) {
        let mut account = lock(&self.account);
        if let Some(table) = account.table.take() {
            table.fetch_sub(account.counted, Ordering::Relaxed);
        }
    }

    #[cfg(test)]
    pub(crate) fn prepared_count(&self) -> usize {
        lock(&self.prepared).len()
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
        let selected = Selected::new(&self.document, operation_name)
            .ok_or_else(|| no_operation(operation_name))?;
        // What the others skip is not looked at.
        let values = if self.conditions.is_empty() {
            None
        } else {
            let definitions = &selected.operation.node.variable_definitions;
            let conditions = Conditions::new(variables, definitions);
            let value = |name: &Name| conditions.variable(name);
            self.conditions.values(selected.at, value)
        };
        // Without conditions nothing is taken out, and all of it stays shared.
        let variables = values.is_some().then_some(variables);
        let values = values.unwrap_or_default();
        let mut prepared = lock(&self.prepared);
        if let Some(at) = prepared.iter().position(|(key, _)| {
            key.operation_name.as_deref() == operation_name && key.values == values
        }) {
            let last = prepared.len() - 1;
            prepared[at..].rotate_left(1);
            return Ok(prepared[last].1.clone());
        }
        let operation = Arc::new(PreparedOperation::of(
            selected.name.cloned(),
            selected.operation.clone(),
            self.document.fragments.clone(),
            variables,
            #[cfg(feature = "incremental-delivery")]
            true,
        )?);
        if prepared.len() == MAX_PREPARED {
            prepared.remove(0);
        }
        let key = PreparedKey {
            operation_name: operation_name.and(operation.name.clone()),
            values,
        };
        if prepared.is_empty() {
            // Most documents have one.
            prepared.reserve_exact(1);
        }
        prepared.push((key, operation.clone()));
        Ok(operation)
    }

    /// A document that only the subscriptions that run have, and no table, keeps nothing for
    /// a next one. So an operation goes with the last of them that has it.
    #[cfg(feature = "resolvers")]
    fn let_go_of(&self, done: &Arc<PreparedOperation>) {
        if self.live.get().is_none() {
            return;
        }
        let mut prepared = lock(&self.prepared);
        if lock(&self.account).table.is_none() {
            // The list has it, and the request that is done.
            prepared.retain(|(_, it)| !Arc::ptr_eq(it, done) || Arc::strong_count(it) > 2);
        }
    }

    /// Lets go of what was used longest ago while all of it is too large, and
    /// counts the rest.
    fn trim(&self) {
        let mut prepared = lock(&self.prepared);
        let mut size = 0;
        let mut kept = 0;
        for (_, operation) in prepared.iter().rev() {
            // Other requests may add to it meanwhile, so it is asked for once.
            let with_it = size + operation.size();
            if with_it > MAX_PREPARED_SIZE {
                break;
            }
            size = with_it;
            kept += 1;
        }
        let gone = prepared.len() - kept;
        prepared.drain(..gone);

        let mut account = lock(&self.account);
        let account = &mut *account;
        if let Some(table) = &account.table {
            let size = self.base_size + size;
            table.fetch_add(size, Ordering::Relaxed);
            table.fetch_sub(account.counted, Ordering::Relaxed);
            account.counted = size;
        }
    }
}

/// Which operation of which document. With the values of its variables this says what runs,
/// also if a document no longer keeps the [`PreparedOperation`] and has to make another one.
#[cfg(feature = "shared-subscriptions")]
#[derive(PartialEq, Eq, Hash)]
pub(crate) struct OperationIdentity {
    /// The address, which is only compared.
    document: usize,
    name: Option<Name>,
    /// Whether some of the answer may come later.
    #[cfg(feature = "incremental-delivery")]
    has_later: bool,
}

/// The operation of one request. The plans are made while it runs, so what is
/// too large to keep is let go of when the request is done with it.
pub(crate) struct Prepared {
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

    /// Whether other requests may have it as well.
    #[cfg(feature = "resolvers")]
    pub(crate) const fn is_shared(&self) -> bool {
        self.known.is_some()
    }

    /// The operation, if other requests may have it as well.
    #[cfg(feature = "resolvers")]
    pub(crate) fn shared(&self) -> Option<Weak<PreparedOperation>> {
        self.known.as_ref()?;
        Some(Arc::downgrade(&self.operation))
    }

    /// What it is, if other requests may have the same. It is that as long as this is there.
    #[cfg(feature = "shared-subscriptions")]
    pub(crate) fn identity(&self) -> Option<OperationIdentity> {
        Some(OperationIdentity {
            document: Arc::as_ptr(self.known.as_ref()?).addr(),
            name: self.operation.name.clone(),
            #[cfg(feature = "incremental-delivery")]
            has_later: self.operation.later.is_some(),
        })
    }

    /// The same once more, if other requests may have it as well.
    #[cfg(feature = "shared-subscriptions")]
    pub(crate) fn again(&self) -> Option<Self> {
        Some(Self {
            operation: self.operation.clone(),
            known: Some(self.known.clone()?),
        })
    }
}

#[cfg(feature = "incremental-delivery")]
impl Prepared {
    /// The same operation with all of it in one response.
    pub(crate) fn in_one(self) -> Self {
        let Some(later) = &self.operation.later else {
            return self;
        };
        let operation = later
            .in_one
            .get_or_init(|| Arc::new(self.operation.without_later()));
        Self {
            operation: operation.clone(),
            known: self.known.clone(),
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
            #[cfg(feature = "resolvers")]
            known.let_go_of(&self.operation);
            known.trim();
        }
    }
}

/// An operation ready to run: what its variables skip is gone.
pub(crate) struct PreparedOperation {
    /// Its name in the document, also when the request did not say it.
    pub name: Option<Name>,
    pub operation: Positioned<OperationDefinition>,
    pub fragments: IndexMap<Name, Positioned<FragmentDefinition>>,
    /// Where its variables are, if there are many.
    variables: DefinitionIndex,
    /// About how many bytes it takes beside the document it came from.
    size: AtomicUsize,
    /// Boxed, as few operations have something that comes later.
    #[cfg(feature = "incremental-delivery")]
    later: Option<Box<HasLater>>,
}

/// What there is to know of an operation of which some comes later.
#[cfg(feature = "incremental-delivery")]
#[derive(Default)]
struct HasLater {
    /// The same operation with all of it in one response. It is made when a request asks for
    /// it.
    in_one: OnceLock<Arc<PreparedOperation>>,
    /// The variables that say how many items of a list come first.
    counts: Vec<Positioned<Name>>,
    /// Where the query says something else than how many.
    no_count: Option<Pos>,
}

impl PreparedOperation {
    /// With `variables`, takes out what they skip.
    pub(crate) fn new(
        document: ExecutableDocument,
        operation_name: Option<&str>,
        variables: Option<&Variables>,
        #[cfg(feature = "incremental-delivery")] may_have_later: bool,
    ) -> Result<Self, ServerError> {
        let ExecutableDocument {
            operations,
            fragments,
        } = document;
        let selected = match (operations, operation_name) {
            (DocumentOperations::Single(operation), None) => Some((None, operation)),
            (DocumentOperations::Single(_), Some(_)) => None,
            (DocumentOperations::Multiple(mut operations), Some(name)) => operations
                .swap_remove_entry(name)
                .map(|(name, operation)| (Some(name), operation)),
            (DocumentOperations::Multiple(operations), None) => {
                let mut operations = operations.into_iter();
                let first = operations.next().filter(|_| operations.len() == 0);
                first.map(|(name, operation)| (Some(name), operation))
            }
        };
        let (name, operation) = selected.ok_or_else(|| no_operation(operation_name))?;
        Self::of(
            name,
            operation,
            fragments,
            variables,
            #[cfg(feature = "incremental-delivery")]
            may_have_later,
        )
    }

    /// The same for an operation that was found already.
    fn of(
        name: Option<Name>,
        mut operation: Positioned<OperationDefinition>,
        mut fragments: IndexMap<Name, Positioned<FragmentDefinition>>,
        variables: Option<&Variables>,
        // If not, nothing in it comes later, and it is not looked for.
        #[cfg(feature = "incremental-delivery")] may_have_later: bool,
    ) -> Result<Self, ServerError> {
        // The maps are not shared with the document.
        let mut size = size_of::<Self>() + size::map(&fragments);
        // Most have nothing to skip, and all of it stays shared then.
        let mut sets = std::iter::once(&operation.node.selection_set).chain(
            fragments
                .values()
                .map(|fragment| &fragment.node.selection_set),
        );
        let variables = variables.filter(|_| sets.any(|set| has_condition(&set.node)));
        if let Some(variables) = variables {
            let operation = &mut operation.node;
            let conditions = Conditions::new(variables, &operation.variable_definitions);
            let mut spread = Vec::new();
            if let Some(left) =
                conditions.apply(&operation.selection_set.node, &mut spread, &mut size)?
            {
                operation.selection_set.node = left;
            }
            // The others are not used. Their variables may be those of another
            // operation.
            let mut found = HashSet::default();
            while let Some(name) = spread.pop() {
                if let Some(fragment) = fragments.get_mut(&name)
                    && found.insert(name)
                {
                    let selection_set = &mut fragment.node.selection_set.node;
                    if let Some(left) = conditions.apply(selection_set, &mut spread, &mut size)? {
                        *selection_set = left;
                    }
                }
            }
        }
        if operation.node.ty == OperationType::Subscription {
            own_root(
                &mut operation.node.selection_set.node,
                &mut fragments,
                &mut size,
            );
        }
        let variables = DefinitionIndex::new(&operation.node.variable_definitions);
        size += variables.size();
        #[cfg(feature = "incremental-delivery")]
        let later = may_have_later
            .then(|| HasLater::of(&operation.node.selection_set.node, &fragments))
            .flatten()
            .map(Box::new);
        #[cfg(feature = "incremental-delivery")]
        if let Some(later) = &later {
            size += size_of::<HasLater>() + size_of_val(&*later.counts);
        }
        Ok(Self {
            #[cfg(feature = "incremental-delivery")]
            later,
            name,
            operation,
            fragments,
            variables,
            size: AtomicUsize::new(size),
        })
    }

    /// The definition of one of its variables.
    pub(crate) fn variable(&self, name: &str) -> Option<&Positioned<VariableDefinition>> {
        self.variables
            .find(&self.operation.node.variable_definitions, name)
    }

    /// Counts what the executor keeps with it.
    pub(crate) fn grew(&self, bytes: usize) {
        self.size.fetch_add(bytes, Ordering::Relaxed);
    }

    /// Does not keep it for other requests, as it was not to be prepared to its end.
    pub(crate) fn let_go(&self) {
        self.grew(MAX_PREPARED_SIZE + 1);
    }

    fn size(&self) -> usize {
        let size = self.size.load(Ordering::Relaxed);
        #[cfg(feature = "incremental-delivery")]
        let size = match self.later.as_ref().and_then(|later| later.in_one.get()) {
            Some(in_one) => size + in_one.size(),
            None => size,
        };
        size
    }

    /// Whether something in it comes later than the first response.
    #[cfg(feature = "incremental-delivery")]
    pub(crate) const fn has_later(&self) -> bool {
        self.later.is_some()
    }

    /// Checks how many items of its lists come first, once for each request: whether it then
    /// gets them so or not, and whether there are such lists or not.
    #[cfg(feature = "incremental-delivery")]
    pub(crate) fn check_counts(&self, variables: &Variables) -> Result<(), ServerError> {
        let Some(later) = &self.later else {
            return Ok(());
        };
        let mut counts = later.counts.iter();
        let wrong = counts.find(|name| self.count_of(variables, &name.node).is_none());
        match later.no_count.or(wrong.map(|name| name.pos)) {
            None => Ok(()),
            Some(pos) => Err(ServerError::coded(
                ErrorCode::BadUserInput,
                "`initialCount` of `@stream` must be a number that is not negative.",
                Some(pos),
            )),
        }
    }

    /// How many items a variable says. `None` if its value is something else.
    #[cfg(feature = "incremental-delivery")]
    pub(crate) fn count_of(&self, variables: &Variables, name: &Name) -> Option<usize> {
        let value = variables.lent(name).or_else(|| {
            let default = &self.variable(name)?.node.default_value;
            default.as_ref().map(|it| Node::from(&it.node))
        });
        match value.map(Node::seen) {
            // Then the argument has its default.
            None => Some(0),
            Some(Seen::Number(number)) => count_of(&number),
            Some(
                Seen::Null
                | Seen::Boolean(_)
                | Seen::String(_)
                | Seen::Enum(_)
                | Seen::List
                | Seen::Object
                | Seen::Opaque,
            ) => None,
        }
    }

    /// The same without the directives that leave something for later.
    #[cfg(feature = "incremental-delivery")]
    fn without_later(&self) -> Self {
        let mut size = size_of::<Self>() + size::map(&self.fragments);
        let mut operation = self.operation.clone();
        let selection_set = &mut operation.node.selection_set.node;
        if let Some(all) = without_later(selection_set, &mut size) {
            *selection_set = all;
        }
        let mut fragments = self.fragments.clone();
        for fragment in fragments.values_mut() {
            let selection_set = &mut fragment.node.selection_set.node;
            if let Some(all) = without_later(selection_set, &mut size) {
                *selection_set = all;
            }
        }
        let variables = DefinitionIndex::new(&operation.node.variable_definitions);
        size += variables.size();
        Self {
            name: self.name.clone(),
            operation,
            fragments,
            variables,
            size: AtomicUsize::new(size),
            later: None,
        }
    }
}

/// Copies the lists that the fields of a root are in. Each event runs the selections of such a
/// field where they are, and what is planned for them is to go with this operation. It would
/// stay with the document otherwise, which counts nothing for it.
fn own_root(
    root: &mut SelectionSet,
    fragments: &mut IndexMap<Name, Positioned<FragmentDefinition>>,
    size: &mut usize,
) {
    let mut spread = Vec::new();
    own_list(root, &mut spread, size);
    let mut found = HashSet::default();
    while let Some(name) = spread.pop() {
        if let Some(fragment) = fragments.get_mut(&name)
            && found.insert(name)
        {
            own_list(&mut fragment.node.selection_set.node, &mut spread, size);
        }
    }
}

/// The same for one list and the inline fragments in it. Adds the names of the fragments that
/// are spread there.
fn own_list(selections: &mut SelectionSet, spread: &mut Vec<Name>, size: &mut usize) {
    let mut items = selections.items.to_vec();
    *size += size_of_val(items.as_slice());
    for item in &mut items {
        match &mut item.node {
            Selection::Field(_) => {}
            Selection::InlineFragment(fragment) => {
                own_list(&mut fragment.node.selection_set.node, spread, size);
            }
            Selection::FragmentSpread(fragment) => {
                spread.push(fragment.node.fragment_name.node.clone());
            }
        }
    }
    selections.items = items.into();
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The directives that decide whether a selection is there at all.
fn is_condition(directive: &Directive) -> bool {
    // Once it is decided they have no condition any more.
    #[cfg(feature = "incremental-delivery")]
    if is_later(directive) {
        return directive.get_argument("if").is_some();
    }
    matches!(&*directive.name.node, "skip" | "include")
}

/// The directives that leave what they are on for later.
#[cfg(feature = "incremental-delivery")]
fn is_later(directive: &Directive) -> bool {
    LaterDirective::named(&directive.name.node).is_some()
}

/// What there is of a selection set if nothing in it comes later, `None` if that is this
/// one. What spreads a fragment is another one, as the fragment may have something. `size`
/// grows by the size of the lists that are copied.
#[cfg(feature = "incremental-delivery")]
fn without_later(selection_set: &SelectionSet, size: &mut usize) -> Option<SelectionSet> {
    let mut is_same = true;
    let items = selection_set.items.iter().map(|selection| {
        let mut selection = selection.clone();
        let inside = match &mut selection.node {
            Selection::Field(field) => Some(&mut field.node.selection_set.node),
            Selection::InlineFragment(fragment) => Some(&mut fragment.node.selection_set.node),
            Selection::FragmentSpread(_) => {
                is_same = false;
                None
            }
        };
        if let Some(inside) = inside
            && let Some(all) = without_later(inside, size)
        {
            *inside = all;
            is_same = false;
        }
        if selection
            .node
            .directives()
            .iter()
            .any(|it| is_later(&it.node))
        {
            let directives = selection.node.directives_mut().to_mut();
            directives.retain(|directive| !is_later(&directive.node));
            is_same = false;
        }
        selection
    });
    let items: Vec<_> = items.collect();
    if is_same {
        return None;
    }
    *size += size_of_val(items.as_slice());
    Some(SelectionSet {
        items: items.into(),
        plans: Default::default(),
    })
}

#[cfg(feature = "incremental-delivery")]
impl HasLater {
    /// Goes through all that an operation leads to. That is not a fragment that only others
    /// spread. `None` if nothing is deferred or streamed.
    fn of(
        operation: &SelectionSet,
        fragments: &IndexMap<Name, Positioned<FragmentDefinition>>,
    ) -> Option<Self> {
        let mut later: Option<Self> = None;
        let mut seen = HashSet::default();
        let mut next = vec![operation];
        while let Some(selection_set) = next.pop() {
            for selection in &selection_set.items {
                for directive in selection.node.directives() {
                    if let Some(kind) = LaterDirective::named(&directive.node.name.node) {
                        let later = later.get_or_insert_with(Self::default);
                        if kind == LaterDirective::Stream {
                            later.add(directive);
                        }
                    }
                }
                next.extend(match &selection.node {
                    Selection::Field(field) => Some(&field.node.selection_set.node),
                    Selection::InlineFragment(fragment) => Some(&fragment.node.selection_set.node),
                    Selection::FragmentSpread(spread) => {
                        let name = &spread.node.fragment_name.node;
                        let fragment = fragments.get(name).filter(|_| seen.insert(name));
                        fragment.map(|fragment| &fragment.node.selection_set.node)
                    }
                });
            }
        }
        later
    }

    fn add(&mut self, stream: &Positioned<Directive>) {
        match initial_count(&stream.node) {
            Some(InitialCount::Literal(_)) => {}
            Some(InitialCount::Variable(name)) => {
                self.counts.push(Positioned::new(name.clone(), stream.pos));
            }
            None => self.no_count = self.no_count.or(Some(stream.pos)),
        }
    }
}

/// Whether something in it can be skipped.
fn has_condition(selection_set: &SelectionSet) -> bool {
    selection_set.items.iter().any(|selection| {
        let selection = &selection.node;
        let mut directives = selection.directives().iter();
        directives.any(|directive| is_condition(&directive.node))
            || match selection {
                Selection::Field(field) => has_condition(&field.node.selection_set.node),
                Selection::FragmentSpread(_) => false,
                Selection::InlineFragment(inline_fragment) => {
                    has_condition(&inline_fragment.node.selection_set.node)
                }
            }
    })
}

#[cold]
fn no_operation(name: Option<&str>) -> ServerError {
    let message = match name {
        Some(name) => format!(r#"Unknown operation named "{}""#, crate::echo(&name)),
        None => "Operation name required in request.".to_owned(),
    };
    ServerError::coded(ErrorCode::OperationResolutionFailure, message, None)
}

/// The operation a request asks for. None if there is no such operation, or more
/// than one, which is an error once it is to be prepared.
#[inline]
pub(crate) fn selected_operation<'a>(
    document: &'a ExecutableDocument,
    operation_name: Option<&str>,
) -> Option<&'a Positioned<OperationDefinition>> {
    Selected::new(document, operation_name).map(|selected| selected.operation)
}

struct Selected<'a> {
    /// Which of the operations it is.
    at: usize,
    name: Option<&'a Name>,
    operation: &'a Positioned<OperationDefinition>,
}

impl<'a> Selected<'a> {
    #[inline]
    fn new(document: &'a ExecutableDocument, operation_name: Option<&str>) -> Option<Self> {
        let (at, name, operation) = match (&document.operations, operation_name) {
            (DocumentOperations::Single(operation), None) => (0, None, operation),
            (DocumentOperations::Single(_), Some(_)) => return None,
            (DocumentOperations::Multiple(operations), Some(name)) => {
                let (at, name, operation) = operations.get_full(name)?;
                (at, Some(name), operation)
            }
            (DocumentOperations::Multiple(operations), None) => {
                let mut operations = operations.iter();
                let (name, operation) = operations.next().filter(|_| operations.len() == 0)?;
                (0, Some(name), operation)
            }
        };
        Some(Self {
            at,
            name,
            operation,
        })
    }
}

/// The values that the conditions of an operation have.
struct Conditions<'a> {
    variables: &'a Variables,
    definitions: Definitions<'a>,
}

impl<'a> Conditions<'a> {
    fn new(variables: &'a Variables, definitions: &'a [Positioned<VariableDefinition>]) -> Self {
        Self {
            variables,
            definitions: Definitions::new(definitions),
        }
    }

    /// Whether a directive takes out the selection it is on. A variable the request
    /// leaves out has the default its operation gives it. `None` for null, which a
    /// variable with a default may be, but no condition.
    fn is_skipped(&self, directive: &Directive) -> Option<bool> {
        let include = match &*directive.name.node {
            "skip" => false,
            "include" => true,
            _ => return Some(false),
        };
        let Some(condition) = directive.get_argument("if") else {
            return Some(false);
        };
        let value = match &condition.node {
            Value::Boolean(value) => *value,
            Value::Null => return None,
            Value::Variable(name) => match self.variable(name) {
                Given::Is(value) => value,
                Given::Null => return None,
                Given::Absent => false,
            },
            // The validation has an error for any other.
            _ => false,
        };
        Some(include != value)
    }

    /// Takes out the directives that leave something for later but have a condition that is
    /// false, and the condition of the others. Fails with one whose condition is null.
    #[cfg(feature = "incremental-delivery")]
    fn decide_later<'d>(
        &self,
        directives: &'d mut Vec<Positioned<Directive>>,
    ) -> Result<(), &'d Positioned<Directive>> {
        let mut at = 0;
        while let Some(directive) = directives.get(at) {
            let condition = directive.node.get_argument("if");
            let Some(condition) = condition.filter(|_| is_later(&directive.node)) else {
                at += 1;
                continue;
            };
            let applies = match &condition.node {
                Value::Boolean(value) => Given::Is(*value),
                Value::Null => Given::Null,
                Value::Variable(name) => self.variable(name),
                // The validation has an error for any other.
                _ => Given::Is(false),
            };
            match applies {
                Given::Is(false) => {
                    directives.remove(at);
                }
                // Without a value the argument has its default.
                Given::Is(true) | Given::Absent => {
                    if let Some(directive) = directives.get_mut(at) {
                        let arguments = directive.node.arguments.to_mut();
                        arguments.retain(|(name, _)| name.node != "if");
                    }
                    at += 1;
                }
                Given::Null => return directives.get(at).map_or(Ok(()), Err),
            }
        }
        Ok(())
    }

    /// The value of a variable. It is only looked at, as it is whatever the client sent.
    fn variable(&self, name: &Name) -> Given {
        match self.variables.lent(name).map(Node::seen) {
            Some(Seen::Boolean(value)) => Given::Is(value),
            Some(Seen::Null) => Given::Null,
            Some(
                Seen::Number(_)
                | Seen::String(_)
                | Seen::Enum(_)
                | Seen::List
                | Seen::Object
                | Seen::Opaque,
            ) => Given::Is(false),
            None => self.default(name).map_or(Given::Absent, Given::Is),
        }
    }

    fn default(&self, name: &Name) -> Option<bool> {
        match self
            .definitions
            .get(name)?
            .node
            .default_value
            .as_ref()?
            .node
        {
            ConstValue::Boolean(value) => Some(value),
            _ => None,
        }
    }

    /// What is left of a selection set without what is skipped, `None` if that is
    /// all of it. Adds the names of the fragments that are spread in it.
    ///
    /// What stays as it is stays shared with the document, and so do the plans that
    /// were made for it. What spreads a fragment does not: the fragment may have
    /// something to skip. `size` grows by the size of the lists that are copied.
    fn apply(
        &self,
        selection_set: &SelectionSet,
        spread: &mut Vec<Name>,
        size: &mut usize,
    ) -> Result<Option<SelectionSet>, ServerError> {
        let items = &*selection_set.items;
        let mut is_null = None;
        let mut left: Option<Vec<Positioned<Selection>>> = None;
        for (at, selection) in items.iter().enumerate() {
            let directives = selection.node.directives();
            if !directives.iter().any(|it| is_condition(&it.node)) {
                if let Some(left) = &mut left {
                    left.push(selection.clone());
                }
                continue;
            }
            let left = left.get_or_insert_with(|| items.iter().take(at).cloned().collect());
            let is_skipped = directives.iter().any(|directive| {
                self.is_skipped(&directive.node).unwrap_or_else(|| {
                    is_null.get_or_insert_with(|| null_condition(directive));
                    false
                })
            });
            if !is_skipped {
                let mut selection = selection.clone();
                let directives = selection.node.directives_mut().to_mut();
                #[cfg(feature = "incremental-delivery")]
                if let Err(directive) = self.decide_later(directives) {
                    is_null.get_or_insert_with(|| null_condition(directive));
                }
                directives.retain(|directive| !is_condition(&directive.node));
                left.push(selection);
            }
        }
        if let Some(err) = is_null {
            return Err(err);
        }

        let mut changes = Vec::new();
        for (at, selection) in left.as_deref().unwrap_or(items).iter().enumerate() {
            let inside = match &selection.node {
                Selection::Field(field) => &field.node.selection_set.node,
                Selection::InlineFragment(fragment) => &fragment.node.selection_set.node,
                Selection::FragmentSpread(fragment) => {
                    spread.push(fragment.node.fragment_name.node.clone());
                    changes.push((at, None));
                    continue;
                }
            };
            if !inside.items.is_empty()
                && let Some(inside) = self.apply(inside, spread, size)?
            {
                changes.push((at, Some(inside)));
            }
        }
        if changes.is_empty() && left.is_none() {
            return Ok(None);
        }
        let mut left = left.unwrap_or_else(|| items.to_vec());
        for (at, inside) in changes {
            match (inside, left.get_mut(at).map(|it| &mut it.node)) {
                (Some(inside), Some(Selection::Field(field))) => {
                    field.node.selection_set.node = inside;
                }
                (Some(inside), Some(Selection::InlineFragment(fragment))) => {
                    fragment.node.selection_set.node = inside;
                }
                _ => {}
            }
        }
        *size += size_of_val(left.as_slice());
        Ok(Some(SelectionSet {
            items: left.into(),
            plans: Default::default(),
        }))
    }
}

#[cold]
fn null_condition(directive: &Positioned<Directive>) -> ServerError {
    ServerError::coded(
        ErrorCode::BadUserInput,
        format!(
            "The argument \"if\" of \"@{}\" must not be null.",
            directive.node.name.node
        ),
        Some(directive.pos),
    )
}

#[cfg(all(test, feature = "resolvers"))]
mod tests;
