// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Names the types of other crates that are in the public signatures of
//! `graphql-turbo`, through `graphql-turbo`: this crate has no other dependency, so
//! that it compiles is the test.
#![forbid(unsafe_code)]
#![deny(warnings)]

use std::{sync::Arc, time::Duration};

use graphql_turbo::{
    BatchResponse, BoxFuture, BoxStream, ConstValue, Context, Data, EmptyMutation,
    EmptySubscription, Executor, Guard, GuardExt, Name, Number, ParseNumberError,
    ParseRequestError, Pos, Positioned, Request, Response, Result, Schema, SelectionField,
    ServerResult, Value, Variables,
    dataloader::{DataLoader, Loader, NoCache},
    extensions::{Extension, ExtensionContext, NextParseQuery, NextSubscribe},
    guard::{And, Or},
    http::{Bytes, HeaderMap, HeaderName, HeaderValue, HttpResponse, StatusCode},
    parser::{
        self,
        types::{Directive, ExecutableDocument, Field, Selection},
    },
    runtime::{FutureObj, Spawn, SpawnError, Timer},
};

/// What an argument is before the variables are put into it.
pub fn argument<'a>(
    field: &'a Field,
    directive: &'a Directive,
) -> [Option<&'a Positioned<parser::Value>>; 2] {
    [field.get_argument("id"), directive.get_argument("if")]
}

/// The name of a variable that an argument is.
pub fn variable(value: &parser::Value) -> Option<&Name> {
    match value {
        parser::Value::Variable(name) => Some(name),
        _ => None,
    }
}

/// The value of an argument whose variables have one.
pub fn with_variables(value: parser::Value, variables: &Variables) -> Option<ConstValue> {
    value
        .into_const_with(|name| variables.get(&name).cloned().ok_or(()))
        .ok()
}

/// What an argument is with its variables.
pub fn arguments(field: SelectionField<'_>) -> ServerResult<Vec<(Name, Value)>> {
    field.arguments()
}

/// The two names of a value without variables are of one type.
pub fn same(value: parser::ConstValue) -> Value {
    let value: ConstValue = value;
    value
}

/// A number of a text.
pub fn number(text: &str) -> Result<Number, ParseNumberError> {
    text.parse()
}

/// A guard that the methods of two others return.
pub fn guard<A: Guard, B: Guard, C: Guard>(a: A, b: B, c: C) -> Or<And<A, B>, C>
where
    And<A, B>: Guard,
{
    a.and(b).or(c)
}

/// What a response is over HTTP.
pub fn over_http(response: BatchResponse) -> HttpResponse<Vec<u8>> {
    let _: StatusCode = response.http_status();
    let _: HeaderMap = response.http_headers();
    let _: Option<(HeaderName, HeaderValue)> = response.http_headers_iter().next();
    response.into_http()
}

/// The status of a request that is none.
pub fn status(error: &ParseRequestError) -> StatusCode {
    error.http_status()
}

/// Sets a header with the types that the methods of the context take.
pub fn header(ctx: &Context<'_>, name: HeaderName, value: HeaderValue) -> Option<HeaderValue> {
    ctx.insert_http_header(name, value)
}

/// The bytes that are a scalar.
pub fn bytes(bytes: Bytes) -> graphql_turbo::Bytes {
    bytes.into()
}

/// An executor with every method that has to be written.
#[derive(Clone)]
pub struct Executing(pub Schema<Query, EmptyMutation, EmptySubscription>);

impl Executor for Executing {
    async fn execute(&self, request: Request) -> Response {
        self.0.execute(request).await
    }

    fn execute_stream(
        &self,
        request: Request,
        _session_data: Option<Arc<Data>>,
    ) -> BoxStream<'static, Response> {
        self.0.execute_stream(request)
    }
}

/// A root.
pub struct Query;

#[graphql_turbo::Object]
impl Query {
    async fn status(&self) -> i32 {
        i32::from(StatusCode::OK.as_u16())
    }
}

/// An extension that reads the document.
pub struct Reader;

impl Extension for Reader {
    fn subscribe<'s>(
        &self,
        ctx: &ExtensionContext<'_>,
        stream: BoxStream<'s, Response>,
        next: NextSubscribe<'_>,
    ) -> BoxStream<'s, Response> {
        next.run(ctx, stream)
    }

    fn parse_query<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        query: &'a str,
        variables: &'a Variables,
        next: NextParseQuery<'a>,
    ) -> BoxFuture<'a, ServerResult<Arc<ExecutableDocument>>> {
        Box::pin(async move {
            let document = next.run(ctx, query, variables).await?;
            for (_, operation) in document.operations.iter() {
                for item in &operation.node.selection_set.node.items {
                    let _: Pos = item.pos;
                    if let Selection::Field(field) = &item.node {
                        let _ = field.node.get_argument("id").map(|id| variable(&id.node));
                    }
                }
            }
            Ok(document)
        })
    }
}

/// A runtime.
#[derive(Clone)]
pub struct Runtime;

impl Spawn for Runtime {
    fn spawn_obj(&self, _future: FutureObj<'static, ()>) -> Result<(), SpawnError> {
        Err(SpawnError::shutdown())
    }
}

impl Timer for Runtime {
    fn delay(&self, _duration: Duration) -> BoxFuture<'static, ()> {
        Box::pin(async {})
    }
}

/// A loader on it.
pub fn loader<L: Loader<u64>>(loader: L) -> DataLoader<L, NoCache> {
    DataLoader::new(loader, Runtime, Runtime)
}
