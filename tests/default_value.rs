// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

#![cfg(feature = "resolvers")]

use graphql_turbo::*;

#[tokio::test]
pub async fn test_default_value_arg() {
    struct Query;

    #[Object]
    impl Query {
        async fn value1(&self, #[graphql(default = 100)] input: i32) -> i32 {
            input
        }

        async fn value2(&self, #[graphql(default)] input: i32) -> i32 {
            input
        }

        async fn value3(&self, #[graphql(default_with = "1 + 2 + 3")] input: i32) -> i32 {
            input
        }

        async fn value4(&self, #[graphql(default = 100)] input: u32) -> u32 {
            input
        }
    }

    let query = "{ value1 value2 value3 value4 }";
    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    assert_eq!(
        schema.execute(query).await.data,
        value!({
            "value1": 100,
            "value2": 0,
            "value3": 6,
            "value4": 100,
        })
    );

    let query = "{ value1(input: 1) value2(input: 2) value3(input: 3) }";
    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    assert_eq!(
        schema.execute(query).await.data,
        value!({
            "value1": 1,
            "value2": 2,
            "value3": 3,
        })
    );
}

#[tokio::test]
pub async fn test_default_value_inputobject() {
    #[derive(InputObject)]
    struct MyInput {
        #[graphql(default = 100)]
        value1: i32,

        #[graphql(default)]
        value2: i32,

        #[graphql(default_with = "1 + 2 + 3")]
        value3: i32,

        #[graphql(default = 80.0)]
        value4: f64,
    }

    #[derive(SimpleObject)]
    struct MyOutput {
        value1: i32,
        value2: i32,
        value3: i32,
        value4: f64,
    }

    struct Query;

    #[Object]
    impl Query {
        async fn value(&self, input: MyInput) -> MyOutput {
            MyOutput {
                value1: input.value1,
                value2: input.value2,
                value3: input.value3,
                value4: input.value4,
            }
        }
    }

    let query = "{ value(input: {}) { value1 value2 value3 value4 } }";
    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    assert_eq!(
        schema.execute(query).await.data,
        value!({
            "value": {
                "value1": 100,
                "value2": 0,
                "value3": 6,
                "value4": 80.0,
            }
        })
    );

    let query = "{ value(input: { value1: 1, value2: 2, value3: 3, value4: 88.0 }) { value1 value2 value3 value4 } }";
    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    assert_eq!(
        schema.execute(query).await.data,
        value!({
            "value": {
                "value1": 1,
                "value2": 2,
                "value3": 3,
                "value4": 88.0,
            }
        })
    );
}

/// An omitted variable leaves out the argument or the field it is given for.
/// https://spec.graphql.org/September2025/#sec-Coercing-Field-Arguments
#[tokio::test]
pub async fn test_default_value_of_omitted_variable() {
    #[derive(InputObject)]
    struct MyInput {
        #[graphql(default = 100)]
        a: i32,
        #[graphql(default = 200)]
        b: Option<i32>,
    }

    struct Query;

    #[Object]
    impl Query {
        async fn arg(&self, #[graphql(default = 100)] a: i32) -> i32 {
            a
        }

        async fn opt(&self, #[graphql(default = 200)] a: Option<i32>) -> Option<i32> {
            a
        }

        async fn input(&self, input: MyInput) -> Vec<Option<i32>> {
            vec![Some(input.a), input.b]
        }

        #[graphql(complexity = "count as usize * child_complexity")]
        async fn items(&self, #[graphql(default = 4)] count: i32) -> Vec<Item> {
            (0..count).map(|id| Item { id }).collect()
        }
    }

    #[derive(SimpleObject)]
    struct Item {
        id: i32,
    }

    let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
        .limit_complexity(8)
        .finish()
        .unwrap();
    let query = "query($a: Int, $b: Int) {
        arg(a: $a) opt(a: $b) input(input: { a: $a, b: $b })
    }";

    assert_eq!(
        schema.execute(query).await.into_result().unwrap().data,
        value!({ "arg": 100, "opt": 200, "input": [100, 200] })
    );
    assert_eq!(
        schema
            .execute(Request::new(query).variables(Variables::from_value(value!({
                "a": 1, "b": null
            }))))
            .await
            .into_result()
            .unwrap()
            .data,
        value!({ "arg": 1, "opt": null, "input": [1, null] })
    );

    // null is a value, and does not fit an argument that is not nullable.
    let response = schema
        .execute(
            Request::new("query($a: Int) { arg(a: $a) }")
                .variables(Variables::from_value(value!({ "a": null }))),
        )
        .await;
    assert_eq!(response.errors.len(), 1);

    // The complexity is calculated with the default too.
    let query = "query($count: Int) { items(count: $count) { id } }";
    assert_eq!(
        schema.execute(query).await.into_result().unwrap().data,
        value!({ "items": [{ "id": 0 }, { "id": 1 }, { "id": 2 }, { "id": 3 }] })
    );
    let response = schema
        .execute(Request::new(query).variables(Variables::from_value(value!({ "count": 9 }))))
        .await;
    assert_eq!(response.errors[0].message, "Query is too complex.");
}

/// A default that is a literal goes into the schema as it is written. The
/// library makes the text of one that is an expression.
#[tokio::test]
pub async fn test_literal_default_in_schema() {
    struct Literal;

    #[Object(name = "Query")]
    impl Literal {
        async fn plain(&self, #[graphql(default = "it's a_b, 1/2")] text: String) -> String {
            text
        }

        async fn escaped(&self, #[graphql(default = "\"é\\\n\u{7f}")] text: String) -> String {
            text
        }

        async fn empty(&self, #[graphql(default = "")] text: String) -> String {
            text
        }

        async fn flag(&self, #[graphql(default = true)] flag: bool) -> bool {
            flag
        }

        async fn number(&self, #[graphql(default = -3)] number: i64) -> i64 {
            number
        }

        async fn float(&self, #[graphql(default = 3)] number: f64) -> f64 {
            number
        }

        async fn left_out(
            &self,
            #[graphql(default)] text: String,
            #[graphql(default)] flag: bool,
            #[graphql(default)] number: u8,
        ) -> String {
            format!("{text}{flag}{number}")
        }
    }

    struct Expression;

    #[Object(name = "Query")]
    impl Expression {
        async fn plain(
            &self,
            #[graphql(default_with = r#""it's a_b, 1/2".to_owned()"#)] text: String,
        ) -> String {
            text
        }

        async fn escaped(
            &self,
            #[graphql(default_with = r#""\"é\\\n\u{7f}".to_owned()"#)] text: String,
        ) -> String {
            text
        }

        async fn empty(&self, #[graphql(default_with = "String::new()")] text: String) -> String {
            text
        }

        async fn flag(&self, #[graphql(default_with = "!false")] flag: bool) -> bool {
            flag
        }

        async fn number(&self, #[graphql(default_with = "-(1 + 2)")] number: i64) -> i64 {
            number
        }

        async fn float(&self, #[graphql(default_with = "1.0 + 2.0")] number: f64) -> f64 {
            number
        }

        async fn left_out(
            &self,
            #[graphql(default_with = "String::default()")] text: String,
            #[graphql(default_with = "bool::default()")] flag: bool,
            #[graphql(default_with = "u8::default()")] number: u8,
        ) -> String {
            format!("{text}{flag}{number}")
        }
    }

    let literal = Schema::new(Literal, EmptyMutation, EmptySubscription).unwrap();
    let expression = Schema::new(Expression, EmptyMutation, EmptySubscription).unwrap();
    assert_eq!(literal.sdl(), expression.sdl());
    assert!(
        literal
            .sdl()
            .contains(r#"plain(text: String! = "it's a_b, 1/2")"#)
    );

    let query = "{ plain escaped empty flag number float leftOut }";
    let expected = value!({
        "plain": "it's a_b, 1/2", "escaped": "\"é\\\n\u{7f}", "empty": "",
        "flag": true, "number": -3, "float": 3.0, "leftOut": "false0",
    });
    assert_eq!(
        literal.execute(query).await.into_result().unwrap().data,
        expected
    );
}

/// A default that the type cannot have is an error of the schema, also where only the
/// compiler knows what the type is.
#[tokio::test]
async fn defaults_that_do_not_fit() {
    type Byte = u8;
    mod aliases {
        pub type Small = i8;
    }

    /// Takes even numbers.
    struct Even(i32);

    #[Scalar]
    impl ScalarType for Even {
        fn parse(value: Value) -> InputValueResult<Self> {
            <i32 as ScalarType>::parse(value)
                .map(Self)
                .map_err(InputValueError::propagate)
        }

        fn to_value(&self) -> Value {
            self.0.into()
        }
    }

    impl TryFrom<i32> for Even {
        type Error = String;

        fn try_from(n: i32) -> Result<Self, String> {
            match n % 2 {
                0 => Ok(Self(n)),
                _ => Err("odd".to_owned()),
            }
        }
    }

    impl Default for Even {
        fn default() -> Self {
            Self(0)
        }
    }

    struct Fits;

    #[Object(name = "Query")]
    impl Fits {
        async fn high(&self, #[graphql(default = 255)] n: Byte) -> i32 {
            n.into()
        }

        async fn low(&self, #[graphql(default = -128)] n: aliases::Small) -> i32 {
            n.into()
        }

        async fn path(&self, #[graphql(default = 7)] n: std::primitive::u16) -> i32 {
            n.into()
        }

        async fn even(&self, #[graphql(default = 4)] n: Even) -> i32 {
            n.0
        }
    }

    let schema = Schema::new(Fits, EmptyMutation, EmptySubscription).unwrap();
    assert_eq!(
        schema.execute("{ high low path even }").await.data,
        value!({ "high": 255, "low": -128, "path": 7, "even": 4 })
    );
    let sdl = schema.sdl();
    for text in [
        "n: Int! = 255",
        "n: Int! = -128",
        "n: Int! = 7",
        "n: Even! = 4",
    ] {
        assert!(sdl.contains(text), "{sdl}");
    }

    macro_rules! refused {
        ($ty:ty, $default:literal) => {{
            struct Argument;

            #[Object(name = "Query")]
            impl Argument {
                async fn a(&self, #[graphql(default = $default)] n: $ty) -> bool {
                    let _ = n;
                    true
                }
            }

            #[derive(InputObject)]
            struct Input {
                #[graphql(default = $default)]
                n: $ty,
            }

            struct Field;

            #[Object(name = "Query")]
            impl Field {
                async fn a(&self, input: Input) -> bool {
                    let _ = input.n;
                    true
                }
            }

            [
                Schema::new(Argument, EmptyMutation, EmptySubscription).map(|_| ()),
                Schema::new(Field, EmptyMutation, EmptySubscription).map(|_| ()),
            ]
            .map(Result::unwrap_err)
        }};
    }
    let invalid = |value: &str| {
        ["Query.a(n:)", "Input.n"].map(|at| SchemaError::InvalidDefault {
            at: at.into(),
            value: value.into(),
        })
    };
    assert_eq!(refused!(Byte, 256), invalid("(256)"));
    assert_eq!(refused!(Byte, -1), invalid("(-1)"));
    assert_eq!(refused!(aliases::Small, 128), invalid("(128)"));
    assert_eq!(refused!(std::primitive::u16, 65536), invalid("(65536)"));
    assert_eq!(refused!(Even, 3), invalid("(3)"));
}
