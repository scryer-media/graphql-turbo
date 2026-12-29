// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! A server that `cargo xtask apollo` has Apollo Client talk to. The tests in
//! `tests/apollo` start it, and it ends when its standard input does.
//!
//! It listens on a free port of this machine only, and prints the port. It has each schema
//! below a path of its own, with `POST /open/{gate}` and `GET /running/{gate}` for what the
//! resolvers wait for, and `GET /requests` for the number of requests that came.

use std::{error::Error, net::Ipv4Addr};

use axum::{
    Router,
    extract::{Path, State},
    routing::{any_service, get, post},
};
use graphql_turbo_axum::GraphQL;
use schema::{Gates, Place, Requests};
use tokio::net::TcpListener;

#[path = "../../../tests/apollo/schema/mod.rs"]
mod schema;

async fn open(State(gates): State<Gates>, Path(name): Path<String>) {
    gates.open(&name);
}

async fn running(State(gates): State<Gates>, Path(name): Path<String>) -> String {
    gates.running(&name).to_string()
}

async fn requests(State(requests): State<Requests>) -> String {
    requests.count().to_string()
}

fn router(place: Place) -> Router {
    let mut router = Router::new();
    for (path, executor, options) in place.routes() {
        let requests = place.requests.clone();
        let graphql = GraphQL::new(executor).options(options);
        let graphql = graphql.request_data(move |parts, data| {
            requests.add();
            let limits = parts.headers.get("x-limits");
            data.insert(schema::limit_mode(limits.map(|value| value.as_bytes())));
        });
        router = router.route(path, any_service(graphql));
    }
    router
        .route("/open/{gate}", post(open))
        .route("/running/{gate}", get(running))
        .with_state(place.gates)
        .route("/requests", get(requests))
        .with_state(place.requests)
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn Error>> {
    schema::end_with_input();
    let app = schema::places()?
        .into_iter()
        .fold(Router::new(), |app, place| {
            app.nest(place.path, router(place))
        });
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    println!("{}", listener.local_addr()?.port());
    axum::serve(listener, app).await?;
    Ok(())
}
