// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Methods that are not `async`, where the macros call them.

#![cfg(feature = "resolvers")]

use graphql_turbo::*;

struct Plain;

#[Object]
impl Plain {
    fn id(&self) -> i32 {
        1
    }

    fn name(&self, #[graphql(default = 2)] times: i32) -> Result<String> {
        match usize::try_from(times) {
            Ok(times) => Ok("a".repeat(times)),
            Err(_) => Err("no such name".into()),
        }
    }
}

struct Waits;

#[Object]
impl Waits {
    async fn id(&self) -> Result<i32> {
        Ok(2)
    }

    async fn name(&self, #[graphql(default = 2)] times: i32) -> String {
        "b".repeat(times.unsigned_abs() as usize)
    }
}

#[derive(Interface)]
#[graphql(
    field(name = "id", ty = "i32"),
    field(
        name = "name",
        ty = "String",
        arg(name = "times", ty = "i32", default = 2)
    )
)]
enum Node {
    Plain(Plain),
    Waits(Waits),
}

/// One whose member is an interface.
#[derive(Interface)]
#[graphql(field(name = "id", ty = "i32"))]
enum Outer {
    Plain(Plain),
}

struct Serial(i32);

fn doubled(n: i32) -> i64 {
    i64::from(n) * 2
}

#[Object]
impl Serial {
    #[graphql(derived(name = "serial", into = "i64"))]
    fn id(&self) -> i32 {
        self.0
    }

    #[graphql(derived(name = "double", into = "i64", with = "doubled"))]
    fn fallible(&self, #[graphql(default = 3)] n: i32) -> Result<i32> {
        match n {
            0.. => Ok(n),
            _ => Err("below zero".into()),
        }
    }

    #[graphql(derived(name = "waited", into = "i64"))]
    async fn waits(&self) -> i32 {
        self.0 + 1
    }
}

#[derive(SimpleObject)]
#[graphql(complex)]
struct Complex {
    n: i32,
}

#[ComplexObject]
impl Complex {
    #[graphql(derived(name = "wide", into = "i64"))]
    fn narrow(&self) -> i32 {
        self.n
    }
}

struct Query;

#[Object]
impl Query {
    fn nodes(&self) -> Vec<Node> {
        vec![Plain.into(), Waits.into()]
    }

    fn outer(&self) -> Outer {
        Plain.into()
    }

    fn serial(&self) -> Serial {
        Serial(5)
    }

    fn complex(&self) -> Complex {
        Complex { n: 7 }
    }
}

fn schema() -> Schema<Query, EmptyMutation, EmptySubscription> {
    Schema::new(Query, EmptyMutation, EmptySubscription).unwrap()
}

#[tokio::test]
async fn in_an_interface() {
    let response = schema()
        .execute("{ nodes { id name long: name(times: 3) } outer { id } }")
        .await
        .into_result()
        .unwrap();
    assert_eq!(
        response.data,
        value!({
            "nodes": [
                { "id": 1, "name": "aa", "long": "aaa" },
                { "id": 2, "name": "bb", "long": "bbb" },
            ],
            "outer": { "id": 1 },
        })
    );
}

/// The method that the interface has itself, for those who call it.
#[tokio::test]
async fn the_method_of_an_interface() {
    struct Calls;

    #[Object(name = "Query")]
    impl Calls {
        async fn ids(&self, ctx: &Context<'_>) -> Result<Vec<i32>> {
            let mut ids = Vec::new();
            for node in [Node::from(Plain), Node::from(Waits)] {
                ids.push(node.id(ctx).await?);
            }
            Ok(ids)
        }

        async fn fails(&self, ctx: &Context<'_>) -> Result<String> {
            Node::from(Plain).name(ctx, -1).await
        }
    }

    let schema = Schema::new(Calls, EmptyMutation, EmptySubscription).unwrap();
    let response = schema.execute("{ ids }").await.into_result().unwrap();
    assert_eq!(response.data, value!({ "ids": [1, 2] }));
    let response = schema.execute("{ fails }").await;
    assert_eq!(response.errors[0].message, "no such name");
}

#[tokio::test]
async fn in_a_derived_field() {
    let response = schema()
        .execute(
            "{ serial { id serial fallible double six: double(n: 6) waited } complex { narrow wide } }",
        )
        .await
        .into_result()
        .unwrap();
    assert_eq!(
        response.data,
        value!({
            "serial": {
                "id": 5, "serial": 5, "fallible": 3, "double": 6, "six": 12, "waited": 6,
            },
            "complex": { "narrow": 7, "wide": 7 },
        })
    );
    let response = schema().execute("{ serial { double(n: -1) } }").await;
    assert_eq!(response.errors[0].message, "below zero");
}
