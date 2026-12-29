// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Fields with one name in the response are one field, so they need the same arguments
//! and the same custom directives: nothing that is written may be left out. This is so
//! with and without the check for it, in a schema of types as in a dynamic one.

#![cfg(all(feature = "resolvers", feature = "dynamic-schema"))]

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use futures_util::{Stream, StreamExt, stream};
use graphql_turbo::{
    AnyExecutor, BoxFuture, Context, CustomDirective, Directive, EmptyMutation, Error, ErrorCode,
    Executor, Object, PathSegment, Request, ResolveFut, Response, Schema, ServerError,
    ServerResult, Subscription, ValidationMode, Value, dynamic, value,
};

/// How often a resolver ran, and how many directives did.
#[derive(Clone, Default)]
struct Ran {
    resolvers: Arc<AtomicUsize>,
    around: Arc<AtomicUsize>,
}

/// Refuses without a look at the field.
struct Auth;

impl CustomDirective for Auth {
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
fn auth() -> impl CustomDirective {
    Auth
}

struct Around;

impl CustomDirective for Around {
    fn resolve_field<'a>(
        &'a self,
        ctx: &'a Context<'_>,
        resolve: ResolveFut<'a>,
    ) -> BoxFuture<'a, ServerResult<Option<Value>>> {
        ctx.data_unchecked::<Ran>()
            .around
            .fetch_add(1, Ordering::SeqCst);
        Box::pin(resolve)
    }
}

#[Directive(location = "Field")]
fn around(#[graphql(default)] by: i32) -> impl CustomDirective {
    let _ = by;
    Around
}

fn called(ctx: &Context<'_>) -> i32 {
    ctx.data_unchecked::<Ran>()
        .resolvers
        .fetch_add(1, Ordering::SeqCst);
    1
}

struct Node;

#[Object]
impl Node {
    async fn public(&self) -> i32 {
        1
    }

    async fn secret(&self, ctx: &Context<'_>) -> i32 {
        called(ctx)
    }

    async fn node(&self, ctx: &Context<'_>) -> Node {
        called(ctx);
        Node
    }

    async fn maybe(&self, ctx: &Context<'_>) -> Option<Node> {
        called(ctx);
        Some(Node)
    }
}

struct Query;

#[Object]
impl Query {
    async fn node(&self) -> Node {
        Node
    }

    async fn maybe(&self, ctx: &Context<'_>) -> Option<Node> {
        called(ctx);
        Some(Node)
    }

    async fn public(&self) -> i32 {
        1
    }

    async fn by(&self, ctx: &Context<'_>, a: Option<i32>, b: Option<Vec<i32>>) -> Node {
        let _ = (a, b);
        called(ctx);
        Node
    }
}

struct Events;

#[Subscription(name = "Subscription")]
impl Events {
    async fn nodes(&self, ctx: &Context<'_>) -> impl Stream<Item = Node> + use<> {
        called(ctx);
        stream::iter([Node])
    }

    async fn by(&self, ctx: &Context<'_>, a: Option<i32>) -> impl Stream<Item = Node> + use<> {
        let _ = a;
        called(ctx);
        stream::iter([Node])
    }
}

fn dynamic_builder() -> dynamic::SchemaBuilder {
    use dynamic::{
        Field, FieldFuture, FieldValue, InputValue, Object, Schema, Subscription,
        SubscriptionField, SubscriptionFieldFuture, TypeRef,
    };
    let a = || InputValue::new("a", TypeRef::named(TypeRef::INT));
    let public = || {
        Field::new("public", TypeRef::named_nn(TypeRef::INT), |_| {
            FieldFuture::from_value(Some(Value::from(1)))
        })
    };
    let maybe = || {
        Field::new("maybe", TypeRef::named("Node"), |ctx| {
            called(ctx.ctx);
            FieldFuture::Value(Some(FieldValue::owned_any(())))
        })
    };
    let node = |counts: bool| {
        Field::new("node", TypeRef::named_nn("Node"), move |ctx| {
            if counts {
                called(ctx.ctx);
            }
            FieldFuture::Value(Some(FieldValue::owned_any(())))
        })
    };
    let secret = Field::new("secret", TypeRef::named_nn(TypeRef::INT), |ctx| {
        FieldFuture::from_value(Some(Value::from(called(ctx.ctx))))
    });
    let nodes = |name: &str| {
        SubscriptionField::new(name, TypeRef::named_nn("Node"), |ctx| {
            called(ctx.ctx);
            SubscriptionFieldFuture::new(async {
                Ok(stream::iter([Ok::<_, Error>(FieldValue::owned_any(()))]))
            })
        })
    };
    let by = Field::new("by", TypeRef::named_nn("Node"), |ctx| {
        called(ctx.ctx);
        FieldFuture::Value(Some(FieldValue::owned_any(())))
    })
    .argument(a())
    .argument(InputValue::new("b", TypeRef::named_nn_list(TypeRef::INT)));
    let all = Object::new("Node")
        .field(public())
        .field(secret)
        .field(node(true))
        .field(maybe());
    let query = Object::new("Query")
        .field(public())
        .field(node(false))
        .field(maybe())
        .field(by);
    Schema::build("Query", None, Some("Subscription"))
        .register(all)
        .register(query)
        .register(
            Subscription::new("Subscription")
                .field(nodes("nodes"))
                .field(nodes("by").argument(a())),
        )
}

/// The schema of types and the dynamic one.
fn schemas(mode: ValidationMode, nested: usize) -> [AnyExecutor; 2] {
    let of_types = Schema::build(Query, EmptyMutation, Events)
        .directive(auth)
        .directive(around)
        .validation_mode(mode)
        .limit_nested_directives(nested)
        .finish()
        .unwrap();
    let dynamic = dynamic_builder()
        .directive(auth)
        .directive(around)
        .validation_mode(mode)
        .limit_nested_directives(nested)
        .finish()
        .unwrap();
    [of_types.into_any(), dynamic.into_any()]
}

/// The answers, each with what ran for it.
async fn run(document: &str, mode: ValidationMode, nested: usize) -> Vec<(Response, Ran)> {
    let mut all = Vec::new();
    for schema in schemas(mode, nested) {
        let ran = Ran::default();
        let request = Request::new(document).data(ran.clone());
        let mut responses = schema
            .execute_stream(request, None)
            .collect::<Vec<_>>()
            .await;
        assert_eq!(responses.len(), 1, "{document}: {responses:?}");
        all.push((responses.remove(0), ran));
    }
    all
}

fn resolvers(ran: &Ran) -> usize {
    ran.resolvers.load(Ordering::SeqCst)
}

const DIFFERING: [&str; 7] = [
    "{ maybe { public } maybe @auth { secret } }",
    "{ maybe @auth { secret } maybe { secret } }",
    "{ maybe @include(if: true) { public } maybe @auth { secret } }",
    "{ maybe @around { secret } maybe @around(by: 1) { secret } }",
    "{ maybe @around @auth { secret } maybe @auth @around { secret } }",
    "{ maybe { public } ...F } fragment F on Query { ... on Query { maybe @auth { secret } } }",
    // Through a longer list of fields, which has an index.
    "{ a: public b: public c: public d: public e: public f: public g: public h: public \
       i: public j: public k: public l: public m: public n: public o: public p: public \
       q: public r: public maybe { public } maybe @auth { secret } }",
];

#[tokio::test]
async fn a_document_with_differing_directives_is_refused() {
    for document in DIFFERING {
        for (response, ran) in run(document, ValidationMode::Strict, 64).await {
            assert_eq!(response.data, Value::Null, "{document}");
            assert_eq!(response.errors.len(), 1, "{document}: {response:?}");
            let error = &response.errors[0];
            assert_eq!(error.code, Some(ErrorCode::ValidationFailed));
            assert_eq!(
                error.message,
                "Fields \"maybe\" conflict because they have differing directives. Use different \
                 aliases on the fields to fetch both if this was intentional."
            );
            assert_eq!(resolvers(&ran), 0, "{document}");
        }
    }
}

#[tokio::test]
async fn without_the_check_it_is_an_error_of_the_field() {
    for document in DIFFERING {
        for (response, ran) in run(document, ValidationMode::Fast, 64).await {
            let data = serde_json::to_value(&response.data).unwrap();
            assert_eq!(data["maybe"], serde_json::Value::Null, "{document}");
            assert!(data.is_object(), "{document}");
            assert_eq!(response.errors.len(), 1, "{document}: {response:?}");
            let error = &response.errors[0];
            assert_eq!(error.code, Some(ErrorCode::ValidationFailed));
            assert_eq!(error.path(), [PathSegment::Field("maybe".into())]);
            assert_eq!(resolvers(&ran), 0, "{document}");
            assert_eq!(ran.around.load(Ordering::SeqCst), 0, "{document}");
        }
    }
    // A field without selections has nothing to merge, but its directive counts. So does
    // one that is there twice, which another rule refuses otherwise.
    for document in [
        "{ node { public maybe { secret secret @auth } } }",
        "{ node { public maybe { secret @auth secret } } }",
        "{ node { public maybe { secret @around secret @around @around } } }",
    ] {
        for (response, ran) in run(document, ValidationMode::Fast, 64).await {
            assert_eq!(
                response.data,
                value!({ "node": { "public": 1, "maybe": null } })
            );
            assert_eq!(response.errors.len(), 1);
            assert_eq!(resolvers(&ran), 1, "{document}");
        }
    }
}

#[tokio::test]
async fn a_subscription_does_not_start() {
    let document = "subscription { nodes { public } nodes @auth { secret } }";
    for mode in [ValidationMode::Strict, ValidationMode::Fast] {
        for (response, ran) in run(document, mode, 64).await {
            assert_eq!(response.data, Value::Null);
            assert_eq!(response.errors.len(), 1, "{response:?}");
            assert_eq!(response.errors[0].code, Some(ErrorCode::ValidationFailed));
            assert_eq!(resolvers(&ran), 0);
        }
    }
}

/// A field with other arguments is another one, whose answer is not that of the first.
#[tokio::test]
async fn differing_arguments_are_refused_too() {
    let message = "Fields \"by\" conflict because they have differing arguments. Use different \
                   aliases on the fields to fetch both if this was intentional.";
    for document in [
        "{ by(a: 1) { public } by(a: 2) { public } }",
        "{ by(a: 1) { public } by { public } }",
        "{ by { public } ...F } fragment F on Query { by(b: [1]) { public } }",
        "{ by(b: [1, 2]) { public } by(b: [2, 1]) { public } }",
        "query($a: Int = 1) { by(a: $a) { public } by(a: 1) { public } }",
        // The arguments are what is told of a field that differs in both.
        "{ by(a: 1) { public } by(a: 2) @auth { public } }",
        "{ a: public b: public c: public d: public e: public f: public g: public h: public \
           i: public j: public k: public l: public m: public n: public o: public p: public \
           q: public r: public by { public } by(a: 1) { public } }",
    ] {
        for (response, ran) in run(document, ValidationMode::Fast, 64).await {
            assert_eq!(response.errors.len(), 1, "{document}: {response:?}");
            let error = &response.errors[0];
            assert_eq!(error.code, Some(ErrorCode::ValidationFailed));
            assert_eq!(error.message, message, "{document}");
            assert_eq!(error.path(), [PathSegment::Field("by".into())]);
            assert_eq!(resolvers(&ran), 0, "{document}");
        }
    }
    // So is one that has the name by an alias.
    for (response, ran) in run(
        "{ x: public x: maybe { public } }",
        ValidationMode::Fast,
        64,
    )
    .await
    {
        assert_eq!(response.errors.len(), 1, "{response:?}");
        assert_eq!(
            response.errors[0].message,
            "Fields \"x\" conflict because they are different fields. Use different aliases on \
             the fields to fetch both if this was intentional."
        );
        assert_eq!(resolvers(&ran), 0);
    }
    let document = "subscription { by(a: 1) { public } by(a: 2) { public } }";
    for mode in [ValidationMode::Strict, ValidationMode::Fast] {
        for (response, ran) in run(document, mode, 64).await {
            assert_eq!(response.data, Value::Null);
            assert_eq!(response.errors.len(), 1, "{response:?}");
            assert_eq!(response.errors[0].message, message);
            assert_eq!(resolvers(&ran), 0);
        }
    }
    for document in [
        "{ by(a: 1, b: [2]) { public } by(b: [2], a: 1) { public } }",
        "query($a: Int = 1) { by(a: $a) { public } by(a: $a) { public } }",
        "{ by { public } by { public } }",
        "subscription { by(a: 1) { public } by(a: 1) { public } }",
    ] {
        for mode in [ValidationMode::Strict, ValidationMode::Fast] {
            for (response, ran) in run(document, mode, 64).await {
                assert_eq!(response.errors, [], "{document}");
                assert_eq!(response.data, value!({ "by": { "public": 1 } }));
                assert_eq!(resolvers(&ran), 1, "{document}");
            }
        }
    }
}

#[tokio::test]
async fn equal_directives_run_once() {
    for mode in [ValidationMode::Strict, ValidationMode::Fast] {
        for (document, count) in [
            (
                "{ maybe @around(by: 1) { public } maybe @around(by: 1) { secret } }",
                1,
            ),
            // The two that say whether a field is there are of each place alone.
            (
                "{ maybe @include(if: true) @around { public } \
                   maybe @around @skip(if: false) { secret } }",
                1,
            ),
            (
                "{ maybe @include(if: true) { public } maybe { secret } }",
                0,
            ),
            // This one is not there.
            (
                "{ maybe @around { public secret } maybe @skip(if: true) @around { public } }",
                1,
            ),
        ] {
            for (response, ran) in run(document, mode, 64).await {
                assert!(response.is_ok(), "{document}: {response:?}");
                assert_eq!(
                    response.data,
                    value!({ "maybe": { "public": 1, "secret": 1 } })
                );
                assert_eq!(ran.around.load(Ordering::SeqCst), count, "{document}");
            }
        }
    }
}

/// Fields of two objects are never merged, so they may differ.
#[tokio::test]
async fn fields_of_different_objects_may_differ() {
    let document = "{ a: node { public @around } b: node { public } }";
    for (response, _) in run(document, ValidationMode::Strict, 64).await {
        assert_eq!(
            response.data,
            value!({ "a": { "public": 1 }, "b": { "public": 1 } })
        );
    }
}

/// What is merged from several places has no more directives inside of each other than the
/// limit allows.
#[tokio::test]
async fn merging_does_not_nest_more_directives_than_allowed() {
    let count = |ran: &Ran| ran.around.load(Ordering::SeqCst);
    let split = "{ node @around { public } node { node @around { public } } }";
    for (response, ran) in run(split, ValidationMode::Strict, 1).await {
        assert_eq!(
            response.errors[0].code,
            Some(ErrorCode::ValidationFailed),
            "{response:?}"
        );
        assert_eq!(count(&ran), 0);
    }
    for (response, ran) in run(split, ValidationMode::Fast, 1).await {
        assert_eq!(response.errors.len(), 1, "{response:?}");
        assert!(count(&ran) <= 1);
    }
    // With the same ones in both places, the limit counts what will run.
    let same = "{ node @around { public } node @around { node @around { public } } }";
    for mode in [ValidationMode::Strict, ValidationMode::Fast] {
        for (response, ran) in run(same, mode, 1).await {
            assert_eq!(
                response.errors[0].code,
                Some(ErrorCode::TooManyNestedDirectives)
            );
            assert_eq!(count(&ran), 0);
        }
        for (response, ran) in run(same, mode, 2).await {
            assert!(response.is_ok(), "{response:?}");
            assert_eq!(count(&ran), 2);
        }
    }
}
