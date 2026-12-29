// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The text of a document that the extensions for logs and traces record has nothing
//! that is marked as secret, wherever the mark is: on what an entity resolver takes, on
//! a flattened input object, or on the field of an object behind an interface.

#![cfg(all(feature = "resolvers", feature = "dynamic-schema"))]

use std::sync::{Arc, Mutex};

use graphql_turbo::{
    AnyExecutor, BoxFuture, EmptyMutation, EmptySubscription, Executor, InputObject, Interface,
    Object, Request, Schema, ServerResult, SimpleObject, Variables, dynamic,
    extensions::{Extension, ExtensionContext, ExtensionFactory, NextParseQuery},
    parser::types::ExecutableDocument,
    value,
};

/// Keeps the text of the last document.
#[derive(Clone, Default)]
struct Keep(Arc<Mutex<String>>);

impl ExtensionFactory for Keep {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(self.clone())
    }
}

impl Extension for Keep {
    fn parse_query<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        query: &'a str,
        variables: &'a Variables,
        next: NextParseQuery<'a>,
    ) -> BoxFuture<'a, ServerResult<Arc<ExecutableDocument>>> {
        Box::pin(async move {
            let document = next.run(ctx, query, variables).await?;
            *self.0.lock().unwrap() = ctx.stringify_execute_doc(&document, variables);
            Ok(document)
        })
    }
}

async fn text(schema: &AnyExecutor, kept: &Keep, query: &str, variables: Variables) -> String {
    schema
        .execute(Request::new(query).variables(variables))
        .await;
    std::mem::take(&mut kept.0.lock().unwrap())
}

#[derive(InputObject)]
struct Login {
    user: String,
    #[graphql(secret)]
    password: String,
}

/// Only an entity resolver takes this, so it is not in the schema.
#[derive(InputObject)]
struct Hidden {
    #[graphql(secret)]
    pin: i32,
}

#[derive(SimpleObject)]
struct User {
    id: i32,
}

#[derive(SimpleObject)]
struct Account {
    id: i32,
}

#[derive(InputObject)]
struct Inner {
    a: i32,
    #[graphql(secret)]
    b: Option<i32>,
}

#[derive(InputObject)]
struct Outer {
    #[graphql(flatten, secret)]
    inner: Inner,
    c: i32,
}

#[derive(InputObject)]
struct Open {
    #[graphql(flatten)]
    inner: Inner,
    c: i32,
}

struct Plain;

#[Object]
impl Plain {
    async fn check(&self, key: String, login: Option<Login>) -> bool {
        let _ = login.map(|login| (login.user, login.password));
        key.is_empty()
    }
}

struct Safe;

#[Object]
impl Safe {
    async fn check(&self, #[graphql(secret)] key: String, login: Option<Login>) -> bool {
        let _ = login;
        key.is_empty()
    }
}

#[derive(Interface)]
#[graphql(field(
    name = "check",
    ty = "bool",
    arg(name = "key", ty = "String"),
    arg(name = "login", ty = "Option<Login>")
))]
enum Checked {
    Plain(Plain),
    Safe(Safe),
}

struct Query;

#[Object]
impl Query {
    async fn checked(&self, safe: bool) -> Checked {
        if safe {
            Checked::Safe(Safe)
        } else {
            Checked::Plain(Plain)
        }
    }

    async fn plain(&self) -> Plain {
        Plain
    }

    async fn flat(&self, outer: Option<Outer>, open: Option<Open>, inner: Option<Inner>) -> i32 {
        let sum = |inner: Inner| inner.a + inner.b.unwrap_or_default();
        let outer = outer.map(|outer| sum(outer.inner) + outer.c);
        let open = open.map(|open| sum(open.inner) + open.c);
        outer.or(open).or(inner.map(sum)).unwrap_or_default()
    }

    #[graphql(entity)]
    async fn find_user(&self, id: i32, #[graphql(secret)] token: String) -> User {
        let _ = token;
        User { id }
    }

    #[graphql(entity)]
    async fn find_user_by_login(&self, login: Login) -> User {
        let _ = (login.user, login.password);
        User { id: 1 }
    }

    #[graphql(entity)]
    async fn find_account(
        &self,
        #[graphql(key)] id: i32,
        #[graphql(secret)] code: Option<i32>,
        hidden: Option<Hidden>,
        note: Option<String>,
    ) -> Account {
        let _ = (code, hidden.map(|it| it.pin), note);
        Account { id }
    }
}

fn of_types() -> (AnyExecutor, Keep) {
    let kept = Keep::default();
    let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
        .extension(kept.clone())
        .finish()
        .unwrap();
    (schema.into_any(), kept)
}

/// The same objects behind an interface, and an entity.
fn dynamic_schema() -> (AnyExecutor, Keep) {
    use dynamic::{
        Field, FieldFuture, FieldValue, InputObject, InputValue, Interface, InterfaceField, Object,
        Schema, TypeRef,
    };
    let kept = Keep::default();
    let check = |is_secret: bool| {
        let key = InputValue::new("key", TypeRef::named_nn(TypeRef::STRING));
        let key = if is_secret { key.secret() } else { key };
        Field::new("check", TypeRef::named_nn(TypeRef::BOOLEAN), |_| {
            FieldFuture::from_value(Some(true.into()))
        })
        .argument(key)
        .argument(InputValue::new("login", TypeRef::named("Login")))
    };
    let id = Field::new("id", TypeRef::named_nn(TypeRef::INT), |_| {
        FieldFuture::from_value(Some(1.into()))
    });
    let checked = Field::new("checked", TypeRef::named_nn("Checked"), |_| {
        FieldFuture::Value(Some(FieldValue::owned_any(()).with_type("Plain")))
    })
    .argument(InputValue::new("safe", TypeRef::named_nn(TypeRef::BOOLEAN)));
    let plain = Field::new("plain", TypeRef::named_nn("Plain"), |_| {
        FieldFuture::Value(Some(FieldValue::owned_any(())))
    });
    let interface = Interface::new("Checked").field(
        InterfaceField::new("check", TypeRef::named_nn(TypeRef::BOOLEAN))
            .argument(InputValue::new("key", TypeRef::named_nn(TypeRef::STRING)))
            .argument(InputValue::new("login", TypeRef::named("Login"))),
    );
    let login = InputObject::new("Login")
        .field(InputValue::new("user", TypeRef::named_nn(TypeRef::STRING)))
        .field(InputValue::new("password", TypeRef::named_nn(TypeRef::STRING)).secret());
    let schema = Schema::build("Query", None, None)
        .register(login)
        .register(interface)
        .register(
            Object::new("Plain")
                .implement("Checked")
                .field(check(false)),
        )
        .register(Object::new("Safe").implement("Checked").field(check(true)))
        .register(Object::new("User").key("id").field(id))
        .register(Object::new("Query").field(checked).field(plain))
        .entity_resolver(|_| FieldFuture::Value(Some(FieldValue::list(Vec::<FieldValue>::new()))))
        .extension(kept.clone())
        .finish()
        .unwrap();
    (schema.into_any(), kept)
}

/// The text of `_entities` with `written` as the representations, and with the same
/// given as a variable.
async fn representations(
    (schema, kept): &(AnyExecutor, Keep),
    written: &str,
    given: graphql_turbo::Value,
) -> [String; 2] {
    let head = "_entities(representations: ";
    let tail = ") { __typename } }";
    let literal = format!("{{ {head}{written}{tail}");
    let literal = text(schema, kept, &literal, Variables::default()).await;
    let variable = format!("query($r: [_Any!]!) {{ {head}$r{tail}");
    let variables = Variables::from_value(value!({ "r": given }));
    let variable = text(schema, kept, &variable, variables).await;
    let inside = |text: &str, before: &str| {
        text.strip_prefix(&format!("{before}{head}"))
            .and_then(|text| text.strip_suffix(tail))
            .unwrap_or_else(|| panic!("{text}"))
            .to_owned()
    };
    [
        inside(&literal, "query { "),
        inside(&variable, "query ($r: [_Any!]!) { "),
    ]
}

#[tokio::test]
async fn what_an_entity_resolver_takes() {
    let schema = of_types();
    for (written, given, expected) in [
        (
            r#"[{__typename: "User", id: 1, token: "t"}]"#,
            value!([{ "__typename": "User", "id": 1, "token": "t" }]),
            r#"[{__typename: "User", id: 1, token: "<secret>"}]"#,
        ),
        // It does not have to be a list, or to have the type first.
        (
            r#"{token: ["t"], __typename: "User"}"#,
            value!({ "token": ["t"], "__typename": "User" }),
            r#"{token: "<secret>", __typename: "User"}"#,
        ),
        // The other resolver for it takes an input object with something secret in it.
        (
            r#"[{__typename: "User", login: {user: "u", password: "p"}}]"#,
            value!([{ "__typename": "User", "login": { "user": "u", "password": "p" } }]),
            r#"[{__typename: "User", login: {user: "u", password: "<secret>"}}]"#,
        ),
        // Each has its own type. What is not in the schema is not looked into, and what
        // no resolver takes may be a secret with another name.
        (
            r#"[{__typename: "Account", id: 1, code: 5, token: "t", hidden: {pin: 6}, note: "n"},
                {__typename: "User", code: 5}]"#,
            value!([
                {
                    "__typename": "Account", "id": 1, "code": 5, "token": "t",
                    "hidden": { "pin": 6 }, "note": "n"
                },
                { "__typename": "User", "code": 5 }
            ]),
            "[{__typename: \"Account\", id: 1, code: \"<secret>\", \
             token: \"<secret>\", hidden: \"<secret>\", note: \"n\"}, \
             {__typename: \"User\", code: \"<secret>\"}]",
        ),
        // Nobody knows what is in these.
        (
            r#"[{token: "t"}, {__typename: "Other", token: "t"}, {__typename: 1}, "t", [{a: "t"}]]"#,
            value!([
                { "token": "t" }, { "__typename": "Other", "token": "t" }, { "__typename": 1 },
                "t", [{ "a": "t" }]
            ]),
            r#"["<secret>", "<secret>", "<secret>", "<secret>", ["<secret>"]]"#,
        ),
        // A type of the schema that is no entity.
        (
            r#"[{__typename: "Plain", token: "t"}]"#,
            value!([{ "__typename": "Plain", "token": "t" }]),
            r#"["<secret>"]"#,
        ),
    ] {
        let texts = representations(&schema, written, given).await;
        assert_eq!(texts, [expected, expected]);
    }
}

/// Variables in a representation, and what they are without a value.
#[tokio::test]
async fn variables_in_representations() {
    let (schema, kept) = of_types();
    for (query, variables, expected) in [
        (
            r#"query($id: Int = 1, $t: String = "t") {
                _entities(representations: [{__typename: "User", id: $id, token: $t}]) { __typename }
            }"#,
            value!({}),
            "query ($id: Int = 1, $t: String = \"<secret>\") { _entities(representations: \
             [{__typename: \"User\", id: 1, token: \"<secret>\"}]) { __typename } }",
        ),
        (
            r#"query($name: String = "Other", $t: String = "t") {
                _entities(representations: [{__typename: $name, token: $t}]) { __typename }
            }"#,
            value!({ "name": "User", "t": "given" }),
            "query ($name: String = \"Other\", $t: String = \"<secret>\") { \
             _entities(representations: [{__typename: \"User\", token: \"<secret>\"}]) { \
             __typename } }",
        ),
        // Its type is not known, so it is not known what it has.
        (
            r#"query($name: String, $t: String = "t") {
                _entities(representations: [{__typename: $name, token: $t}]) { __typename }
            }"#,
            value!({}),
            "query ($name: String, $t: String = \"<secret>\") { \
             _entities(representations: [\"<secret>\"]) { __typename } }",
        ),
        (
            r#"query($one: _Any!, $all: [_Any!]! = [{__typename: "User", token: "t"}, "t"]) {
                a: _entities(representations: [$one]) { __typename }
                b: _entities(representations: $all) { __typename }
            }"#,
            value!({ "one": { "__typename": "Account", "code": 5 } }),
            "query ($one: _Any!, $all: [_Any!]! = [{__typename: \"User\", token: \"<secret>\"}, \
             \"<secret>\"]) { a: _entities(representations: [{__typename: \"Account\", \
             code: \"<secret>\"}]) { __typename } b: _entities(representations: \
             [{__typename: \"User\", token: \"<secret>\"}, \"<secret>\"]) { __typename } }",
        ),
        // A default is there even if there is another value.
        (
            r#"query($all: [_Any!]! = [{__typename: "User", token: "t"}]) {
                _entities(representations: $all) { __typename }
            }"#,
            value!({ "all": [] }),
            "query ($all: [_Any!]! = [{__typename: \"User\", token: \"<secret>\"}]) { \
             _entities(representations: []) { __typename } }",
        ),
        // In a fragment, for the type that has the field.
        (
            r#"fragment F on Query {
                _entities(representations: [{__typename: "User", token: "t"}]) { __typename }
            }
            { ...F }"#,
            value!({}),
            "fragment F on Query { _entities(representations: [{__typename: \"User\", \
             token: \"<secret>\"}]) { __typename } }\n\nquery { ...F }",
        ),
    ] {
        let variables = Variables::from_value(variables);
        assert_eq!(text(&schema, &kept, query, variables).await, expected);
    }
}

/// One resolver finds every entity of a dynamic schema, and has nothing marked.
#[tokio::test]
async fn representations_of_a_dynamic_schema() {
    let schema = dynamic_schema();
    let texts = representations(
        &schema,
        r#"[{__typename: "User", id: 1}, {__typename: "Other", id: 1}, {id: 1}]"#,
        value!([{ "__typename": "User", "id": 1 }, { "__typename": "Other", "id": 1 }, { "id": 1 }]),
    )
    .await;
    let expected = r#"[{__typename: "User", id: 1}, "<secret>", "<secret>"]"#;
    assert_eq!(texts, [expected, expected]);
}

#[tokio::test]
async fn a_secret_flattened_input_object() {
    let (schema, kept) = of_types();
    for (query, variables, expected) in [
        (
            "{ flat(outer: {a: 1, b: 2, c: 3}) }",
            value!({}),
            r#"query { flat(outer: {a: "<secret>", b: "<secret>", c: 3}) }"#,
        ),
        (
            "query($o: Outer, $a: Int! = 4) { flat(outer: $o) b: flat(outer: {a: $a, c: 1}) }",
            value!({ "o": { "a": 1, "c": 3 } }),
            "query ($o: Outer, $a: Int! = \"<secret>\") { flat(outer: {a: \"<secret>\", c: 3}) \
             b: flat(outer: {a: \"<secret>\", c: 1}) }",
        ),
        // The object itself, and one that is flattened without the mark, stay as they are.
        (
            "query($i: Inner) { flat(inner: $i) b: flat(open: {a: 1, b: 2, c: 3}) }",
            value!({ "i": { "a": 1, "b": 2 } }),
            "query ($i: Inner) { flat(inner: {a: 1, b: \"<secret>\"}) \
             b: flat(open: {a: 1, b: \"<secret>\", c: 3}) }",
        ),
    ] {
        let variables = Variables::from_value(variables);
        assert_eq!(text(&schema, &kept, query, variables).await, expected);
    }
}

/// The object that has the field may be the one that marks it.
#[tokio::test]
async fn a_secret_argument_behind_an_interface() {
    for (schema, kept) in [of_types(), dynamic_schema()] {
        for (query, variables, expected) in [
            (
                "{ checked(safe: true) { check(key: \"k\") } }",
                value!({}),
                "query { checked(safe: true) { check(key: \"<secret>\") } }",
            ),
            (
                "query($k: String! = \"d\") { checked(safe: true) { ... on Checked { \
                 check(key: $k, login: {user: \"u\", password: \"p\"}) } } }",
                value!({ "k": "k" }),
                "query ($k: String! = \"<secret>\") { checked(safe: true) { ... on Checked { \
                 check(key: \"<secret>\", login: {user: \"u\", password: \"<secret>\"}) } } }",
            ),
            // Where it cannot be that object, it is as that one has it.
            (
                "{ plain { check(key: \"k\") } checked(safe: true) { \
                 ... on Plain { check(key: \"k\") } ... on Safe { b: check(key: \"k\") } } }",
                value!({}),
                "query { plain { check(key: \"k\") } checked(safe: true) { \
                 ... on Plain { check(key: \"k\") } ... on Safe { b: check(key: \"<secret>\") } } }",
            ),
        ] {
            let variables = Variables::from_value(variables);
            assert_eq!(text(&schema, &kept, query, variables).await, expected);
        }
    }
}
