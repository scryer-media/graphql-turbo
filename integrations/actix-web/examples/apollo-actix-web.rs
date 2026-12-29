// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! A server that `cargo xtask apollo` has Apollo Client talk to: what the example `apollo`
//! of the axum integration is, with actix-web.
//!
//! With the argument `--half-closed` it keeps a connection whose client sends no more, as
//! actix-web does by itself.

use std::{error::Error, net::Ipv4Addr};

use actix_web::{App, HttpServer, dev::Service, web};
use graphql_turbo_actix_web::{GraphQL, GraphQLSubscription};
use schema::{Busy, Gates, Place, Requests};

#[path = "../../../tests/apollo/schema/mod.rs"]
mod schema;

async fn open(gates: web::Data<Gates>, name: web::Path<String>) -> &'static str {
    gates.open(&name);
    ""
}

async fn running(gates: web::Data<Gates>, name: web::Path<String>) -> String {
    gates.running(&name).to_string()
}

async fn requests(requests: web::Data<Requests>) -> String {
    requests.count().to_string()
}

async fn busy(busy: web::Data<Busy>) -> String {
    busy.count().to_string()
}

async fn stop(place: web::Data<Place>) -> &'static str {
    place.stop();
    ""
}

async fn stop_parts(place: web::Data<Place>) -> &'static str {
    place.stop_parts();
    ""
}

fn scope(place: Place) -> actix_web::Scope {
    let mut scope = web::scope(place.path);
    for (path, executor, options) in place.routes() {
        let requests = place.requests.clone();
        let graphql = GraphQL::new(executor).options(options);
        let graphql = graphql.request_data(move |request, data| {
            requests.add();
            let limits = request.headers().get("x-limits");
            data.insert(schema::limit_mode(limits.map(|value| value.as_bytes())));
        });
        let busy = place.busy.clone();
        let resource = web::resource(path).route(web::to(graphql));
        scope = scope.service(resource.wrap_fn(move |request, service| {
            let working = busy.enter();
            let response = service.call(request);
            async move {
                let response = response.await;
                drop(working);
                response
            }
        }));
    }
    for (path, executor, options) in place.web_sockets() {
        let subscriptions = GraphQLSubscription::new(executor).options(options);
        scope = scope.route(path, web::get().to(subscriptions));
    }
    scope
        .app_data(web::Data::new(place.clone()))
        .route("/stop", web::post().to(stop))
        .route("/stop-parts", web::post().to(stop_parts))
        .app_data(web::Data::new(place.gates))
        .app_data(web::Data::new(place.requests))
        .app_data(web::Data::new(place.busy))
        .route("/open/{gate}", web::post().to(open))
        .route("/running/{gate}", web::get().to(running))
        .route("/requests", web::get().to(requests))
        .route("/busy", web::get().to(busy))
}

fn main() -> Result<(), Box<dyn Error>> {
    schema::end_with_input();
    let places = schema::places()?;
    let half_closed = std::env::args().skip(1).any(|arg| arg == "--half-closed");
    actix_rt::System::new().block_on(async {
        let server = HttpServer::new(move || {
            let app = App::new();
            places
                .iter()
                .cloned()
                .fold(app, |app, place| app.service(scope(place)))
        })
        // What a client that leaves was waiting for ends at once.
        .h1_allow_half_closed(half_closed)
        .workers(1)
        .bind((Ipv4Addr::LOCALHOST, 0))?;
        for address in server.addrs() {
            println!("{}", address.port());
        }
        server.run().await?;
        Ok(())
    })
}
