// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! `Float` has double precision. Only an argument that is an `f32` refuses what
//! does not fit one.

#![cfg(all(feature = "resolvers", feature = "serde_json"))]

use graphql_turbo::*;

#[derive(InputObject)]
struct Doubles {
    one: f64,
    list: Vec<f64>,
}

#[derive(InputObject)]
struct Single {
    one: f32,
}

struct Query;

#[Object]
impl Query {
    async fn double(&self, x: Option<f64>) -> Option<f64> {
        x
    }

    async fn doubles(&self, x: Vec<f64>) -> Vec<f64> {
        x
    }

    async fn object(&self, x: Doubles) -> Vec<f64> {
        [x.one].into_iter().chain(x.list).collect()
    }

    async fn default(&self, #[graphql(default = 1e39)] x: f64) -> f64 {
        x
    }

    async fn single(&self, x: f32) -> Option<String> {
        Some(format!("{x:e}"))
    }

    async fn singles(&self, x: Vec<f32>) -> Option<usize> {
        Some(x.len())
    }

    async fn single_object(&self, x: Single) -> Option<String> {
        Some(format!("{:e}", x.one))
    }
}

async fn execute(request: impl Into<Request>) -> Response {
    Schema::new(Query, EmptyMutation, EmptySubscription)
        .unwrap()
        .execute(request)
        .await
}

fn with(query: &str, variables: &str) -> Request {
    Request::new(query).variables(serde_json::from_str(variables).unwrap())
}

const NUMBERS: [(&str, f64); 4] = [
    ("1.7976931348623157e308", f64::MAX),
    ("-1.7976931348623157e308", -f64::MAX),
    ("1e39", 1e39),
    ("-3.5e38", -3.5e38),
];

fn float(number: f64) -> Value {
    Value::try_from(number).unwrap()
}

#[tokio::test]
async fn a_double_is_accepted_in_every_place() {
    for (text, number) in NUMBERS {
        let one = float(number);
        for (request, expected) in [
            (
                Request::new(format!("{{ double(x: {text}) }}")),
                value!({ "double": one.clone() }),
            ),
            (
                with(
                    "query($x: Float) { double(x: $x) }",
                    &format!(r#"{{ "x": {text} }}"#),
                ),
                value!({ "double": one.clone() }),
            ),
            (
                Request::new(format!("query($x: Float = {text}) {{ double(x: $x) }}")),
                value!({ "double": one.clone() }),
            ),
            (
                Request::new(format!("{{ doubles(x: [1.5, {text}]) }}")),
                value!({ "doubles": [1.5, one.clone()] }),
            ),
            (
                with(
                    "query($x: [Float!]!) { doubles(x: $x) }",
                    &format!(r#"{{ "x": [1.5, {text}] }}"#),
                ),
                value!({ "doubles": [1.5, one.clone()] }),
            ),
            (
                Request::new(format!(
                    "{{ object(x: {{ one: {text}, list: [{text}] }}) }}"
                )),
                value!({ "object": [one.clone(), one.clone()] }),
            ),
            (
                with(
                    "query($x: Doubles!) { object(x: $x) }",
                    &format!(r#"{{ "x": {{ "one": {text}, "list": [{text}] }} }}"#),
                ),
                value!({ "object": [one.clone(), one.clone()] }),
            ),
        ] {
            let query = request.query.clone();
            let response = execute(request).await;
            assert_eq!(response.errors, [], "{query}");
            assert_eq!(response.data, expected, "{query}");
        }
    }
}

#[tokio::test]
async fn a_double_is_a_default() {
    let response = execute("{ default }").await;
    assert_eq!(response.errors, []);
    assert_eq!(response.data, value!({ "default": float(1e39) }));
}

#[tokio::test]
async fn an_f32_refuses_what_does_not_fit() {
    let refused = r#"Failed to parse "Float": The number is too large"#;
    let in_list =
        r#"Failed to parse "Float": The number is too large (occurred while parsing "[Float!]")"#;
    let in_object =
        r#"Failed to parse "Float": The number is too large (occurred while parsing "Single")"#;
    for (request, field, message) in [
        (Request::new("{ single(x: 1e39) }"), "single", refused),
        (Request::new("{ single(x: -3.5e38) }"), "single", refused),
        (
            with("query($x: Float!) { single(x: $x) }", r#"{ "x": 1e39 }"#),
            "single",
            refused,
        ),
        (
            Request::new("{ singles(x: [1, 1e39]) }"),
            "singles",
            in_list,
        ),
        (
            with(
                "query($x: Single!) { singleObject(x: $x) }",
                r#"{ "x": { "one": 1e39 } }"#,
            ),
            "singleObject",
            in_object,
        ),
    ] {
        let query = request.query.clone();
        let response = execute(request).await;
        let data = Value::Object([(Name::new(field), Value::Null)].into_iter().collect());
        assert_eq!(response.data, data, "{query}");
        assert_eq!(response.errors.len(), 1, "{query}: {:?}", response.errors);
        let error = &response.errors[0];
        assert_eq!(error.message, message, "{query}");
        assert_eq!(error.code, Some(ErrorCode::BadUserInput), "{query}");
        assert_eq!(
            serde_json::to_string(&error.path()).unwrap(),
            format!("[\"{field}\"]"),
            "{query}"
        );
    }

    let response = execute("{ single(x: 3.4e38) }").await;
    assert_eq!(response.errors, []);
    assert_eq!(response.data, value!({ "single": "3.4e38" }));
}

#[cfg(feature = "dynamic-schema")]
#[tokio::test]
async fn a_double_is_accepted_in_a_dynamic_schema() {
    use graphql_turbo::dynamic::{Field, FieldFuture, InputValue, Object, Schema, TypeRef};

    let query = Object::new("Query").field(
        Field::new("double", TypeRef::named(TypeRef::FLOAT), |ctx| {
            FieldFuture::new(async move {
                let x = ctx.args.try_get("x")?.f64()?;
                Ok(Some(Value::try_from(x)?))
            })
        })
        .argument(InputValue::new("x", TypeRef::named_nn(TypeRef::FLOAT))),
    );
    let schema = Schema::build("Query", None, None)
        .register(query)
        .finish()
        .unwrap();
    let response = schema.execute("{ double(x: 1e39) }").await;
    assert_eq!(response.errors, []);
    assert_eq!(response.data, value!({ "double": float(1e39) }));
}
