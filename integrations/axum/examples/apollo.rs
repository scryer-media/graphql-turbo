// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! A server that `cargo xtask apollo` has Apollo Client talk to. The tests in
//! `tests/apollo` start it, and it ends when its standard input does.
//!
//! It listens on a free port of this machine only, and prints the port. It has each schema
//! below a path of its own, with `POST /open/{gate}` and `GET /running/{gate}` for what the
//! resolvers wait for, `GET /requests` for the number of requests that came, and `GET /busy`
//! for the number of those that it has not begun to answer. `POST /stop` ends the WebSockets
//! of two of the paths, and `POST /stop-parts` the answers in parts of another one.

use std::{error::Error, net::Ipv4Addr};

use axum::{
    Router,
    extract::{Path, Request, State},
    middleware::{self, Next},
    routing::{any_service, get, post},
    serve::ListenerExt,
};
use graphql_turbo_axum::{GraphQL, GraphQLSubscription};
use schema::{Busy, Gates, Place, Requests};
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

async fn busy(State(busy): State<Busy>) -> String {
    busy.count().to_string()
}

async fn stop(State(place): State<Place>) {
    place.stop();
}

async fn stop_parts(State(place): State<Place>) {
    place.stop_parts();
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
    let working = place.busy.clone();
    let mut router =
        router.route_layer(middleware::from_fn(move |request: Request, next: Next| {
            let working = working.enter();
            async move {
                let response = next.run(request).await;
                drop(working);
                response
            }
        }));
    for (path, executor, options) in place.web_sockets() {
        let subscriptions = GraphQLSubscription::new(executor).options(options);
        router = router.route(path, any_service(subscriptions));
    }
    router
        .route("/stop", post(stop))
        .route("/stop-parts", post(stop_parts))
        .with_state(place.clone())
        .route("/open/{gate}", post(open))
        .route("/running/{gate}", get(running))
        .with_state(place.gates)
        .route("/requests", get(requests))
        .with_state(place.requests)
        .route("/busy", get(busy))
        .with_state(place.busy)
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
    // Without it, Linux can hold back a write until the client has acknowledged the one before.
    let listener = listener.tap_io(|connection| {
        let _ = connection.set_nodelay(true);
    });
    axum::serve(listener, app).await?;
    Ok(())
}
