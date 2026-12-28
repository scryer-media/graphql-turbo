// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The directives of the field of a subscription run for each event, as they do for a
//! field of a query, in a schema of types as in a dynamic one.

#![cfg(all(feature = "resolvers", feature = "dynamic-schema"))]

use std::sync::Arc;

use futures_util::{Stream, StreamExt, stream};
use graphql_turbo::{
    BoxFuture, Context, CustomDirective, Directive, EmptyMutation, Error, ErrorCode, Executor,
    Object, PathSegment, Request, ResolveFut, Response, Schema, ServerError, ServerResult,
    Subscription, Value, dynamic,
    extensions::{Extension, ExtensionContext, ExtensionFactory, NextResolve, ResolveInfo},
    value,
};

struct Upper;

impl CustomDirective for Upper {
    fn resolve_field<'a>(
        &'a self,
        _ctx: &'a Context<'_>,
        resolve: ResolveFut<'a>,
    ) -> BoxFuture<'a, ServerResult<Option<Value>>> {
        Box::pin(async move {
            Ok(resolve.await?.map(|value| match value {
                Value::String(text) => Value::from(text.to_uppercase()),
                value => value,
            }))
        })
    }
}

#[Directive(location = "Field")]
fn upper() -> impl CustomDirective {
    Upper
}

struct Suffix(String);

impl CustomDirective for Suffix {
    fn resolve_field<'a>(
        &'a self,
        _ctx: &'a Context<'_>,
        resolve: ResolveFut<'a>,
    ) -> BoxFuture<'a, ServerResult<Option<Value>>> {
        Box::pin(async move {
            Ok(resolve.await?.map(|value| match value {
                Value::String(text) => Value::from(format!("{text}{}", self.0)),
                value => value,
            }))
        })
    }
}

#[Directive(location = "Field")]
fn suffix(text: String) -> impl CustomDirective {
    Suffix(text)
}

/// Refuses without a look at the field.
struct Deny;

impl CustomDirective for Deny {
    fn resolve_field<'a>(
        &'a self,
        ctx: &'a Context<'_>,
        _resolve: ResolveFut<'a>,
    ) -> BoxFuture<'a, ServerResult<Option<Value>>> {
        let error = ServerError::coded(ErrorCode::OperationNotSupported, "No.", Some(ctx.item.pos));
        Box::pin(async { Err(error) })
    }
}

#[Directive(location = "Field")]
fn deny() -> impl CustomDirective {
    Deny
}

/// Puts brackets around what the directives gave.
struct Brackets;

impl ExtensionFactory for Brackets {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(Self)
    }
}

impl Extension for Brackets {
    fn resolve<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        info: ResolveInfo<'a>,
        next: NextResolve<'a>,
    ) -> BoxFuture<'a, ServerResult<Option<Value>>> {
        Box::pin(async move {
            Ok(next.run(ctx, info).await?.map(|value| match value {
                Value::String(text) => Value::from(format!("[{text}]")),
                value => value,
            }))
        })
    }
}

struct Query;

#[Object]
impl Query {
    async fn one(&self) -> i32 {
        1
    }
}

struct Events;

#[Subscription(name = "Subscription")]
impl Events {
    async fn text(&self) -> impl Stream<Item = String> {
        stream::iter(["abc", "xyz"]).map(str::to_string)
    }

    async fn maybe(&self) -> impl Stream<Item = Option<String>> {
        stream::iter(["abc", "xyz"]).map(|it| Some(it.to_string()))
    }
}

fn static_schema(brackets: bool) -> impl Executor {
    let builder = Schema::build(Query, EmptyMutation, Events)
        .directive(upper)
        .directive(suffix)
        .directive(deny);
    let builder = if brackets {
        builder.extension(Brackets)
    } else {
        builder
    };
    builder.finish().unwrap()
}

fn dynamic_schema(brackets: bool) -> impl Executor {
    use dynamic::{
        Field, FieldFuture, Object, Subscription, SubscriptionField, SubscriptionFieldFuture,
        TypeRef,
    };
    let one = Field::new("one", TypeRef::named_nn(TypeRef::INT), |_| {
        FieldFuture::from_value(Some(Value::from(1)))
    });
    let texts = |name: &str, ty| {
        SubscriptionField::new(name, ty, |_| {
            SubscriptionFieldFuture::new(async {
                let texts = stream::iter(["abc", "xyz"]);
                Ok(texts.map(|it| Ok::<_, Error>(Value::from(it))))
            })
        })
    };
    let events = Subscription::new("Subscription")
        .field(texts("text", TypeRef::named_nn(TypeRef::STRING)))
        .field(texts("maybe", TypeRef::named(TypeRef::STRING)));
    let builder = dynamic::Schema::build("Query", None, Some("Subscription"))
        .register(Object::new("Query").field(one))
        .register(events)
        .directive(upper)
        .directive(suffix)
        .directive(deny);
    let builder = if brackets {
        builder.extension(Brackets)
    } else {
        builder
    };
    builder.finish().unwrap()
}

async fn run(document: &str, brackets: bool) -> [Vec<Response>; 2] {
    let run = |request: Request, all: graphql_turbo::AnyExecutor| async move {
        all.execute_stream(request, None).collect::<Vec<_>>().await
    };
    [
        run(document.into(), static_schema(brackets).into_any()).await,
        run(document.into(), dynamic_schema(brackets).into_any()).await,
    ]
}

async fn is_answered(document: &str, brackets: bool, expected: [Value; 2]) {
    for responses in run(document, brackets).await {
        assert!(responses.iter().all(Response::is_ok), "{responses:?}");
        let data: Vec<_> = responses.into_iter().map(|it| it.data).collect();
        assert_eq!(data, expected, "{document}");
    }
}

#[tokio::test]
async fn a_directive_runs_for_each_event() {
    is_answered(
        "subscription { text @upper }",
        false,
        [value!({ "text": "ABC" }), value!({ "text": "XYZ" })],
    )
    .await;
    // The extension is around the directives.
    is_answered(
        "subscription { text @upper }",
        true,
        [value!({ "text": "[ABC]" }), value!({ "text": "[XYZ]" })],
    )
    .await;
    is_answered(
        "subscription { text }",
        true,
        [value!({ "text": "[abc]" }), value!({ "text": "[xyz]" })],
    )
    .await;
}

#[tokio::test]
async fn several_directives_run_in_their_order() {
    is_answered(
        r#"subscription($s: String! = "-b") { t: text @suffix(text: $s) @upper }"#,
        false,
        [value!({ "t": "ABC-B" }), value!({ "t": "XYZ-B" })],
    )
    .await;
    is_answered(
        r#"subscription { t: text @upper @suffix(text: "-b") }"#,
        false,
        [value!({ "t": "ABC-b" }), value!({ "t": "XYZ-b" })],
    )
    .await;
}

#[tokio::test]
async fn a_directive_that_refuses_keeps_the_event_back() {
    for brackets in [false, true] {
        for (document, data, key) in [
            ("subscription { text @deny }", Value::Null, "text"),
            (
                "subscription { m: maybe @deny }",
                value!({ "m": null }),
                "m",
            ),
        ] {
            for responses in run(document, brackets).await {
                assert_eq!(responses.len(), 2, "{document}");
                for response in responses {
                    assert_eq!(response.data, data, "{document}");
                    assert_eq!(response.errors.len(), 1);
                    let error = &response.errors[0];
                    assert_eq!(error.code, Some(ErrorCode::OperationNotSupported));
                    assert_eq!(error.path(), [PathSegment::Field(key.to_string())]);
                }
            }
        }
    }
}
