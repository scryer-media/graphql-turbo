//! A schema with data, limits and an extension, behind the routes that a server
//! has: a service and a handler for requests, and the same for subscriptions.

use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering::Relaxed},
};

use axum::{
    Router,
    extract::{State, WebSocketUpgrade},
    http::HeaderMap,
    response::Response,
    routing::{get, post},
};
use compile_schema::{common, merged, mutation, query};
use graphql_turbo::{
    Data, MergedObject, MergedSubscription, Result, Schema, SchemaError, Value,
    dataloader::DataLoader,
    extensions::{Extension, ExtensionContext, ExtensionFactory, NextRequest},
    futures_util::future::BoxFuture,
    http::ALL_WEBSOCKET_PROTOCOLS,
    runtime::{TokioSpawner, TokioTimer},
};
use graphql_turbo_axum::{
    GraphQL, GraphQLProtocol, GraphQLRequest, GraphQLResponse, GraphQLSubscription,
    GraphQLWebSocket,
};

// Types of this crate, so nothing that is generic over them was compiled with
// `compile-schema`.
#[derive(MergedObject)]
struct Query(merged::Queries);

#[derive(MergedObject)]
struct Mutation(merged::Mutations);

#[derive(MergedSubscription)]
struct Subscription(merged::Subscriptions);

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
    let queries = merged::Queries(
        query::Query,
        merged::List0,
        merged::List1,
        merged::List2,
        merged::List3,
    );
    let mutations = merged::Mutations(mutation::Mutation, merged::Jobs0, merged::Jobs1);
    let subscriptions =
        merged::Subscriptions(common::Subscription, merged::Alerts0, merged::Alerts1);
    Schema::build(
        Query(queries),
        Mutation(mutations),
        Subscription(subscriptions),
    )
    .data(common::Store)
    .data(names)
    .limit_depth(16)
    .limit_complexity(1000)
    .extension(Requests::default())
    .finish()
}

async fn graphql(
    State(schema): State<AppSchema>,
    headers: HeaderMap,
    request: GraphQLRequest,
) -> GraphQLResponse {
    let request = request.into_inner().data(headers);
    schema.execute(request).await.into()
}

async fn subscribe(
    State(schema): State<AppSchema>,
    protocol: GraphQLProtocol,
    upgrade: WebSocketUpgrade,
) -> Response {
    upgrade
        .protocols(ALL_WEBSOCKET_PROTOCOLS)
        .on_upgrade(move |stream| {
            GraphQLWebSocket::new(stream, schema, protocol)
                .on_connection_init(login)
                .serve()
        })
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
        .route("/graphql", post(graphql))
        .route("/ws", get(subscribe))
        .with_state(schema);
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
