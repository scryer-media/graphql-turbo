// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! A request goes the same way through a schema of Rust types and through one that was
//! made at run time.

#![cfg(feature = "dynamic-schema")]

use std::sync::{Arc, Mutex};

use futures_util::{StreamExt, future::BoxFuture, stream, stream::BoxStream};
use graphql_turbo::{
    AnyExecutor, BatchRequest, CacheControl, Context, Data, ErrorCode, Executor, PathSegment,
    Request, Response, ServerError, ServerResult, ValidationResult, Value, Variables,
    dynamic::{
        DynamicRequestExt, Field, FieldFuture, FieldValue, Object, Subscription, SubscriptionField,
        SubscriptionFieldFuture, TypeRef,
    },
    extensions::{
        Extension, ExtensionContext, ExtensionFactory, NextExecute, NextParseQuery,
        NextPrepareRequest, NextRequest, NextResolve, NextSubscribe, NextValidation, ResolveInfo,
    },
    parser::types::ExecutableDocument,
    value,
};

/// What a transport puts into the data of a session.
struct Session(i32);

fn value_of(ctx: &Context<'_>) -> i32 {
    let before = ctx.insert_http_header("x-value", "read");
    assert_eq!(before, None);
    ctx.data_opt::<Session>().map_or(0, |session| session.0)
}

struct Query;

#[graphql_turbo::Object]
impl Query {
    async fn value(&self, ctx: &Context<'_>) -> i32 {
        value_of(ctx)
    }
}

struct Mutation;

#[graphql_turbo::Object]
impl Mutation {
    async fn set(&self, ctx: &Context<'_>) -> i32 {
        value_of(ctx) + 1
    }
}

struct Ticks;

#[graphql_turbo::Subscription(name = "Subscription")]
impl Ticks {
    async fn ticks(&self, ctx: &Context<'_>) -> impl futures_util::Stream<Item = i32> + use<> {
        let first = ctx.data_opt::<Session>().map_or(0, |session| session.0);
        stream::iter([first, first + 1])
    }
}

fn field(name: &str, get: fn(&Context<'_>) -> i32) -> Field {
    Field::new(name, TypeRef::named_nn(TypeRef::INT), move |ctx| {
        FieldFuture::from_value(Some(get(ctx.ctx).into()))
    })
}

fn ticks() -> SubscriptionField {
    SubscriptionField::new("ticks", TypeRef::named_nn(TypeRef::INT), |ctx| {
        let first = ctx.data_opt::<Session>().map_or(0, |session| session.0);
        let ticks = [first, first + 1].map(|tick| Ok(Value::from(tick)));
        SubscriptionFieldFuture::new(async move { Ok(stream::iter(ticks)) })
    })
}

/// A schema of each kind, on whose builder the same is called.
macro_rules! both {
    ($($setters:tt)*) => {
        [
            graphql_turbo::Schema::build(Query, Mutation, Ticks)
                $($setters)*
                .finish()
                .unwrap()
                .into_any(),
            graphql_turbo::dynamic::Schema::build("Query", Some("Mutation"), Some("Subscription"))
                .register(Object::new("Query").field(field("value", value_of)))
                .register(Object::new("Mutation").field(field("set", |ctx| value_of(ctx) + 1)))
                .register(Subscription::new("Subscription").field(ticks()))
                $($setters)*
                .finish()
                .unwrap()
                .into_any(),
        ]
    };
}

/// Notes when each hook begins, and when the one around the operation ends.
#[derive(Clone, Default)]
struct Told {
    hooks: Arc<Mutex<Vec<String>>>,
    /// Lets each document pass, whatever it asks for.
    checks_nothing: bool,
    /// How long it says that each response may be cached.
    max_age: Option<i32>,
}

impl Told {
    fn note(&self, hook: impl Into<String>) {
        self.hooks.lock().unwrap().push(hook.into());
    }

    fn take(&self) -> Vec<String> {
        std::mem::take(&mut self.hooks.lock().unwrap())
    }
}

impl ExtensionFactory for Told {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(self.clone())
    }
}

impl Extension for Told {
    fn request<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        next: NextRequest<'a>,
    ) -> BoxFuture<'a, Response> {
        Box::pin(async move {
            self.note("request");
            let response = next.run(ctx).await;
            self.note("answered");
            response
        })
    }

    fn subscribe<'s>(
        &self,
        ctx: &ExtensionContext<'_>,
        stream: BoxStream<'s, Response>,
        next: NextSubscribe<'_>,
    ) -> BoxStream<'s, Response> {
        self.note("subscribe");
        next.run(ctx, stream)
    }

    fn prepare_request<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        request: Request,
        next: NextPrepareRequest<'a>,
    ) -> BoxFuture<'a, ServerResult<Request>> {
        // The data of a session is there from the start.
        let session = ctx.data_opt::<Session>().map(|session| session.0);
        self.note(format!("prepare {session:?}"));
        Box::pin(async move { next.run(ctx, request).await })
    }

    fn parse_query<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        query: &'a str,
        variables: &'a Variables,
        next: NextParseQuery<'a>,
    ) -> BoxFuture<'a, ServerResult<Arc<ExecutableDocument>>> {
        self.note("parse");
        Box::pin(async move { next.run(ctx, query, variables).await })
    }

    fn validation<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        next: NextValidation<'a>,
    ) -> BoxFuture<'a, Result<ValidationResult, Vec<ServerError>>> {
        self.note("validate");
        Box::pin(async move {
            if self.checks_nothing {
                return Ok(ValidationResult::default());
            }
            next.run(ctx).await
        })
    }

    fn execute<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        operation_name: Option<&'a str>,
        next: NextExecute<'a>,
    ) -> BoxFuture<'a, Response> {
        Box::pin(async move {
            self.note(format!("execute {operation_name:?}"));
            let response = next.run(ctx, operation_name).await;
            self.note("executed");
            match self.max_age {
                Some(max_age) => response.cache_control(CacheControl {
                    max_age,
                    ..Default::default()
                }),
                None => response,
            }
        })
    }

    fn resolve<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        info: ResolveInfo<'a>,
        next: NextResolve<'a>,
    ) -> BoxFuture<'a, ServerResult<Option<Value>>> {
        self.note(format!("resolve {}.{}", info.parent_type, info.name));
        Box::pin(async move { next.run(ctx, info).await })
    }
}

fn session(number: i32) -> Option<Arc<Data>> {
    let mut data = Data::default();
    data.insert(Session(number));
    Some(Arc::new(data))
}

/// The data of each response, and its headers.
async fn all_of(
    schema: &AnyExecutor,
    request: impl Into<Request>,
    session: Option<Arc<Data>>,
) -> Vec<(Value, Option<String>)> {
    let responses = schema.execute_stream(request.into(), session);
    let responses: Vec<_> = responses.collect().await;
    responses.into_iter().map(parts).collect()
}

fn parts(response: Response) -> (Value, Option<String>) {
    assert_eq!(response.errors, []);
    let header = response.http_headers.get("x-value");
    let header = header.map(|value| value.to_str().unwrap().to_owned());
    (response.data, header)
}

#[tokio::test]
async fn the_hooks_are_called_in_the_same_order() {
    let told = Told::default();
    for schema in both!(.extension(told.clone())) {
        schema.execute("query A { value }".into()).await;
        assert_eq!(
            told.take(),
            [
                "request",
                "prepare None",
                "parse",
                "validate",
                "execute Some(\"A\")",
                "resolve Query.value",
                "executed",
                "answered",
            ]
        );

        all_of(&schema, "mutation { set }", session(1)).await;
        assert_eq!(
            told.take(),
            [
                "subscribe",
                "prepare Some(1)",
                "parse",
                "validate",
                "execute None",
                "resolve Mutation.set",
                "executed",
            ]
        );

        all_of(&schema, "subscription { ticks }", session(1)).await;
        assert_eq!(
            told.take(),
            [
                "subscribe",
                "prepare Some(1)",
                "parse",
                "validate",
                "execute None",
                "resolve Subscription.ticks",
                "executed",
                "execute None",
                "resolve Subscription.ticks",
                "executed",
            ]
        );
    }
}

#[tokio::test]
async fn the_data_and_the_headers_are_those_of_the_request() {
    let header = |text: &str| Some(text.to_owned());
    for schema in both!() {
        let own = |query: &str| Request::new(query).data(Session(7));
        let response = schema.execute(own("{ value }")).await;
        assert_eq!(parts(response), (value!({ "value": 7 }), header("read")));

        // A stream has the data of its session as well, and that of the request first.
        for (request, data) in [
            (Request::new("{ value }"), value!({ "value": 3 })),
            (own("{ value }"), value!({ "value": 7 })),
            (own("mutation { set }"), value!({ "set": 8 })),
        ] {
            let responses = all_of(&schema, request, session(3)).await;
            assert_eq!(responses, [(data, header("read"))]);
        }
        let ticks = |first: i32| {
            [
                (value!({ "ticks": first }), None),
                (value!({ "ticks": (first + 1) }), None),
            ]
        };
        let query = "subscription { ticks }";
        assert_eq!(all_of(&schema, query, None).await, ticks(0));
        assert_eq!(all_of(&schema, query, session(3)).await, ticks(3));
        assert_eq!(all_of(&schema, own(query), session(3)).await, ticks(7));

        let batch = BatchRequest::Batch(vec![own("{ value }"), Request::new("{ value }")]);
        let response = schema.execute_batch(batch).await;
        // Of such a header there is one for all.
        let headers = response.http_headers();
        assert_eq!(headers.len(), 1);
        assert_eq!(headers["x-value"], "read");
        assert_eq!(
            serde_json::to_string(&response).unwrap(),
            r#"[{"data":{"value":7}},{"data":{"value":0}}]"#
        );
    }
}

/// Answers with a request that has only the query of the one that came.
struct Replaced;

impl ExtensionFactory for Replaced {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(Self)
    }
}

impl Extension for Replaced {
    fn prepare_request<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        request: Request,
        next: NextPrepareRequest<'a>,
    ) -> BoxFuture<'a, ServerResult<Request>> {
        Box::pin(async move {
            let request = next.run(ctx, request).await?;
            Ok(Request::new(request.query).data(Session(5)))
        })
    }
}

#[tokio::test]
async fn an_extension_does_not_lose_the_root_value() {
    let root = |name: &str| {
        Field::new(name, TypeRef::named_nn(TypeRef::INT), |ctx| {
            let root = *ctx.parent_value.try_downcast_ref::<i32>().unwrap();
            let session = ctx.data_opt::<Session>().map_or(0, |session| session.0);
            FieldFuture::from_value(Some((root + session).into()))
        })
    };
    let schema = graphql_turbo::dynamic::Schema::build("Query", Some("Mutation"), None)
        .register(Object::new("Query").field(root("value")))
        .register(Object::new("Mutation").field(root("set")))
        .extension(Replaced)
        .finish()
        .unwrap();
    for (query, data) in [
        ("{ value }", value!({ "value": 105 })),
        ("mutation { set }", value!({ "set": 105 })),
    ] {
        // The data of the request is the extension's to replace.
        let request = Request::new(query).data(Session(7));
        let request = request.root_value(FieldValue::owned_any(100));
        let response = schema.execute(request).await;
        assert_eq!(parts(response).0, data);
    }
}

/// Nobody was told of `__schema` in a dynamic schema that does not allow it.
#[tokio::test]
async fn the_hooks_are_called_for_what_is_refused() {
    let told = Told::default();
    for schema in both!(.extension(told.clone()).disable_introspection()) {
        for (query, field, data) in [
            ("{ __schema { __typename } value }", "__schema", Value::Null),
            (
                r#"{ __type(name: "Query") { name } value }"#,
                "__type",
                value!({ "__type": null, "value": 0 }),
            ),
        ] {
            let response = schema.execute(query.into()).await;
            assert_eq!(response.data, data);
            assert_eq!(response.errors.len(), 1);
            let error = &response.errors[0];
            assert_eq!(error.message, "Introspection is disabled.");
            assert_eq!(error.code, Some(ErrorCode::IntrospectionDisabled));
            assert_eq!(error.path(), [PathSegment::Field(field.into())]);
            let told = told.take();
            let resolved = told.iter().filter(|hook| hook.starts_with("resolve"));
            assert_eq!(
                resolved.clone().next(),
                Some(&format!("resolve Query.{field}"))
            );
        }
    }
}

/// What an extension says of a response is kept, whether it is of a stream or not.
#[tokio::test]
async fn an_extension_has_the_last_word_on_the_cache() {
    let told = Told {
        max_age: Some(60),
        ..Default::default()
    };
    for schema in both!(.extension(told.clone())) {
        let response = schema.execute("{ value }".into()).await;
        assert_eq!(response.cache_control.max_age, 60);
        let responses = schema.execute_stream("{ value }".into(), None);
        let responses: Vec<_> = responses.collect().await;
        assert_eq!(responses.len(), 1);
        assert_eq!(responses[0].cache_control.max_age, 60);
    }
}

/// The checks refuse it, unless an extension has none of them done.
#[tokio::test]
async fn there_is_no_answer_without_a_root() {
    let told = Told {
        checks_nothing: true,
        ..Default::default()
    };
    let schemas = [
        graphql_turbo::Schema::build(
            Query,
            graphql_turbo::EmptyMutation,
            graphql_turbo::EmptySubscription,
        )
        .extension(told.clone())
        .finish()
        .unwrap()
        .into_any(),
        graphql_turbo::dynamic::Schema::build("Query", None, None)
            .register(Object::new("Query").field(field("value", value_of)))
            .extension(told)
            .finish()
            .unwrap()
            .into_any(),
    ];
    for schema in schemas {
        for (query, message) in [
            ("mutation { set }", "Schema is not configured for mutation."),
            (
                "subscription { ticks }",
                "Schema is not configured for subscription.",
            ),
        ] {
            let responses = schema.execute_stream(query.into(), None);
            let responses: Vec<_> = responses.collect().await;
            assert_eq!(responses.len(), 1, "{query}");
            assert_eq!(responses[0].data, Value::Null);
            assert_eq!(responses[0].errors.len(), 1);
            let error = &responses[0].errors[0];
            assert_eq!(error.message, message);
            assert_eq!(error.code, Some(ErrorCode::OperationNotSupported));
        }
    }
}
