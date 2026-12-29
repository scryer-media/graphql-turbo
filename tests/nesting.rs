// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Which documents are nested too deep: such as clients send, and the deepest that are
//! allowed, on a thread of the usual size. A test that takes more stack than its thread has
//! ends the process.

#![cfg(feature = "dynamic-schema")]

use std::{
    sync::Arc,
    task::Poll,
    thread::{self, JoinHandle},
};

use futures_util::{
    FutureExt,
    future::{BoxFuture, poll_fn},
};
use graphql_turbo::{
    dynamic::{Field, FieldFuture, FieldValue, InputObject, InputValue, TypeRef},
    extensions::{
        Extension, ExtensionContext, ExtensionFactory, LimitReport, NextParseQuery, NextResolve,
        ResolveInfo,
    },
    parser::types::ExecutableDocument,
    *,
};

/// What a thread has unless its program says otherwise, and tokio's too.
const STACK: usize = 2 << 20;

/// The most that a schema can allow, of fields and of all selection sets.
const MOST: (usize, usize) = if cfg!(feature = "grow-stack") {
    (256, 512)
} else {
    (32, 128)
};

struct Watch;

impl ExtensionFactory for Watch {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(Watch)
    }
}

impl Extension for Watch {
    /// Writes the document as text again, as an extension for tracing does.
    fn parse_query<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        query: &'a str,
        variables: &'a Variables,
        next: NextParseQuery<'a>,
    ) -> BoxFuture<'a, ServerResult<Arc<ExecutableDocument>>> {
        Box::pin(async move {
            let document = next.run(ctx, query, variables).await?;
            let text = ctx.stringify_execute_doc(&document, variables);
            assert_eq!(text.matches('{').count(), text.matches('}').count());
            Ok(document)
        })
    }

    fn resolve<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        info: ResolveInfo<'a>,
        next: NextResolve<'a>,
    ) -> BoxFuture<'a, ServerResult<Option<Value>>> {
        Box::pin(async move { next.run(ctx, info).await })
    }
}

/// Is there when it is asked for the second time.
async fn wait() {
    let mut waited = false;
    poll_fn(|cx| {
        if waited {
            return Poll::Ready(());
        }
        waited = true;
        cx.waker().wake_by_ref();
        Poll::Pending
    })
    .await;
}

/// Any value.
struct Json(Value);

#[Scalar(name = "JSON")]
impl ScalarType for Json {
    fn parse(value: Value) -> InputValueResult<Self> {
        Ok(Self(value))
    }

    fn to_value(&self) -> Value {
        self.0.clone()
    }
}

#[derive(InputObject)]
struct Where {
    and: Option<Vec<Where>>,
    or: Option<Vec<Where>>,
    name: Option<i32>,
}

impl Where {
    /// How many are in each other below this one.
    fn pairs(&self) -> usize {
        let inner = self.and.iter().chain(&self.or).flatten();
        let pairs = inner.map(|it| it.pairs() + 1).max();
        assert!(pairs.is_some() || self.name == Some(1));
        pairs.unwrap_or_default()
    }
}

struct Node;

#[derive(SimpleObject)]
struct User {
    id: i32,
    name: String,
}

/// Fields that return one object, and those that return a list of one.
macro_rules! node {
    ($($one:ident $one_name:literal)*; $($many:ident $many_name:literal)*) => {
        const ONE: &[&str] = &[$($one_name),*];
        const MANY: &[&str] = &[$($many_name),*];

        #[Object]
        impl Node {
            $(#[graphql(name = $one_name)]
            async fn $one(&self) -> Option<Node> {
                Some(Node)
            })*

            $(#[graphql(name = $many_name)]
            async fn $many(&self) -> Vec<Node> {
                vec![Node]
            })*

            async fn id(&self) -> i32 {
                1
            }

            async fn name(&self) -> &str {
                "n"
            }

            async fn lists(&self) -> Option<Vec<Option<Vec<Node>>>> {
                Some(vec![Some(vec![Node])])
            }

            async fn find(&self, r#where: Where) -> usize {
                let pairs = r#where.pairs();
                wait().await;
                pairs
            }

            async fn json(&self, value: Json) -> bool {
                matches!(value.0, Value::List(_))
            }

            /// Looks at what is asked for of it, through all fragments.
            async fn ahead(&self, ctx: &Context<'_>) -> Option<Node> {
                let ahead = ctx.look_ahead();
                assert!(ahead.field("id").exists());
                assert_eq!(ahead.type_conditions(), ["Node"]);
                Some(Node)
            }

            async fn never(&self) -> i32 {
                std::future::pending().await
            }

            #[graphql(entity)]
            async fn user(&self, id: i32) -> User {
                User { id, name: "u".into() }
            }
        }
    };
}

node! {
    viewer "viewer" repository "repository" node "node" author "author"
    pull_request "pullRequest" repository_owner "repositoryOwner" review_thread "reviewThread"
    organization "organization" owner "owner" product "product" price "price" image "image"
    collection "collection";
    pull_requests "pullRequests" edges "edges" nodes "nodes" reviews "reviews"
    comments "comments" timeline_items "timelineItems" reactions "reactions"
    variants "variants" images "images" products "products" collections "collections"
    metafields "metafields"
}

fn pairs(value: &Value) -> usize {
    match value {
        Value::Object(fields) => fields.values().map(pairs).max().unwrap_or_default(),
        Value::List(items) => 1 + items.iter().map(pairs).max().unwrap_or_default(),
        _ => 0,
    }
}

fn dynamic_schema() -> dynamic::SchemaBuilder {
    let object = || FieldValue::owned_any(());
    let int = || TypeRef::named(TypeRef::INT);
    let one = |node: dynamic::Object, name: &&str| {
        node.field(Field::new(*name, TypeRef::named("Node"), move |_| {
            FieldFuture::Value(Some(object()))
        }))
    };
    let many = |node: dynamic::Object, name: &&str| {
        node.field(Field::new(*name, TypeRef::named_list("Node"), move |_| {
            FieldFuture::Value(Some(FieldValue::list([object()])))
        }))
    };
    let lists = TypeRef::List(Box::new(TypeRef::named_list("Node")));
    let node = dynamic::Object::new("Node")
        .field(Field::new("id", int(), |_| {
            FieldFuture::from_value(Some(value!(1)))
        }))
        .field(Field::new("name", TypeRef::named(TypeRef::STRING), |_| {
            FieldFuture::from_value(Some(value!("n")))
        }))
        .field(Field::new("never", int(), |_| {
            FieldFuture::new(std::future::pending::<Result<Option<Value>>>())
        }))
        .field(Field::new("lists", lists, move |_| {
            FieldFuture::Value(Some(FieldValue::list([FieldValue::list([object()])])))
        }))
        .field(
            Field::new("find", int(), |ctx| {
                FieldFuture::new(async move {
                    let pairs = pairs(ctx.args.try_get("where")?.as_value());
                    wait().await;
                    Ok(Some(Value::from(pairs)))
                })
            })
            .argument(InputValue::new("where", TypeRef::named_nn("Where"))),
        )
        .field(
            Field::new("json", TypeRef::named(TypeRef::BOOLEAN), |ctx| {
                FieldFuture::new(async move {
                    let value = ctx.args.try_get("value")?;
                    Ok(Some(Value::from(matches!(
                        value.as_value(),
                        Value::List(_)
                    ))))
                })
            })
            .argument(InputValue::new("value", TypeRef::named_nn("JSON"))),
        );
    let node = MANY.iter().fold(ONE.iter().fold(node, one), many);
    let filter = InputObject::new("Where")
        .field(InputValue::new("and", TypeRef::named_nn_list("Where")))
        .field(InputValue::new("or", TypeRef::named_nn_list("Where")))
        .field(InputValue::new("name", int()));
    let user = dynamic::Object::new("User")
        .field(Field::new("id", int(), |_| {
            FieldFuture::from_value(Some(value!(1)))
        }))
        .field(Field::new("name", TypeRef::named(TypeRef::STRING), |_| {
            FieldFuture::from_value(Some(value!("u")))
        }))
        .key("id");
    dynamic::Schema::build("Node", None, None)
        .register(node)
        .register(filter)
        .register(user)
        .register(dynamic::Scalar::new("JSON"))
        .entity_resolver(|_| {
            let user = FieldValue::owned_any(()).with_type("User");
            FieldFuture::Value(Some(FieldValue::list([user])))
        })
}

/// A schema of each kind, on whose builder the same is called.
macro_rules! both {
    ($($setters:tt)*) => {
        [
            Schema::build(Node, EmptyMutation, EmptySubscription)
                $($setters)*
                .finish()
                .unwrap()
                .into_any(),
            dynamic_schema()
                $($setters)*
                .finish()
                .unwrap()
                .into_any(),
        ]
    };
}

/// `run` on a thread of the usual size.
fn on_a_thread<T: Send + 'static>(run: impl FnOnce() -> T + Send + 'static) -> T {
    let thread: JoinHandle<T> = thread::Builder::new().stack_size(STACK).spawn(run).unwrap();
    thread.join().unwrap()
}

fn execute(schema: &AnyExecutor, request: Request) -> Response {
    let runtime = tokio::runtime::Builder::new_current_thread().build();
    runtime.unwrap().block_on(schema.execute(request))
}

/// The same request, for one more schema.
fn again(request: &Request) -> Request {
    let mut again = Request::new(request.query.clone()).variables(request.variables.clone());
    again.operation_name = request.operation_name.clone();
    again
}

fn rep(open: &str, inner: &str, close: &str, levels: usize) -> String {
    format!("{}{inner}{}", open.repeat(levels), close.repeat(levels))
}

/// How a component gets what it needs.
#[derive(Clone, Copy, Debug)]
enum Style {
    WrittenOut,
    /// It has a fragment.
    Spread,
    /// It has an inline fragment.
    Inline,
}

/// Connections in each other as Relay has them, so many fields deep.
fn connections(levels: usize, style: Style) -> String {
    const PATH: [&str; 12] = [
        "viewer",
        "repository",
        "pullRequests",
        "edges",
        "node",
        "reviews",
        "edges",
        "node",
        "comments",
        "edges",
        "node",
        "author",
    ];
    let mut fragments = String::new();
    let mut inner = "id name".to_owned();
    for at in (0..levels).rev() {
        let field = PATH[at % PATH.len()];
        let is_component = matches!(field, "node" | "author" | "repository");
        inner = match style {
            Style::Spread if is_component => {
                fragments += &format!(" fragment C{at} on Node {{ id {inner} }}");
                format!("{field} {{ id ...C{at} }}")
            }
            Style::Inline if is_component => {
                format!("{field} {{ id ... on Node {{ {inner} }} }}")
            }
            _ => format!("{field} {{ id {inner} }}"),
        };
    }
    format!("{{ {inner} }}{fragments}")
}

/// Objects in each other that each have a fragment for their component.
fn components(count: usize) -> String {
    let fragments = (0..count).map(|at| match at + 1 == count {
        true => format!(" fragment F{at} on Node {{ id }}"),
        false => format!(" fragment F{at} on Node {{ node {{ ...F{} }} }}", at + 1),
    });
    format!("{{ node {{ ...F0 }} }}{}", fragments.collect::<String>())
}

/// `and` and `or` in each other. Each is an object and a list, and there is one more object.
fn filter(pairs: usize, is_json: bool) -> String {
    let key = |name: &str| match is_json {
        true => format!("\"{name}\""),
        false => name.to_owned(),
    };
    (0..pairs)
        .rev()
        .fold(format!("{{{}: 1}}", key("name")), |inner, at| {
            let name = key(if at % 2 == 0 { "and" } else { "or" });
            format!("{{{name}: [{inner}]}}")
        })
}

fn variables(name: &str, json: &str) -> serde_json::Result<Variables> {
    serde_json::from_str(&format!("{{\"{name}\":{json}}}"))
}

const PULL_REQUEST: &str = "{ repositoryOwner { repository { ...Repo } } }
    fragment Repo on Node { pullRequest { ...Pr } }
    fragment Pr on Node { id timelineItems { edges { node { ...Item } } } }
    fragment Item on Node { ... on Node { reviewThread { ...Thread } } }
    fragment Thread on Node { comments { nodes { ...Comment } } }
    fragment Comment on Node { id author { ...Actor } reactions { nodes { ...Reaction } } }
    fragment Reaction on Node { id author { ...Actor } }
    fragment Actor on Node { ... on Node { organization { ...Org } } }
    fragment Org on Node { name owner { ...Leaf } }
    fragment Leaf on Node { id name }";

const COLLECTIONS: &str = "{ collections { nodes { ...Coll } } }
    fragment Coll on Node { products { edges { node { ...Card } } } }
    fragment Card on Node { variants { nodes { ...Var } } images { nodes { ...Img } } }
    fragment Var on Node { product { ...Prod } price { ...Money } metafields { ...Meta } }
    fragment Prod on Node { id image { ...Img } collection { ...Mini } }
    fragment Mini on Node { image { ...Img } }
    fragment Meta on Node { nodes { ...Money } }
    fragment Img on Node { id name }
    fragment Money on Node { id name }";

/// How many fields are in each other in each document, how many selection sets with those of
/// the fragments, and whether the defaults let it through.
#[test]
fn documents_of_clients() {
    use Style::{Inline, Spread, WrittenOut};

    let introspection = |file| {
        let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/introspection_queries/");
        Request::new(std::fs::read_to_string(format!("{folder}{file}.graphql")).unwrap())
    };
    let user = r#"[{"__typename":"User","id":1,"org":{"a":{"b":{"c":{"d":1}}}}}]"#;
    let entities = "query($r: [_Any!]!) {
        _entities(representations: $r) { ... on User { id name } }
    }";
    let mut documents = vec![
        (introspection("graphql_js_16"), 14, 17),
        (introspection("graphql_js_17"), 14, 17),
        (introspection("graphql_js_17_all_options"), 14, 17),
        (
            introspection("two_steps").operation_name("introspection_phase_2"),
            12,
            15,
        ),
        (
            introspection("field_details").variables(variables("name", "\"Node\"").unwrap()),
            6,
            6,
        ),
        (Request::new(PULL_REQUEST), 14, 25),
        (Request::new(COLLECTIONS), 10, 16),
        (
            Request::new(entities).variables(variables("r", user).unwrap()),
            1,
            2,
        ),
    ];
    for (fields, all) in [
        (10, 13),
        (15, 21),
        (20, 28),
        (25, 35),
        (30, 42),
        (32, 45),
        (33, 46),
        (40, 56),
    ] {
        let of = |style| Request::new(connections(fields, style));
        documents.push((of(WrittenOut), fields, fields));
        documents.push((of(Spread), fields, all));
        documents.push((of(Inline), fields, all));
    }
    for count in [5, 10, 16, 17, 20, 32, 33] {
        documents.push((Request::new(components(count)), count, 2 * count));
    }

    for schema in both!(.extension(LimitReport::always())) {
        for (request, fields, all) in &documents {
            let query = &request.query;
            let (schema, request) = (schema.clone(), again(request));
            let response = on_a_thread(move || execute(&schema, request));
            if *fields > 32 {
                let codes: Vec<_> = response.errors.iter().map(|err| err.code).collect();
                assert_eq!(codes, [Some(ErrorCode::RecursionLimitExceeded)], "{query}");
                continue;
            }
            assert_eq!(response.errors, [], "{query}");
            let report = serde_json::to_value(&response.extensions["limits"]).unwrap();
            let used = |kind: LimitKind| report["used"][kind.as_str()]["used"].clone();
            let used = (
                used(LimitKind::RecursiveDepth),
                used(LimitKind::NestedSelections),
            );
            assert_eq!(used, ((*fields).into(), (*all).into()), "{query}");
        }
    }
}

/// The values of clients, and types, for which there is no setting.
#[test]
fn values_of_clients() {
    const TOO_DEEP: Option<ErrorCode> = Some(ErrorCode::RecursionLimitExceeded);

    let mut requests = Vec::new();
    for (pairs, is_read) in [(10, true), (31, true), (32, true), (63, true), (64, false)] {
        let query = format!("{{ find(where: {}) }}", filter(pairs, false));
        let data = is_read.then(|| value!({ "find": (pairs) }));
        requests.push((Request::new(query), data));
    }
    for pairs in [10, 31, 32, 62] {
        let request = Request::new("query($w: Where!) { find(where: $w) }")
            .variables(variables("w", &filter(pairs, true)).unwrap());
        requests.push((request, Some(value!({ "find": (pairs) }))));
    }
    assert!(variables("w", &filter(63, true)).is_err());
    let lists = |levels| rep("[", "1", "]", levels);
    for (levels, is_read) in [(64, true), (65, true), (127, true), (128, false)] {
        let query = format!("{{ json(value: {}) }}", lists(levels));
        requests.push((
            Request::new(query),
            is_read.then(|| value!({ "json": true })),
        ));
    }
    for levels in [64, 65, 126] {
        let request = Request::new("query($w: JSON!) { json(value: $w) }")
            .variables(variables("w", &lists(levels)).unwrap());
        requests.push((request, Some(value!({ "json": true }))));
    }
    assert!(variables("w", &lists(127)).is_err());

    for schema in both!() {
        for (request, data) in &requests {
            let query = &request.query;
            let (schema, request) = (schema.clone(), again(request));
            let response = on_a_thread(move || execute(&schema, request));
            match data {
                Some(data) => {
                    assert_eq!(response.errors, [], "{query}");
                    assert_eq!(response.data, *data, "{query}");
                }
                None => {
                    let codes: Vec<_> = response.errors.iter().map(|err| err.code).collect();
                    assert_eq!(codes, [TOO_DEEP], "{query}");
                }
            }
        }
        // The variable is not used, which the rules find.
        for (levels, expected) in [(128, Some(ErrorCode::ValidationFailed)), (129, TOO_DEEP)] {
            let query = format!("query($w: {}) {{ id }}", rep("[", "Int", "]", levels));
            let response = execute(&schema, Request::new(query));
            assert_eq!(response.errors[0].code, expected, "{levels}");
        }
    }
}

/// How the levels of fragments are written.
#[derive(Clone, Copy, Debug)]
enum Between {
    Inline,
    Spread,
}

/// `fields` in each other with `fragments` between them, and `last` in the last one.
fn deepest(field: &str, fields: usize, fragments: usize, between: Between, last: &str) -> String {
    let mut spread = String::new();
    let mut inner = last.to_owned();
    for at in (0..fields).rev() {
        let here = fragments / fields + usize::from(at < fragments % fields);
        inner = match between {
            Between::Inline => rep("... { ", &inner, " }", here),
            Between::Spread => (0..here).fold(inner, |inner, level| {
                spread += &format!(" fragment F{at}x{level} on Node {{ {inner} }}");
                format!("...F{at}x{level}")
            }),
        };
        inner = format!("{field} {{ {inner} }}");
    }
    format!("{{ {inner} }}{spread}")
}

/// All that the defaults allow at once: the levels of fields and of fragments, an extension
/// around each field, and a filter as deep as can be for the last one.
#[test]
fn the_deepest_request_has_enough_stack() {
    for schema in both!(.extension(Watch)) {
        for field in ["node", "nodes", "lists"] {
            for between in [Between::Inline, Between::Spread] {
                let literal = format!("find(where: {})", filter(63, false));
                let from_variable = deepest(field, 32, 96, between, "find(where: $w)");
                let from_variable = Request::new(format!("query($w: Where!) {from_variable}"))
                    .variables(variables("w", &filter(62, true)).unwrap());
                let from_literal = Request::new(deepest(field, 32, 96, between, &literal));
                for (request, pairs) in [(from_variable, 62), (from_literal, 63)] {
                    let schema = schema.clone();
                    let response = on_a_thread(move || {
                        let response = execute(&schema, request);
                        assert_eq!(response.errors, [], "{field} {between:?}");
                        serde_json::to_string(&response.data).unwrap()
                    });
                    assert_eq!(response.matches(field).count(), 32);
                    assert!(response.contains(&format!(r#"{{"find":{pairs}}}"#)));
                }
            }
        }
    }
}

/// One more fragment, and one more field.
#[test]
fn one_more_level_is_refused() {
    for schema in both!() {
        for between in [Between::Inline, Between::Spread] {
            for (fields, fragments, code, limit) in [
                (32, 96, None, 0),
                (32, 97, Some(ErrorCode::TooManyNestedSelections), 128),
                (33, 95, Some(ErrorCode::RecursionLimitExceeded), 32),
                (1, 127, None, 0),
                (1, 128, Some(ErrorCode::TooManyNestedSelections), 128),
                (1, 5_000, Some(ErrorCode::TooManyNestedSelections), 128),
            ] {
                let query = deepest("node", fields, fragments, between, "id");
                let schema = schema.clone();
                let response = on_a_thread(move || execute(&schema, Request::new(query)));
                let found = response.errors.first().and_then(|err| err.code);
                assert_eq!(found, code, "{fields} {fragments} {between:?}");
                assert_eq!(response.errors.len(), usize::from(code.is_some()));
                if let Some(err) = response.errors.first() {
                    let err = serde_json::to_value(err).unwrap();
                    assert_eq!(err["extensions"]["limit"], limit);
                }
            }
        }
    }
}

/// The deepest request of the schema that allows the most, also when it is not run to its
/// end. The answer is the same whether the stack grows or not, for what both allow.
#[test]
fn the_most_that_a_schema_can_allow() {
    let (fields, all) = MOST;
    for schema in both!(
        .extension(Watch)
        .limit_recursive_depth(fields)
        .limit_nested_selections(all)
    ) {
        for (field, open, close) in [
            ("node", r#"{"node":"#, "}"),
            ("nodes", r#"{"nodes":["#, "]}"),
            ("lists", r#"{"lists":[["#, "]]}"),
        ] {
            for between in [Between::Inline, Between::Spread] {
                let deep = |fields, all, last: &str| {
                    let query = deepest(field, fields, all - fields, between, last);
                    Request::new(format!("query($w: Where = {{ name: 1 }}) {query}"))
                        .variables(variables("w", &filter(62, true)).unwrap())
                };
                let run = |request| {
                    let schema = schema.clone();
                    on_a_thread(move || {
                        let response = execute(&schema, request);
                        let code = response.errors.first().and_then(|err| err.code);
                        let text = String::from_utf8(response.to_json()).unwrap();
                        (code, text)
                    })
                };
                for depth in [32, fields] {
                    let data = rep(open, r#"{"find":62}"#, close, depth);
                    let expected = format!(r#"{{"data":{data}}}"#);
                    let response = run(deep(depth, all, "find(where: $w)"));
                    assert_eq!(response, (None, expected), "{field} {between:?}");
                }
                let (code, _) = run(deep(fields + 1, all, "id"));
                assert_eq!(code, Some(ErrorCode::RecursionLimitExceeded));
                let (code, _) = run(deep(fields, all + 1, "id"));
                assert_eq!(code, Some(ErrorCode::TooManyNestedSelections));

                // What waits is dropped on a thread that has no more stack than the others.
                let (schema, request) =
                    (schema.clone(), deep(fields, all, "never find(where: $w)"));
                on_a_thread(move || {
                    let mut execution = Box::pin(schema.execute(request));
                    assert!((&mut execution).now_or_never().is_none());
                });
            }
        }
    }
}

#[test]
fn a_resolver_looks_through_all_fragments() {
    let (_, all) = MOST;
    let schema = Schema::build(Node, EmptyMutation, EmptySubscription)
        .limit_nested_selections(all)
        .finish()
        .unwrap();
    for between in [Between::Inline, Between::Spread] {
        // The last fragment is one more.
        let query = deepest("ahead", 1, all - 2, between, "... on Node { id }");
        let schema = schema.clone().into_any();
        let response = on_a_thread(move || execute(&schema, Request::new(query)));
        assert_eq!(response.errors, [], "{between:?}");
        assert_eq!(response.data, value!({ "ahead": { "id": 1 } }));
    }
}

#[test]
fn no_schema_allows_more_than_there_is_stack_for() {
    let (fields, all) = MOST;
    let build = || Schema::build(Node, EmptyMutation, EmptySubscription);
    let most = build()
        .limit_recursive_depth(fields)
        .limit_nested_selections(all);
    assert!(most.finish().is_ok());
    let too_large = |limit, most| SchemaError::LimitTooLarge {
        limit,
        value: most + 1,
        most,
    };
    let expected = [
        too_large(LimitKind::RecursiveDepth, fields),
        too_large(LimitKind::NestedSelections, all),
    ];
    let errors = [
        build().limit_recursive_depth(fields + 1).finish().err(),
        build().limit_nested_selections(all + 1).finish().err(),
    ];
    assert_eq!(
        errors.each_ref().map(Option::as_ref),
        expected.each_ref().map(Some)
    );
    let build = dynamic_schema;
    let errors = [
        build().limit_recursive_depth(fields + 1).finish().err(),
        build().limit_nested_selections(all + 1).finish().err(),
    ];
    assert_eq!(
        errors.each_ref().map(Option::as_ref),
        expected.each_ref().map(Some)
    );
    assert_eq!(
        expected[1].to_string(),
        format!(
            "The limit NESTED_SELECTIONS is {}, and can be {all} at most",
            all + 1
        )
    );
}
