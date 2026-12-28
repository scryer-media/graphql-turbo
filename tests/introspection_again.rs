// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The answer to the last query for the schema is kept. The next one has to be what it
//! would have been without that.

#![cfg(feature = "resolvers")]

use graphql_turbo::*;

struct Query;

#[Object]
impl Query {
    async fn value(&self) -> i32 {
        1
    }
}

#[tokio::test]
async fn an_error_in_the_schema_is_there_each_time() {
    let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
        .validation_mode(ValidationMode::Fast)
        .finish()
        .unwrap();
    let query = r#"{ __schema { queryType { fields(includeDeprecated: "x") { name } } } }"#;
    for _ in 0..3 {
        let response = schema.execute(query).await;
        assert_eq!(
            response.data,
            value!({ "__schema": { "queryType": { "fields": null } } })
        );
        assert_eq!(response.errors.len(), 1);
    }
}

#[tokio::test]
async fn a_request_that_may_not_ask_gets_nothing_that_is_kept() {
    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let query = "{ __schema { queryType { name } } }";
    for _ in 0..2 {
        assert!(schema.execute(query).await.is_ok());
        let refused = Request::new(query).disable_introspection();
        let response = schema.execute(refused).await;
        assert_eq!(response.data, Value::Null);
        assert_eq!(
            response.errors[0].code,
            Some(ErrorCode::IntrospectionDisabled)
        );
    }
}

#[cfg(feature = "dynamic-schema")]
#[tokio::test]
async fn the_schema_in_a_field_is_another_one() {
    use graphql_turbo::dynamic::*;

    let query = Object::new("Query").field(Field::new("again", TypeRef::named("Query"), |_| {
        FieldFuture::new(async { Ok(Some(FieldValue::owned_any(()))) })
    }));
    let schema = Schema::build("Query", None, None)
        .register(query)
        .finish()
        .unwrap();
    for _ in 0..3 {
        let response = schema
            .execute(
                "{ again { __schema { queryType { name } } } __schema { queryType { kind } } }",
            )
            .await;
        assert_eq!(
            response.into_result().unwrap().data,
            value!({
                "again": { "__schema": { "queryType": { "name": "Query" } } },
                "__schema": { "queryType": { "kind": "OBJECT" } },
            })
        );
    }
}

/// Runs a query that asks for `__type` with a variable, which is null, for its name.
async fn with_null(schema: &impl Executor, query: &str) -> (Value, Vec<PathSegment>) {
    let variables = Variables::from_value(value!({ "n": null }));
    let mut response = schema
        .execute(Request::new(query).variables(variables))
        .await;
    assert_eq!(response.errors.len(), 1);
    (response.data, response.errors.remove(0).path().to_vec())
}

fn path(names: &[&str]) -> Vec<PathSegment> {
    let names = names.iter();
    names
        .map(|name| PathSegment::Field(name.to_string()))
        .collect()
}

/// `__type` may be null, so an error in it is no error of the whole.
#[cfg(feature = "dynamic-schema")]
#[tokio::test]
async fn an_error_in_a_type_leaves_the_other_fields_of_a_dynamic_schema() {
    use graphql_turbo::dynamic::*;

    let ok = Field::new("ok", TypeRef::named_nn(TypeRef::BOOLEAN), |_| {
        FieldFuture::from_value(Some(Value::from(true)))
    });
    let again = Field::new("again", TypeRef::named("Query"), |_| {
        FieldFuture::Value(Some(FieldValue::owned_any(())))
    });
    let schema = Schema::build("Query", None, None)
        .register(Object::new("Query").field(ok).field(again))
        .finish()
        .unwrap();

    let query = r#"query($n: String = "Query") { ok t: __type(name: $n) { name } }"#;
    assert_eq!(
        with_null(&schema, query).await,
        (value!({ "ok": true, "t": null }), path(&["t"]))
    );
    let query = r#"query($n: String = "Query") { again { ok __type(name: $n) { name } } }"#;
    assert_eq!(
        with_null(&schema, query).await,
        (
            value!({ "again": { "ok": true, "__type": null } }),
            path(&["again", "__type"])
        )
    );
}

struct Root;

#[Object(name = "Query")]
impl Root {
    async fn ok(&self) -> bool {
        true
    }

    async fn again(&self) -> Option<Root> {
        Some(Root)
    }

    async fn all(&self) -> Vec<Root> {
        vec![Root, Root]
    }

    #[graphql(entity)]
    async fn thing(&self, id: ID) -> Thing {
        Thing { id }
    }
}

#[derive(SimpleObject)]
struct Thing {
    id: ID,
}

#[tokio::test]
async fn the_query_in_a_field_answers_for_the_schema_too() {
    let schema = Schema::new(Root, EmptyMutation, EmptySubscription).unwrap();
    let query = r#"{
        again { __schema { queryType { name } } t: __type(name: "Thing") { name } ok }
        __schema { queryType { kind } }
        all { __type(name: "Query") { name } again { __typename __schema { __typename } } }
    }"#;
    let one = value!({
        "__type": { "name": "Query" },
        "again": { "__typename": "Query", "__schema": { "__typename": "__Schema" } },
    });
    let expected = value!({
        "again": {
            "__schema": { "queryType": { "name": "Query" } },
            "t": { "name": "Thing" },
            "ok": true,
        },
        "__schema": { "queryType": { "kind": "OBJECT" } },
        "all": [one.clone(), one],
    });
    for _ in 0..3 {
        let response = schema.execute(query).await;
        assert_eq!(response.into_result().unwrap().data, expected);
    }
}

#[tokio::test]
async fn the_query_in_a_field_has_entities_and_the_service() {
    let schema = Schema::new(Root, EmptyMutation, EmptySubscription).unwrap();
    let query = r#"{ again {
        _entities(representations: [{ __typename: "Thing", id: "7" }]) { ... on Thing { id } }
        _service { __typename }
    } }"#;
    assert_eq!(
        schema.execute(query).await.into_result().unwrap().data,
        value!({ "again": {
            "_entities": [{ "id": "7" }],
            "_service": { "__typename": "_Service" },
        } })
    );
}

#[tokio::test]
async fn the_query_in_a_field_keeps_to_the_mode() {
    let schema = Schema::new(Root, EmptyMutation, EmptySubscription).unwrap();
    let query = r#"{ ok again { ok __type(name: "Query") { name } } }"#;
    let response = schema
        .execute(Request::new(query).disable_introspection())
        .await;
    assert_eq!(
        response.data,
        value!({ "ok": true, "again": { "ok": true, "__type": null } })
    );
    assert_eq!(response.errors.len(), 1);
    assert_eq!(
        response.errors[0].code,
        Some(ErrorCode::IntrospectionDisabled)
    );
    assert_eq!(response.errors[0].path(), path(&["again", "__type"]));

    let query = "{ ok again { ok __schema { __typename } } }";
    let response = schema
        .execute(Request::new(query).disable_introspection())
        .await;
    assert_eq!(response.data, value!({ "ok": true, "again": null }));
    assert_eq!(response.errors.len(), 1);

    let response = schema
        .execute(Request::new(query).introspection_only())
        .await;
    assert_eq!(
        response.into_result().unwrap().data,
        value!({ "ok": null, "again": null })
    );
}

#[tokio::test]
async fn an_error_in_a_type_leaves_the_other_fields() {
    let schema = Schema::new(Root, EmptyMutation, EmptySubscription).unwrap();
    let query = r#"query($n: String = "Query") { ok t: __type(name: $n) { name } }"#;
    assert_eq!(
        with_null(&schema, query).await,
        (value!({ "ok": true, "t": null }), path(&["t"]))
    );
    let query = r#"query($n: String = "Query") { again { ok __type(name: $n) { name } } }"#;
    assert_eq!(
        with_null(&schema, query).await,
        (
            value!({ "again": { "ok": true, "__type": null } }),
            path(&["again", "__type"])
        )
    );
}
