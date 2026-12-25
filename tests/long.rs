// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The scalar `Long`: a whole number of 64 bits, whatever the width of `Int` is.

#![cfg(feature = "resolvers")]

use graphql_turbo::*;

struct Query;

#[Object]
impl Query {
    async fn same(&self, value: Long) -> Long {
        value
    }

    async fn all(&self, #[graphql(default = 3000000000)] value: Long) -> Vec<Option<Long>> {
        vec![
            Some(value),
            None,
            Some(i64::MIN.into()),
            Some(Long(i64::MAX)),
        ]
    }
}

#[tokio::test]
async fn it_is_a_number_of_64_bits_both_ways() {
    for width in [IntWidth::Bits32, IntWidth::Bits64] {
        let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
            .int_width(width)
            .finish()
            .unwrap();
        let sdl = schema.sdl();
        let scalar =
            "scalar Long @specifiedBy(url: \"https://scalars.graphql.org/chillicream/long.html\")";
        assert!(sdl.contains(scalar), "{sdl}");
        assert!(sdl.contains("value: Long! = 3000000000"), "{sdl}");

        for number in [i64::MIN, -1, 0, 1 << 40, i64::MAX] {
            let literal = Request::new(format!("{{ same(value: {number}) }}"));
            let variable = Request::new("query($value: Long!) { same(value: $value) }")
                .variables(Variables::from_value(value!({ "value": number })));
            for request in [literal, variable] {
                let response = schema.execute(request).await;
                let json = json::to_string(&response).unwrap();
                assert_eq!(json, format!("{{\"data\":{{\"same\":{number}}}}}"));
            }
        }
        // The first is an example of the scalar's specification.
        for value in [
            r#""1000""#,
            "3.14",
            "1.0",
            "9223372036854775808",
            "true",
            "null",
        ] {
            let response = schema.execute(format!("{{ same(value: {value}) }}")).await;
            assert_eq!(response.errors.len(), 1, "{value}");
        }
        let response = schema.execute("{ all }").await;
        let all = value!([3_000_000_000_i64, null, i64::MIN, i64::MAX]);
        assert_eq!(response.into_result().unwrap().data, value!({ "all": all }));
    }
}

#[cfg(feature = "dynamic-schema")]
#[tokio::test]
async fn a_dynamic_schema_has_it() {
    use graphql_turbo::dynamic::*;

    let field = Field::new("same", TypeRef::named_nn(TypeRef::LONG), |ctx| {
        FieldFuture::new(async move { Ok(Some(ctx.args.try_get("value")?.as_value().clone())) })
    });
    let value = InputValue::new("value", TypeRef::named_nn(TypeRef::LONG));
    let query = Object::new("Query").field(field.argument(value));
    let schema = Schema::build("Query", None, None)
        .register(query)
        .finish()
        .unwrap();
    let response = schema.execute("{ same(value: 3000000000) }").await;
    let expected = value!({ "same": 3_000_000_000_i64 });
    assert_eq!(response.into_result().unwrap().data, expected);
    assert!(schema.execute(r#"{ same(value: "1") }"#).await.is_err());
}
