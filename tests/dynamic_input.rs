// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

#![cfg(feature = "dynamic-schema")]
//! What the resolvers of a dynamic schema get for what a request gives.

use graphql_turbo::{
    ErrorCode, PathSegment, Request, Value, Variables,
    dynamic::{
        Field, FieldFuture, InputObject, InputValue, Object, ResolverContext, Schema, TypeRef,
    },
    value,
};

/// The first argument, as text.
fn print(ctx: ResolverContext<'_>) -> FieldFuture<'_> {
    let value = ctx.args.to_index_map().values().next().unwrap().to_string();
    FieldFuture::from_value(Some(Value::from(value)))
}

fn lists_and_one_of() -> Schema {
    let of = TypeRef::List(Box::new(TypeRef::named_list(TypeRef::INT)));
    let query = Object::new("Query")
        .field(
            Field::new("lists", TypeRef::named(TypeRef::STRING), print)
                .argument(InputValue::new("of", of)),
        )
        .field(
            Field::new("find", TypeRef::named(TypeRef::STRING), print)
                .argument(InputValue::new("by", TypeRef::named_nn("By"))),
        );
    let by = InputObject::new("By")
        .oneof()
        .field(InputValue::new("id", TypeRef::named(TypeRef::INT)))
        .field(InputValue::new("name", TypeRef::named(TypeRef::STRING)));
    Schema::build("Query", None, None)
        .register(by)
        .register(query)
        .finish()
        .unwrap()
}

#[tokio::test]
async fn single_values_in_lists_of_lists() {
    let schema = lists_and_one_of();
    for (given, expected) in [
        ("[1, 2, 3]", "[[1], [2], [3]]"),
        ("1", "[[1]]"),
        ("[1, null, 3]", "[[1], null, [3]]"),
        ("null", "null"),
    ] {
        let response = schema.execute(format!("{{ lists(of: {given}) }}")).await;
        let expected = value!({ "lists": expected });
        assert_eq!(response.into_result().unwrap().data, expected);
        let variables = Variables::from_value(value!({
            "v": graphql_turbo::parser::parse_const_value(given).unwrap()
        }));
        let response = schema
            .execute(Request::new("query($v: [[Int]]) { lists(of: $v) }").variables(variables))
            .await;
        assert_eq!(response.into_result().unwrap().data, expected);
    }
}

#[tokio::test]
async fn null_for_a_oneof_field() {
    let schema = lists_and_one_of();
    let query = "query($id: Int = 7) { find(by: { id: $id }) }";
    let response = schema.execute(query).await.into_result().unwrap();
    assert_eq!(response.data, value!({ "find": "{id: 7}" }));

    let request = Request::new(query).variables(Variables::from_value(value!({ "id": null })));
    let response = schema.execute(request).await;
    assert_eq!(response.errors.len(), 1, "{:?}", response.errors);
    let err = &response.errors[0];
    assert_eq!(
        err.message,
        "Oneof input object \"By\" needs exactly one field, and that must not be null"
    );
    assert_eq!(err.path(), [PathSegment::Field("find".into())]);
    assert_eq!(err.code, Some(ErrorCode::BadUserInput));
    assert_eq!(response.data, value!({ "find": null }));
}

/// Where the value of the argument is, and what it is.
fn place(ctx: ResolverContext<'_>) -> FieldFuture<'_> {
    let value = ctx.args.try_get("of").unwrap().as_value();
    let place = std::ptr::from_ref(value).addr();
    FieldFuture::from_value(Some(Value::from(format!("{place} {value}"))))
}

#[tokio::test]
async fn a_variable_is_lent_unless_it_changes() {
    let field = |name: &str, ty: TypeRef| {
        let argument = InputValue::new("of", ty);
        Field::new(name.to_string(), TypeRef::named(TypeRef::STRING), place).argument(argument)
    };
    let part = InputObject::new("Part")
        .field(InputValue::new("n", TypeRef::named(TypeRef::INT)))
        .field(InputValue::new("ids", TypeRef::named_list(TypeRef::ID)));
    let filled = InputObject::new("Filled")
        .field(InputValue::new("n", TypeRef::named(TypeRef::INT)))
        .field(InputValue::new("size", TypeRef::named(TypeRef::INT)).default_value(7));
    let query = Object::new("Query")
        .field(field("part", TypeRef::named("Part")))
        .field(field("filled", TypeRef::named("Filled")))
        .field(field("ints", TypeRef::named_nn_list(TypeRef::INT)));
    let schema = Schema::build("Query", None, None)
        .register(part)
        .register(filled)
        .register(query)
        .finish()
        .unwrap();
    for (field, ty, value, expected, is_lent) in [
        ("part", "Part", value!({ "n": 1 }), "{n: 1}", true),
        (
            "part",
            "Part",
            value!({ "ids": ["a"] }),
            "{ids: [\"a\"]}",
            true,
        ),
        (
            "part",
            "Part",
            value!({ "ids": "a" }),
            "{ids: [\"a\"]}",
            false,
        ),
        (
            "part",
            "Part",
            value!({ "ids": [1] }),
            "{ids: [\"1\"]}",
            false,
        ),
        ("filled", "Filled", value!({ "size": 1 }), "{size: 1}", true),
        (
            "filled",
            "Filled",
            value!({ "n": 1 }),
            "{n: 1, size: 7}",
            false,
        ),
        ("ints", "[Int!]", value!([1, 2]), "[1, 2]", true),
        ("ints", "[Int!]", value!(1), "[1]", false),
    ] {
        let query = format!("query($v: {ty}) {{ a: {field}(of: $v) b: {field}(of: $v) }}");
        let variables = Variables::from_value(value!({ "v": value.clone() }));
        let response = schema
            .execute(Request::new(query).variables(variables))
            .await;
        let Value::Object(data) = response.into_result().unwrap().data else {
            panic!("the data is an object");
        };
        let read = |name: &str| {
            let Value::String(text) = &data[name] else {
                panic!("`{name}` is text");
            };
            let (place, value) = text.split_once(' ').unwrap();
            assert_eq!(value, expected, "{field}, {value}");
            place.to_string()
        };
        if is_lent {
            assert_eq!(read("a"), read("b"), "{expected}");
        } else {
            read("a");
            read("b");
        }
    }
}
