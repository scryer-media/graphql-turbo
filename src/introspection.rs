// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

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

/// The last query that asked a schema for `__schema`, and what `__schema` was. It is
/// one query for each schema, and the next other one takes its place.
///
/// Nothing is kept, or taken from here, when the answer may be another one the next
/// time:
///
/// - Anything in the schema has a rule for who sees it.
/// - An extension of the schema has the hook for each field.
/// - An extension put in the document, or the request came with one, so that it may not
///   be what the text says. Without a document cache, that is with any extension.
/// - The text came from a persisted query, by its hash alone or with it.
/// - The document has several operations, or its operation is not a query.
/// - The operation has variables.
/// - There is a directive on `__schema`, on anything selected in it, or on a fragment
///   that is used in it.
/// - There was an error in it, which is not in the answer that is kept.
/// - It is the `__schema` of a field that returns the root again.
/// - There are two `__schema` in the operation, or a fragment on its root, in which
///   there may be one.
///
/// Neither is it when it would take much memory or time:
///
/// - The text is longer than [`MAX_QUERY`].
/// - More than [`MAX_FRAGMENTS`] fragments are used.
/// - The answer is longer than [`MAX_ANSWER`].
///
/// A request that may not ask for the schema at all is refused before this is looked
/// at.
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
            // What this request counted of it was not counted for the next one.
            let mut value = value.clone();
            value.take_uncharged();
            // It is the same if another request was faster.
            let _ = self.value.set(value);
        }
    }
}

#[cfg(test)]
impl LastIntrospection {
    fn has_answer(&self) -> bool {
        let last = self.last.lock().unwrap();
        last.as_ref().is_some_and(|known| known.value().is_some())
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
    let of_argument = |argument: &MetaInputValue| argument.visible().is_some();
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
                    || enum_values.values().any(|value| value.visible().is_some());
            }
            MetaType::Scalar { visible, .. } | MetaType::Union { visible, .. } => (visible, None),
        };
        visible.is_some()
            || fields.is_some_and(|fields| {
                fields.values().any(|field| {
                    field.visible().is_some() || field.args().values().any(of_argument)
                })
            })
    };
    registry.types.values().any(of_type)
        || registry.directives.values().any(|directive| {
            directive.visible.is_some() || directive.args.values().any(of_argument)
        })
}

#[cfg(test)]
mod tests {
    use std::fmt::Write;

    use super::*;
    use crate::{
        extensions::{
            BoxFuture, Extension, ExtensionContext, ExtensionFactory, NextParseQuery, NextResolve,
            ResolveInfo,
        },
        parser::parse_query,
        *,
    };

    struct Query;

    #[Object(internal)]
    impl Query {
        /// A long text, for a long answer. A long text, for a long answer. A long text,
        /// for a long answer. A long text, for a long answer. A long text, for a long
        /// answer. A long text, for a long answer. A long text, for a long answer.
        async fn value(&self) -> i32 {
            1
        }
    }

    struct Guarded;

    #[Object(internal)]
    impl Guarded {
        async fn value(&self) -> i32 {
            1
        }

        #[graphql(visible = "anyone")]
        async fn other(&self) -> i32 {
            2
        }
    }

    fn anyone(_: &Context<'_>) -> bool {
        true
    }

    /// An extension that has none of the hooks.
    struct Idle;

    impl ExtensionFactory for Idle {
        fn create(&self) -> Arc<dyn Extension> {
            Arc::new(Self)
        }
    }

    impl Extension for Idle {}

    struct EachField;

    impl ExtensionFactory for EachField {
        fn create(&self) -> Arc<dyn Extension> {
            Arc::new(Self)
        }
    }

    impl Extension for EachField {
        fn resolve<'a>(
            &'a self,
            ctx: &'a ExtensionContext<'_>,
            info: ResolveInfo<'a>,
            next: NextResolve<'a>,
        ) -> BoxFuture<'a, ServerResult<Option<Value>>> {
            Box::pin(next.run(ctx, info))
        }
    }

    struct OwnDocument;

    impl ExtensionFactory for OwnDocument {
        fn create(&self) -> Arc<dyn Extension> {
            Arc::new(Self)
        }
    }

    impl Extension for OwnDocument {
        fn parse_query<'a>(
            &'a self,
            _: &'a ExtensionContext<'_>,
            query: &'a str,
            _: &'a Variables,
            _: NextParseQuery<'a>,
        ) -> BoxFuture<'a, ServerResult<Arc<ExecutableDocument>>> {
            Box::pin(async move { Ok(Arc::new(parse_query(query)?)) })
        }
    }

    type Builder<Q> = SchemaBuilder<Q, EmptyMutation, EmptySubscription>;

    fn plain() -> Builder<Query> {
        Schema::build(Query, EmptyMutation, EmptySubscription)
    }

    fn cached() -> Builder<Query> {
        plain().document_cache(DocumentCacheOptions::default())
    }

    async fn is_kept<Q: ObjectType + 'static>(
        schema: Builder<Q>,
        request: impl Into<Request>,
    ) -> bool {
        let schema = schema.finish().unwrap();
        let response = schema.execute(request).await;
        assert!(response.is_ok(), "{:?}", response.errors);
        assert_ne!(response.data, Value::Null);
        schema.0.checks.introspection.has_answer()
    }

    const NAME: &str = "{ __schema { queryType { name } } }";

    /// A query that uses as many fragments as are asked for.
    fn with_fragments(count: usize) -> String {
        let mut query = "{ __schema { queryType {".to_string();
        for i in 0..count {
            write!(query, " ...F{i}").unwrap();
        }
        query.push_str(" } } }");
        for i in 0..count {
            write!(query, " fragment F{i} on __Type {{ name }}").unwrap();
        }
        query
    }

    /// A query whose answer has `times * times` descriptions of more than 200 bytes.
    fn with_descriptions(times: usize) -> String {
        let mut query = "{ __schema { queryType {".to_string();
        for i in 0..times {
            write!(query, " t{i}: fields {{ ...D }}").unwrap();
        }
        query.push_str(" } } } fragment D on __Field {");
        for i in 0..times {
            write!(query, " d{i}: description").unwrap();
        }
        query + " }"
    }

    #[tokio::test]
    async fn an_answer_that_is_always_the_same_is_kept() {
        for (case, schema, request) in [
            ("a plain query", plain(), NAME.into()),
            ("one that is in the document cache", cached(), NAME.into()),
            ("an extension", cached().extension(Idle), NAME.into()),
            (
                "a name of the operation",
                plain(),
                format!("query Tool {NAME}"),
            ),
            ("the longest text", plain(), format!("{NAME:<MAX_QUERY$}")),
            ("the most fragments", plain(), with_fragments(MAX_FRAGMENTS)),
            ("a long answer", plain(), with_descriptions(100)),
        ] {
            assert!(is_kept(schema, request).await, "{case}");
        }
    }

    #[tokio::test]
    async fn an_answer_that_may_change_is_not_kept() {
        let mut parsed = Request::new(NAME);
        parsed.set_parsed_query(parse_query(NAME).unwrap());

        for (case, schema, request) in [
            (
                "a hook for each field",
                plain().extension(EachField),
                NAME.into(),
            ),
            (
                "a hook for each field, and a document cache",
                cached().extension(EachField),
                NAME.into(),
            ),
            (
                "the document of an extension",
                plain().extension(OwnDocument),
                NAME.into(),
            ),
            (
                "the document of an extension, and a document cache",
                cached().extension(OwnDocument),
                NAME.into(),
            ),
            (
                "an extension without a document cache",
                plain().extension(Idle),
                NAME.into(),
            ),
            ("the document of a request", plain(), parsed),
            (
                "several operations",
                plain(),
                Request::new(format!("query A {NAME} query B {NAME}")).operation_name("A"),
            ),
            (
                "variables",
                plain(),
                "query($all: Boolean = true) { __schema { queryType { \
                 fields(includeDeprecated: $all) { name } } } }"
                    .into(),
            ),
            (
                "a directive on the field",
                plain(),
                "{ __schema @include(if: true) { queryType { name } } }".into(),
            ),
            (
                "a directive on a field in it",
                plain(),
                "{ __schema { queryType { name @include(if: true) } } }".into(),
            ),
            (
                "a directive on an inline fragment",
                plain(),
                "{ __schema { ... @include(if: true) { queryType { name } } } }".into(),
            ),
            (
                "a directive in an inline fragment",
                plain(),
                "{ __schema { ... { queryType { name @skip(if: false) } } } }".into(),
            ),
            (
                "a directive on the use of a fragment",
                plain(),
                "{ __schema { ...S @include(if: true) } } \
                 fragment S on __Schema { queryType { name } }"
                    .into(),
            ),
            (
                "a directive in a fragment",
                plain(),
                "{ __schema { ...S } } \
                 fragment S on __Schema { queryType { name @include(if: true) } }"
                    .into(),
            ),
            (
                "two fields",
                plain(),
                "{ __schema { queryType { name } } b: __schema { queryType { kind } } }".into(),
            ),
            (
                "a fragment on the root",
                plain(),
                "{ ...Q } fragment Q on Query { __schema { queryType { name } } }".into(),
            ),
            (
                "an inline fragment on the root",
                plain(),
                "{ ... { __schema { queryType { name } } } }".into(),
            ),
            (
                "a text that is too long",
                plain(),
                format!("{NAME:<0$}", MAX_QUERY + 1).into(),
            ),
            (
                "too many fragments",
                plain(),
                with_fragments(MAX_FRAGMENTS + 1).into(),
            ),
            (
                "an answer that is too long",
                plain(),
                with_descriptions(220).into(),
            ),
            (
                "another field",
                plain(),
                "{ __type(name: \"Query\") { name } }".into(),
            ),
        ] {
            assert!(!is_kept(schema, request).await, "{case}");
        }

        let guarded = Schema::build(Guarded, EmptyMutation, EmptySubscription);
        assert!(!is_kept(guarded, NAME).await, "a rule in the schema");
    }

    #[test]
    fn a_directive_on_a_fragment_counts() {
        // There is none that a schema can have there, so none passes validation.
        let query = "{ __schema { ...S } } fragment S on __Schema @a { queryType { name } }";
        let document = parse_query(query).unwrap();
        let field = schema_field(&document).unwrap();
        assert!(!is_constant(field, &document));
    }

    #[test]
    fn only_a_query_counts() {
        for ty in ["mutation", "subscription"] {
            let document = parse_query(format!("{ty} {NAME}")).unwrap();
            assert!(schema_field(&document).is_none(), "{ty}");
        }
    }

    #[cfg(feature = "persisted-queries")]
    #[tokio::test]
    async fn the_text_of_a_persisted_query_is_not_kept() {
        use persisted_queries::{PersistedQueries, QueryHash};

        let hash = QueryHash::of(NAME).to_string();
        let mut persisted = Extensions::default();
        persisted.insert(
            "persistedQuery".to_string(),
            value!({ "version": 1, "sha256Hash": (hash) }),
        );
        let schema = plain()
            .persisted_queries(PersistedQueries::Automatic { store: None })
            .finish()
            .unwrap();
        for query in [NAME, ""] {
            let request = Request {
                extensions: persisted.clone(),
                ..Request::new(query)
            };
            assert!(schema.execute(request).await.is_ok(), "{query}");
            assert!(!schema.0.checks.introspection.has_answer(), "{query}");
        }
    }
}
