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
