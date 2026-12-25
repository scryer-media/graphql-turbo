use std::{
    borrow::Borrow,
    hash::Hash,
    ops::Deref,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use graphql_turbo_value::ConstValue;
use lru::LruCache;

use crate::{
    ErrorCode, InputType, Name, Pos, Positioned, ServerError, Variables,
    hash::{HashMap, HashSet, HashState, IndexMap},
    parser::types::{
        Directive, DocumentOperations, ExecutableDocument, FragmentDefinition, OperationDefinition,
        Selection, SelectionSet, VariableDefinition,
    },
    validation::{DefinitionIndex, Definitions, Misfits, ValidationResult},
};

#[cfg(feature = "persisted-queries")]
use crate::persisted_queries::QueryHash;

mod size;
#[cfg(test)]
mod tests;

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

/// The documents of the last requests that passed validation, by the text or by
/// the hash that they came with.
///
/// Clients send the same few queries over and over, and parsing and checking a
/// large one takes longer than running it.
///
/// Both kinds share the limits. When all of it is too much, the kind that has
/// more than half gives up the one it used longest ago. So a flood of one kind
/// takes at most the half that the other kind does not use, and what is in the
/// other half stays.
pub(crate) struct DocumentCache {
    options: DocumentCacheOptions,
    tables: Mutex<Tables>,
}

#[derive(Default)]
struct Tables {
    texts: Table<Box<str>>,
    #[cfg(feature = "persisted-queries")]
    hashes: Table<QueryHash>,
}

struct Table<K: Hash + Eq> {
    entries: LruCache<K, Entry, HashState>,
    /// What the documents in it take. They count their own growth here.
    bytes: Arc<AtomicUsize>,
}

struct Entry {
    known: Arc<KnownDocument>,
    /// When it is too old.
    until: Option<Instant>,
}

impl<K: Hash + Eq> Default for Table<K> {
    fn default() -> Self {
        Self {
            entries: LruCache::unbounded_with_hasher(HashState::default()),
            bytes: Arc::default(),
        }
    }
}

impl<K: Hash + Eq> Table<K> {
    fn bytes(&self) -> usize {
        self.bytes.load(Ordering::Relaxed)
    }

    fn get<Q>(&mut self, key: &Q, now: impl FnOnce() -> Instant) -> Option<Arc<KnownDocument>>
    where
        K: Borrow<Q>,
        Q: Hash + Eq + ?Sized,
    {
        let entry = self.entries.get(key)?;
        if entry.until.is_some_and(|until| until <= now()) {
            if let Some(entry) = self.entries.pop(key) {
                entry.known.leave();
            }
            return None;
        }
        Some(entry.known.clone())
    }

    fn put(&mut self, key: K, entry: Entry) {
        entry.known.enter(&self.bytes);
        if let Some((_, before)) = self.entries.push(key, entry) {
            before.known.leave();
        }
    }

    /// Gives up the document used longest ago.
    fn shrink(&mut self) -> bool {
        let last = self.entries.pop_lru();
        if let Some((_, entry)) = &last {
            entry.known.leave();
        }
        last.is_some()
    }
}

impl Tables {
    /// Makes both kinds fit into the limits.
    fn fit(&mut self, options: &DocumentCacheOptions) {
        loop {
            let texts = (self.texts.entries.len(), self.texts.bytes());
            #[cfg(feature = "persisted-queries")]
            let hashes = (self.hashes.entries.len(), self.hashes.bytes());
            #[cfg(not(feature = "persisted-queries"))]
            let hashes = (0, 0);
            let mut shrank = false;
            for (texts, hashes, limit) in [
                (texts.0, hashes.0, options.entries),
                (texts.1, hashes.1, options.bytes),
            ] {
                if texts.saturating_add(hashes) <= limit || shrank {
                    continue;
                }
                if texts > limit / 2 {
                    shrank = self.texts.shrink();
                }
                #[cfg(feature = "persisted-queries")]
                if !shrank {
                    shrank = self.hashes.shrink();
                }
            }
            if !shrank {
                return;
            }
        }
    }
}

impl DocumentCache {
    /// Room for the documents is made as they come.
    pub(crate) fn new(options: DocumentCacheOptions) -> Self {
        Self {
            options,
            tables: Mutex::default(),
        }
    }

    /// The document of a query that passed validation before.
    pub(crate) fn get(&self, query: &str) -> Option<Arc<KnownDocument>> {
        self.get_at(query, Instant::now)
    }

    fn get_at(&self, query: &str, now: impl FnOnce() -> Instant) -> Option<Arc<KnownDocument>> {
        // This text was never kept, and does not have to be hashed.
        if !self.takes(query.len()) {
            return None;
        }
        let mut tables = lock(&self.tables);
        tables.fit(&self.options);
        tables.texts.get(query, now)
    }

    /// Remembers a document that passed validation.
    pub(crate) fn insert(&self, query: String, document: Passed) -> Arc<KnownDocument> {
        self.insert_at(query, document, Instant::now)
    }

    fn insert_at(
        &self,
        query: String,
        document: Passed,
        now: impl FnOnce() -> Instant,
    ) -> Arc<KnownDocument> {
        let length = query.len();
        let (known, entry) = self.entry(length, length, document, now);
        if let Some(entry) = entry {
            let mut tables = lock(&self.tables);
            tables.texts.put(query.into_boxed_str(), entry);
            tables.fit(&self.options);
        }
        known
    }

    /// The document of a query that was registered under this hash.
    #[cfg(feature = "persisted-queries")]
    pub(crate) fn get_hash(&self, hash: &QueryHash) -> Option<Arc<KnownDocument>> {
        let mut tables = lock(&self.tables);
        tables.fit(&self.options);
        tables.hashes.get(hash, Instant::now)
    }

    /// Registers a document that passed validation, whose text has this length.
    /// Says whether it is kept.
    #[cfg(feature = "persisted-queries")]
    pub(crate) fn insert_hash(
        &self,
        hash: QueryHash,
        query_len: usize,
        document: Passed,
    ) -> (Arc<KnownDocument>, bool) {
        let (known, entry) = self.entry(query_len, 0, document, Instant::now);
        let kept = entry.is_some();
        if let Some(entry) = entry {
            let mut tables = lock(&self.tables);
            tables.hashes.put(hash, entry);
            tables.fit(&self.options);
        }
        (known, kept)
    }

    /// Whether the text of a query may be this long.
    pub(crate) fn takes(&self, query_len: usize) -> bool {
        query_len <= self.options.query_bytes
    }

    /// No entry for a document that is too large to keep. `key` is the size of
    /// what the key has beside the entry.
    fn entry(
        &self,
        query_len: usize,
        key: usize,
        document: Passed,
        now: impl FnOnce() -> Instant,
    ) -> (Arc<KnownDocument>, Option<Entry>) {
        if !self.takes(query_len) || self.options.entries == 0 {
            return (Arc::new(KnownDocument::new(document)), None);
        }
        let known = Arc::new(KnownDocument::measured(document, key + ENTRY_SIZE));
        let fits = known.base_size <= self.options.bytes / 8;
        let entry = fits.then(|| Entry {
            known: known.clone(),
            // A time that the clock does not reach is no limit.
            until: self
                .options
                .time_to_live
                .and_then(|time| now().checked_add(time)),
        });
        (known, entry)
    }
}

/// About what one entry takes in its table.
const ENTRY_SIZE: usize = 128;

/// A document that passed validation, and what is known from that.
pub(crate) struct Passed {
    pub(crate) document: Arc<ExecutableDocument>,
    /// Which values of its variables have to be looked for.
    pub(crate) misfits: Misfits,
}

/// A document that passed validation, and its operations as they were run, with
/// the plans the executor made for them.
pub(crate) struct KnownDocument {
    pub(crate) document: Arc<ExecutableDocument>,
    /// Which values of its variables have to be looked for.
    pub(crate) misfits: Misfits,
    /// What each operation costs that was run, by where it is, unless a field works
    /// that out from its arguments.
    costs: Mutex<HashMap<Pos, ValidationResult>>,
    /// Every `@skip` and `@include` in the document.
    conditions: Vec<Directive>,
    /// About how many bytes it takes without what is in `prepared`. Zero if
    /// nothing counts it.
    base_size: usize,
    account: Mutex<Account>,
    /// From the one used longest ago to the last one.
    prepared: Mutex<Vec<(PreparedKey, Arc<PreparedOperation>)>>,
}

/// Where the size of a document is counted, while it is in a table.
#[derive(Default)]
struct Account {
    table: Option<Arc<AtomicUsize>>,
    counted: usize,
}

/// What decides how a document runs: the operation asked for, and which of the
/// conditions hold: `None` is one that is null.
struct PreparedKey {
    operation_name: Option<String>,
    skipped: Vec<Option<bool>>,
}

impl KnownDocument {
    pub(crate) fn new(passed: Passed) -> Self {
        let Passed { document, misfits } = passed;
        let mut conditions = Vec::new();
        for (_, operation) in document.operations.iter() {
            collect_conditions(&operation.node.selection_set.node, &mut conditions);
        }
        for fragment in document.fragments.values() {
            collect_conditions(&fragment.node.selection_set.node, &mut conditions);
        }
        Self {
            misfits,
            costs: Mutex::default(),
            document,
            conditions,
            base_size: 0,
            account: Mutex::default(),
            prepared: Mutex::default(),
        }
    }

    /// One that knows its size, with `beside` more bytes.
    fn measured(document: Passed, beside: usize) -> Self {
        let operations = document.document.operations.iter().count();
        let size = beside
            + size_of::<Self>()
            + size::document(&document.document)
            + operations * size_of::<(Pos, ValidationResult)>();
        let known = Self::new(document);
        Self {
            base_size: size + known.conditions.len() * (size_of::<Directive>() + MAX_PREPARED),
            ..known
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

    /// Counts it in a table that it is in from now on.
    fn enter(&self, table: &Arc<AtomicUsize>) {
        let mut account = lock(&self.account);
        account.counted = self.base_size;
        table.fetch_add(account.counted, Ordering::Relaxed);
        account.table = Some(table.clone());
    }

    /// The table does not have it any more. A request may still use it.
    fn leave(&self) {
        let mut account = lock(&self.account);
        if let Some(table) = account.table.take() {
            table.fetch_sub(account.counted, Ordering::Relaxed);
        }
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
        let skipped: Vec<_> = if self.conditions.is_empty() {
            Vec::new()
        } else {
            let values = Conditions::new(variables, definitions);
            let conditions = self.conditions.iter();
            conditions.map(|it| values.is_skipped(it)).collect()
        };
        let mut prepared = lock(&self.prepared);
        if let Some(at) = prepared.iter().position(|(key, _)| {
            key.operation_name.as_deref() == operation_name && key.skipped == skipped
        }) {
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
        let key = PreparedKey {
            operation_name: operation_name.map(ToString::to_string),
            skipped,
        };
        prepared.push((key, operation.clone()));
        Ok(operation)
    }

    /// Lets go of what was used longest ago while all of it is too large, and
    /// counts the rest.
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
    pub fragments: IndexMap<Name, Positioned<FragmentDefinition>>,
    /// Where its variables are, if there are many.
    variables: DefinitionIndex,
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
                    .swap_remove(name)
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
            size += conditions.apply(&mut operation.selection_set.node, &mut spread)?;
            // The others are not used. Their variables may be those of another
            // operation.
            let mut found = HashSet::default();
            while let Some(name) = spread.pop() {
                if let Some(fragment) = fragments.get_mut(&name)
                    && found.insert(name)
                {
                    size += conditions.apply(&mut fragment.node.selection_set.node, &mut spread)?;
                }
            }
        }
        let variables = DefinitionIndex::new(&operation.node.variable_definitions);
        size += variables.size();
        Ok(Self {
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
        let value = condition
            .node
            .clone()
            .into_const_with(|name| {
                self.variables
                    .get(&name)
                    .cloned()
                    .or_else(|| self.default(&name))
                    .ok_or(())
            })
            .ok();
        if value == Some(ConstValue::Null) {
            return None;
        }
        let value: bool = InputType::parse(value).unwrap_or_default();
        Some(include != value)
    }

    fn default(&self, name: &Name) -> Option<ConstValue> {
        match self
            .definitions
            .get(name)?
            .node
            .default_value
            .as_ref()?
            .node
        {
            ConstValue::Boolean(value) => Some(ConstValue::Boolean(value)),
            _ => None,
        }
    }

    /// Takes out what is skipped, and adds the names of the fragments that are
    /// spread in the rest. Returns the size of the lists of selections, which are
    /// copied for this.
    fn apply(
        &self,
        selection_set: &mut SelectionSet,
        spread: &mut Vec<Name>,
    ) -> Result<usize, ServerError> {
        if selection_set.items.is_empty() {
            return Ok(0);
        }
        let mut is_null = None;
        let items = selection_set.items.to_mut();
        items.retain(|selection| {
            !selection.node.directives().iter().any(|directive| {
                self.is_skipped(&directive.node).unwrap_or_else(|| {
                    is_null.get_or_insert_with(|| null_condition(directive));
                    false
                })
            })
        });
        if let Some(err) = is_null {
            return Err(err);
        }

        let mut size = size_of_val(items.as_slice());
        for selection in items {
            if !selection.node.directives().is_empty() {
                selection
                    .node
                    .directives_mut()
                    .to_mut()
                    .retain(|directive| !is_condition(&directive.node));
            }
            size += match &mut selection.node {
                Selection::Field(field) => {
                    self.apply(&mut field.node.selection_set.node, spread)?
                }
                Selection::FragmentSpread(fragment) => {
                    spread.push(fragment.node.fragment_name.node.clone());
                    0
                }
                Selection::InlineFragment(inline_fragment) => {
                    self.apply(&mut inline_fragment.node.selection_set.node, spread)?
                }
            };
        }
        Ok(size)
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
