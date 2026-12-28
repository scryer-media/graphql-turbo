// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::future::Future;
use std::sync::Arc;

use futures_util::{
    future::BoxFuture,
    stream::{BoxStream, FuturesOrdered, StreamExt},
};

use crate::{
    BatchRequest, BatchResponse, Data, LimitMode, Request, Response, int_width::OwnRules,
    request::share_limits,
};

/// Represents a GraphQL executor
pub trait Executor: Unpin + Clone + Send + Sync + 'static {
    /// Execute a GraphQL query.
    fn execute(&self, request: Request) -> impl Future<Output = Response> + Send;

    /// Execute a GraphQL batch query.
    fn execute_batch(
        &self,
        batch_request: BatchRequest,
    ) -> impl Future<Output = BatchResponse> + Send {
        async {
            match batch_request {
                BatchRequest::Single(request) => BatchResponse::Single(self.execute(request).await),
                BatchRequest::Batch(requests) => BatchResponse::Batch(
                    // Of one poll, so that they share the batches of a loader.
                    OwnRules::new(
                        FuturesOrdered::from_iter(
                            share_limits(requests).map(|request| self.execute(request)),
                        )
                        .collect(),
                    )
                    .await,
                ),
            }
        }
    }

    /// Execute a GraphQL subscription with session data.
    fn execute_stream(
        &self,
        request: Request,
        session_data: Option<Arc<Data>>,
    ) -> BoxStream<'static, Response>;

    /// Which limits a WebSocket connection has whose data does not say so. It is
    /// [`LimitMode::Strict`] unless this says otherwise, and that of
    /// [`SchemaBuilder::limit_mode`](crate::SchemaBuilder::limit_mode) for a schema. An
    /// executor around another one asks that one.
    fn limit_mode(&self) -> LimitMode {
        LimitMode::Strict
    }

    /// The same executor without its type. What serves requests holds this, so
    /// that it is compiled once and not again for each executor.
    fn into_any(self) -> AnyExecutor {
        AnyExecutor::new(self)
    }
}

/// An [`Executor`] of any type, which [`Executor::into_any`] makes. Cloning it is
/// cheap.
///
/// ```
/// use graphql_turbo::*;
///
/// struct Query;
///
/// #[Object]
/// impl Query {
///     async fn value(&self) -> i32 {
///         100
///     }
/// }
///
/// # tokio::runtime::Runtime::new().unwrap().block_on(async move {
/// let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
/// let executor: AnyExecutor = schema.into_any();
/// let response = executor.execute("{ value }".into()).await;
/// assert_eq!(response.data, value!({ "value": 100 }));
/// # });
/// ```
#[derive(Clone)]
pub struct AnyExecutor(pub(crate) Arc<dyn DynExecutor>);

impl AnyExecutor {
    pub(crate) fn new(executor: impl Executor) -> Self {
        Self(Arc::new(Typed(executor)))
    }
}

/// An [`Executor`] whose methods can be called through a pointer.
pub(crate) trait DynExecutor: Send + Sync {
    fn execute(&self, request: Request) -> BoxFuture<'_, Response>;

    fn execute_batch(&self, request: BatchRequest) -> BoxFuture<'_, BatchResponse>;

    fn execute_stream(
        self: Arc<Self>,
        request: Request,
        session_data: Option<Arc<Data>>,
    ) -> BoxStream<'static, Response>;

    fn limit_mode(&self) -> LimitMode;
}

struct Typed<E>(E);

impl<E: Executor> DynExecutor for Typed<E> {
    fn execute(&self, request: Request) -> BoxFuture<'_, Response> {
        Box::pin(self.0.execute(request))
    }

    fn execute_batch(&self, request: BatchRequest) -> BoxFuture<'_, BatchResponse> {
        Box::pin(self.0.execute_batch(request))
    }

    fn execute_stream(
        self: Arc<Self>,
        request: Request,
        session_data: Option<Arc<Data>>,
    ) -> BoxStream<'static, Response> {
        self.0.execute_stream(request, session_data)
    }

    fn limit_mode(&self) -> LimitMode {
        self.0.limit_mode()
    }
}

impl Executor for AnyExecutor {
    fn execute(&self, request: Request) -> impl Future<Output = Response> + Send {
        self.0.execute(request)
    }

    fn execute_batch(
        &self,
        batch_request: BatchRequest,
    ) -> impl Future<Output = BatchResponse> + Send {
        self.0.execute_batch(batch_request)
    }

    fn execute_stream(
        &self,
        request: Request,
        session_data: Option<Arc<Data>>,
    ) -> BoxStream<'static, Response> {
        self.0.clone().execute_stream(request, session_data)
    }

    fn limit_mode(&self) -> LimitMode {
        self.0.limit_mode()
    }

    fn into_any(self) -> AnyExecutor {
        self
    }
}
