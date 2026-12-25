// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! A function that checks or changes a value may have the name of what it is for.
#![cfg(feature = "resolvers")]

use graphql_turbo::*;

fn trim(text: &mut String) {
    *text = text.trim().to_owned();
}

fn short(text: &String) -> Result<(), InputValueError<String>> {
    if text.len() < 4 {
        Ok(())
    } else {
        Err("too long".into())
    }
}

fn value(text: &String) -> Result<(), InputValueError<String>> {
    short(text)
}

#[derive(InputObject)]
struct Input {
    #[graphql(process_with = "trim")]
    trim: String,
    #[graphql(validator(custom = "short"))]
    short: String,
}

#[derive(InputObject)]
struct Generic<T: InputType> {
    #[graphql(process_with = "trim", validator(custom = "short"))]
    trim: String,
    other: Option<T>,
}

#[derive(OneofObject)]
enum Either {
    #[graphql(validator(custom = "value"))]
    A(String),
}

struct Query;

#[Object]
impl Query {
    async fn input(&self, input: Input) -> String {
        input.trim + &input.short
    }

    async fn generic(&self, input: Generic<i32>) -> String {
        format!("{}{:?}", input.trim, input.other)
    }

    async fn either(&self, by: Either) -> String {
        let Either::A(text) = by;
        text
    }

    async fn args(
        &self,
        #[graphql(process_with = "trim")] trim: String,
        #[graphql(validator(custom = "short"))] short: String,
    ) -> String {
        trim + &short
    }

    fn at_once(&self, #[graphql(validator(custom = "short"))] short: String) -> String {
        short
    }
}

#[tokio::test]
async fn functions_with_the_name_of_the_value() {
    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let query = r#"{
        input(input: {trim: " a ", short: "b"})
        generic(input: {trim: " c ", other: 1})
        either(by: {a: "d"})
        args(trim: " e ", short: "f")
        atOnce(short: "g")
    }"#;
    let data = schema.execute(query).await.into_result().unwrap().data;
    let expected = value!({
        "input": "ab", "generic": "cSome(1)", "either": "d", "args": "ef", "atOnce": "g"
    });
    assert_eq!(data, expected);
    for query in [
        r#"{ input(input: {trim: "", short: "long text"}) }"#,
        r#"{ generic(input: {trim: "long text"}) }"#,
        r#"{ either(by: {a: "long text"}) }"#,
        r#"{ args(trim: "", short: "long text") }"#,
        r#"{ atOnce(short: "long text") }"#,
    ] {
        let errors = schema.execute(query).await.errors;
        assert!(errors[0].message.contains("too long"), "{errors:?}");
    }
}
