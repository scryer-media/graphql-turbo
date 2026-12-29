// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The schema of Rust types.

use futures_util::{Stream, stream};
use graphql_turbo::{
    AnyExecutor, Context, Executor, ID, Interface, Object, Result, Schema, SchemaError,
    Subscription, Union, persisted_queries::PersistedQueries,
};

use super::{Gates, LIMIT, long, numbers, repeated};

struct Node(i32);

#[Object]
impl Node {
    async fn id(&self) -> ID {
        self.0.into()
    }

    async fn name(&self) -> String {
        format!("node {}", self.0)
    }

    /// Is there once the gate `{gate}-{id}` is open.
    async fn slow(&self, ctx: &Context<'_>, gate: String) -> Result<String> {
        ctx.data::<Gates>()?.wait(&gate, self.0).await?;
        Ok(format!("slow {}", self.0))
    }

    async fn child(&self) -> Node {
        Node(self.0 * 10)
    }

    async fn children(&self, count: i32) -> Vec<Node> {
        numbers(count).map(|n| Node(self.0 * 10 + n)).collect()
    }

    async fn maybe(&self) -> Option<Node> {
        Some(Node(self.0 * 100))
    }

    async fn fails(&self) -> Result<Option<String>> {
        Err("this can be null".into())
    }

    async fn required(&self) -> Result<String> {
        Err("this cannot be null".into())
    }

    /// Waits as `slow` does, and fails for the objects with an even number.
    async fn odd(&self, ctx: &Context<'_>, gate: String) -> Result<String> {
        ctx.data::<Gates>()?.wait(&gate, self.0).await?;
        if self.0 % 2 == 0 {
            return Err("this is even".into());
        }
        Ok(format!("odd {}", self.0))
    }

    /// Waits as `slow` does.
    async fn long(&self, ctx: &Context<'_>, gate: String) -> Result<String> {
        ctx.data::<Gates>()?.wait(&gate, self.0).await?;
        Ok(long())
    }

    async fn say(&self, text: String, times: i32) -> String {
        repeated(&text, times)
    }
}

struct Book(i32);

#[Object]
impl Book {
    async fn id(&self) -> ID {
        self.0.into()
    }

    async fn name(&self) -> String {
        format!("book {}", self.0)
    }

    async fn slow(&self, ctx: &Context<'_>, gate: String) -> Result<String> {
        ctx.data::<Gates>()?.wait(&gate, self.0).await?;
        Ok(format!("slow {}", self.0))
    }
}

#[derive(Interface)]
#[graphql(field(name = "id", ty = "ID"), field(name = "name", ty = "String"))]
enum Thing {
    Node(Node),
    Book(Book),
}

#[derive(Union)]
enum Item {
    Node(Node),
    Book(Book),
}

struct Query;

#[Object]
impl Query {
    async fn node(&self, id: i32) -> Node {
        Node(id)
    }

    /// Those from 1 on.
    async fn nodes(&self, count: i32) -> Vec<Node> {
        numbers(count).map(Node).collect()
    }

    async fn maybes(&self, count: i32) -> Vec<Option<Node>> {
        numbers(count).map(|n| Some(Node(n))).collect()
    }

    /// The even ones are books.
    async fn things(&self, count: i32) -> Vec<Thing> {
        let thing = |n| match n % 2 {
            0 => Thing::Book(Book(n)),
            _ => Thing::Node(Node(n)),
        };
        numbers(count).map(thing).collect()
    }

    /// The even ones are books.
    async fn items(&self, count: i32) -> Vec<Item> {
        let item = |n| match n % 2 {
            0 => Item::Book(Book(n)),
            _ => Item::Node(Node(n)),
        };
        numbers(count).map(item).collect()
    }
}

struct Mutation;

#[Object]
impl Mutation {
    async fn change(&self, id: i32) -> Node {
        Node(id)
    }
}

struct Events;

#[Subscription]
impl Events {
    async fn numbers(&self) -> impl Stream<Item = i32> {
        stream::iter(1..=2)
    }
}

/// The usual one, and the one with a limit for the length of a response.
pub fn schemas(gates: &Gates) -> Result<(AnyExecutor, AnyExecutor), SchemaError> {
    let schema = || Schema::build(Query, Mutation, Events).data(gates.clone());
    let usual = schema()
        .persisted_queries(PersistedQueries::Automatic { store: None })
        .finish()?;
    let limited = schema().limit_response_bytes(LIMIT).finish()?;
    Ok((usual.into_any(), limited.into_any()))
}
