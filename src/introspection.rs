//! What a schema answered to the last query for the schema itself.
//!
//! Every tool sends the same one when it starts, it is the longest answer that many
//! servers give, and it depends on nothing but the text of the query unless the
//! schema has rules for who sees what.

use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use crate::{
    Name, Value,
    parser::types::{ExecutableDocument, Field, OperationType, Selection, SelectionSet},
    registry::{MetaInputValue, MetaType, Registry},
};

/// The longest query that is kept. The one of the tools has 2 KB.
const MAX_QUERY: usize = 16 * 1024;

/// The longest answer that is kept. One of 500 types has about 1 MB.
const MAX_ANSWER: usize = 8 * 1024 * 1024;

/// The most fragments that a query is looked through for. The one of the tools has
/// three.
const MAX_FRAGMENTS: usize = 16;

/// The last query that asked a schema for `__schema`, and what `__schema` was.
#[derive(Default)]
pub(crate) struct LastIntrospection {
    last: Mutex<Option<Arc<KnownSchema>>>,
    /// Whether what is seen of the schema depends on the request.
    has_rules: OnceLock<bool>,
}

/// The `__schema` of a query, once it was asked for.
#[doc(hidden)]
pub struct KnownSchema {
    query: Box<str>,
    value: OnceLock<Value>,
}

impl LastIntrospection {
    /// Where the `__schema` of this query is or goes. `None` for a query that does not
    /// ask for it, or whose answer may be another one the next time.
    ///
    /// `document` has to be what `query` says, and valid.
    pub(crate) fn find(
        &self,
        query: &str,
        document: &ExecutableDocument,
        registry: &Registry,
    ) -> Option<Arc<KnownSchema>> {
        let field = schema_field(document)?;
        if query.len() > MAX_QUERY {
            return None;
        }
        let mut last = self.last.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(known) = &*last
            && *known.query == *query
        {
            return Some(known.clone());
        }
        if !is_constant(field, document)
            || *self
                .has_rules
                .get_or_init(|| has_visibility_rules(registry))
        {
            return None;
        }
        let known = Arc::new(KnownSchema {
            query: query.into(),
            value: OnceLock::new(),
        });
        *last = Some(known.clone());
        Some(known)
    }
}

impl KnownSchema {
    pub(crate) fn value(&self) -> Option<Value> {
        self.value.get().cloned()
    }

    pub(crate) fn keep(&self, value: &Value) {
        if let Value::Rendered(text) = value
            && text.size() <= MAX_ANSWER
        {
            // It is the same if another request was faster.
            let _ = self.value.set(value.clone());
        }
    }
}

/// The only `__schema` of a document with one query, which has no variables. The
/// other fields are not looked at.
fn schema_field(document: &ExecutableDocument) -> Option<&Field> {
    let mut operations = document.operations.iter();
    let (Some((_, operation)), None) = (operations.next(), operations.next()) else {
        return None;
    };
    let operation = &operation.node;
    let mut found = None;
    for selection in &operation.selection_set.node.items {
        match &selection.node {
            Selection::Field(field) if field.node.name.node == "__schema" => {
                if found.replace(&field.node).is_some() {
                    // The two may be one field in the response.
                    return None;
                }
            }
            Selection::Field(_) => {}
            // There may be one in it.
            Selection::FragmentSpread(_) | Selection::InlineFragment(_) => return None,
        }
    }
    found.filter(|_| {
        operation.ty == OperationType::Query && operation.variable_definitions.is_empty()
    })
}

/// Whether nothing in what is selected says that it depends on something: there are no
/// directives, which may be those of the application.
fn is_constant(field: &Field, document: &ExecutableDocument) -> bool {
    let mut fragments: Vec<&Name> = Vec::new();
    let mut left: Vec<&SelectionSet> = Vec::new();
    let mut is_constant = field.directives.is_empty();
    left.push(&field.selection_set.node);
    while let Some(selection_set) = left.pop()
        && is_constant
    {
        for selection in &selection_set.items {
            let directives = match &selection.node {
                Selection::Field(field) => {
                    left.push(&field.node.selection_set.node);
                    &field.node.directives
                }
                Selection::InlineFragment(fragment) => {
                    left.push(&fragment.node.selection_set.node);
                    &fragment.node.directives
                }
                Selection::FragmentSpread(spread) => {
                    let name = &spread.node.fragment_name.node;
                    if !fragments.contains(&name) {
                        let Some(fragment) = document.fragments.get(name) else {
                            return false;
                        };
                        if fragments.len() == MAX_FRAGMENTS || !fragment.node.directives.is_empty()
                        {
                            return false;
                        }
                        fragments.push(name);
                        left.push(&fragment.node.selection_set.node);
                    }
                    &spread.node.directives
                }
            };
            is_constant &= directives.is_empty();
        }
    }
    is_constant
}

/// Whether anything in a schema is only there for some requests.
fn has_visibility_rules(registry: &Registry) -> bool {
    let of_argument = |argument: &MetaInputValue| argument.visible.is_some();
    let of_type = |ty: &MetaType| {
        let (visible, fields) = match ty {
            MetaType::Object {
                visible, fields, ..
            }
            | MetaType::Interface {
                visible, fields, ..
            } => (visible, Some(fields)),
            MetaType::InputObject {
                visible,
                input_fields,
                ..
            } => {
                return visible.is_some() || input_fields.values().any(of_argument);
            }
            MetaType::Enum {
                visible,
                enum_values,
                ..
            } => {
                return visible.is_some()
                    || enum_values.values().any(|value| value.visible.is_some());
            }
            MetaType::Scalar { visible, .. } | MetaType::Union { visible, .. } => (visible, None),
        };
        visible.is_some()
            || fields.is_some_and(|fields| {
                fields
                    .values()
                    .any(|field| field.visible.is_some() || field.args.values().any(of_argument))
            })
    };
    registry.types.values().any(of_type)
        || registry.directives.values().any(|directive| {
            directive.visible.is_some() || directive.args.values().any(of_argument)
        })
}
