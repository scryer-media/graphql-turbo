// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! With `introspection_only` nothing of the application runs, for the schema as for one
//! request, in a schema of types as in a dynamic one.

#![cfg(all(feature = "resolvers", feature = "dynamic-schema"))]

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use futures_util::{Stream, StreamExt, stream};
use graphql_turbo::{
    BoxFuture, Context, CustomDirective, Directive, ErrorCode, Executor, ID, Object, Request,
    ResolveFut, Response, Schema, ServerResult, Subscription, Value, dynamic,
    extensions::{Extension, ExtensionContext, ExtensionFactory, NextResolve, ResolveInfo},
    value,
};

/// How many resolvers were called.
#[derive(Clone, Default)]
struct Calls(Arc<AtomicUsize>);

impl Calls {
    fn add(&self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }

    fn count(&self) -> usize {
        self.0.load(Ordering::SeqCst)
    }
}

/// Answers without the resolver.
struct Cached;

impl CustomDirective for Cached {
    fn resolve_field<'a>(
        &'a self,
        _ctx: &'a Context<'_>,
        _resolve: ResolveFut<'a>,
    ) -> BoxFuture<'a, ServerResult<Option<Value>>> {
        Box::pin(async { Ok(Some(Value::from("kept"))) })
    }
}

#[Directive(location = "Field")]
fn cached() -> impl CustomDirective {
    Cached
}

/// The same as an extension, for the fields of the application.
struct Answers;

impl ExtensionFactory for Answers {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(Self)
    }
}

impl Extension for Answers {
    fn resolve<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        info: ResolveInfo<'a>,
        next: NextResolve<'a>,
    ) -> BoxFuture<'a, ServerResult<Option<Value>>> {
        Box::pin(async move {
            if info.is_for_introspection || info.name.starts_with("__") {
                next.run(ctx, info).await
            } else {
                Ok(Some(Value::from("kept")))
            }
        })
    }
}

struct User;

#[Object]
impl User {
    async fn id(&self) -> ID {
        "1".into()
    }
}

struct Query;

#[Object]
impl Query {
    async fn value(&self, ctx: &Context<'_>) -> String {
        ctx.data_unchecked::<Calls>().add();
        "secret".to_string()
    }

    #[graphql(entity)]
    async fn user(&self, ctx: &Context<'_>, id: ID) -> User {
        assert_eq!(id.as_str(), "1");
        ctx.data_unchecked::<Calls>().add();
        User
    }
}

struct Mutation;

#[Object]
impl Mutation {
    async fn change(&self, ctx: &Context<'_>) -> String {
        ctx.data_unchecked::<Calls>().add();
        "changed".to_string()
    }
}

struct Events;

#[Subscription(name = "Subscription")]
impl Events {
    async fn ticks(&self, ctx: &Context<'_>) -> impl Stream<Item = i32> {
        ctx.data_unchecked::<Calls>().add();
        stream::iter([1, 2])
    }
}

fn static_schema(calls: &Calls, only: bool, answers: bool) -> Schema<Query, Mutation, Events> {
    let mut builder = Schema::build(Query, Mutation, Events)
        .directive(cached)
        .data(calls.clone());
    if only {
        builder = builder.introspection_only();
    }
    if answers {
        builder = builder.extension(Answers);
    }
    builder.finish().unwrap()
}

fn dynamic_schema(calls: &Calls, only: bool, answers: bool) -> dynamic::Schema {
    use dynamic::{
        Field, FieldFuture, FieldValue, Object, Subscription, SubscriptionField,
        SubscriptionFieldFuture, TypeRef,
    };
    let text = |name: &str, text: &'static str| {
        Field::new(name, TypeRef::named_nn(TypeRef::STRING), move |ctx| {
            ctx.data_unchecked::<Calls>().add();
            FieldFuture::Value(Some(FieldValue::value(text)))
        })
    };
    let user = Object::new("User")
        .field(Field::new("id", TypeRef::named_nn(TypeRef::ID), |_| {
            FieldFuture::Value(Some(FieldValue::value("1")))
        }))
        .key("id");
    let ticks = SubscriptionField::new("ticks", TypeRef::named_nn(TypeRef::INT), |ctx| {
        ctx.data_unchecked::<Calls>().add();
        SubscriptionFieldFuture::new(async {
            Ok(stream::iter([1, 2].map(|it| Ok(Value::from(it)))))
        })
    });
    let mut builder = dynamic::Schema::build("Query", Some("Mutation"), Some("Subscription"))
        .register(Object::new("Query").field(text("value", "secret")))
        .register(Object::new("Mutation").field(text("change", "changed")))
        .register(Subscription::new("Subscription").field(ticks))
        .register(user)
        .entity_resolver(|ctx| {
            ctx.data_unchecked::<Calls>().add();
            FieldFuture::Value(Some(FieldValue::list([
                FieldValue::owned_any(()).with_type("User")
            ])))
        })
        .directive(cached)
        .data(calls.clone());
    if only {
        builder = builder.introspection_only();
    }
    if answers {
        builder = builder.extension(Answers);
    }
    builder.finish().unwrap()
}

async fn stream(schema: &impl Executor, request: Request) -> Vec<Response> {
    schema.execute_stream(request, None).collect().await
}

/// Runs a request in the mode of the schema and in its own, in both kinds of schema.
/// Nothing of the application may run, and all have to answer the same.
async fn refused(document: &str, answers: bool) -> Vec<Response> {
    let calls = Calls::default();
    let own = || Request::new(document).introspection_only();
    let all = [
        stream(&static_schema(&calls, true, answers), document.into()).await,
        stream(&static_schema(&calls, false, answers), own()).await,
        stream(&dynamic_schema(&calls, true, answers), document.into()).await,
        stream(&dynamic_schema(&calls, false, answers), own()).await,
    ];
    assert_eq!(calls.count(), 0, "{document}");
    let [first, others @ ..] = all;
    for other in others {
        let parts = |all: &[Response]| -> Vec<_> {
            let parts = |it: &Response| (it.data.clone(), it.errors.clone());
            all.iter().map(parts).collect()
        };
        assert_eq!(parts(&first), parts(&other), "{document}");
    }
    first
}

async fn refused_data(document: &str, answers: bool) -> Value {
    let responses = refused(document, answers).await;
    let [response] = responses.as_slice() else {
        panic!("{responses:?}");
    };
    assert_eq!(response.errors, [], "{document}");
    response.data.clone()
}

#[tokio::test]
async fn a_subscription_does_not_start() {
    for answers in [false, true] {
        let responses = refused("subscription { ticks }", answers).await;
        let [response] = responses.as_slice() else {
            panic!("{responses:?}");
        };
        assert_eq!(response.data, Value::Null);
        assert_eq!(
            response.errors[0].code,
            Some(ErrorCode::OperationNotSupported)
        );
    }
    let calls = Calls::default();
    let document = "subscription { ticks }";
    let responses = stream(&dynamic_schema(&calls, false, false), document.into()).await;
    let data: Vec<_> = responses.into_iter().map(|it| it.data).collect();
    assert_eq!(data, [value!({ "ticks": 1 }), value!({ "ticks": 2 })]);
    assert_eq!(calls.count(), 1);
}

#[tokio::test]
async fn no_entity_is_looked_for() {
    let document = r#"{
        found: _entities(representations: [{ __typename: "User", id: "1" }]) {
            ... on User { id }
        }
        _service { sdl }
        __type(name: "User") { name }
    }"#;
    let expected = value!({ "found": null, "_service": null, "__type": { "name": "User" } });
    for answers in [false, true] {
        assert_eq!(refused_data(document, answers).await, expected);
    }
}

#[tokio::test]
async fn no_directive_answers_for_a_field() {
    let document = "{ value @cached plain: value __typename __schema { queryType { name } } }";
    let expected = value!({
        "value": null,
        "plain": null,
        "__typename": "Query",
        "__schema": { "queryType": { "name": "Query" } },
    });
    for answers in [false, true] {
        assert_eq!(refused_data(document, answers).await, expected);
    }

    let document = r#"{
        _entities(representations: [{ __typename: "User", id: "1" }]) @cached { __typename }
        _service @cached { sdl }
    }"#;
    let expected = value!({ "_entities": null, "_service": null });
    assert_eq!(refused_data(document, false).await, expected);

    let document = "mutation { change @cached plain: change __typename }";
    let expected = value!({ "change": null, "plain": null, "__typename": "Mutation" });
    for answers in [false, true] {
        assert_eq!(refused_data(document, answers).await, expected);
    }

    // Otherwise it does.
    let calls = Calls::default();
    let expected = value!({ "value": "kept" });
    let document = "{ value @cached }";
    let responses = stream(&static_schema(&calls, false, false), document.into()).await;
    assert_eq!(responses[0].data, expected);
    let responses = stream(&dynamic_schema(&calls, false, false), document.into()).await;
    assert_eq!(responses[0].data, expected);
}
