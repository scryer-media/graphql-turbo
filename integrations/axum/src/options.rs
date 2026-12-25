// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::convert::Infallible;

use axum::{Extension, middleware::AddExtension, routing::Route};
use graphql_turbo::http::RequestOptions;
use tower_layer::Layer;

/// The layer that sets the [`RequestOptions`] of a route, or of all routes of a
/// router.
///
/// The extractors, and a [`GraphQL`](crate::GraphQL) without options of its own,
/// take them from there.
///
/// It is a layer of a route that has no errors left. The compiler therefore knows
/// the type of a layer before it, which it does not with `axum::Extension(options)`
/// after another layer of a `MethodRouter`:
///
/// ```
/// use axum::{Router, extract::DefaultBodyLimit, routing::post};
/// use graphql_turbo::http::RequestOptions;
/// use graphql_turbo_axum::{GraphQLOptions, GraphQLRequest};
///
/// async fn graphql(_request: GraphQLRequest) {}
///
/// let options = RequestOptions::default().max_json_size(1024 * 1024);
/// let app: Router = Router::new().route(
///     "/graphql",
///     post(graphql)
///         .layer(DefaultBodyLimit::max(64 * 1024))
///         .layer(GraphQLOptions(options)),
/// );
/// ```
#[derive(Debug, Clone, Default)]
pub struct GraphQLOptions(pub RequestOptions);

// For no other error: this one implementation is what tells the compiler the
// error of a layer before.
impl Layer<Route<Infallible>> for GraphQLOptions {
    type Service = AddExtension<Route<Infallible>, RequestOptions>;

    fn layer(&self, route: Route<Infallible>) -> Self::Service {
        Extension(self.0.clone()).layer(route)
    }
}
