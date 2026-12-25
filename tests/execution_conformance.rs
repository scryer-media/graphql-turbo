// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What sections 6 and 7 of the specification (September 2025) say of a request and
//! of its response, in the order of the text. `execution_rules.rs` has the rules
//! for collecting fields and for running them. Each holds for a schema of Rust
//! types and for the same one made at run time.

#![cfg(all(feature = "resolvers", feature = "dynamic-schema"))]

use std::sync::{
    Arc,
    atomic::{AtomicI32, Ordering},
};

use futures_util::{Stream, StreamExt, stream};
use graphql_turbo::{
    Context, Enum, Error, ErrorExtensions, InputObject, InputValueError, InputValueResult,
    MaybeUndefined, Object, OneofObject, Request, Result, Scalar, ScalarType, Schema, SimpleObject,
    Subscription, Value, Variables, dynamic, value,
};
use serde_json::{Value as Json, json};

type Number = Arc<AtomicI32>;

/// Only even numbers, which only the scalar knows.
struct Even(i32);

fn even(value: &Value) -> Option<i32> {
    match value {
        Value::Number(number) => number.as_i64().filter(|n| n % 2 == 0).map(|n| n as i32),
        _ => None,
    }
}

#[Scalar]
impl ScalarType for Even {
    fn parse(value: Value) -> InputValueResult<Self> {
        even(&value)
            .map(Self)
            .ok_or_else(|| InputValueError::custom("not even"))
    }

    fn to_value(&self) -> Value {
        self.0.into()
    }
}

#[derive(Enum, Clone, Copy, PartialEq, Eq)]
enum Episode {
    Empire,
}

#[derive(InputObject)]
struct By {
    n: MaybeUndefined<i32>,
    #[graphql(default = 5)]
    five: i32,
}

/// `ExampleInputObject` of section 3.10.
#[derive(InputObject)]
struct Example {
    a: MaybeUndefined<String>,
    b: i32,
}

/// `ExampleOneOfInputObject` of section 3.10.1.
#[derive(OneofObject)]
enum ExampleOneOf {
    A(String),
    B(i32),
}

/// The characters of the examples of section 7.
struct Character(i32);

fn name_of(id: i32) -> Result<&'static str> {
    match id {
        1000 => Ok("Luke Skywalker"),
        1003 => Ok("Leia Organa"),
        2001 => Ok("R2-D2"),
        _ => Err(
            Error::new("Name for character with ID 1002 could not be fetched.")
                .extend_with(|_, e| e.set("code", "CAN_NOT_FETCH_BY_ID")),
        ),
    }
}

const FRIENDS: [i32; 3] = [1000, 1002, 1003];

#[Object]
impl Character {
    async fn id(&self) -> String {
        self.0.to_string()
    }

    async fn name(&self) -> Option<Result<&str>> {
        Some(name_of(self.0))
    }

    async fn strict_name(&self) -> Result<&str> {
        name_of(self.0)
    }

    async fn friends(&self) -> Option<Vec<Option<Character>>> {
        Some(FRIENDS.map(Character).map(Some).into())
    }
}

struct Query;

fn text<T: std::fmt::Display>(value: MaybeUndefined<T>) -> String {
    match value {
        MaybeUndefined::Undefined => "absent".to_string(),
        MaybeUndefined::Null => "null".to_string(),
        MaybeUndefined::Value(value) => value.to_string(),
    }
}

#[Object]
impl Query {
    async fn hero(&self, episode: Option<Episode>) -> Option<Character> {
        let _ = episode;
        Some(Character(2001))
    }

    async fn int(&self, n: MaybeUndefined<i32>) -> Option<String> {
        Some(text(n))
    }

    async fn five(&self, #[graphql(default = 5)] n: Option<i32>) -> Option<String> {
        Some(n.map_or_else(|| "null".to_string(), |n| n.to_string()))
    }

    async fn strict_five(&self, #[graphql(default = 5)] n: i32) -> Option<String> {
        Some(n.to_string())
    }

    async fn ints(&self, n: Vec<Option<i32>>) -> Option<String> {
        let items: Vec<_> = n
            .into_iter()
            .map(|n| n.map_or_else(|| "null".to_string(), |n| n.to_string()))
            .collect();
        Some(items.join(" "))
    }

    async fn by(&self, by: By) -> Option<String> {
        Some(format!("{} {}", text(by.n), by.five))
    }

    async fn even(&self, n: Even) -> Option<String> {
        Some(n.0.to_string())
    }

    async fn example(&self, of: Example) -> Option<String> {
        Some(format!("{} {}", text(of.a), of.b))
    }

    async fn one_of(&self, of: ExampleOneOf) -> Option<String> {
        Some(match of {
            ExampleOneOf::A(a) => format!("{a} absent"),
            ExampleOneOf::B(b) => format!("absent {b}"),
        })
    }
}

#[derive(SimpleObject)]
struct TheNumber {
    the_number: i32,
}

struct Mutation;

#[Object]
impl Mutation {
    async fn change_the_number(&self, ctx: &Context<'_>, new_number: i32) -> TheNumber {
        let number = ctx.data_unchecked::<Number>();
        number.store(new_number, Ordering::SeqCst);
        tokio::task::yield_now().await;
        TheNumber {
            the_number: number.load(Ordering::SeqCst),
        }
    }
}

struct Events;

#[Subscription]
impl Events {
    async fn heroes(&self) -> impl Stream<Item = Character> {
        stream::iter([1000, 1002].map(Character))
    }

    async fn evens(&self, n: Even) -> impl Stream<Item = i32> {
        stream::iter([n.0])
    }
}

fn dynamic_schema() -> dynamic::SchemaBuilder {
    use dynamic::*;

    fn character(id: i32) -> FieldValue<'static> {
        FieldValue::owned_any(id)
    }
    fn name(ty: TypeRef, field: &str) -> Field {
        Field::new(field, ty, |ctx| {
            let id = *ctx.parent_value.downcast_ref::<i32>().unwrap();
            FieldFuture::new(async move { name_of(id).map(|name| Some(Value::from(name))) })
        })
    }
    fn text(value: Option<&Value>) -> String {
        value.map_or_else(|| "absent".to_string(), ToString::to_string)
    }
    fn show(name: &str, ty: TypeRef, default: Option<Value>) -> Field {
        let argument = InputValue::new("n", ty);
        let argument = match default {
            Some(default) => argument.default_value(default),
            None => argument,
        };
        Field::new(name, TypeRef::named(TypeRef::STRING), |ctx| {
            let n = ctx.args.get("n").map(|n| n.as_value().clone());
            FieldFuture::from_value(Some(Value::from(match n {
                Some(Value::List(items)) => {
                    let items: Vec<_> = items.iter().map(|item| text(Some(item))).collect();
                    items.join(" ")
                }
                n => text(n.as_ref()),
            })))
        })
        .argument(argument)
    }

    let int = || TypeRef::named(TypeRef::INT);
    let hero = Object::new("Character")
        .field(Field::new(
            "id",
            TypeRef::named_nn(TypeRef::STRING),
            |ctx| {
                let id = *ctx.parent_value.downcast_ref::<i32>().unwrap();
                FieldFuture::from_value(Some(Value::from(id.to_string())))
            },
        ))
        .field(name(TypeRef::named(TypeRef::STRING), "name"))
        .field(name(TypeRef::named_nn(TypeRef::STRING), "strictName"))
        .field(Field::new(
            "friends",
            TypeRef::named_list("Character"),
            |_| FieldFuture::new(async { Ok(Some(FieldValue::list(FRIENDS.map(character)))) }),
        ));
    let by = Field::new("by", TypeRef::named(TypeRef::STRING), |ctx| {
        FieldFuture::new(async move {
            let by = ctx.args.try_get("by")?;
            let by = by.object()?;
            let of = |name| text(by.get(name).map(|value| value.as_value().clone()).as_ref());
            Ok(Some(Value::from(format!("{} {}", of("n"), of("five")))))
        })
    });
    let object = |name: &str, ty: &str| {
        let field = Field::new(name, TypeRef::named(TypeRef::STRING), |ctx| {
            FieldFuture::new(async move {
                let of = ctx.args.try_get("of")?;
                let of = of.object()?;
                let text = |name| match of.get(name) {
                    None => "absent".to_string(),
                    Some(value) => match value.as_value() {
                        Value::String(value) => value.clone(),
                        value => value.to_string(),
                    },
                };
                Ok(Some(Value::from(format!("{} {}", text("a"), text("b")))))
            })
        });
        field.argument(InputValue::new("of", TypeRef::named_nn(ty)))
    };
    let query = Object::new("Query")
        .field(object("example", "Example"))
        .field(object("oneOf", "ExampleOneOf"))
        .field(
            Field::new("hero", TypeRef::named("Character"), |_| {
                FieldFuture::new(async { Ok(Some(character(2001))) })
            })
            .argument(InputValue::new("episode", TypeRef::named("Episode"))),
        )
        .field(show("int", int(), None))
        .field(show("five", int(), Some(5.into())))
        .field(show(
            "strictFive",
            TypeRef::named_nn(TypeRef::INT),
            Some(5.into()),
        ))
        .field(show("ints", TypeRef::named_list_nn(TypeRef::INT), None))
        .field(show("even", TypeRef::named_nn("Even"), None))
        .field(by.argument(InputValue::new("by", TypeRef::named_nn("By"))));
    let change = Field::new("changeTheNumber", TypeRef::named_nn("TheNumber"), |ctx| {
        FieldFuture::new(async move {
            let new = ctx.args.try_get("newNumber")?.i64()? as i32;
            ctx.data_unchecked::<Number>().store(new, Ordering::SeqCst);
            tokio::task::yield_now().await;
            Ok(Some(FieldValue::owned_any(())))
        })
    })
    .argument(InputValue::new(
        "newNumber",
        TypeRef::named_nn(TypeRef::INT),
    ));
    let the_number = Field::new("theNumber", TypeRef::named_nn(TypeRef::INT), |ctx| {
        let number = ctx.data_unchecked::<Number>().load(Ordering::SeqCst);
        FieldFuture::from_value(Some(Value::from(number)))
    });
    let events = dynamic::Subscription::new("Events")
        .field(SubscriptionField::new(
            "heroes",
            TypeRef::named_nn("Character"),
            |_| {
                SubscriptionFieldFuture::new(async {
                    Ok(stream::iter([1000, 1002].map(|id| Ok(character(id)))))
                })
            },
        ))
        .field(
            SubscriptionField::new("evens", TypeRef::named_nn(TypeRef::INT), |ctx| {
                SubscriptionFieldFuture::new(async move {
                    let n = ctx.args.try_get("n")?.as_value().clone();
                    Ok(stream::iter([Ok(n)]))
                })
            })
            .argument(InputValue::new("n", TypeRef::named_nn("Even"))),
        );
    let input = dynamic::InputObject::new("By")
        .field(InputValue::new("n", int()))
        .field(InputValue::new("five", TypeRef::named_nn(TypeRef::INT)).default_value(5));
    dynamic::Schema::build("Query", Some("Mutation"), Some("Events"))
        .register(
            dynamic::Scalar::new("Even").validator(|value| even(value).map(drop).ok_or("not even")),
        )
        .register(dynamic::Enum::new("Episode").item("EMPIRE"))
        .register(input)
        .register(
            dynamic::InputObject::new("Example")
                .field(InputValue::new("a", TypeRef::named(TypeRef::STRING)))
                .field(InputValue::new("b", TypeRef::named_nn(TypeRef::INT))),
        )
        .register(
            dynamic::InputObject::new("ExampleOneOf")
                .oneof()
                .field(InputValue::new("a", TypeRef::named(TypeRef::STRING)))
                .field(InputValue::new("b", int())),
        )
        .register(hero)
        .register(query)
        .register(Object::new("TheNumber").field(the_number))
        .register(Object::new("Mutation").field(change))
        .register(events)
}

/// All responses of both schemas to a request, as text: the order is a part of it.
async fn answers(request: impl Fn() -> Request) -> [Vec<String>; 2] {
    let number = Number::default();
    let of_types = Schema::build(Query, Mutation, Events)
        .data(number.clone())
        .finish()
        .unwrap();
    let dynamic = dynamic_schema().data(number).finish().unwrap();
    let as_text = |response| serde_json::to_string(&response).unwrap();
    [
        of_types
            .execute_stream(request())
            .map(as_text)
            .collect()
            .await,
        dynamic
            .execute_stream(request())
            .map(as_text)
            .collect()
            .await,
    ]
}

fn request(query: &str, variables: Value) -> Request {
    Request::new(query).variables(Variables::from_value(variables))
}

/// Checks the one response to a request, in both schemas.
#[track_caller]
fn check(query: &str, variables: Value, expected: &str) {
    for (kind, answers) in ["types", "dynamic"].iter().zip(run(query, &variables)) {
        assert_eq!(answers, [expected], "{kind}: {query} {variables}");
    }
}

/// Runs a request in both schemas.
fn run(query: &str, variables: &Value) -> [Vec<String>; 2] {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    runtime.block_on(answers(|| request(query, variables.clone())))
}

/// Checks that a request is refused before it is executed: "The request error
/// result map must not contain an entry with key data".
#[track_caller]
fn check_refused(request: impl Fn() -> Request) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    for (kind, answers) in ["types", "dynamic"]
        .iter()
        .zip(runtime.block_on(answers(&request)))
    {
        let request = request();
        let context = format!(
            "{kind}: {} {:?}: {answers:?}",
            request.query, request.variables
        );
        assert_eq!(answers.len(), 1, "{context}");
        let answer: Json = serde_json::from_str(&answers[0]).unwrap();
        assert!(answer.get("data").is_none(), "{context}");
        assert!(
            !answer["errors"].as_array().unwrap().is_empty(),
            "{context}"
        );
        for error in answer["errors"].as_array().unwrap() {
            assert!(error.get("path").is_none(), "{context}");
        }
    }
}

/// `data` with `field` null, and one error there that has no fields but those of
/// the specification.
#[track_caller]
fn check_field_error(query: &str, variables: Value, field: &str) {
    for (kind, answers) in ["types", "dynamic"].iter().zip(run(query, &variables)) {
        let context = format!("{kind}: {query} {variables}: {answers:?}");
        assert_eq!(answers.len(), 1, "{context}");
        let answer: Json = serde_json::from_str(&answers[0]).unwrap();
        assert_eq!(answer["data"], json!({ field: null }), "{context}");
        assert_eq!(answer["errors"].as_array().unwrap().len(), 1, "{context}");
        assert_eq!(answer["errors"][0]["path"], json!([field]), "{context}");
        assert!(answer["errors"][0]["locations"].is_array(), "{context}");
    }
}

/// `GetOperation()`.
#[test]
fn the_operation_is_the_one_that_is_named() {
    let two = "query A { a: strictFive } query B { b: strictFive }";
    for (query, name, expected) in [
        ("{ a: strictFive }", None, "a"),
        ("query A { a: strictFive }", None, "a"),
        ("query A { a: strictFive }", Some("A"), "a"),
        (two, Some("B"), "b"),
    ] {
        let named = || match name {
            Some(name) => Request::new(query).operation_name(name),
            None => Request::new(query),
        };
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let expected = format!(r#"{{"data":{{"{expected}":"5"}}}}"#);
        for answers in runtime.block_on(answers(named)) {
            assert_eq!(answers, [expected.as_str()], "{query} {name:?}");
        }
    }
    check_refused(|| Request::new(two));
    check_refused(|| Request::new(two).operation_name("C"));
    check_refused(|| Request::new("query A { strictFive }").operation_name("B"));
    check_refused(|| Request::new("{ strictFive }").operation_name("A"));
    check_refused(|| Request::new("fragment F on Query { strictFive }"));
}

/// `CoerceVariableValues()`.
#[test]
fn variables_are_coerced_before_the_request_is_executed() {
    let int = |ty: &str| format!("query($n: {ty}) {{ int(n: $n) }}");
    for (ty, variables, expected) in [
        ("Int", value!({}), "absent"),
        ("Int", value!({ "n": null }), "null"),
        ("Int", value!({ "n": 1 }), "1"),
        ("Int = 2", value!({}), "2"),
        ("Int = 2", value!({ "n": null }), "null"),
        ("Int = 2", value!({ "n": 1 }), "1"),
        ("Int = null", value!({}), "null"),
        ("Int! = 2", value!({}), "2"),
        ("Int!", value!({ "n": 1, "other": 1 }), "1"),
    ] {
        let expected = format!(r#"{{"data":{{"int":"{expected}"}}}}"#);
        check(&int(ty), variables, &expected);
    }
    for (ty, variables) in [
        ("Int!", value!({})),
        ("Int!", value!({ "n": null })),
        ("Int! = 2", value!({ "n": null })),
        ("Int", value!({ "n": "1" })),
    ] {
        check_refused(|| request(&int(ty), variables.clone()));
    }
    // Also where the variable is not used in the end.
    let skipped = "query($n: Int!) { five int(n: $n) @skip(if: true) }";
    check_refused(|| request(skipped, value!({})));
    check_refused(|| request(skipped, value!({ "n": "1" })));
    // And where only the scalar can say that the value is wrong.
    let even = "query($n: Even!) { even(n: $n) }";
    check(even, value!({ "n": 2 }), r#"{"data":{"even":"2"}}"#);
    check_refused(|| request(even, value!({ "n": 3 })));
    check_refused(|| {
        request(
            "query($n: Even!) { five even(n: $n) @skip(if: true) }",
            value!({ "n": 3 }),
        )
    });
    check_refused(|| {
        request(
            "subscription($n: Even!) { evens(n: $n) }",
            value!({ "n": 3 }),
        )
    });
}

/// `CoerceArgumentValues()`.
#[test]
fn arguments_have_their_default_only_if_they_are_absent() {
    for (query, variables, expected) in [
        ("{ a: five }", value!({}), "5"),
        ("{ a: five(n: null) }", value!({}), "null"),
        ("{ a: five(n: 1) }", value!({}), "1"),
        ("query($n: Int) { a: five(n: $n) }", value!({}), "5"),
        (
            "query($n: Int) { a: five(n: $n) }",
            value!({ "n": null }),
            "null",
        ),
        ("query($n: Int) { a: strictFive(n: $n) }", value!({}), "5"),
        (
            "query($n: Int = 1) { a: strictFive(n: $n) }",
            value!({}),
            "1",
        ),
        (
            "query($n: Int) { a: ints(n: [1, $n]) }",
            value!({}),
            "1 null",
        ),
        (
            "query($n: Int) { a: by(by: { n: $n }) }",
            value!({}),
            "absent 5",
        ),
        (
            "query($n: Int) { a: by(by: { n: $n }) }",
            value!({ "n": null }),
            "null 5",
        ),
        (
            "query($n: Int) { a: by(by: { five: $n }) }",
            value!({}),
            "absent 5",
        ),
        (
            "query($n: By!) { a: by(by: $n) }",
            value!({ "n": { "n": null } }),
            "null 5",
        ),
    ] {
        let expected = format!(r#"{{"data":{{"a":"{expected}"}}}}"#);
        check(query, variables, &expected);
    }
    // "Otherwise if argumentType is a Non-Nullable type, and […] value is null,
    // raise an execution error."
    let null = value!({ "n": null });
    for (query, field) in [
        ("query($n: Int) { strictFive(n: $n) }", "strictFive"),
        ("query($n: Int = 1) { strictFive(n: $n) }", "strictFive"),
        ("query($n: Int) { by(by: { five: $n }) }", "by"),
        ("query($n: Int = 1) { by(by: { n: 1, five: $n }) }", "by"),
        ("query($n: Even = 2) { even(n: $n) }", "even"),
        ("query($n: [Int] = [1]) { ints(n: $n) }", "ints"),
    ] {
        check_field_error(query, null.clone(), field);
    }
}

/// Checks that a value does not get to the resolver of `field`, whether that is
/// found in the document or only with the variables.
#[track_caller]
fn check_no_value(query: &str, variables: Value, field: &str) {
    for (kind, answers) in ["types", "dynamic"].iter().zip(run(query, &variables)) {
        let context = format!("{kind}: {query} {variables}: {answers:?}");
        assert_eq!(answers.len(), 1, "{context}");
        let answer: Json = serde_json::from_str(&answers[0]).unwrap();
        assert!(answer["data"][field].is_null(), "{context}");
        assert!(answer["errors"][0]["message"].is_string(), "{context}");
    }
}

/// The tables of section 3.10, "Input Coercion" of input objects: a literal, the
/// type of `$v`, the variables, and what the object is then.
#[test]
fn input_objects_are_coerced_as_in_the_tables() {
    let query = |field: &str, of: &str, ty: &str| match ty {
        "" => format!("{{ {field}(of: {of}) }}"),
        _ => format!("query($v: {ty}) {{ {field}(of: {of}) }}"),
    };
    for (field, of, ty, variables, expected) in [
        (
            "example",
            r#"{ a: "abc", b: 123 }"#,
            "",
            value!({}),
            "abc 123",
        ),
        ("example", "{ a: null, b: 123 }", "", value!({}), "null 123"),
        ("example", "{ b: 123 }", "", value!({}), "absent 123"),
        (
            "example",
            "{ a: $v, b: 123 }",
            "String",
            value!({ "v": null }),
            "null 123",
        ),
        (
            "example",
            "{ a: $v, b: 123 }",
            "String",
            value!({}),
            "absent 123",
        ),
        (
            "example",
            "{ b: $v }",
            "Int!",
            value!({ "v": 123 }),
            "absent 123",
        ),
        (
            "example",
            "$v",
            "Example!",
            value!({ "v": { "b": 123 } }),
            "absent 123",
        ),
        ("oneOf", r#"{ a: "abc" }"#, "", value!({}), "abc absent"),
        ("oneOf", "{ b: 123 }", "", value!({}), "absent 123"),
        (
            "oneOf",
            "{ a: $v }",
            "String!",
            value!({ "v": "abc" }),
            "abc absent",
        ),
        (
            "oneOf",
            "{ b: $v }",
            "Int!",
            value!({ "v": 123 }),
            "absent 123",
        ),
        (
            "oneOf",
            "$v",
            "ExampleOneOf!",
            value!({ "v": { "b": 123 } }),
            "absent 123",
        ),
    ] {
        let expected = format!(r#"{{"data":{{"{field}":"{expected}"}}}}"#);
        check(&query(field, of, ty), variables, &expected);
    }
    for (field, of, ty, variables) in [
        ("example", r#""abc123""#, "", value!({})),
        ("example", "$v", "Example!", value!({ "v": "abc123" })),
        ("example", r#"{ a: "abc", b: "123" }"#, "", value!({})),
        ("example", r#"{ a: "abc" }"#, "", value!({})),
        ("example", "{ b: $v }", "Int!", value!({})),
        ("example", "{ b: $v }", "Int", value!({})),
        ("example", "$v", "Example!", value!({ "v": { "a": "abc" } })),
        ("example", r#"{ a: "abc", b: null }"#, "", value!({})),
        ("example", "{ b: $v }", "Int!", value!({ "v": null })),
        ("example", r#"{ b: 123, c: "xyz" }"#, "", value!({})),
        (
            "example",
            "$v",
            "Example!",
            value!({ "v": { "b": 123, "c": "xyz" } }),
        ),
        ("oneOf", r#"{ a: "abc", b: 123 }"#, "", value!({})),
        ("oneOf", "{ a: null, b: 123 }", "", value!({})),
        ("oneOf", "{ a: null, b: null }", "", value!({})),
        ("oneOf", "{ a: null }", "", value!({})),
        (
            "oneOf",
            "{ a: $v, b: 123 }",
            "String!",
            value!({ "v": "abc" }),
        ),
        (
            "oneOf",
            "{ a: $v, b: 123 }",
            "String",
            value!({ "v": null }),
        ),
        ("oneOf", "{ a: $v, b: 123 }", "String", value!({})),
        ("oneOf", "{ a: $v }", "String", value!({ "v": null })),
        ("oneOf", "{ a: $v }", "String", value!({})),
        ("oneOf", r#"{ a: "abc", b: null }"#, "", value!({})),
        ("oneOf", r#"{ a: "abc", b: $v }"#, "Int", value!({})),
        ("oneOf", "{}", "", value!({})),
        ("oneOf", r#""abc123""#, "", value!({})),
        ("oneOf", "{ b: \"123\" }", "", value!({})),
        ("oneOf", r#"{ c: "xyz" }"#, "", value!({})),
        (
            "oneOf",
            "$v",
            "ExampleOneOf!",
            value!({ "v": { "a": "abc", "b": 123 } }),
        ),
        (
            "oneOf",
            "$v",
            "ExampleOneOf!",
            value!({ "v": { "a": "abc", "b": null } }),
        ),
        (
            "oneOf",
            "$v",
            "ExampleOneOf!",
            value!({ "v": { "a": null } }),
        ),
        ("oneOf", "$v", "ExampleOneOf!", value!({ "v": {} })),
        ("oneOf", "$v", "ExampleOneOf!", value!({ "v": "abc123" })),
    ] {
        check_no_value(&query(field, of, ty), variables, field);
    }
}

/// A description in an executable document "must not affect the execution,
/// validation, or response", nor does what is ignored between tokens.
#[test]
fn descriptions_and_ignored_tokens_change_nothing() {
    check(
        "\u{feff}\"\"\"What it is for\"\"\" query A(\"The number\" $n: Int = 1,,,) # and\r\
         {,five(n:$n),...F} \"A part\" fragment F on Query{b:five}",
        value!({}),
        r#"{"data":{"five":"1","b":"5"}}"#,
    );
}

/// A variable that may be null can be where `if: Boolean!` is if it has a default.
/// That it is null is an error of the request, as no field can have it.
#[test]
fn a_condition_must_not_be_null() {
    for (directive, left_out) in [("@skip", true), ("@include", false)] {
        let query =
            format!("query($if: Boolean = false) {{ a: five {directive}(if: $if) b: five }}");
        for (variables, condition) in [
            (value!({}), false),
            (value!({ "if": false }), false),
            (value!({ "if": true }), true),
        ] {
            let expected = match condition == left_out {
                true => r#"{"data":{"b":"5"}}"#,
                false => r#"{"data":{"a":"5","b":"5"}}"#,
            };
            check(&query, variables, expected);
        }
        check_refused(|| request(&query, value!({ "if": null })));
    }
}

/// Example 205 and the result of example 206.
#[test]
fn a_mutation_is_executed_field_by_field() {
    check(
        "mutation {
           first: changeTheNumber(newNumber: 1) { theNumber }
           second: changeTheNumber(newNumber: 3) { theNumber }
           third: changeTheNumber(newNumber: 2) { theNumber }
         }",
        value!({}),
        r#"{"data":{"first":{"theNumber":1},"second":{"theNumber":3},"third":{"theNumber":2}}}"#,
    );
}

/// `CreateSourceEventStream()`: "If collectedFieldsMap does not have exactly one
/// entry, raise a request error."
#[test]
fn a_subscription_has_one_root_field() {
    let expected = [
        r#"{"data":{"h":{"id":"1000"}}}"#,
        r#"{"data":{"h":{"id":"1002"}}}"#,
    ];
    for query in [
        "subscription { h: heroes { id } }",
        "subscription { h: heroes { id } h: heroes { id } }",
        "subscription { ...F ... on Events { h: heroes { id } } } fragment F on Events { h: heroes { id } }",
    ] {
        for answers in run(query, &value!({})) {
            assert_eq!(answers, expected, "{query}");
        }
    }
    for query in [
        "subscription { heroes { id } evens(n: 2) }",
        "subscription { a: heroes { id } b: heroes { id } }",
        "subscription { ...F } fragment F on Events { heroes { id } evens(n: 2) }",
        "subscription { __typename }",
        "subscription($no: Boolean = false) { heroes @include(if: $no) { id } }",
        "subscription($no: Boolean = false) { ... @include(if: $no) { heroes { id } } }",
        "subscription { ...F @skip(if: true) } fragment F on Events { heroes { id } }",
    ] {
        check_refused(|| Request::new(query));
    }
}

/// `MapSourceToResponseEvent()`: an execution error in one event is a part of its
/// result, and the next event is executed.
#[test]
fn each_event_has_a_result() {
    let error = r#"{"errors":[{"message":"Name for character with ID 1002 could not be fetched.","locations":[{"line":1,"column":29}],"path":["heroes","#;
    let error = |path: &str, data: &str| {
        format!(
            r#"{error}"{path}"],"extensions":{{"code":"CAN_NOT_FETCH_BY_ID"}}}}],"data":{data}}}"#
        )
    };
    for (name, data) in [
        ("name", r#"{"heroes":{"name":null}}"#),
        ("strictName", "null"),
    ] {
        let expected = [
            format!(r#"{{"data":{{"heroes":{{"{name}":"Luke Skywalker"}}}}}}"#),
            error(name, data),
        ];
        for answers in run(
            &format!("subscription {{ heroes {{     {name} }} }}"),
            &value!({}),
        ) {
            assert_eq!(answers, expected);
        }
    }
}

/// Examples 208 to 211: where an error is said to be, with the `extensions` of it.
#[test]
fn an_error_has_the_path_of_its_field() {
    let query = |name: &str| {
        format!(
            "{{\n  hero(episode: EMPIRE) {{\n    name\n    heroFriends: friends {{\n      id\n      {name}\n    }}\n  }}\n}}"
        )
    };
    let expected = |second: &str| {
        format!(
            r#"{{"errors":[{{"message":"Name for character with ID 1002 could not be fetched.","locations":[{{"line":6,"column":7}}],"path":["hero","heroFriends",1,"name"],"extensions":{{"code":"CAN_NOT_FETCH_BY_ID"}}}}],"data":{{"hero":{{"name":"R2-D2","heroFriends":[{{"id":"1000","name":"Luke Skywalker"}},{second},{{"id":"1003","name":"Leia Organa"}}]}}}}}}"#
        )
    };
    let null = r#"{"id":"1002","name":null}"#;
    check(&query("name"), value!({}), &expected(null));
    let strict = "name: strictName";
    check(&query(strict), value!({}), &expected("null"));
}

/// Completing a value: null where there may be none, and what is no list.
#[tokio::test]
async fn a_position_that_may_not_be_null_has_one_error() {
    use dynamic::{Field, FieldFuture, FieldValue, Object, TypeRef};

    let named = |name| Box::new(TypeRef::named(name));
    let some = |ty: &TypeRef| TypeRef::NonNull(Box::new(ty.clone()));
    let list = |ty: TypeRef| TypeRef::List(Box::new(ty));
    let int = *named(TypeRef::INT);
    for (ty, value, data, path) in [
        (some(&int), value!(null), json!(null), json!(["o", "a"])),
        (
            list(int.clone()),
            value!([1, null]),
            json!([1, null]),
            json!(null),
        ),
        (
            list(some(&int)),
            value!([1, null, 3]),
            json!(null),
            json!(["o", "a", 1]),
        ),
        (
            list(list(some(&int))),
            value!([[1], [2, null], null]),
            json!([[1], null, null]),
            json!(["o", "a", 1, 1]),
        ),
        (
            list(some(&list(some(&int)))),
            value!([[1], [2, null]]),
            json!(null),
            json!(["o", "a", 1, 1]),
        ),
        (
            list(some(&list(int.clone()))),
            value!([[1], null]),
            json!(null),
            json!(["o", "a", 1]),
        ),
        // "If result is not a collection of values, raise an execution error."
        (list(int.clone()), value!(1), json!(null), json!(["o", "a"])),
        (
            list(list(int.clone())),
            value!([[1], 2]),
            json!([[1], null]),
            json!(["o", "a", 1]),
        ),
    ] {
        let context = format!("{ty} {value}");
        let whole = matches!(ty, TypeRef::NonNull(_));
        let a = Field::new("a", ty, move |_| {
            FieldFuture::from_value(Some(value.clone()))
        });
        let object = Field::new("o", TypeRef::named("O"), |_| {
            FieldFuture::new(async { Ok(Some(FieldValue::owned_any(()))) })
        });
        let schema = dynamic::Schema::build("Query", None, None)
            .register(Object::new("O").field(a))
            .register(Object::new("Query").field(object))
            .finish()
            .unwrap();
        let answer = serde_json::to_value(schema.execute("{ o { a } }").await).unwrap();
        let expected = match whole {
            true => json!({ "o": null }),
            false => json!({ "o": { "a": data } }),
        };
        assert_eq!(answer["data"], expected, "{context}");
        match path {
            Json::Null => assert!(answer.get("errors").is_none(), "{context}: {answer}"),
            path => {
                assert_eq!(
                    answer["errors"].as_array().unwrap().len(),
                    1,
                    "{context}: {answer}"
                );
                assert_eq!(answer["errors"][0]["path"], path, "{context}");
            }
        }
    }
}

/// "The execution result may also contain an entry with key extensions", and no
/// entries but those of the specification.
#[test]
fn a_response_has_only_the_entries_of_the_specification() {
    check(
        "{ hero { id } }",
        value!({}),
        r#"{"data":{"hero":{"id":"2001"}}}"#,
    );
    for query in [
        "{",
        "{ no }",
        "{ even(n: 3) }",
        "{ hero { friends { strictName } } }",
    ] {
        for answers in run(query, &value!({})) {
            let answer: Json = serde_json::from_str(&answers[0]).unwrap();
            for name in answer.as_object().unwrap().keys() {
                assert!(
                    ["data", "errors", "extensions"].contains(&name.as_str()),
                    "{answer}"
                );
            }
            for error in answer["errors"].as_array().unwrap() {
                for name in error.as_object().unwrap().keys() {
                    let known = ["message", "locations", "path", "extensions"];
                    assert!(known.contains(&name.as_str()), "{answer}");
                }
                assert!(
                    error["locations"][0]["line"].as_u64() >= Some(1),
                    "{answer}"
                );
            }
        }
    }
}

/// The same without the rules of validation.
#[tokio::test]
async fn arguments_are_coerced_in_the_fast_mode() {
    let fast = graphql_turbo::ValidationMode::Fast;
    let of_types = Schema::build(Query, Mutation, Events)
        .validation_mode(fast)
        .finish()
        .unwrap();
    let dynamic = dynamic_schema().validation_mode(fast).finish().unwrap();
    for (query, field) in [
        ("{ strictFive(n: null) }", "strictFive"),
        ("{ ints }", "ints"),
        ("{ even }", "even"),
        ("{ by(by: { five: null }) }", "by"),
        ("{ by }", "by"),
    ] {
        for response in [of_types.execute(query).await, dynamic.execute(query).await] {
            let answer = serde_json::to_value(response).unwrap();
            assert_eq!(answer["data"], json!({ field: null }), "{query}: {answer}");
            assert_eq!(answer["errors"][0]["path"], json!([field]), "{query}");
        }
    }
}
