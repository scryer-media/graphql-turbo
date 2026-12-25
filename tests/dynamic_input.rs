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
    let value = ctx.args.as_index_map().values().next().unwrap().to_string();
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
