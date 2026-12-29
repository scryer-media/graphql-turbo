// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The server that `cargo xtask apollo` has Apollo Client talk to. The tests in
//! `tests/apollo` start it, and it ends when its standard input does, so also when they
//! crash.
//!
//! It listens on a free port of this machine only, and prints the port. What a resolver
//! waits for is a gate with a name, which a test opens with `POST /open/{gate}`.
//! `GET /running/{gate}` says how many resolvers wait there.

use std::{
    collections::HashMap,
    io,
    net::Ipv4Addr,
    sync::{Arc, Mutex},
    thread,
};

use axum::{
    Router,
    extract::{Path, State},
    routing::{get, post, post_service},
};
use futures_util::{Stream, stream};
use graphql_turbo::{
    Context, EmptyMutation, ID, Object, Result, Schema, Subscription,
    persisted_queries::PersistedQueries,
};
use graphql_turbo_axum::GraphQL;
use tokio::{net::TcpListener, sync::watch};

/// Whether each gate is open. A resolver that waits at one has a receiver of it.
#[derive(Clone, Default)]
struct Gates(Arc<Mutex<HashMap<String, watch::Sender<bool>>>>);

impl Gates {
    fn with<T>(&self, name: &str, act: impl FnOnce(&watch::Sender<bool>) -> T) -> T {
        let mut gates = self.0.lock().expect("no thread panics with the lock");
        act(gates.entry(name.to_owned()).or_default())
    }

    async fn wait(&self, name: &str) -> Result<()> {
        let mut gate = self.with(name, watch::Sender::subscribe);
        gate.wait_for(|is_open| *is_open).await?;
        Ok(())
    }
}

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
        let gates = ctx.data::<Gates>()?;
        gates.wait(&format!("{gate}-{}", self.0)).await?;
        Ok(format!("slow {}", self.0))
    }

    async fn child(&self) -> Node {
        Node(self.0 * 10)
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

    async fn long(&self) -> String {
        "x".repeat(10_000)
    }
}

struct Query;

#[Object]
impl Query {
    async fn node(&self, id: i32) -> Node {
        Node(id)
    }

    /// Those from 1 on.
    async fn nodes(&self, count: i32) -> Vec<Node> {
        (1..=count.min(100)).map(Node).collect()
    }
}

struct Events;

#[Subscription]
impl Events {
    async fn numbers(&self) -> impl Stream<Item = i32> {
        stream::iter(1..=2)
    }
}

async fn open(State(gates): State<Gates>, Path(name): Path<String>) {
    gates.with(&name, |gate| gate.send_replace(true));
}

async fn running(State(gates): State<Gates>, Path(name): Path<String>) -> String {
    gates.with(&name, watch::Sender::receiver_count).to_string()
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    thread::spawn(|| {
        // Whatever becomes of it, there is nobody left to serve.
        let _ = io::copy(&mut io::stdin(), &mut io::sink());
        std::process::exit(0);
    });

    let gates = Gates::default();
    let schema = || Schema::build(Query, EmptyMutation, Events).data(gates.clone());
    let usual = schema()
        .persisted_queries(PersistedQueries::Automatic { store: None })
        .finish()?;
    let limited = schema().limit_response_bytes(15_000).finish()?;
    let app = Router::new()
        .route("/graphql", post_service(GraphQL::new(usual)))
        .route("/limited", post_service(GraphQL::new(limited)))
        .route("/open/{gate}", post(open))
        .route("/running/{gate}", get(running))
        .with_state(gates);

    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    println!("{}", listener.local_addr()?.port());
    axum::serve(listener, app).await?;
    Ok(())
}
