use std::collections::HashMap;
use std::num::NonZeroUsize;

use graphql_turbo::*;

#[tokio::test]
pub async fn test_variables() {
    struct Query;

    #[Object]
    impl Query {
        pub async fn int_val(&self, value: i32) -> i32 {
            value
        }

        pub async fn int_list_val(&self, value: Vec<i32>) -> Vec<i32> {
            value
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription);
    let query = Request::new(
        r#"
            query QueryWithVariables($intVal: Int!, $intListVal: [Int!]!) {
                intVal(value: $intVal)
                intListVal(value: $intListVal)
            }
        "#,
    )
    .variables(Variables::from_value(value!({
        "intVal": 10,
         "intListVal": [1, 2, 3, 4, 5],
    })));

    assert_eq!(
        schema.execute(query).await.data,
        value!({
            "intVal": 10,
            "intListVal": [1, 2, 3, 4, 5],
        })
    );
}

#[tokio::test]
pub async fn test_variable_default_value() {
    struct Query;

    #[Object]
    impl Query {
        pub async fn int_val(&self, value: i32) -> i32 {
            value
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription);
    assert_eq!(
        schema
            .execute(
                r#"
            query QueryWithVariables($intVal: Int = 10) {
                intVal(value: $intVal)
            }
        "#
            )
            .await
            .data,
        value!({
            "intVal": 10,
        })
    );
}

#[tokio::test]
pub async fn test_variable_no_value() {
    struct Query;

    #[Object]
    impl Query {
        pub async fn int_val(&self, value: Option<i32>) -> i32 {
            value.unwrap_or(10)
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription);
    let resp = schema
        .execute(Request::new(
            r#"
            query QueryWithVariables($intVal: Int) {
                intVal(value: $intVal)
            }
        "#,
        ))
        .await
        .into_result()
        .unwrap();
    assert_eq!(
        resp.data,
        value!({
            "intVal": 10,
        })
    );
}

#[tokio::test]
pub async fn test_variable_null() {
    struct Query;

    #[Object]
    impl Query {
        pub async fn int_val(&self, value: Option<i32>) -> i32 {
            value.unwrap_or(10)
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription);
    let query = Request::new(
        r#"
            query QueryWithVariables($intVal: Int) {
                intVal(value: $intVal)
            }
        "#,
    )
    .variables(Variables::from_value(value!({
        "intVal": null,
    })));
    let resp = schema.execute(query).await;
    assert_eq!(
        resp.data,
        value!({
            "intVal": 10,
        })
    );
}

#[tokio::test]
pub async fn test_required_variable_with_default() {
    struct Query;

    #[Object]
    impl Query {
        pub async fn int_val(&self, value: i32) -> i32 {
            value
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription);

    // test variable default
    {
        let query = Request::new(
            r#"
            query QueryWithVariables($intVal: Int! = 10) {
                intVal(value: $intVal)
            }
            "#,
        );
        let resp = schema.execute(query).await;
        assert_eq!(
            resp.data,
            value!({
                "intVal": 10,
            }),
            "{}",
            resp.data
        );
    }

    // test variable null
    {
        let query = Request::new(
            r#"
            query QueryWithVariables($intVal: Int! = 10) {
                intVal(value: $intVal)
            }
            "#,
        )
        .variables(Variables::from_value(value!({
            "intVal": null,
        })));
        let resp = schema.execute(query).await;
        assert_eq!(
            resp.errors.first().map(|v| v.message.as_str()),
            Some("Variable \"$intVal\" of the type \"Int!\" must not be null.")
        );
    }
}

#[tokio::test]
pub async fn test_variable_in_input_object() {
    #[derive(InputObject)]
    struct MyInput {
        value: i32,
    }

    struct Query;

    #[Object]
    impl Query {
        async fn test(&self, input: MyInput) -> i32 {
            input.value
        }

        async fn test2(&self, input: Vec<MyInput>) -> i32 {
            input.iter().map(|item| item.value).sum()
        }
    }

    struct Mutation;

    #[Object]
    impl Mutation {
        async fn test(&self, input: MyInput) -> i32 {
            input.value
        }
    }

    let schema = Schema::new(Query, Mutation, EmptySubscription);

    // test query
    {
        let query = r#"
        query TestQuery($value: Int!) {
            test(input: {value: $value })
        }"#;
        let resp = schema
            .execute(Request::new(query).variables(Variables::from_value(value!({
                "value": 10,
            }))))
            .await;
        assert_eq!(
            resp.data,
            value!({
                "test": 10,
            })
        );
    }

    // test query2
    {
        let query = r#"
        query TestQuery($value: Int!) {
            test2(input: [{value: $value }, {value: $value }])
        }"#;
        let resp = schema
            .execute(Request::new(query).variables(Variables::from_value(value!({
                "value": 3,
            }))))
            .await;
        assert_eq!(
            resp.data,
            value!({
                "test2": 6,
            })
        );
    }

    // test mutation
    {
        let query = r#"
        mutation TestMutation($value: Int!) {
            test(input: {value: $value })
        }"#;
        let resp = schema
            .execute(Request::new(query).variables(Variables::from_value(value!({
                "value": 10,
            }))))
            .await;
        assert_eq!(
            resp.data,
            value!({
                "test": 10,
            })
        );
    }
}

#[tokio::test]
pub async fn test_variables_enum() {
    #[derive(Enum, Eq, PartialEq, Copy, Clone)]
    enum MyEnum {
        A,
        B,
        C,
    }

    struct Query;

    #[Object]
    impl Query {
        pub async fn value(&self, value: MyEnum) -> i32 {
            match value {
                MyEnum::A => 1,
                MyEnum::B => 2,
                MyEnum::C => 3,
            }
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription);
    let query = Request::new(
        r#"
            query QueryWithVariables($value1: MyEnum, $value2: MyEnum, $value3: MyEnum) {
                a: value(value: $value1)
                b: value(value: $value2)
                c: value(value: $value3)
            }
        "#,
    )
    .variables(Variables::from_value(value!({
        "value1": "A",
        "value2": "B",
        "value3": "C",
    })));

    assert_eq!(
        schema.execute(query).await.into_result().unwrap().data,
        value!({
            "a": 1,
            "b": 2,
            "c": 3,
        })
    );
}

#[tokio::test]
pub async fn test_variables_json() {
    struct Query;

    #[Object]
    impl Query {
        pub async fn value(&self, value: Json<HashMap<String, i32>>) -> i32 {
            *value.get("a-b").unwrap()
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription);
    let query = Request::new(
        r#"
            query QueryWithVariables($value: JSON) {
                value(value: $value)
            }
        "#,
    )
    .variables(Variables::from_value(value!({
        "value": { "a-b": 123 },
    })));

    assert_eq!(
        schema.execute(query).await.into_result().unwrap().data,
        value!({
            "value": 123,
        })
    );
}

#[tokio::test]
pub async fn test_variables_invalid_type() {
    struct Query;

    #[Object]
    impl Query {
        pub async fn int_val(&self, value: Option<i32>) -> i32 {
            value.unwrap_or(10)
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription);
    let query = Request::new(
        r#"
            query QueryWithVariables($intVal: invalid) {
                intVal(value: $intVal)
            }
        "#,
    )
    .variables(Variables::from_value(value!({
        "intVal": null,
    })));
    let resp = schema.execute(query).await;
    assert_eq!(
        resp.errors.first().map(|v| v.message.as_str()),
        Some("Unknown type \"invalid\"")
    );
}

#[tokio::test]
pub async fn test_variables_invalid_type_with_value() {
    struct Query;

    #[Object]
    impl Query {
        pub async fn int_val(&self, value: Option<i32>) -> i32 {
            value.unwrap_or(10)
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription);
    let query = Request::new(
        r#"
            query QueryWithVariables($intVal: invalid = 2) {
                intVal(value: $intVal)
            }
        "#,
    )
    .variables(Variables::from_value(value!({
        "intVal": null,
    })));
    let resp = schema.execute(query).await;
    assert_eq!(
        resp.errors.first().map(|v| v.message.as_str()),
        Some("Unknown type \"invalid\"")
    );
}

/// Ensure we only validated parameters against their variables for the
/// selected operation. Variables with the same name can have different
/// types in different operations.
#[tokio::test]
pub async fn test_variables_different_type_in_different_operations() {
    struct Query;

    #[Object]
    impl Query {
        pub async fn int_val(&self, value: i32) -> i32 {
            value
        }

        pub async fn bool_val(&self, value: bool) -> bool {
            value
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription);
    let query = Request::new(
        r#"
            query QueryInt($input: Int!) {
                intVal(value: $input)
            }
            query QueryBool($input: Boolean!) {
                boolVal(value: $input)
            }
        "#,
    )
    .operation_name("QueryInt")
    .variables(Variables::from_value(value!({
        "input": 10,
    })));
    let resp = schema.execute(query).await;
    assert_eq!(
        resp.into_result().unwrap().data,
        value!({
            "intVal": 10,
        })
    );
}

/// Every declared variable is checked against its own type, also one that is not
/// used, and wherever it is used.
#[tokio::test]
pub async fn test_variables_are_checked_against_their_types() {
    #[derive(InputObject)]
    struct Point {
        x: i32,
        tags: Option<Vec<String>>,
    }

    struct Query;

    #[Object]
    impl Query {
        async fn value(&self, points: Option<Vec<Point>>, #[graphql(default = 7)] n: i32) -> i32 {
            points
                .into_iter()
                .flatten()
                .map(|point| point.x + point.tags.map_or(0, |tags| tags.len() as i32))
                .sum::<i32>()
                + n
        }

        async fn text(&self, text: Option<String>) -> Option<String> {
            text
        }
    }

    const UNUSED: &str = "query($p: [Point!], $n: Int = 1, $s: String) { \
        value ... @skip(if: true) { text(text: $s) other: value(points: $p, n: $n) } }";
    const USED: &str = "query($p: [Point!], $n: Int = 1) { value(points: $p, n: $n) }";
    const NESTED: &str = "query($n: Int! = 1) { value(points: [{ x: $n }]) }";
    for mode in [ValidationMode::Strict, ValidationMode::Fast] {
        for cached in [false, true] {
            let mut schema =
                Schema::build(Query, EmptyMutation, EmptySubscription).validation_mode(mode);
            if cached {
                schema = schema.document_cache(NonZeroUsize::MIN.saturating_add(7));
            }
            let schema = schema.finish();
            let execute = |query: &str, variables| {
                let variables = Variables::from_value(variables);
                schema.execute(Request::new(query).variables(variables))
            };
            for (query, variables, expected) in [
                (UNUSED, value!({}), 7),
                (UNUSED, value!({"p": null, "s": null, "more": 1}), 7),
                (USED, value!({}), 1),
                (USED, value!({"p": {"x": 1}, "n": 2}), 3),
                (USED, value!({"p": [{"x": 1, "tags": "a"}, {"x": 2}]}), 5),
                (NESTED, value!({"n": 3}), 10),
            ] {
                let data = execute(query, variables).await.into_result().unwrap().data;
                assert_eq!(data, value!({ "value": expected }), "{query}");
            }
            for (query, variables, name, path) in [
                (UNUSED, value!({"n": "a"}), "n", value!([])),
                (UNUSED, value!({"s": 1}), "s", value!([])),
                (UNUSED, value!({"p": 1}), "p", value!([])),
                (USED, value!({"n": "a"}), "n", value!([])),
                (USED, value!({"p": [{"x": 1}, null]}), "p", value!([1])),
                (USED, value!({"p": [{}]}), "p", value!([0])),
                (USED, value!({"p": [{"x": 1, "y": 1}]}), "p", value!([0])),
                (USED, value!({"p": {"x": "a"}}), "p", value!(["x"])),
                (
                    USED,
                    value!({"p": [{"x": 1, "tags": ["a", 1]}]}),
                    "p",
                    value!([0, "tags", 1]),
                ),
                (NESTED, value!({"n": null}), "n", value!([])),
                (NESTED, value!({"n": "a"}), "n", value!([])),
            ] {
                let response = execute(query, variables.clone()).await;
                assert_eq!(response.http_status(), 422, "{query} {variables}");
                assert!(response.is_request_error());
                assert_eq!(response.errors.len(), 1, "{:?}", response.errors);
                let err = &response.errors[0];
                assert_eq!(err.code, Some(ErrorCode::BadUserInput));
                assert_eq!(err.locations.len(), 1);
                let extensions = err.extensions.as_ref().unwrap();
                assert_eq!(extensions.get("variable"), Some(&value!(name)));
                assert_eq!(extensions.get("path"), Some(&path), "{variables}");
            }
        }
    }
}

/// The same for a schema that is made at run time.
#[cfg(feature = "dynamic-schema")]
#[tokio::test]
pub async fn test_variables_of_a_dynamic_schema_are_checked() {
    use graphql_turbo::dynamic::{
        Field, FieldFuture, InputObject, InputValue, Object, Schema, TypeRef,
    };

    let point = InputObject::new("Point")
        .field(InputValue::new("x", TypeRef::named_nn(TypeRef::INT)))
        .field(InputValue::new(
            "tags",
            TypeRef::named_nn_list(TypeRef::STRING),
        ));
    let query = Object::new("Query").field(
        Field::new("value", TypeRef::named_nn(TypeRef::INT), |ctx| {
            FieldFuture::new(async move {
                let n = ctx.args.try_get("n")?.i64()?;
                Ok(Some(Value::from(n)))
            })
        })
        .argument(InputValue::new("n", TypeRef::named(TypeRef::INT)).default_value(7))
        .argument(InputValue::new("points", TypeRef::named_nn_list("Point"))),
    );
    let schema = Schema::build("Query", None, None)
        .register(point)
        .register(query)
        .finish()
        .unwrap();
    // They are only used by a field that is skipped.
    const QUERY: &str = "query($p: [Point!], $n: Int = 1) { \
        value ... @skip(if: true) { other: value(points: $p, n: $n) } }";
    let execute = |query: &str, variables| {
        let variables = Variables::from_value(variables);
        schema.execute(Request::new(query).variables(variables))
    };
    const USED: &str = "query($n: Int = 1) { value(n: $n) }";
    let response = execute(USED, value!({ "n": 3 })).await;
    assert_eq!(response.into_result().unwrap().data, value!({"value": 3}));
    for (query, variables, name, path) in [
        (USED, value!({"n": "a"}), "n", value!([])),
        (QUERY, value!({"n": "a"}), "n", value!([])),
        (QUERY, value!({"p": 1}), "p", value!([])),
        (QUERY, value!({"p": [{"x": 1}, null]}), "p", value!([1])),
        (QUERY, value!({"p": [{}]}), "p", value!([0])),
        (QUERY, value!({"p": [{"x": 1, "y": 1}]}), "p", value!([0])),
        (
            QUERY,
            value!({"p": [{"x": 1, "tags": ["a", 1]}]}),
            "p",
            value!([0, "tags", 1]),
        ),
    ] {
        let response = execute(query, variables.clone()).await;
        assert_eq!(response.http_status(), 422, "{variables}");
        assert!(response.is_request_error());
        let err = &response.errors[0];
        assert_eq!(err.code, Some(ErrorCode::BadUserInput), "{err:?}");
        let extensions = err.extensions.as_ref().unwrap();
        assert_eq!(extensions.get("variable"), Some(&value!(name)));
        assert_eq!(extensions.get("path"), Some(&path), "{variables}");
    }
}

/// The type of the variable is one that takes `null`, and that of the argument is
/// not.
#[tokio::test]
pub async fn test_null_for_a_variable_with_a_default() {
    struct Query;

    #[Object]
    impl Query {
        async fn value(&self, n: i32) -> i32 {
            n
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription);
    let execute = |variables| {
        let request = Request::new("query($n: Int = 1) { value(n: $n) }");
        schema.execute(request.variables(Variables::from_value(variables)))
    };
    let data = execute(value!({})).await.into_result().unwrap().data;
    assert_eq!(data, value!({ "value": 1 }));
    let response = execute(value!({ "n": null })).await;
    assert!(response.is_request_error());
    assert_eq!(response.errors[0].code, Some(ErrorCode::BadUserInput));
}

/// The errors of the document go before those of the variables, and these before
/// those of what depends on them.
#[tokio::test]
pub async fn test_order_of_the_errors_of_variables() {
    struct Query;

    #[Object]
    impl Query {
        #[graphql(complexity = "n as usize * child_complexity")]
        async fn value(&self, n: i32) -> i32 {
            n
        }
    }

    for cached in [false, true] {
        let mut schema = Schema::build(Query, EmptyMutation, EmptySubscription).limit_depth(1);
        if cached {
            schema = schema.document_cache(NonZeroUsize::MIN);
        }
        let schema = schema.finish();
        let execute = |query: &str, variables| {
            let variables = Variables::from_value(variables);
            schema.execute(Request::new(query).variables(variables))
        };
        for (fields, variables, code, variable) in [
            (
                "value(n: $n) no",
                value!({"n": "a"}),
                Some(ErrorCode::ValidationFailed),
                None,
            ),
            // The second time, the document may be known.
            (
                "value(n: $n)",
                value!({}),
                Some(ErrorCode::BadUserInput),
                Some(value!("n")),
            ),
            (
                "value(n: $n)",
                value!({"n": "a"}),
                Some(ErrorCode::BadUserInput),
                Some(value!("n")),
            ),
            ("value(n: $n)", value!({"n": 1}), None, None),
            (
                "value(n: $n)",
                value!({"n": "a"}),
                Some(ErrorCode::BadUserInput),
                Some(value!("n")),
            ),
        ] {
            let query = format!("query($n: Int!) {{ {fields} }}");
            let response = execute(&query, variables).await;
            assert_eq!(response.errors.len(), usize::from(code.is_some()));
            let err = response.errors.first();
            assert_eq!(err.and_then(|err| err.code), code);
            let extensions = err.and_then(|err| err.extensions.as_ref());
            let sent = extensions.and_then(|extensions| extensions.get("variable"));
            assert_eq!(sent, variable.as_ref());
        }
    }
}
