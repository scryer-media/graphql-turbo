// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

#![cfg(feature = "resolvers")]
#![allow(clippy::uninlined_format_args)]
#![allow(clippy::diverging_sub_expression)]
#![allow(dead_code)]

use std::sync::Arc;

use futures_util::{Stream, StreamExt};
use graphql_turbo::*;

/// The error of a validator with a limit. A length is one in bytes.
fn limited(
    code: ErrorCode,
    actual: i32,
    limit: i32,
    message: &str,
    pos: Option<Pos>,
) -> ServerError {
    let mut facts = ErrorExtensionValues::default();
    facts.set("limit", limit);
    facts.set("actual", actual);
    if matches!(code, ErrorCode::ValueTooLong | ErrorCode::ValueTooShort) {
        facts.set("unit", "BYTES");
    }
    ServerError::coded(code, message, pos).with_extensions(facts)
}

#[tokio::test]
pub async fn test_all_validator() {
    struct Query;

    #[Object]
    #[allow(unreachable_code, unused_variables)]
    impl Query {
        async fn multiple_of(&self, #[graphql(validator(multiple_of = 10))] n: i32) -> i32 {
            todo!()
        }

        async fn maximum(&self, #[graphql(validator(maximum = 10))] n: i32) -> i32 {
            todo!()
        }

        async fn minimum(&self, #[graphql(validator(minimum = 10))] n: i32) -> i32 {
            todo!()
        }

        async fn max_length(&self, #[graphql(validator(max_length = 10))] n: String) -> i32 {
            todo!()
        }

        async fn min_length(&self, #[graphql(validator(min_length = 10))] n: String) -> i32 {
            todo!()
        }

        async fn max_items(&self, #[graphql(validator(max_items = 10))] n: Vec<String>) -> i32 {
            todo!()
        }

        async fn min_items(&self, #[graphql(validator(min_items = 10))] n: Vec<String>) -> i32 {
            todo!()
        }

        async fn chars_max_length(
            &self,
            #[graphql(validator(chars_max_length = 10))] n: String,
        ) -> i32 {
            todo!()
        }

        async fn chars_length(
            &self,
            #[graphql(validator(chars_min_length = 10))] n: String,
        ) -> i32 {
            todo!()
        }
    }
}

#[cfg(feature = "regex")]
#[tokio::test]
pub async fn test_regex_validator() {
    struct Query;

    #[Object]
    impl Query {
        async fn number(&self, #[graphql(validator(regex = "^[0-9]+$"))] n: String) -> String {
            n
        }

        async fn list_numbers(
            &self,
            #[graphql(validator(list, regex = "^[0-9]+$"))] n: Vec<String>,
        ) -> Vec<String> {
            n
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let data = schema
        .execute(r#"{ number(n: "12") listNumbers(n: ["1", "2"]) }"#)
        .await
        .into_result()
        .unwrap()
        .data;
    assert_eq!(data, value!({ "number": "12", "listNumbers": ["1", "2"] }));
    for query in [
        r#"{ number(n: "1a") }"#,
        r#"{ listNumbers(n: ["1", "a"]) }"#,
    ] {
        let errors = schema.execute(query).await.errors;
        assert!(
            errors[0]
                .message
                .contains(r#"value doesn't match expected format '^[0-9]+$'"#),
            "{errors:?}"
        );
    }
}

#[tokio::test]
pub async fn test_validator_on_object_field_args() {
    struct Query;

    #[Object]
    impl Query {
        async fn value(&self, #[graphql(validator(maximum = 10))] n: i32) -> i32 {
            n
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    assert_eq!(
        schema
            .execute("{ value(n: 5) }")
            .await
            .into_result()
            .unwrap()
            .data,
        value!({ "value": 5 })
    );

    assert_eq!(
        schema
            .execute("{ value(n: 11) }")
            .await
            .into_result()
            .unwrap_err(),
        vec![
            limited(
                ErrorCode::ValueTooLarge,
                11,
                10,
                r#"Failed to parse "Int": the value is 11, must be less than or equal to 10"#,
                Some(Pos {
                    line: 1,
                    column: 12
                })
            )
            .with_path(vec![PathSegment::Field("value".to_string())])
        ]
    );
}

#[tokio::test]
pub async fn test_validator_on_input_object_field() {
    #[derive(InputObject)]
    struct MyInput {
        #[graphql(validator(maximum = 10))]
        a: i32,
        #[graphql(validator(maximum = 10))]
        b: Option<i32>,
    }

    struct Query;

    #[Object]
    impl Query {
        async fn value(&self, input: MyInput) -> i32 {
            input.a + input.b.unwrap_or_default()
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    assert_eq!(
        schema
            .execute("{ value(input: {a: 5}) }")
            .await
            .into_result()
            .unwrap()
            .data,
        value!({ "value": 5 })
    );

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    assert_eq!(
        schema
            .execute("{ value(input: {a: 5, b: 7}) }")
            .await
            .into_result()
            .unwrap()
            .data,
        value!({ "value": 12 })
    );

    assert_eq!(
        schema
            .execute("{ value(input: {a: 11}) }")
            .await
            .into_result()
            .unwrap_err(),
        vec![limited(ErrorCode::ValueTooLarge, 11, 10, r#"Failed to parse "Int": the value is 11, must be less than or equal to 10 (occurred while parsing "MyInput")"#
                , Some(Pos {
                line: 1,
                column: 16
            })).with_extension("path", value!(["a"])).with_path(vec![PathSegment::Field("value".to_string())])]
    );

    assert_eq!(
        schema
            .execute("{ value(input: {a: 5, b: 20}) }")
            .await
            .into_result()
            .unwrap_err(),
        vec![limited(ErrorCode::ValueTooLarge, 20, 10, r#"Failed to parse "Int": the value is 20, must be less than or equal to 10 (occurred while parsing "MyInput")"#
                , Some(Pos {
                line: 1,
                column: 16
            })).with_extension("path", value!(["b"])).with_path(vec![PathSegment::Field("value".to_string())])]
    );
}

#[tokio::test]
pub async fn test_validator_on_complex_object_field_args() {
    #[derive(SimpleObject)]
    #[graphql(complex)]
    struct Query {
        a: i32,
    }

    #[ComplexObject]
    impl Query {
        async fn value(&self, #[graphql(validator(maximum = 10))] n: i32) -> i32 {
            n
        }
    }

    let schema = Schema::new(Query { a: 10 }, EmptyMutation, EmptySubscription).unwrap();
    assert_eq!(
        schema
            .execute("{ value(n: 5) }")
            .await
            .into_result()
            .unwrap()
            .data,
        value!({ "value": 5 })
    );

    assert_eq!(
        schema
            .execute("{ value(n: 11) }")
            .await
            .into_result()
            .unwrap_err(),
        vec![
            limited(
                ErrorCode::ValueTooLarge,
                11,
                10,
                r#"Failed to parse "Int": the value is 11, must be less than or equal to 10"#,
                Some(Pos {
                    line: 1,
                    column: 12
                })
            )
            .with_path(vec![PathSegment::Field("value".to_string())])
        ]
    );
}

#[tokio::test]
pub async fn test_validator_on_subscription_field_args() {
    struct Query;

    #[Object]
    impl Query {
        async fn value(&self) -> i32 {
            1
        }
    }

    struct Subscription;

    #[Subscription]
    impl Subscription {
        async fn value(
            &self,
            #[graphql(validator(maximum = 10))] n: i32,
        ) -> impl Stream<Item = i32> {
            futures_util::stream::iter(vec![n])
        }
    }

    let schema = Schema::new(Query, EmptyMutation, Subscription).unwrap();
    assert_eq!(
        schema
            .execute_stream("subscription { value(n: 5) }")
            .collect::<Vec<_>>()
            .await
            .remove(0)
            .into_result()
            .unwrap()
            .data,
        value!({ "value": 5 })
    );

    assert_eq!(
        schema
            .execute_stream("subscription { value(n: 11) }")
            .collect::<Vec<_>>()
            .await
            .remove(0)
            .into_result()
            .unwrap_err(),
        vec![
            limited(
                ErrorCode::ValueTooLarge,
                11,
                10,
                r#"Failed to parse "Int": the value is 11, must be less than or equal to 10"#,
                Some(Pos {
                    line: 1,
                    column: 25
                })
            )
            .with_path(vec![PathSegment::Field("value".to_string())])
        ]
    );
}

#[tokio::test]
pub async fn test_custom_validator() {
    struct MyValidator {
        expect: i32,
    }

    impl MyValidator {
        pub fn new(n: i32) -> Self {
            MyValidator { expect: n }
        }
    }

    impl CustomValidator<i32> for MyValidator {
        fn check(&self, value: &i32) -> Result<(), InputValueError<i32>> {
            if *value == self.expect {
                Ok(())
            } else {
                Err(InputValueError::custom(format!(
                    "expect 100, actual {}",
                    value
                )))
            }
        }
    }

    #[derive(InputObject)]
    struct MyInput {
        #[graphql(validator(custom = "MyValidator::new(100)"))]
        n: i32,
    }

    struct Query;

    #[Object]
    impl Query {
        async fn value(
            &self,
            #[graphql(validator(custom = "MyValidator::new(100)"))] n: i32,
        ) -> i32 {
            n
        }

        async fn input(&self, input: MyInput) -> i32 {
            input.n
        }

        async fn value2(
            &self,
            #[graphql(validator(list, custom = "MyValidator::new(100)"))] values: Vec<i32>,
        ) -> i32 {
            values.into_iter().sum()
        }

        async fn value3(
            &self,
            #[graphql(validator(list, custom = "MyValidator::new(100)"))] values: Option<Vec<i32>>,
        ) -> i32 {
            values.into_iter().flatten().sum()
        }
    }

    struct Subscription;

    #[Subscription]
    impl Subscription {
        async fn value(
            &self,
            #[graphql(validator(custom = "MyValidator::new(100)"))] n: i32,
        ) -> impl Stream<Item = i32> {
            futures_util::stream::iter(vec![n])
        }
    }

    let schema = Schema::new(Query, EmptyMutation, Subscription).unwrap();
    assert_eq!(
        schema
            .execute("{ value(n: 100) }")
            .await
            .into_result()
            .unwrap()
            .data,
        value!({ "value": 100 })
    );

    assert_eq!(
        schema
            .execute("{ value(n: 11) }")
            .await
            .into_result()
            .unwrap_err(),
        vec![
            ServerError::coded(
                ErrorCode::BadUserInput,
                r#"Failed to parse "Int": expect 100, actual 11"#,
                Some(Pos {
                    line: 1,
                    column: 12
                })
            )
            .with_path(vec![PathSegment::Field("value".to_string())])
        ]
    );

    assert_eq!(
        schema
            .execute("{ input(input: {n: 100} ) }")
            .await
            .into_result()
            .unwrap()
            .data,
        value!({ "input": 100 })
    );
    assert_eq!(
        schema
            .execute("{ input(input: {n: 11} ) }")
            .await
            .into_result()
            .unwrap_err(),
        vec![ServerError::coded(ErrorCode::BadUserInput, r#"Failed to parse "Int": expect 100, actual 11 (occurred while parsing "MyInput")"#
                    , Some(Pos {
                line: 1,
                column: 16
            })).with_extension("path", value!(["n"])).with_path(vec![PathSegment::Field("input".to_string())])]
    );

    assert_eq!(
        schema
            .execute_stream("subscription { value(n: 100 ) }")
            .next()
            .await
            .unwrap()
            .into_result()
            .unwrap()
            .data,
        value!({ "value": 100 })
    );

    assert_eq!(
        schema
            .execute_stream("subscription { value(n: 11 ) }")
            .next()
            .await
            .unwrap()
            .into_result()
            .unwrap_err(),
        vec![
            ServerError::coded(
                ErrorCode::BadUserInput,
                r#"Failed to parse "Int": expect 100, actual 11"#,
                Some(Pos {
                    line: 1,
                    column: 25
                })
            )
            .with_path(vec![PathSegment::Field("value".to_string())])
        ]
    );

    assert_eq!(
        schema
            .execute("{ value2(values: [77, 88] ) }")
            .await
            .into_result()
            .unwrap_err(),
        vec![
            ServerError::coded(
                ErrorCode::BadUserInput,
                r#"Failed to parse "Int": expect 100, actual 77"#,
                Some(Pos {
                    line: 1,
                    column: 18
                })
            )
            .with_extension("index", 0)
            .with_extension("path", value!([0]))
            .with_path(vec![PathSegment::Field("value2".to_string())])
        ]
    );

    assert_eq!(
        schema
            .execute("{ value3(values: [77, 88] ) }")
            .await
            .into_result()
            .unwrap_err(),
        vec![
            ServerError::coded(
                ErrorCode::BadUserInput,
                r#"Failed to parse "Int": expect 100, actual 77"#,
                Some(Pos {
                    line: 1,
                    column: 18
                })
            )
            .with_extension("index", 0)
            .with_extension("path", value!([0]))
            .with_path(vec![PathSegment::Field("value3".to_string())])
        ]
    );

    assert_eq!(
        schema
            .execute("{ value3(values: null ) }")
            .await
            .into_result()
            .unwrap()
            .data,
        value!({
            "value3": 0
        })
    );
}

#[tokio::test]
pub async fn test_custom_validator_with_fn() {
    fn check_100(value: &i32) -> Result<(), String> {
        if *value == 100 {
            Ok(())
        } else {
            Err(format!("expect 100, actual {}", value))
        }
    }

    struct Query;

    #[Object]
    impl Query {
        async fn value(&self, #[graphql(validator(custom = "check_100"))] n: i32) -> i32 {
            n
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    assert_eq!(
        schema
            .execute("{ value(n: 100) }")
            .await
            .into_result()
            .unwrap()
            .data,
        value!({ "value": 100 })
    );

    assert_eq!(
        schema
            .execute("{ value(n: 11) }")
            .await
            .into_result()
            .unwrap_err(),
        vec![
            ServerError::coded(
                ErrorCode::BadUserInput,
                r#"Failed to parse "Int": expect 100, actual 11"#,
                Some(Pos {
                    line: 1,
                    column: 12
                })
            )
            .with_path(vec![PathSegment::Field("value".to_string())])
        ]
    );
}

#[tokio::test]
pub async fn test_custom_validator_with_extensions() {
    struct MyValidator {
        expect: i32,
    }

    impl MyValidator {
        pub fn new(n: i32) -> Self {
            MyValidator { expect: n }
        }
    }

    impl CustomValidator<i32> for MyValidator {
        fn check(&self, value: &i32) -> Result<(), InputValueError<i32>> {
            if *value == self.expect {
                Ok(())
            } else {
                Err(
                    InputValueError::custom(format!("expect 100, actual {}", value))
                        .with_extension("code", 99),
                )
            }
        }
    }

    struct Query;

    #[Object]
    impl Query {
        async fn value(
            &self,
            #[graphql(validator(custom = "MyValidator::new(100)"))] n: i32,
        ) -> i32 {
            n
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    assert_eq!(
        schema
            .execute("{ value(n: 100) }")
            .await
            .into_result()
            .unwrap()
            .data,
        value!({ "value": 100 })
    );

    let mut error_extensions = ErrorExtensionValues::default();
    error_extensions.set("code", 99);
    assert_eq!(
        schema
            .execute("{ value(n: 11) }")
            .await
            .into_result()
            .unwrap_err(),
        vec![
            ServerError::coded(
                ErrorCode::BadUserInput,
                r#"Failed to parse "Int": expect 100, actual 11"#,
                Some(Pos {
                    line: 1,
                    column: 12
                })
            )
            .with_path(vec![PathSegment::Field("value".to_string())])
            .with_extensions(error_extensions)
        ]
    );
}

#[tokio::test]
pub async fn test_list_validator() {
    struct Query;

    #[Object]
    impl Query {
        async fn value(&self, #[graphql(validator(maximum = 3, list))] n: Vec<i32>) -> i32 {
            n.into_iter().sum()
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    assert_eq!(
        schema
            .execute("{ value(n: [1, 2, 3]) }")
            .await
            .into_result()
            .unwrap()
            .data,
        value!({ "value": 6 })
    );

    assert_eq!(
        schema
            .execute("{ value(n: [1, 2, 3, 4]) }")
            .await
            .into_result()
            .unwrap_err(),
        vec![
            limited(
                ErrorCode::ValueTooLarge,
                4,
                3,
                r#"Failed to parse "Int": the value is 4, must be less than or equal to 3"#,
                Some(Pos {
                    line: 1,
                    column: 12
                })
            )
            .with_extension("index", 3)
            .with_extension("path", value!([3]))
            .with_path(vec![PathSegment::Field("value".to_string())])
        ]
    );
}

#[tokio::test]
pub async fn test_validate_wrapper_types() {
    #[derive(NewType)]
    struct Size(i32);

    struct Query;

    #[Object]
    impl Query {
        async fn a(&self, #[graphql(validator(maximum = 10))] n: Option<i32>) -> i32 {
            n.unwrap_or_default()
        }

        async fn b(&self, #[graphql(validator(maximum = 10))] n: Option<Option<i32>>) -> i32 {
            n.unwrap_or_default().unwrap_or_default()
        }

        async fn c(&self, #[graphql(validator(maximum = 10))] n: MaybeUndefined<i32>) -> i32 {
            n.take().unwrap_or_default()
        }

        async fn d(&self, #[graphql(validator(maximum = 10))] n: Box<i32>) -> i32 {
            *n
        }

        async fn e(&self, #[graphql(validator(maximum = 10))] n: Arc<i32>) -> i32 {
            *n
        }

        async fn f(&self, #[graphql(validator(maximum = 10))] n: Json<i32>) -> i32 {
            n.0
        }

        async fn g(&self, #[graphql(validator(maximum = 10))] n: Option<Json<i32>>) -> i32 {
            n.map(|n| n.0).unwrap_or_default()
        }

        async fn h(&self, #[graphql(validator(maximum = 10))] n: Size) -> i32 {
            n.0
        }

        async fn i(&self, #[graphql(validator(list, maximum = 10))] n: Vec<i32>) -> i32 {
            n.into_iter().sum()
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();

    let successes = [
        ("{ a(n: 5) }", value!({ "a": 5 })),
        ("{ a }", value!({ "a": 0 })),
        ("{ b(n: 5) }", value!({ "b": 5 })),
        ("{ b }", value!({ "b": 0 })),
        ("{ c(n: 5) }", value!({ "c": 5 })),
        ("{ c(n: null) }", value!({ "c": 0 })),
        ("{ c }", value!({ "c": 0 })),
        ("{ d(n: 5) }", value!({ "d": 5 })),
        ("{ e(n: 5) }", value!({ "e": 5 })),
        ("{ f(n: 5) }", value!({ "f": 5 })),
        ("{ g(n: 5) }", value!({ "g": 5 })),
        ("{ g }", value!({ "g": 0 })),
        ("{ h(n: 5) }", value!({ "h": 5 })),
        ("{ i(n: [1, 2, 3]) }", value!({ "i": 6 })),
    ];

    for (query, res) in successes {
        assert_eq!(schema.execute(query).await.into_result().unwrap().data, res);
    }

    assert_eq!(
        schema
            .execute("{ a(n:20) }")
            .await
            .into_result()
            .unwrap_err(),
        vec![
            limited(
                ErrorCode::ValueTooLarge,
                20,
                10,
                r#"Failed to parse "Int": the value is 20, must be less than or equal to 10"#,
                Some(Pos { line: 1, column: 7 })
            )
            .with_path(vec![PathSegment::Field("a".to_string())])
        ]
    );

    assert_eq!(
        schema
            .execute("{ b(n:20) }")
            .await
            .into_result()
            .unwrap_err(),
        vec![
            limited(
                ErrorCode::ValueTooLarge,
                20,
                10,
                r#"Failed to parse "Int": the value is 20, must be less than or equal to 10"#,
                Some(Pos { line: 1, column: 7 })
            )
            .with_path(vec![PathSegment::Field("b".to_string())])
        ]
    );

    assert_eq!(
        schema
            .execute("{ f(n:20) }")
            .await
            .into_result()
            .unwrap_err(),
        vec![
            limited(
                ErrorCode::ValueTooLarge,
                20,
                10,
                r#"Failed to parse "Int": the value is 20, must be less than or equal to 10"#,
                Some(Pos { line: 1, column: 7 })
            )
            .with_path(vec![PathSegment::Field("f".to_string())])
        ]
    );
}

#[tokio::test]
pub async fn test_list_both_max_items_and_max_length() {
    struct Query;

    #[Object]
    impl Query {
        async fn value(
            &self,
            #[graphql(validator(list, max_length = 3, max_items = 2))] values: Vec<String>,
        ) -> String {
            values.into_iter().collect()
        }

        async fn value2(
            &self,
            #[graphql(validator(list, max_length = 3, max_items = 2))] values: Option<Vec<String>>,
        ) -> String {
            values.into_iter().flatten().collect()
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    assert_eq!(
        schema
            .execute(r#"{ value(values: ["a", "b", "cdef"])}"#)
            .await
            .into_result()
            .unwrap_err(),
        vec![limited(ErrorCode::TooManyItems, 3, 2, r#"Failed to parse "[String!]": the value length is 3, must be less than or equal to 2"#, Some(Pos { column: 17, line: 1})).with_path(vec![PathSegment::Field("value".to_string())])]
    );

    assert_eq!(
        schema
            .execute(r#"{ value(values: ["a", "cdef"])}"#)
            .await
            .into_result()
            .unwrap_err(),
        vec![limited(ErrorCode::ValueTooLong, 4, 3, r#"Failed to parse "String": the string length is 4, must be less than or equal to 3"#, Some(Pos { column: 17, line: 1})).with_extension("index", 1).with_extension("path", value!([1])).with_path(vec![PathSegment::Field("value".to_string())])]
    );

    assert_eq!(
        schema
            .execute(r#"{ value(values: ["a", "b"])}"#)
            .await
            .into_result()
            .unwrap()
            .data,
        value!({
            "value": "ab"
        })
    );

    assert_eq!(
        schema
            .execute(r#"{ value2(values: ["a", "b", "cdef"])}"#)
            .await
            .into_result()
            .unwrap_err(),
        vec![limited(ErrorCode::TooManyItems, 3, 2, r#"Failed to parse "[String!]": the value length is 3, must be less than or equal to 2"#, Some(Pos { column: 18, line: 1})).with_path(vec![PathSegment::Field("value2".to_string())])]
    );

    assert_eq!(
        schema
            .execute(r#"{ value2(values: ["a", "cdef"])}"#)
            .await
            .into_result()
            .unwrap_err(),
        vec![limited(ErrorCode::ValueTooLong, 4, 3, r#"Failed to parse "String": the string length is 4, must be less than or equal to 3"#, Some(Pos { column: 18, line: 1})).with_extension("index", 1).with_extension("path", value!([1])).with_path(vec![PathSegment::Field("value2".to_string())])]
    );

    assert_eq!(
        schema
            .execute(r#"{ value2(values: ["a", "b", "cdef"])}"#)
            .await
            .into_result()
            .unwrap_err(),
        vec![limited(ErrorCode::TooManyItems, 3, 2, r#"Failed to parse "[String!]": the value length is 3, must be less than or equal to 2"#, Some(Pos { column: 18, line: 1})).with_path(vec![PathSegment::Field("value2".to_string())])]
    );

    assert_eq!(
        schema
            .execute(r#"{ value2(values: null)}"#)
            .await
            .into_result()
            .unwrap()
            .data,
        value!({
            "value2": ""
        })
    );
}

#[tokio::test]
pub async fn test_issue_1164() {
    struct PasswordValidator;

    impl CustomValidator<String> for PasswordValidator {
        /// Check if `value` only contains allowed chars
        fn check(&self, value: &String) -> Result<(), InputValueError<String>> {
            let allowed_chars = ['1', '2', '3', '4', '5', '6'];

            if value
                .chars()
                .all(|c| allowed_chars.contains(&c.to_ascii_lowercase()))
            {
                Ok(())
            } else {
                Err(InputValueError::custom(format!(
                    "illegal char in password: `{}`",
                    value
                )))
            }
        }
    }

    struct Query;

    #[Object]
    impl Query {
        async fn a(
            &self,
            #[graphql(validator(min_length = 6, max_length = 16, custom = "PasswordValidator"))]
            value: String,
        ) -> String {
            value
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();

    assert_eq!(
        schema
            .execute(r#"{ a(value: "123456")}"#)
            .await
            .into_result()
            .unwrap()
            .data,
        value!({
            "a": "123456"
        })
    );

    assert_eq!(
        schema
            .execute(r#"{ a(value: "123") }"#)
            .await
            .into_result()
            .unwrap_err(),
        vec![limited(ErrorCode::ValueTooShort, 3, 6, r#"Failed to parse "String": the string length is 3, must be greater than or equal to 6"#, Some(Pos { column: 12, line: 1})).with_path(vec![PathSegment::Field("a".to_string())])]
    );

    assert_eq!(
        schema
            .execute(r#"{ a(value: "123123123123123123") }"#)
            .await
            .into_result()
            .unwrap_err(),
        vec![limited(ErrorCode::ValueTooLong, 18, 16, r#"Failed to parse "String": the string length is 18, must be less than or equal to 16"#, Some(Pos { column: 12, line: 1})).with_path(vec![PathSegment::Field("a".to_string())])]
    );

    assert_eq!(
        schema
            .execute(r#"{ a(value: "abcdef") }"#)
            .await
            .into_result()
            .unwrap_err(),
        vec![
            ServerError::coded(
                ErrorCode::BadUserInput,
                r#"Failed to parse "String": illegal char in password: `abcdef`"#,
                Some(Pos {
                    column: 12,
                    line: 1
                })
            )
            .with_path(vec![PathSegment::Field("a".to_string())])
        ]
    );
}

/// The extensions of the first error.
async fn facts<Q: ObjectType + 'static>(
    schema: &Schema<Q, EmptyMutation, EmptySubscription>,
    query: &str,
) -> Value {
    let errors = schema.execute(query).await.errors;
    assert_eq!(errors.len(), 1, "{query}: {errors:?}");
    let error = to_value(&errors[0]).unwrap();
    let Value::Object(mut error) = error else {
        panic!("an error is an object");
    };
    error.swap_remove("extensions").unwrap_or_default()
}

#[tokio::test]
pub async fn errors_have_a_code_the_limit_and_the_actual_value() {
    struct Query;

    #[Object]
    impl Query {
        async fn number(
            &self,
            #[graphql(validator(minimum = -5, maximum = 10))] n: Option<i64>,
            #[graphql(validator(maximum = 1))] float: Option<f64>,
            #[graphql(validator(multiple_of = 3))] three: Option<i32>,
        ) -> bool {
            n.is_some() || float.is_some() || three.is_some()
        }

        async fn text(
            &self,
            #[graphql(validator(min_length = 2, max_length = 4))] bytes: Option<String>,
            #[graphql(validator(chars_min_length = 2, chars_max_length = 4))] chars: Option<String>,
        ) -> bool {
            bytes.is_some() || chars.is_some()
        }

        async fn list(
            &self,
            #[graphql(validator(min_items = 1, max_items = 2, list, maximum = 9))] items: Vec<i32>,
        ) -> bool {
            items.is_empty()
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    for (query, expected) in [
        (
            "{ number(n: 11) }",
            value!({ "limit": 10, "actual": 11, "code": "VALUE_TOO_LARGE" }),
        ),
        (
            "{ number(n: -6) }",
            value!({ "limit": -5, "actual": -6, "code": "VALUE_TOO_SMALL" }),
        ),
        (
            "{ number(float: 1.5) }",
            value!({ "limit": 1, "actual": 1.5, "code": "VALUE_TOO_LARGE" }),
        ),
        (
            "{ number(three: 4) }",
            value!({ "limit": 3, "actual": 4, "code": "VALUE_NOT_MULTIPLE" }),
        ),
        (
            "{ text(bytes: \"ééé\") }",
            value!({ "limit": 4, "actual": 6, "unit": "BYTES", "code": "VALUE_TOO_LONG" }),
        ),
        (
            "{ text(bytes: \"a\") }",
            value!({ "limit": 2, "actual": 1, "unit": "BYTES", "code": "VALUE_TOO_SHORT" }),
        ),
        (
            "{ text(chars: \"ééééé\") }",
            value!({ "limit": 4, "actual": 5, "unit": "CHARACTERS", "code": "VALUE_TOO_LONG" }),
        ),
        (
            "{ text(chars: \"é\") }",
            value!({ "limit": 2, "actual": 1, "unit": "CHARACTERS", "code": "VALUE_TOO_SHORT" }),
        ),
        (
            "{ list(items: [1, 2, 3]) }",
            value!({ "limit": 2, "actual": 3, "code": "TOO_MANY_ITEMS" }),
        ),
        (
            "{ list(items: []) }",
            value!({ "limit": 1, "actual": 0, "code": "TOO_FEW_ITEMS" }),
        ),
        (
            "{ list(items: [1, 10]) }",
            value!({ "limit": 9, "actual": 10, "index": 1, "path": [1], "code": "VALUE_TOO_LARGE" }),
        ),
    ] {
        assert_eq!(facts(&schema, query).await, expected, "{query}");
    }
    for query in [
        "{ number(n: 10, float: 1, three: 3) }",
        "{ number(n: -5) }",
        "{ text(bytes: \"éé\", chars: \"éééé\") }",
        "{ list(items: [1, 9]) }",
    ] {
        assert_eq!(schema.execute(query).await.errors, [], "{query}");
    }
}

/// The arguments of a resolver for an entity come from a `representations`.
#[tokio::test]
pub async fn arguments_of_an_entity_are_checked() {
    fn trim(text: &mut String) {
        *text = text.trim().to_owned();
    }

    #[derive(SimpleObject)]
    struct User {
        id: String,
    }

    struct Query;

    #[Object]
    impl Query {
        #[graphql(entity)]
        async fn find_user(
            &self,
            #[graphql(validator(max_length = 3), process_with = "trim")] id: String,
        ) -> User {
            User { id }
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let query = |id: &str| {
        format!(
            r#"{{ _entities(representations: [{{ __typename: "User", id: "{id}" }}]) {{ ... on User {{ id }} }} }}"#
        )
    };
    let data = schema.execute(query(" abc ")).await.into_result().unwrap();
    assert_eq!(data.data, value!({ "_entities": [{ "id": "abc" }] }));
    assert_eq!(
        facts(&schema, &query("abcd")).await,
        value!({ "limit": 3, "actual": 4, "unit": "BYTES", "code": "VALUE_TOO_LONG" })
    );
}

/// An `f32` is not the number that it was made of, and neither is its limit.
#[tokio::test]
pub async fn a_limit_of_an_f32_is_one_of_its_values() {
    struct Query;

    #[Object]
    impl Query {
        async fn single(&self, #[graphql(validator(minimum = 0.1, maximum = 0.7))] x: f32) -> bool {
            x > 0.0
        }

        async fn step(&self, #[graphql(validator(multiple_of = 0.1))] x: f32) -> bool {
            x > 0.0
        }

        async fn any(&self, x: f32) -> bool {
            x.is_finite()
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    for (query, is_valid) in [
        ("{ single(x: 0.1) }", true),
        ("{ single(x: 0.7) }", true),
        ("{ single(x: 0.09) }", false),
        ("{ single(x: 0.71) }", false),
        ("{ step(x: 0.1) }", true),
        ("{ any(x: 3.4e38) }", true),
        ("{ any(x: 1e39) }", false),
        ("{ any(x: -1e300) }", false),
    ] {
        let errors = schema.execute(query).await.errors;
        assert_eq!(errors.is_empty(), is_valid, "{query}: {errors:?}");
        if let [error] = &*errors {
            assert_ne!(error.code, Some(ErrorCode::InternalServerError), "{query}");
        }
    }
}

#[cfg(feature = "regex")]
mod patterns {
    use graphql_turbo::{registry::SchemaError, validators::PatternErrorKind};

    use super::*;

    #[tokio::test]
    async fn a_part_of_the_value_is_enough_and_the_error_has_the_pattern() {
        #[derive(InputObject)]
        struct Input {
            #[graphql(validator(regex = "[0-9]+"))]
            digits: String,
        }

        struct Query;

        #[Object]
        impl Query {
            async fn input(&self, input: Input) -> String {
                input.digits
            }
        }

        let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
        let query = r#"{ input(input: { digits: "abc123xyz" }) }"#;
        assert_eq!(schema.execute(query).await.errors, []);
        assert_eq!(
            facts(&schema, r#"{ input(input: { digits: "abc" }) }"#).await,
            value!({ "pattern": "[0-9]+", "path": ["digits"], "code": "VALUE_PATTERN_MISMATCH" })
        );
    }

    /// Where the pattern is, and at which byte it is wrong.
    fn refused<Q: ObjectType + 'static, S: SubscriptionType + 'static>(
        query: Q,
        subscription: S,
    ) -> (String, String, Option<usize>) {
        match Schema::new(query, EmptyMutation, subscription).map(drop) {
            Err(SchemaError::InvalidPattern { at, pattern, error }) => {
                assert_eq!(error.kind, PatternErrorKind::Syntax);
                (at, pattern, error.offset)
            }
            other => panic!("the pattern is not valid: {other:?}"),
        }
    }

    #[test]
    fn a_wrong_one_is_an_error_of_the_schema() {
        #[derive(InputObject)]
        struct Input {
            #[graphql(validator(regex = "ab["))]
            text: String,
        }

        // It has no static table.
        #[derive(InputObject)]
        struct Generic<T: InputType> {
            #[graphql(validator(regex = "a)"))]
            text: String,
            other: T,
        }

        #[derive(OneofObject)]
        enum Either {
            #[graphql(validator(regex = "a{2,1}"))]
            Text(String),
            Number(i32),
        }

        struct Plain;

        #[Object]
        impl Plain {
            async fn field(&self) -> bool {
                true
            }
        }

        struct OfArgument;

        #[Object]
        impl OfArgument {
            async fn field(&self, #[graphql(validator(regex = "("))] text: String) -> String {
                text
            }
        }

        struct OfList;

        #[Object]
        impl OfList {
            async fn field(
                &self,
                #[graphql(validator(list, regex = "x("))] texts: Vec<String>,
            ) -> usize {
                texts.len()
            }
        }

        struct OfInput;

        #[Object]
        impl OfInput {
            async fn field(&self, input: Input) -> String {
                input.text
            }
        }

        struct OfGeneric;

        #[Object]
        impl OfGeneric {
            async fn field(&self, input: Generic<i32>) -> String {
                input.text
            }
        }

        struct OfEither;

        #[Object]
        impl OfEither {
            async fn field(&self, input: Either) -> bool {
                matches!(input, Either::Text(_))
            }
        }

        struct Updates;

        #[Subscription]
        impl Updates {
            async fn field(
                &self,
                #[graphql(validator(regex = "+"))] text: String,
            ) -> impl Stream<Item = String> {
                futures_util::stream::iter(vec![text])
            }
        }

        let error = |at: &str, pattern: &str, offset| (at.to_owned(), pattern.to_owned(), offset);
        let none = EmptySubscription;
        assert_eq!(
            refused(OfArgument, none),
            error("OfArgument.field(text:)", "(", Some(0))
        );
        assert_eq!(
            refused(OfList, none),
            error("OfList.field(texts:)", "x(", Some(1))
        );
        assert_eq!(refused(OfInput, none), error("Input.text", "ab[", Some(2)));
        assert_eq!(refused(OfGeneric, none).1, "a)");
        assert_eq!(
            refused(OfEither, none),
            error("Either.text", "a{2,1}", Some(1))
        );
        assert_eq!(
            refused(Plain, Updates),
            error("Updates.field(text:)", "+", Some(0))
        );

        #[derive(SimpleObject)]
        struct User {
            id: String,
        }

        struct OfEntity;

        #[Object]
        impl OfEntity {
            #[graphql(entity)]
            async fn find_user(&self, #[graphql(validator(regex = "a("))] id: String) -> User {
                User { id }
            }
        }

        assert_eq!(
            refused(OfEntity, none),
            error("User: find_user(id:)", "a(", Some(1))
        );

        #[derive(SimpleObject)]
        #[graphql(complex)]
        struct OfComplex {
            id: i32,
        }

        #[ComplexObject]
        impl OfComplex {
            async fn field(&self, #[graphql(validator(regex = "b("))] text: String) -> String {
                text
            }
        }

        assert_eq!(
            refused(OfComplex { id: 1 }, none),
            error("OfComplex.field(text:)", "b(", Some(1))
        );

        #[derive(InputObject)]
        struct Outer {
            #[graphql(flatten)]
            input: Input,
        }

        struct OfFlattened;

        #[Object]
        impl OfFlattened {
            async fn field(&self, outer: Outer) -> String {
                outer.input.text
            }
        }

        assert_eq!(
            refused(OfFlattened, none),
            error("Outer.text", "ab[", Some(2))
        );

        struct Nothing;

        impl CustomDirective for Nothing {}

        #[Directive(location = "Field")]
        fn checked(#[graphql(validator(regex = "c("))] text: String) -> impl CustomDirective {
            let _ = text;
            Nothing
        }

        let schema = Schema::build(Plain, EmptyMutation, none).directive(checked);
        match schema.finish().map(drop) {
            Err(SchemaError::InvalidPattern { at, pattern, .. }) => {
                assert_eq!((&*at, &*pattern), ("@checked(text:)", "c("));
            }
            other => panic!("the pattern is not valid: {other:?}"),
        }

        let message = Schema::new(OfArgument, EmptyMutation, none)
            .map(drop)
            .unwrap_err()
            .to_string();
        assert_eq!(
            message,
            r#"The pattern '(' of "OfArgument.field(text:)" is not valid at byte 0: unclosed group"#
        );
    }
}

/// The message and the extensions of the only error of a query.
async fn refusal<Q: ObjectType + 'static>(
    schema: &Schema<Q, EmptyMutation, EmptySubscription>,
    request: impl Into<Request>,
) -> (String, Value) {
    let mut errors = schema.execute(request.into()).await.errors;
    assert_eq!(errors.len(), 1, "{errors:?}");
    let err = errors.remove(0);
    let extensions = err.sent_extensions();
    let extensions = extensions
        .iter()
        .map(|(name, value)| (Name::new(name), value.clone()));
    (err.message.clone(), Value::Object(extensions.collect()))
}

mod secrets {
    use super::*;

    #[derive(InputObject)]
    struct Login {
        name: String,
        #[graphql(secret, validator(max_length = 4))]
        password: String,
        #[graphql(secret, default = 1234, validator(maximum = 9999))]
        pin: i32,
    }

    /// Nothing in it is marked.
    #[derive(InputObject)]
    struct Card {
        #[graphql(validator(maximum = 9999))]
        pin: i32,
        #[graphql(validator(list, minimum = 5))]
        digits: Option<Vec<i32>>,
        at: Option<DateTime>,
    }

    #[derive(OneofObject)]
    enum Proof {
        #[graphql(secret, validator(maximum = 9999))]
        Pin(i32),
        #[graphql(validator(maximum = 9999))]
        Year(i32),
    }

    #[derive(Enum, Copy, Clone, PartialEq, Eq)]
    enum Color {
        Red,
    }

    struct Query;

    #[Object]
    impl Query {
        #[allow(clippy::too_many_arguments, unused_variables)]
        async fn check(
            &self,
            #[graphql(secret, validator(minimum = 5, maximum = 10))] number: Option<i32>,
            #[graphql(secret, validator(multiple_of = 3))] multiple: Option<i32>,
            #[graphql(secret, validator(min_length = 5, max_length = 10))] bytes: Option<String>,
            #[graphql(secret, validator(chars_min_length = 5, chars_max_length = 10))]
            chars: Option<String>,
            #[graphql(secret, validator(min_items = 1, max_items = 2, list, maximum = 10))]
            items: Option<Vec<i32>>,
            #[graphql(secret, default = 7, validator(maximum = 10))] with_default: i32,
            login: Option<Login>,
            #[graphql(secret)] card: Option<Card>,
            proof: Option<Proof>,
            #[graphql(secret)] day: Option<Date>,
            #[graphql(secret)] color: Option<Color>,
        ) -> bool {
            true
        }

        async fn open(&self, #[allow(unused_variables)] day: Option<Date>) -> bool {
            true
        }

        async fn alone(&self, #[graphql(secret)] card: Option<Card>) -> bool {
            card.is_some()
        }
    }

    /// Here the fields of an object are secret, and not the argument. What is wrong
    /// is found before the object is read.
    #[tokio::test]
    async fn an_invalid_value_of_a_field_is_not_in_the_error() {
        #[derive(InputObject)]
        #[allow(dead_code)]
        struct Person {
            #[graphql(secret)]
            born: Option<Date>,
            #[graphql(secret)]
            color: Option<Color>,
            seen: Option<Date>,
        }

        struct Query;

        #[Object]
        impl Query {
            async fn add(&self, #[allow(unused_variables)] person: Person) -> bool {
                true
            }
        }

        let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
        for (field, is_secret) in [("born", true), ("color", true), ("seen", false)] {
            let word = if field == "color" { "PINK" } else { "\"PINK\"" };
            let literal = Request::new(format!("{{ add(person: {{ {field}: {word} }}) }}"));
            let variable = Request::new("query($person: Person!) { add(person: $person) }")
                .variables(Variables::from_value(
                    value!({ "person": { (field): "PINK" } }),
                ));
            for request in [literal, variable] {
                let errors = schema.execute(request).await.errors;
                let message = &errors.first().expect("an error").message;
                assert_eq!(message.contains("PINK"), !is_secret, "{message}");
                assert_eq!(message.contains("<secret>"), is_secret, "{message}");
            }
        }
    }

    #[tokio::test]
    async fn the_value_is_not_in_the_error() {
        let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
        let int = |code: &str, limit: i32| value!({ "code": code, "limit": limit });
        let text = |code: &str, limit: i32, unit: &str| value!({ "code": code, "limit": limit, "unit": unit });
        let most = r#"Failed to parse "Int": the value is <secret>, must be less than or equal to"#;
        for (argument, message, extensions) in [
            ("number: 4321", format!("{most} 10"), int("VALUE_TOO_LARGE", 10)),
            (
                "number: -4321",
                r#"Failed to parse "Int": the value is <secret>, must be greater than or equal to 5"#
                    .to_string(),
                int("VALUE_TOO_SMALL", 5),
            ),
            (
                "multiple: 4321",
                r#"Failed to parse "Int": the value is <secret>, must be a multiple of 3"#.to_string(),
                int("VALUE_NOT_MULTIPLE", 3),
            ),
            (
                r#"bytes: "4321""#,
                r#"Failed to parse "String": the string length is <secret>, must be greater than or equal to 5"#
                    .to_string(),
                text("VALUE_TOO_SHORT", 5, "BYTES"),
            ),
            (
                r#"bytes: "43214321432""#,
                r#"Failed to parse "String": the string length is <secret>, must be less than or equal to 10"#
                    .to_string(),
                text("VALUE_TOO_LONG", 10, "BYTES"),
            ),
            (
                r#"chars: "4321""#,
                r#"Failed to parse "String": the chars length is <secret>, must be greater than or equal to 5"#
                    .to_string(),
                text("VALUE_TOO_SHORT", 5, "CHARACTERS"),
            ),
            (
                r#"chars: "43214321432""#,
                r#"Failed to parse "String": the chars length is <secret>, must be less than or equal to 10"#
                    .to_string(),
                text("VALUE_TOO_LONG", 10, "CHARACTERS"),
            ),
            (
                "items: []",
                r#"Failed to parse "[Int!]": the value length is <secret>, must be greater than or equal to 1"#
                    .to_string(),
                int("TOO_FEW_ITEMS", 1),
            ),
            (
                "items: [1, 2, 3]",
                r#"Failed to parse "[Int!]": the value length is <secret>, must be less than or equal to 2"#
                    .to_string(),
                int("TOO_MANY_ITEMS", 2),
            ),
            (
                "items: [1, 4321]",
                format!("{most} 10"),
                value!({ "code": "VALUE_TOO_LARGE", "limit": 10, "index": 1, "path": [1] }),
            ),
            ("withDefault: 4321", format!("{most} 10"), int("VALUE_TOO_LARGE", 10)),
            (
                r#"login: { name: "n", password: "43214" }"#,
                r#"Failed to parse "String": the string length is <secret>, must be less than or equal to 4 (occurred while parsing "Login")"#
                    .to_string(),
                value!({ "code": "VALUE_TOO_LONG", "limit": 4, "unit": "BYTES", "path": ["password"] }),
            ),
            (
                r#"login: { name: "n", password: "x", pin: 43214 }"#,
                format!("{most} 9999 (occurred while parsing \"Login\")"),
                value!({ "code": "VALUE_TOO_LARGE", "limit": 9999, "path": ["pin"] }),
            ),
            (
                "card: { pin: 43214 }",
                format!("{most} 9999 (occurred while parsing \"Card\")"),
                value!({ "code": "VALUE_TOO_LARGE", "limit": 9999, "path": ["pin"] }),
            ),
            (
                "card: { pin: 1, digits: [5, 6, 1] }",
                r#"Failed to parse "Int": the value is <secret>, must be greater than or equal to 5 (occurred while parsing "Card")"#
                    .to_string(),
                value!({ "code": "VALUE_TOO_SMALL", "limit": 5, "index": 2, "path": ["digits", 2] }),
            ),
            (
                "proof: { pin: 43214 }",
                format!("{most} 9999 (occurred while parsing \"Proof\")"),
                value!({ "code": "VALUE_TOO_LARGE", "limit": 9999, "path": ["pin"] }),
            ),
            (
                r#"day: "4321""#,
                r#"Invalid value for argument "day", expected type "Date": no YYYY-MM-DD in <secret>, expected a date such as 2024-02-29"#
                    .to_string(),
                value!({ "code": "BAD_USER_INPUT" }),
            ),
            (
                "color: X4321",
                r#"Invalid value for argument "color", enumeration type "Color" does not contain the value "<secret>""#
                    .to_string(),
                value!({ "code": "BAD_USER_INPUT" }),
            ),
            (
                r#"card: { pin: 1, at: "4321" }"#,
                r#"Invalid value for argument "card.at", expected type "DateTime": no YYYY-MM-DDThh:mm:ss at the start in <secret>, expected a date and time with an offset from UTC, such as 2024-02-29T12:30:00Z"#
                    .to_string(),
                value!({ "code": "BAD_USER_INPUT" }),
            ),
            (
                "proof: { year: 43214 }",
                r#"Failed to parse "Int": the value is 43214, must be less than or equal to 9999 (occurred while parsing "Proof")"#
                    .to_string(),
                value!({
                    "code": "VALUE_TOO_LARGE", "limit": 9999, "actual": 43214, "path": ["year"]
                }),
            ),
        ] {
            let found = refusal(&schema, format!("{{ check({argument}) }}")).await;
            assert_eq!(found, (message, extensions), "{argument}");
        }

        // The only argument of a field.
        let (message, _) = refusal(&schema, "{ alone(card: { pin: 43214 }) }".to_string()).await;
        assert_eq!(
            message,
            format!("{most} 9999 (occurred while parsing \"Card\")")
        );
    }

    #[tokio::test]
    async fn nor_in_a_representation_of_an_entity() {
        #[derive(SimpleObject)]
        struct User {
            pin: i32,
        }

        struct OfEntity;

        #[Object]
        impl OfEntity {
            #[graphql(entity)]
            async fn find_user(
                &self,
                #[graphql(secret, validator(maximum = 9999))] pin: i32,
            ) -> User {
                User { pin }
            }
        }

        let schema = Schema::new(OfEntity, EmptyMutation, EmptySubscription).unwrap();
        for pin in ["43214", r#""43214""#] {
            let query = format!(
                r#"{{ _entities(representations: [{{ __typename: "User", pin: {pin} }}]) {{ ... on User {{ pin }} }} }}"#
            );
            let response = schema.execute(query).await;
            assert_eq!(response.errors.len(), 1);
            let answer = serde_json::to_string(&response).unwrap();
            assert!(!answer.contains("43214"), "{answer}");
        }
    }

    #[tokio::test]
    async fn nor_if_it_is_that_of_a_variable() {
        let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
        let day = value!({ "day": "4321" });
        for (query, variables, is_secret) in [
            ("query ($day: Date) { check(day: $day) }", day.clone(), true),
            (
                "query ($day: Date) { ...F } fragment F on Query { check(day: $day) }",
                day.clone(),
                true,
            ),
            (
                "query ($day: Date) { open(day: $day) check(day: $day) }",
                day.clone(),
                true,
            ),
            ("query ($day: Date) { open(day: $day) }", day, false),
            (
                "query ($card: Card) { check(card: $card) }",
                value!({ "card": { "pin": 1, "at": "4321" } }),
                true,
            ),
        ] {
            let request = Request::new(query).variables(Variables::from_value(variables));
            let (message, extensions) = refusal(&schema, request).await;
            assert_eq!(message.contains("<secret>"), is_secret, "{message}");
            assert_eq!(message.contains("4321"), !is_secret, "{message}");
            assert!(!extensions.to_string().contains("4321"), "{extensions}");
        }
    }

    #[Directive(location = "Field")]
    fn pinned(
        #[graphql(secret, validator(maximum = 9999))] pin: i32,
        #[graphql(validator(maximum = 9999))] year: Option<i32>,
    ) -> impl CustomDirective {
        let _ = (pin, year);
        Nothing
    }

    struct Nothing;

    impl CustomDirective for Nothing {}

    #[tokio::test]
    async fn nor_for_a_directive() {
        let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
            .directive(pinned)
            .finish()
            .unwrap();
        let (message, extensions) = refusal(&schema, "{ check @pinned(pin: 43214) }").await;
        assert!(!message.contains("43214"), "{message}");
        assert_eq!(
            extensions,
            value!({ "code": "VALUE_TOO_LARGE", "limit": 9999 })
        );
        let (message, _) = refusal(&schema, "{ check @pinned(pin: 1, year: 43214) }").await;
        assert!(message.contains("43214"), "{message}");
    }
}

mod items {
    use std::collections::{BTreeSet, HashSet};

    use super::*;

    #[derive(InputObject)]
    struct Row {
        #[graphql(validator(list, max_length = 2))]
        cells: Vec<String>,
        rows: Option<Vec<Row>>,
    }

    fn short(row: &Vec<String>) -> Result<(), String> {
        if row.len() > 1 {
            return Err("long".to_string());
        }
        Ok(())
    }

    struct Query;

    #[Object]
    impl Query {
        #[allow(unused_variables)]
        async fn check(
            &self,
            #[graphql(validator(list, maximum = 5))] numbers: Option<Vec<i32>>,
            #[graphql(validator(list, maximum = 5))] holes: Option<[Option<i32>; 3]>,
            #[graphql(validator(list, custom = "short"))] table: Option<Vec<Vec<String>>>,
            rows: Option<Vec<Row>>,
            #[graphql(validator(list, maximum = 5))] sorted: Option<BTreeSet<i32>>,
            #[graphql(validator(list, maximum = 5))] hashed: Option<HashSet<i32>>,
        ) -> bool {
            true
        }
    }

    #[tokio::test]
    async fn an_error_says_which_item() {
        let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
        for (argument, index, path) in [
            ("numbers: [1, 2, 6, 7]", Some(2), Some(value!([2]))),
            ("numbers: 6", Some(0), Some(value!([0]))),
            ("holes: [null, 1, 6]", Some(2), Some(value!([2]))),
            (r#"table: [["a"], ["b", "c"]]"#, Some(1), Some(value!([1]))),
            (
                r#"rows: [{ cells: ["a"] }, { cells: ["a", "bcd"] }]"#,
                Some(1),
                Some(value!([1, "cells", 1])),
            ),
            (
                r#"rows: [{ cells: [], rows: [{ cells: [] }, { cells: [] }, { cells: ["bcd"] }] }]"#,
                Some(0),
                Some(value!([0, "rows", 2, "cells", 0])),
            ),
            // They are not in the order of the request any more.
            ("sorted: [6, 1]", None, None),
            ("hashed: [6, 1]", None, None),
        ] {
            let (message, extensions) = refusal(&schema, format!("{{ check({argument}) }}")).await;
            let Value::Object(mut extensions) = extensions else {
                panic!("{message}");
            };
            assert_eq!(
                (
                    extensions.swap_remove("index"),
                    extensions.swap_remove("path")
                ),
                (index.map(|index: i32| Value::from(index)), path),
                "{argument}: {message}"
            );
        }
    }

    #[tokio::test]
    async fn the_path_of_the_error_is_that_of_the_field() {
        let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
        let errors = schema.execute("{ it: check(numbers: [6]) }").await.errors;
        assert_eq!(errors[0].path(), [PathSegment::Field("it".into())]);
    }
}

/// Numbers that are not one of the machine.
#[cfg(feature = "big-numbers")]
mod large_numbers {
    use super::*;

    struct Query;

    #[Object]
    impl Query {
        #[allow(unused_variables)]
        async fn check(
            &self,
            #[graphql(validator(minimum = -5, maximum = 3000000000, multiple_of = 5))] long: Option<
                Long,
            >,
            #[graphql(validator(minimum = -5, maximum = 9000000000000000000))] big: Option<BigInt>,
            #[graphql(validator(minimum = 0.1, maximum = 99.99, multiple_of = 0.01))] price: Option<
                BigDecimal,
            >,
            #[graphql(validator(list, multiple_of = 7))] weeks: Option<Vec<BigInt>>,
            #[graphql(validator(maximum = 100000000000000000000))] wei: Option<BigInt>,
        ) -> bool {
            true
        }
    }

    #[tokio::test]
    async fn are_checked_without_rounding() {
        let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
        for args in [
            "long: -5",
            "long: 3000000000",
            "big: -5",
            r#"big: "9000000000000000000""#,
            r#"price: "0.1""#,
            r#"price: "0.10""#,
            r#"price: "99.99""#,
            r#"price: "9.999e1""#,
            r#"weeks: [0, -7, "700000000000000000000000000000"]"#,
            r#"wei: "100000000000000000000""#,
        ] {
            let response = schema.execute(format!("{{ check({args}) }}")).await;
            assert_eq!(response.errors, [], "{args}");
        }
        for (args, message, extensions) in [
            (
                "long: 3000000005",
                r#"Failed to parse "Long": the value is 3000000005, must be less than or equal to 3000000000"#,
                value!({ "code": "VALUE_TOO_LARGE", "limit": 3000000000_i64, "actual": 3000000005_i64 }),
            ),
            (
                "long: 7",
                r#"Failed to parse "Long": the value is 7, must be a multiple of 5"#,
                value!({ "code": "VALUE_NOT_MULTIPLE", "limit": 5, "actual": 7 }),
            ),
            (
                r#"big: "9000000000000000001""#,
                r#"Failed to parse "BigInt": the value is 9000000000000000001, must be less than or equal to 9000000000000000000"#,
                value!({ "code": "VALUE_TOO_LARGE", "limit": 9000000000000000000_i64, "actual": "9000000000000000001" }),
            ),
            (
                r#"big: "-6""#,
                r#"Failed to parse "BigInt": the value is -6, must be greater than or equal to -5"#,
                value!({ "code": "VALUE_TOO_SMALL", "limit": -5, "actual": "-6" }),
            ),
            (
                r#"price: "0.09""#,
                r#"Failed to parse "BigDecimal": the value is 0.09, must be greater than or equal to 0.1"#,
                value!({ "code": "VALUE_TOO_SMALL", "limit": 0.1, "actual": "0.09" }),
            ),
            (
                r#"price: "19.905""#,
                r#"Failed to parse "BigDecimal": the value is 19.905, must be a multiple of 0.01"#,
                value!({ "code": "VALUE_NOT_MULTIPLE", "limit": 0.01, "actual": "19.905" }),
            ),
            (
                r#"weeks: [7, "700000000000000000000000000001"]"#,
                r#"Failed to parse "BigInt": the value is 700000000000000000000000000001, must be a multiple of 7"#,
                value!({ "code": "VALUE_NOT_MULTIPLE", "limit": 7, "actual": "700000000000000000000000000001", "index": 1, "path": [1] }),
            ),
            (
                r#"wei: "100000000000000000001""#,
                r#"Failed to parse "BigInt": the value is 100000000000000000001, must be less than or equal to 100000000000000000000"#,
                value!({ "code": "VALUE_TOO_LARGE", "limit": "100000000000000000000", "actual": "100000000000000000001" }),
            ),
        ] {
            assert_eq!(
                refusal(&schema, format!("{{ check({args}) }}")).await,
                (message.to_string(), extensions),
                "{args}"
            );
        }
    }
}

/// Types whose values are secret wherever they are.
#[cfg(feature = "secrecy")]
mod secret_types {
    use secrecy::{ExposeSecret, SecretBox, SecretString};

    use super::*;

    /// Says what it can of the value without asking for it.
    fn has_digit(text: &SecretString) -> Result<(), String> {
        let is_valid = text.expose_secret().contains(|c: char| c.is_ascii_digit());
        let refusal = || format!("no digit in {text:?}");
        is_valid.then_some(()).ok_or_else(refusal)
    }

    struct NotIn(&'static [&'static str]);

    impl CustomValidator<SecretString> for NotIn {
        fn check(&self, value: &SecretString) -> Result<(), InputValueError<SecretString>> {
            match self.0.contains(&value.expose_secret()) {
                true => {
                    Err(InputValueError::custom("too common").with_extension("reason", "COMMON"))
                }
                false => Ok(()),
            }
        }
    }

    #[derive(InputObject)]
    #[allow(dead_code)]
    struct Login {
        #[graphql(validator(chars_min_length = 8))]
        password: SecretString,
        pins: Option<Vec<SecretBox<i32>>>,
    }

    struct Query;

    #[Object]
    impl Query {
        #[allow(unused_variables)]
        async fn check(
            &self,
            #[graphql(validator(max_length = 5))] text: Option<SecretString>,
            #[graphql(validator(maximum = 9999))] pin: Option<SecretBox<i32>>,
            #[graphql(validator(list, maximum = 9999))] pins: Option<Vec<SecretBox<i32>>>,
            login: Option<Login>,
        ) -> bool {
            true
        }

        #[allow(unused_variables)]
        async fn custom(
            &self,
            #[graphql(validator(
                min_length = 4,
                custom = has_digit,
                custom = NotIn(&["1234"])
            ))]
            text: Option<SecretString>,
            #[graphql(validator(list, custom = has_digit))] texts: Option<Vec<SecretString>>,
        ) -> bool {
            true
        }

        #[cfg(feature = "regex")]
        #[allow(unused_variables)]
        async fn pattern(
            &self,
            #[graphql(validator(regex = "^[a-z]+$"))] text: SecretString,
        ) -> bool {
            true
        }
    }

    #[tokio::test]
    async fn are_checked_and_not_in_the_error() {
        let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
        for query in [
            r#"{ check(text: "abcde") }"#,
            "{ check(pin: 1234, pins: [1, 2]) }",
            r#"{ check(login: { password: "long enough" }) }"#,
            r#"{ custom(text: "12345", texts: ["a1"]) }"#,
        ] {
            assert_eq!(schema.execute(query).await.errors, [], "{query}");
        }
        for (query, message, extensions) in [
            (
                r#"{ check(text: "abcdef") }"#,
                r#"Failed to parse "String": the string length is <secret>, must be less than or equal to 5"#,
                value!({ "code": "VALUE_TOO_LONG", "limit": 5, "unit": "BYTES" }),
            ),
            (
                "{ check(pin: 43210) }",
                r#"Failed to parse "Int": the value is <secret>, must be less than or equal to 9999"#,
                value!({ "code": "VALUE_TOO_LARGE", "limit": 9999 }),
            ),
            (
                "{ check(pins: [1, 43210]) }",
                r#"Failed to parse "Int": the value is <secret>, must be less than or equal to 9999"#,
                value!({ "code": "VALUE_TOO_LARGE", "limit": 9999, "index": 1, "path": [1] }),
            ),
            (
                r#"{ check(login: { password: "short" }) }"#,
                r#"Failed to parse "String": the chars length is <secret>, must be greater than or equal to 8 (occurred while parsing "Login")"#,
                value!({ "code": "VALUE_TOO_SHORT", "limit": 8, "unit": "CHARACTERS", "path": ["password"] }),
            ),
            (
                r#"{ custom(text: "abcd") }"#,
                r#"Failed to parse "String": no digit in SecretBox<str>([REDACTED])"#,
                value!({ "code": "BAD_USER_INPUT" }),
            ),
            (
                r#"{ custom(text: "1234") }"#,
                r#"Failed to parse "String": too common"#,
                value!({ "code": "BAD_USER_INPUT", "reason": "COMMON" }),
            ),
            (
                r#"{ custom(texts: ["1", "b"]) }"#,
                r#"Failed to parse "String": no digit in SecretBox<str>([REDACTED])"#,
                value!({ "code": "BAD_USER_INPUT", "index": 1, "path": [1] }),
            ),
            #[cfg(feature = "regex")]
            (
                r#"{ pattern(text: "ABC") }"#,
                r#"Failed to parse "String": value doesn't match expected format '^[a-z]+$'"#,
                value!({ "code": "VALUE_PATTERN_MISMATCH", "pattern": "^[a-z]+$" }),
            ),
        ] {
            assert_eq!(
                refusal(&schema, query).await,
                (message.to_string(), extensions),
                "{query}"
            );
        }
    }
}

/// The cheap ones first, in whatever order they are written.
#[cfg(feature = "regex")]
#[tokio::test]
async fn a_text_that_is_too_long_does_not_get_to_the_pattern() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    static CUSTOM: AtomicUsize = AtomicUsize::new(0);

    struct Query;

    #[Object]
    impl Query {
        async fn check(
            &self,
            #[graphql(validator(
                custom = "|_: &String| { CUSTOM.fetch_add(1, Ordering::Relaxed); Ok::<_, String>(()) }",
                regex = "^[a-z]+$",
                max_length = 5
            ))]
            text: String,
        ) -> bool {
            !text.is_empty()
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).expect("the schema is valid");
    for (query, code, custom) in [
        (
            r#"{ check(text: "123456") }"#,
            Some(ErrorCode::ValueTooLong),
            0,
        ),
        (
            r#"{ check(text: "12345") }"#,
            Some(ErrorCode::ValuePatternMismatch),
            0,
        ),
        (r#"{ check(text: "abcde") }"#, None, 1),
    ] {
        let response = schema.execute(query).await;
        let got = response.errors.first().and_then(|err| err.code.clone());
        assert_eq!(got, code, "{query}");
        assert_eq!(CUSTOM.load(Ordering::Relaxed), custom, "{query}");
    }
}

/// What is for the input is on the fields of a type that is an output as well.
#[tokio::test]
async fn of_a_type_that_is_input_and_output() {
    #[derive(SimpleObject, InputObject)]
    #[graphql(input_name = "PairInput")]
    struct Pair {
        #[graphql(validator(maximum = 5), default = 1)]
        a: i32,
    }

    #[derive(SimpleObject, InputObject)]
    #[graphql(concrete(name = "IntPage", input_name = "IntPageInput", params(i32)))]
    struct Page<T>
    where
        T: InputType + OutputType,
    {
        #[graphql(validator(max_items = 1))]
        items: Vec<T>,
    }

    struct Query;

    #[Object]
    impl Query {
        async fn pair(&self, pair: Pair) -> Pair {
            pair
        }

        async fn page(&self, page: Page<i32>) -> Page<i32> {
            page
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let query = "{ pair(pair: {}) { a } page(page: { items: [2] }) { items } }";
    assert_eq!(
        schema.execute(query).await.into_result().unwrap().data,
        value!({ "pair": { "a": 1 }, "page": { "items": [2] } })
    );
    let query = "{ page(page: { items: [2, 3] }) { items } }";
    assert_eq!(schema.execute(query).await.errors.len(), 1);
}
