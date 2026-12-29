// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Names the types of `axum` and `actix-web` that are in the public signatures of the
//! integrations, through these: this crate depends on neither, so that it compiles is
//! the test.
#![forbid(unsafe_code)]
#![deny(warnings)]

/// With `axum`.
pub mod axum {
    use graphql_turbo::{
        BoxFuture, Data, Executor, Value,
        http::{RequestOptions, WebSocketOptions},
    };
    use graphql_turbo_axum::{
        GraphQL, GraphQLProtocol, GraphQLRequest, GraphQLSubscription, GraphQLWebSocket,
        axum::{
            Router,
            extract::{
                FromRequest, FromRequestParts, Request,
                ws::{WebSocket, WebSocketUpgrade},
            },
            http::{HeaderMap, request::Parts},
            response::{IntoResponse, Response},
        },
        rejection::{GraphQLRejection, WebSocketRejection},
    };

    /// What a request hands to the resolvers.
    pub fn data(parts: &Parts, data: &mut Data) {
        data.insert::<HeaderMap>(parts.headers.clone());
    }

    /// What the first message of a client is answered with.
    pub async fn accepted(_payload: Value) -> graphql_turbo::Result<Data> {
        Ok(Data::default())
    }

    /// The routes of a schema.
    pub fn router(executor: impl Executor) -> Router {
        let query = GraphQL::new(executor.clone())
            .options(RequestOptions::default())
            .request_data(data);
        let subscription = GraphQLSubscription::new(executor)
            .request_data(data)
            .options(WebSocketOptions::default().on_connection_init(accepted));
        Router::new()
            .route_service("/", query)
            .route_service("/ws", subscription)
    }

    /// Reads a request by hand.
    pub async fn read(request: Request) -> Result<graphql_turbo::Request, Response> {
        GraphQLRequest::<GraphQLRejection>::from_request(request, &())
            .await
            .map(GraphQLRequest::into_inner)
            .map_err(IntoResponse::into_response)
    }

    /// Reads the protocol by hand.
    pub async fn protocol(parts: &mut Parts) -> Result<GraphQLProtocol, WebSocketRejection> {
        GraphQLProtocol::from_request_parts(parts, &()).await
    }

    /// Serves a connection by hand.
    pub fn upgrade(
        upgrade: WebSocketUpgrade,
        protocol: GraphQLProtocol,
        executor: impl Executor,
    ) -> Response {
        upgrade.on_upgrade(move |socket| serve(socket, executor, protocol))
    }

    /// The task of a connection.
    pub fn serve(
        socket: WebSocket,
        executor: impl Executor,
        protocol: GraphQLProtocol,
    ) -> BoxFuture<'static, ()> {
        GraphQLWebSocket::new(socket, executor, protocol).serve()
    }
}

/// With `actix-web`.
pub mod actix_web {
    use graphql_turbo::{Data, Executor};
    use graphql_turbo_actix_web::{
        GraphQL, GraphQLRequest, GraphQLResponse, GraphQLSubscription,
        actix_web::{
            Error, FromRequest, HttpRequest, HttpResponse, Responder, body::BoxBody,
            http::header::HeaderMap, web::Payload,
        },
    };

    /// What a request hands to the resolvers.
    pub fn data(request: &HttpRequest, data: &mut Data) {
        data.insert::<usize>(HeaderMap::len(request.headers()));
    }

    /// The handler of a schema.
    pub fn handler(executor: impl Executor) -> GraphQL {
        GraphQL::new(executor).request_data(data)
    }

    /// Reads a request by hand.
    pub async fn read(request: &HttpRequest) -> Result<graphql_turbo::Request, Error> {
        GraphQLRequest::extract(request)
            .await
            .map(GraphQLRequest::into_inner)
    }

    /// Answers by hand.
    pub fn answer(response: GraphQLResponse, request: &HttpRequest) -> HttpResponse<BoxBody> {
        response.respond_to(request)
    }

    /// Serves a connection by hand.
    pub fn start(
        subscription: &GraphQLSubscription,
        request: &HttpRequest,
        payload: Payload,
    ) -> Result<HttpResponse, Error> {
        subscription.start_with_data(request, payload, Data::default())
    }
}
