// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What open reports about async-graphql say, by the number each has there.

#![cfg(all(feature = "resolvers", feature = "serde_json"))]

use std::sync::atomic::{AtomicUsize, Ordering};

use futures_util::{
    StreamExt,
    stream::{self, Stream},
};
use graphql_turbo::{parser::types::TypeSystemDefinition, *};
use serde_json::{Value as Json, json};

/// The lines of a type in the SDL without what is around them.
#[track_caller]
fn fields_of(sdl: &str, head: &str) -> Vec<String> {
    let start = sdl
        .find(head)
        .unwrap_or_else(|| panic!("no `{head}` in:\n{sdl}"));
    let rest = &sdl[start..];
    let end = rest.find("\n}").expect("the end of the type");
    rest[..end]
        .lines()
        .skip(1)
        .map(|line| line.trim().to_string())
        .collect()
}

mod issue_1826 {
    use super::*;

    /// Data of a request that may see what is guarded.
    struct Allowed;

    struct Forbid;

    impl Guard for Forbid {
        async fn check(&self, ctx: &Context<'_>) -> Result<()> {
            match ctx.data_opt::<Allowed>() {
                Some(_) => Ok(()),
                None => Err("Forbidden".into()),
            }
        }
    }

    /// How often a resolver ran, in the data of the request.
    #[derive(Default)]
    struct Ran(AtomicUsize);

    fn ran(ctx: &Context<'_>) {
        ctx.data_unchecked::<std::sync::Arc<Ran>>()
            .0
            .fetch_add(1, Ordering::SeqCst);
    }

    struct Human;

    #[Object]
    impl Human {
        #[graphql(guard = "Forbid")]
        async fn name(&self, ctx: &Context<'_>) -> String {
            ran(ctx);
            "Luke".to_string()
        }
    }

    #[derive(SimpleObject)]
    #[graphql(getters)]
    struct Droid {
        #[graphql(guard = "Forbid")]
        name: String,
    }

    #[derive(SimpleObject)]
    #[graphql(complex)]
    struct Wookiee {
        height: i32,
    }

    #[ComplexObject]
    impl Wookiee {
        #[graphql(guard = "Forbid")]
        async fn name(&self, ctx: &Context<'_>) -> String {
            ran(ctx);
            "Chewbacca".to_string()
        }
    }

    #[derive(Interface)]
    #[graphql(field(name = "name", ty = "String"))]
    enum Character {
        Human(Human),
        Droid(Droid),
        Wookiee(Wookiee),
    }

    #[derive(Union)]
    enum Found {
        Human(Human),
        Droid(Droid),
        Wookiee(Wookiee),
    }

    #[derive(Enum, Copy, Clone, PartialEq, Eq)]
    enum Kind {
        Human,
        Droid,
        Wookiee,
    }

    fn character(kind: Kind) -> Character {
        match kind {
            Kind::Human => Human.into(),
            Kind::Droid => Droid {
                name: "R2-D2".to_string(),
            }
            .into(),
            Kind::Wookiee => Wookiee { height: 228 }.into(),
        }
    }

    struct Query;

    #[Object]
    impl Query {
        async fn hero(&self, of: Kind) -> Option<Character> {
            Some(character(of))
        }

        async fn heroes(&self, of: Kind) -> Vec<Option<Character>> {
            vec![Some(character(of)), Some(character(of))]
        }

        async fn found(&self, of: Kind) -> Option<Found> {
            Some(match character(of) {
                Character::Human(it) => it.into(),
                Character::Droid(it) => it.into(),
                Character::Wookiee(it) => it.into(),
            })
        }
    }

    struct Subscription;

    #[Subscription]
    impl Subscription {
        async fn arrivals(&self, of: Kind) -> impl Stream<Item = Option<Character>> {
            stream::iter([Some(character(of))])
        }
    }

    fn schema() -> Schema<Query, EmptyMutation, Subscription> {
        Schema::new(Query, EmptyMutation, Subscription).unwrap()
    }

    /// The data, the message and path of each error, and how many resolvers ran.
    fn seen(response: Response, ran: &Ran) -> (Json, Vec<(String, Json)>, usize) {
        let response = serde_json::to_value(&response).unwrap();
        let errors = response["errors"].as_array().cloned().unwrap_or_default();
        let errors = errors
            .into_iter()
            .map(|error| {
                let message = error["message"].as_str().unwrap().to_string();
                (message, error["path"].clone())
            })
            .collect();
        (
            response["data"].clone(),
            errors,
            ran.0.load(Ordering::SeqCst),
        )
    }

    /// `(name in the document, type, value, whether a resolver counts)`
    const KINDS: [(&str, &str, &str, usize); 3] = [
        ("HUMAN", "Human", "Luke", 1),
        ("DROID", "Droid", "R2-D2", 0),
        ("WOOKIEE", "Wookiee", "Chewbacca", 1),
    ];

    /// The ways to select `name` on the interface.
    fn selections(ty: &str) -> Vec<(String, &'static str)> {
        vec![
            ("{ name }".to_string(), ""),
            ("{ ... on Character { name } }".to_string(), ""),
            ("{ ... { name } }".to_string(), ""),
            (format!("{{ ... on {ty} {{ name }} }}"), ""),
            ("{ ...F }".to_string(), " fragment F on Character { name }"),
        ]
    }

    #[tokio::test]
    async fn issue_1826_guard_of_a_field_behind_an_interface() {
        for (kind, ty, name, counts) in KINDS {
            for (selection, fragment) in selections(ty) {
                let query = format!("{{ hero(of: {kind}) {selection} }}{fragment}");
                let ran = std::sync::Arc::new(Ran::default());
                let request = Request::new(&query).data(ran.clone());
                assert_eq!(
                    seen(schema().execute(request).await, &ran),
                    (
                        json!({ "hero": null }),
                        vec![("Forbidden".to_string(), json!(["hero", "name"]))],
                        0,
                    ),
                    "{query}"
                );

                let request = Request::new(&query).data(ran.clone()).data(Allowed);
                assert_eq!(
                    seen(schema().execute(request).await, &ran),
                    (json!({ "hero": { "name": name } }), vec![], counts),
                    "{query}"
                );
            }
        }
    }

    #[tokio::test]
    async fn issue_1826_guard_of_a_field_in_lists_unions_and_events() {
        for (kind, ty, _, _) in KINDS {
            let ran = std::sync::Arc::new(Ran::default());
            let request = |query: String| Request::new(query).data(ran.clone());
            let refused = |path: Json| ("Forbidden".to_string(), path);

            let query = format!("{{ heroes(of: {kind}) {{ name }} }}");
            assert_eq!(
                seen(schema().execute(request(query)).await, &ran),
                (
                    json!({ "heroes": [null, null] }),
                    vec![
                        refused(json!(["heroes", 0, "name"])),
                        refused(json!(["heroes", 1, "name"])),
                    ],
                    0,
                ),
                "{ty} in a list"
            );

            let query = format!("{{ found(of: {kind}) {{ ... on Character {{ n: name }} }} }}");
            assert_eq!(
                seen(schema().execute(request(query)).await, &ran),
                (
                    json!({ "found": null }),
                    vec![refused(json!(["found", "n"]))],
                    0,
                ),
                "{ty} in a union"
            );

            let query = format!("subscription {{ arrivals(of: {kind}) {{ name }} }}");
            let events: Vec<_> = schema().execute_stream(request(query)).collect().await;
            assert_eq!(events.len(), 1);
            for event in events {
                assert_eq!(
                    seen(event, &ran),
                    (
                        json!({ "arrivals": null }),
                        vec![refused(json!(["arrivals", "name"]))],
                        0,
                    ),
                    "{ty} in an event"
                );
            }
        }
    }
}

#[tokio::test]
async fn issue_1862_no_resolver_runs_for_an_invalid_document() {
    static CALLS: AtomicUsize = AtomicUsize::new(0);

    #[derive(Copy, Clone, PartialEq, Eq, Enum)]
    enum Mode {
        Off,
        On,
    }

    #[derive(InputObject)]
    struct ChangeInput {
        mode: Mode,
    }

    struct Mutation;

    #[Object]
    impl Mutation {
        async fn change(&self, input: ChangeInput) -> bool {
            CALLS.fetch_add(1, Ordering::SeqCst);
            input.mode == Mode::On
        }
    }

    struct Query;

    #[Object]
    impl Query {
        async fn ok(&self) -> bool {
            true
        }
    }

    let schema = Schema::new(Query, Mutation, EmptySubscription).unwrap();
    let valid = schema
        .execute("mutation($s: Mode = ON) { change(input: { mode: $s }) }")
        .await;
    assert_eq!(valid.errors, []);
    assert_eq!(valid.data, value!({ "change": true }));
    assert_eq!(CALLS.swap(0, Ordering::SeqCst), 1);

    let mut ran = Vec::new();
    for (case, query) in [
        (
            "quoted default",
            r#"mutation($s: Mode = "ON") { change(input: { mode: $s }) }"#,
        ),
        (
            "invalid second field",
            "mutation { change(input: { mode: ON }) t: change(input: true) }",
        ),
        (
            "duplicate input field",
            "mutation { change(input: { mode: OFF, mode: ON }) }",
        ),
        (
            "variable of another type",
            r#"mutation($s: String! = "ON") { change(input: { mode: $s }) }"#,
        ),
    ] {
        let response = schema.execute(query).await;
        let calls = CALLS.swap(0, Ordering::SeqCst);
        if calls != 0 || response.errors.is_empty() || response.data != Value::Null {
            ran.push((case, calls, response));
        }
    }
    assert!(ran.is_empty(), "{ran:#?}");
}

/// The introspection query of graphql-js, which GraphiQL sends as well.
const INTROSPECTION: &str = include_str!("introspection_queries/graphql_js_16.graphql");

struct Nested;

#[Object]
impl Nested {
    async fn id(&self) -> i32 {
        1
    }

    async fn nested(&self) -> Nested {
        Nested
    }
}

/// The introspection query of a tool has a depth of 15. A schema can let it past
/// `limit_depth(10)`, which refuses any other query that is deeper.
#[tokio::test]
async fn issue_1696_limit_depth_and_introspection() {
    let build = || Schema::build(Nested, EmptyMutation, EmptySubscription);
    let schema = build().limit_depth(15).finish().unwrap();
    assert_eq!(schema.execute(INTROSPECTION).await.errors, []);
    let schema = build().limit_depth(14).finish().unwrap();
    let refused = schema.execute(INTROSPECTION).await;
    assert_eq!(refused.errors[0].message, "Query is nested too deep.");

    let schema = build()
        .limit_depth(10)
        .exempt_introspection()
        .finish()
        .unwrap();
    let deep = (0..10).fold("id".to_string(), |inner, _| format!("nested {{ {inner} }}"));
    let deep = schema.execute(format!("{{ {deep} }}")).await;
    assert_eq!(deep.errors[0].message, "Query is nested too deep.");
    assert_eq!(schema.execute(INTROSPECTION).await.errors, []);
}

/// The introspection query of a tool has a complexity of 220. A schema can let it past
/// `limit_complexity(50)`, which refuses any other query that costs more.
#[tokio::test]
async fn issue_1696_limit_complexity_and_introspection() {
    let build = || Schema::build(Nested, EmptyMutation, EmptySubscription);
    let schema = build().limit_complexity(220).finish().unwrap();
    assert_eq!(schema.execute(INTROSPECTION).await.errors, []);
    let schema = build().limit_complexity(219).finish().unwrap();
    let refused = schema.execute(INTROSPECTION).await;
    assert_eq!(refused.errors[0].message, "Query is too complex.");

    let schema = build()
        .limit_complexity(50)
        .exempt_introspection()
        .finish()
        .unwrap();
    let wide: String = (0..51).map(|n| format!("a{n}: id ")).collect();
    let wide = schema.execute(format!("{{ {wide} }}")).await;
    assert_eq!(wide.errors[0].message, "Query is too complex.");
    assert_eq!(schema.execute(INTROSPECTION).await.errors, []);
}

/// `ObjectTypeExtension` of the specification has no description.
#[test]
fn issue_1823_no_description_before_extend_type() {
    /// Documentation here
    #[derive(SimpleObject)]
    #[graphql(extends)]
    struct Example {
        id: i32,
    }

    struct Query;

    #[Object]
    impl Query {
        #[graphql(entity)]
        async fn example(&self, id: i32) -> Example {
            Example { id }
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let sdl = schema.sdl_with_options(SDLExportOptions::new().federation());
    let at = sdl
        .find("extend type Example @key(fields: \"id\") {")
        .unwrap_or_else(|| panic!("no extension in:\n{sdl}"));
    let before = sdl[..at].trim_end();
    assert!(!before.ends_with('"'), "{sdl}");
}

/// A field of a key that is an object, or a list of them, has a selection set.
#[test]
fn issue_1824_key_of_a_list_of_input_objects() {
    #[derive(InputObject)]
    struct NestedKey {
        a: i32,
        b: i32,
    }

    #[derive(SimpleObject)]
    struct NestedPart {
        a: i32,
        b: i32,
    }

    #[derive(SimpleObject)]
    struct InList {
        key: Vec<NestedPart>,
    }

    #[derive(SimpleObject)]
    struct InNullableList {
        key: Option<Vec<NestedPart>>,
    }

    #[derive(SimpleObject)]
    struct Nullable {
        key: Option<NestedPart>,
    }

    fn part(key: NestedKey) -> NestedPart {
        NestedPart { a: key.a, b: key.b }
    }

    struct Query;

    #[Object]
    impl Query {
        #[graphql(entity)]
        async fn in_list(&self, key: Vec<NestedKey>) -> InList {
            InList {
                key: key.into_iter().map(part).collect(),
            }
        }

        #[graphql(entity)]
        async fn in_nullable_list(&self, key: Option<Vec<NestedKey>>) -> InNullableList {
            InNullableList {
                key: key.map(|key| key.into_iter().map(part).collect()),
            }
        }

        #[graphql(entity)]
        async fn nullable(&self, key: Option<NestedKey>) -> Nullable {
            Nullable { key: key.map(part) }
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let sdl = schema.sdl_with_options(SDLExportOptions::new().federation());
    let heads: Vec<_> = sdl.lines().filter(|line| line.contains("@key(")).collect();
    assert_eq!(
        heads,
        [
            "type InList @key(fields: \"key { a b }\") {",
            "type InNullableList @key(fields: \"key { a b }\") {",
            "type Nullable @key(fields: \"key { a b }\") {",
        ],
        "{sdl}"
    );
}

struct Underscored;

#[Object]
impl Underscored {
    #[graphql(name = "_id")]
    async fn _id(&self) -> String {
        "1".to_string()
    }
}

/// The name of an interface field is made as that of a field of an object. With `method`,
/// it is taken as it is written.
#[tokio::test]
async fn issue_1698_interface_field_with_a_method() {
    #[derive(Interface)]
    #[graphql(field(name = "_id", method = "_id", ty = "String"))]
    enum MyInterface {
        TypeA(Underscored),
    }

    struct Query;

    #[Object]
    impl Query {
        async fn it(&self) -> MyInterface {
            Underscored.into()
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    assert_eq!(
        fields_of(&schema.sdl(), "interface MyInterface {"),
        ["_id: String!"]
    );
    let response = schema.execute("{ it { _id } }").await;
    assert_eq!(response.errors, []);
    assert_eq!(response.data, value!({ "it": { "_id": "1" } }));
}

/// The case of the report: the field is one of the object itself.
#[tokio::test]
async fn issue_1690_flattened_resolver_is_not_called_for_an_own_field() {
    static CALLS: AtomicUsize = AtomicUsize::new(0);

    #[derive(SimpleObject)]
    #[graphql(complex)]
    struct Outer {
        b: i32,
    }

    #[derive(SimpleObject)]
    struct Inner {
        my_int: i32,
    }

    #[ComplexObject]
    impl Outer {
        #[graphql(flatten)]
        async fn a(&self) -> Inner {
            CALLS.fetch_add(1, Ordering::SeqCst);
            Inner { my_int: 7 }
        }

        async fn c(&self) -> i32 {
            42
        }
    }

    let schema = Schema::new(Outer { b: 10 }, EmptyMutation, EmptySubscription).unwrap();
    let response = schema.execute("{ b c }").await;
    assert_eq!(response.errors, []);
    assert_eq!(response.data, value!({ "b": 10, "c": 42 }));
    assert_eq!(CALLS.load(Ordering::SeqCst), 0);

    let response = schema.execute("{ myInt }").await;
    assert_eq!(response.data, value!({ "myInt": 7 }));
    assert_eq!(CALLS.load(Ordering::SeqCst), 1);
}

/// The same where the field is one of another flattened object.
#[tokio::test]
async fn issue_1690_flattened_resolver_is_not_called_for_a_field_of_another() {
    static CALLS: AtomicUsize = AtomicUsize::new(0);

    #[derive(SimpleObject)]
    #[graphql(complex)]
    struct Outer {
        b: i32,
    }

    #[derive(SimpleObject)]
    struct First {
        first: i32,
    }

    #[derive(SimpleObject)]
    struct Second {
        second: i32,
    }

    #[ComplexObject]
    impl Outer {
        #[graphql(flatten)]
        async fn one(&self) -> First {
            CALLS.fetch_add(1, Ordering::SeqCst);
            First { first: 1 }
        }

        #[graphql(flatten)]
        async fn two(&self) -> Second {
            Second { second: 2 }
        }
    }

    let schema = Schema::new(Outer { b: 10 }, EmptyMutation, EmptySubscription).unwrap();
    let response = schema.execute("{ second }").await;
    assert_eq!(response.errors, []);
    assert_eq!(response.data, value!({ "second": 2 }));
    assert_eq!(CALLS.load(Ordering::SeqCst), 0, "`one` was called");
}

/// The description is that of the type, and the fields have none.
#[test]
fn issue_1252_description_of_a_oneof_object_is_there_once() {
    #[derive(InputObject)]
    struct SomethingElse {
        n: i32,
    }

    /// Input either one
    #[derive(OneofObject)]
    enum ThisOrThat {
        This(String),
        That(SomethingElse),
    }

    struct Query;

    #[Object]
    impl Query {
        async fn which(&self, of: ThisOrThat) -> String {
            match of {
                ThisOrThat::This(text) => text,
                ThisOrThat::That(other) => other.n.to_string(),
            }
        }
    }

    let sdl = Schema::new(Query, EmptyMutation, EmptySubscription)
        .unwrap()
        .sdl();
    assert_eq!(sdl.matches("Input either one").count(), 1, "{sdl}");
    assert_eq!(
        fields_of(&sdl, "input ThisOrThat @oneOf {"),
        ["this: String", "that: SomethingElse"]
    );
}

#[test]
fn issue_1858_repeatable_only_where_it_is_written() {
    for (sdl, expected) in [
        ("directive @a on OBJECT", false),
        ("directive @b repeatable on OBJECT", true),
    ] {
        let document = parser::parse_schema(sdl).unwrap();
        let [TypeSystemDefinition::Directive(directive)] = &document.definitions[..] else {
            panic!("{sdl}")
        };
        assert_eq!(directive.node.is_repeatable, expected, "{sdl}");
    }
}

#[tokio::test]
async fn issue_1532_guard_of_an_optional_result() {
    struct Refuse;

    impl Guard for Refuse {
        async fn check(&self, _ctx: &Context<'_>) -> Result<()> {
            Err("You shall not pass".into())
        }
    }

    #[derive(SimpleObject)]
    #[graphql(complex)]
    struct Found {
        foo: String,
    }

    #[ComplexObject]
    impl Found {
        #[graphql(guard = "Refuse")]
        async fn bar(&self) -> Option<Result<String>> {
            Some(Ok("bar".to_string()))
        }
    }

    struct Query;

    #[Object]
    impl Query {
        async fn found(&self) -> Option<Result<Found>> {
            Some(Ok(Found {
                foo: "foo".to_string(),
            }))
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let response = schema.execute("{ found { foo bar } }").await;
    assert_eq!(
        serde_json::to_value(&response).unwrap(),
        json!({
            "data": { "found": { "foo": "foo", "bar": null } },
            "errors": [{
                "message": "You shall not pass",
                "locations": [{ "line": 1, "column": 15 }],
                "path": ["found", "bar"],
            }],
        })
    );
}

/// The three queries of the report, which `errors_in_nullable_positions.rs` has for a
/// schema of the macros.
#[cfg(feature = "dynamic-schema")]
#[tokio::test]
async fn issue_1851_error_in_a_nullable_field_of_a_dynamic_object() {
    use graphql_turbo::dynamic::{Field, FieldFuture, FieldValue, Object, Schema, TypeRef};

    let failing = |name: &str, ty| {
        Field::new(name, ty, |_| {
            FieldFuture::new(async { Err::<Option<FieldValue>, _>(Error::new("failed")) })
        })
    };
    let inner = |name: &str, ty| {
        Field::new(name, ty, |_| {
            FieldFuture::Value(Some(FieldValue::owned_any(())))
        })
    };
    let schema = Schema::build("Query", None, None)
        .register(
            Object::new("Inner")
                .field(Field::new("ok", TypeRef::named_nn(TypeRef::STRING), |_| {
                    FieldFuture::Value(Some(FieldValue::value("fine")))
                }))
                .field(failing("soft", TypeRef::named(TypeRef::STRING)))
                .field(failing("boom", TypeRef::named_nn(TypeRef::STRING))),
        )
        .register(
            Object::new("Query")
                .field(inner("a", TypeRef::named("Inner")))
                .field(inner("b", TypeRef::named_nn("Inner")))
                .field(inner("c", TypeRef::named("Inner"))),
        )
        .finish()
        .unwrap();
    for (query, expected) in [
        (
            "{ a { ok soft } }",
            json!({ "a": { "ok": "fine", "soft": null } }),
        ),
        ("{ a { ok boom } }", json!({ "a": null })),
        ("{ b { ok boom } c { ok } }", Json::Null),
    ] {
        let response = schema.execute(query).await;
        assert_eq!(response.errors.len(), 1, "{query}");
        assert_eq!(
            serde_json::to_value(&response).unwrap()["data"],
            expected,
            "{query}"
        );
    }
}

// The two reports below may be about code that does not compile.

const VALUE: usize = 5;

/// `val1` and `val2` cost 5 each, and `obj` one more.
#[tokio::test]
async fn issue_1241_complexity_that_is_a_constant() {
    struct MyObj;

    #[Object]
    impl MyObj {
        #[graphql(complexity = "VALUE")]
        async fn val1(&self) -> i32 {
            10
        }

        #[graphql(complexity = 5)]
        async fn val2(&self) -> i32 {
            10
        }
    }

    struct Query;

    #[Object]
    impl Query {
        async fn obj(&self) -> MyObj {
            MyObj
        }
    }

    for query in [
        "fragment A on MyObj { val1 val2 } query { obj { ...A } }",
        "{ obj { val1 val2 } }",
    ] {
        for (limit, passes) in [(11, true), (10, false)] {
            let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
                .limit_complexity(limit)
                .finish()
                .unwrap();
            let response = schema.execute(query).await;
            let expected = match passes {
                true => value!({ "obj": { "val1": 10, "val2": 10 } }),
                false => Value::Null,
            };
            assert_eq!(response.data, expected, "{query} with {limit}");
            assert_eq!(response.errors.is_empty(), passes, "{query} with {limit}");
        }
    }
}

#[tokio::test]
async fn issue_1451_method_of_a_generic_object_returns_its_own_type() {
    #[derive(SimpleObject)]
    #[graphql(concrete(name = "GenericOfSpecific", params(Specific)), complex)]
    struct Generic<T: OutputType> {
        held: T,
    }

    #[ComplexObject]
    impl<T> Generic<T>
    where
        T: OutputType + Clone,
        Generic<T>: OutputType,
    {
        async fn again(&self) -> Generic<T> {
            Generic {
                held: self.held.clone(),
            }
        }
    }

    #[derive(SimpleObject, Clone)]
    struct Specific {
        test: String,
    }

    struct Query;

    #[Object]
    impl Query {
        async fn test(&self) -> Generic<Specific> {
            Generic {
                held: Specific {
                    test: "text".to_string(),
                },
            }
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let response = schema
        .execute("{ test { again { again { held { test } } } } }")
        .await;
    assert_eq!(response.errors, []);
    assert_eq!(
        response.data,
        value!({ "test": { "again": { "again": { "held": { "test": "text" } } } } })
    );
}
