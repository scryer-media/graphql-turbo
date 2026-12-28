// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! A schema with data, limits and an extension, behind the routes that a server
//! has: a service for requests and one for subscriptions, each also with what it
//! needs of the HTTP request or of the client.

use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering::Relaxed},
};

use axum::{Router, http::request::Parts};
use compile_schema::{common, roots};
use graphql_turbo::{
    Data, MergedObject, MergedSubscription, Result, Schema, SchemaError, Value,
    dataloader::DataLoader,
    extensions::{Extension, ExtensionContext, ExtensionFactory, NextRequest},
    futures_util::future::BoxFuture,
    http::WebSocketOptions,
    runtime::{TokioSpawner, TokioTimer},
};
use graphql_turbo_axum::{GraphQL, GraphQLSubscription};

// Types of this crate, so nothing that is generic over them was compiled with
// `compile-schema`.
#[derive(MergedObject)]
struct Query(roots::Queries);

#[derive(MergedObject)]
struct Mutation(roots::Mutations);

#[derive(MergedSubscription)]
struct Subscription(roots::Subscriptions);

type AppSchema = Schema<Query, Mutation, Subscription>;

#[derive(Clone, Default)]
struct Requests(Arc<AtomicU64>);

impl ExtensionFactory for Requests {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(self.clone())
    }
}

impl Extension for Requests {
    fn request<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        next: NextRequest<'a>,
    ) -> BoxFuture<'a, graphql_turbo::Response> {
        Box::pin(async move {
            self.0.fetch_add(1, Relaxed);
            next.run(ctx).await
        })
    }
}

fn schema() -> std::result::Result<AppSchema, SchemaError> {
    let names = DataLoader::new(
        common::NameLoader,
        TokioSpawner::current(),
        TokioTimer::default(),
    );
    Schema::build(
        Query(roots::Queries::default()),
        Mutation(roots::Mutations::default()),
        Subscription(roots::Subscriptions::default()),
    )
    .data(common::Store)
    .data(names)
    .limit_depth(16)
    .limit_complexity(1000)
    .extension(Requests::default())
    .finish()
}

fn headers(parts: &Parts, data: &mut Data) {
    data.insert(parts.headers.clone());
}

async fn login(payload: Value) -> Result<Data> {
    let mut data = Data::default();
    if payload != Value::Null {
        data.insert(common::Role::Admin);
    }
    Ok(data)
}

async fn serve() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let schema = schema()?;
    let app = Router::new()
        .route_service("/public", GraphQL::new(schema.clone()))
        .route_service("/public/ws", GraphQLSubscription::new(schema.clone()))
        .route_service(
            "/graphql",
            GraphQL::new(schema.clone()).request_data(headers),
        )
        .route_service(
            "/ws",
            GraphQLSubscription::new(schema)
                .options(WebSocketOptions::default().on_connection_init(login)),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:8000").await?;
    axum::serve(listener, app).await?;
    Ok(())
}

fn main() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(serve())
}
