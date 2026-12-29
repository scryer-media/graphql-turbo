// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! `_entities` and `_service` are the same in a schema of Rust types and in one that was
//! made at run time. Only what finds the entities differs: a resolver for each of them,
//! or one for all.

#![cfg(feature = "dynamic-schema")]

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering::SeqCst},
};

use graphql_turbo::{
    AnyExecutor, Context, EmptyMutation, EmptySubscription, Error, ErrorCode, Executor,
    PathSegment, Request, Response, Result, ValidationMode, Value, Variables,
    dynamic::{
        self, Field, FieldFuture, FieldValue, Object, ObjectAccessor, ResolverContext, TypeRef,
    },
    value,
};

/// How often a resolver of entities is called.
#[derive(Clone, Default)]
struct Calls(Arc<AtomicUsize>);

struct User {
    id: i32,
}

fn name_of(id: i32) -> Result<String> {
    match id {
        3 => Err(Error::new("It has no name.")),
        id => Ok(format!("n{id}")),
    }
}

#[graphql_turbo::Object]
impl User {
    async fn id(&self) -> i32 {
        self.id
    }

    async fn name(&self) -> Result<String> {
        name_of(self.id)
    }
}

struct Query;

#[graphql_turbo::Object]
impl Query {
    async fn value(&self) -> i32 {
        1
    }

    #[graphql(entity)]
    async fn user(&self, ctx: &Context<'_>, id: i32) -> Option<User> {
        ctx.data_unchecked::<Calls>().0.fetch_add(1, SeqCst);
        tokio::task::yield_now().await;
        (id != 0).then_some(User { id })
    }
}

fn id_of(user: &FieldValue<'_>) -> Result<i32> {
    user.try_downcast_ref::<i32>().copied()
}

fn dynamic_types() -> dynamic::SchemaBuilder {
    let id = Field::new("id", TypeRef::named_nn(TypeRef::INT), |ctx| {
        FieldFuture::new(async move { id_of(ctx.parent_value).map(|id| Some(Value::from(id))) })
    });
    let name = Field::new("name", TypeRef::named_nn(TypeRef::STRING), |ctx| {
        FieldFuture::new(async move {
            let name = name_of(id_of(ctx.parent_value)?)?;
            Ok(Some(Value::from(name)))
        })
    });
    let value = Field::new("value", TypeRef::named_nn(TypeRef::INT), |_| {
        FieldFuture::from_value(Some(1.into()))
    });
    dynamic::Schema::build("Query", None, None)
        .register(Object::new("Query").field(value))
        .register(Object::new("User").field(id).field(name).key("id"))
}

fn find_all(ctx: ResolverContext<'_>) -> FieldFuture<'_> {
    ctx.data_unchecked::<Calls>().0.fetch_add(1, SeqCst);
    let user = |representation: ObjectAccessor<'_>| {
        let id = representation.try_get("id")?.i64()? as i32;
        Ok(match id {
            0 => FieldValue::NULL,
            id => FieldValue::owned_any(id).with_type("User"),
        })
    };
    FieldFuture::new(async move {
        tokio::task::yield_now().await;
        let users: Result<Vec<_>> = ctx
            .args
            .try_get("representations")?
            .list()?
            .iter()
            .map(|representation| user(representation.object()?))
            .collect();
        Ok(Some(FieldValue::list(users?)))
    })
}

/// The two schemas with the same settings, the one of Rust types first.
macro_rules! both {
    ($($setters:tt)*) => {
        [
            graphql_turbo::Schema::build(Query, EmptyMutation, EmptySubscription)
                $($setters)*
                .finish()
                .unwrap()
                .into_any(),
            dynamic_types()
                .entity_resolver(find_all)
                $($setters)*
                .finish()
                .unwrap()
                .into_any(),
        ]
    };
}

const ENTITIES: &str = "query($of: [_Any!]!) { value all: _entities(representations: $of) { ... on User { id name } } }";

fn users(ids: &[i32]) -> Value {
    let user = |id: &i32| value!({ "__typename": "User", "id": (*id) });
    Value::List(ids.iter().map(user).collect())
}

/// The response, and how many calls it took.
async fn ask(schema: &AnyExecutor, query: &str, of: Value) -> (Response, usize) {
    let calls = Calls::default();
    let variables = Variables::from_value(value!({ "of": of }));
    let request = Request::new(query).variables(variables).data(calls.clone());
    let response = schema.execute(request).await;
    (response, calls.0.load(SeqCst))
}

#[tokio::test]
async fn entities_are_in_the_order_they_are_asked_for() {
    for (schema, calls) in both!().iter().zip([3, 1]) {
        let (response, called) = ask(schema, ENTITIES, users(&[2, 0, 1])).await;
        assert_eq!(
            serde_json::to_string(&response).unwrap(),
            r#"{"data":{"value":1,"all":[{"id":2,"name":"n2"},null,{"id":1,"name":"n1"}]}}"#
        );
        // One resolver finds all of them in a dynamic schema.
        assert_eq!(called, calls);
    }
}

/// One value is a list of it, as for any other argument. The resolver of a dynamic schema
/// was given what the request has, and had to look for that itself.
#[tokio::test]
async fn one_representation_is_a_list_of_it() {
    let written = r#"{ _entities(representations: {__typename: "User", id: 1}) {
        __typename ... on User { name }
    } }"#;
    for schema in both!() {
        let (response, called) = ask(&schema, written, Value::Null).await;
        assert_eq!(response.errors, []);
        let expected = value!({ "_entities": [{ "__typename": "User", "name": "n1" }] });
        assert_eq!(response.data, expected);
        assert_eq!(called, 1);

        let one = value!({ "__typename": "User", "id": 1 });
        let (response, called) = ask(&schema, ENTITIES, one).await;
        assert_eq!(response.errors, []);
        let expected = value!({ "value": 1, "all": [{ "id": 1, "name": "n1" }] });
        assert_eq!(response.data, expected);
        assert_eq!(called, 1);
    }
}

#[tokio::test]
async fn an_entity_with_an_error_is_null() {
    for schema in both!() {
        let (response, _) = ask(&schema, ENTITIES, users(&[1, 3])).await;
        let expected = value!({ "value": 1, "all": [{ "id": 1, "name": "n1" }, null] });
        assert_eq!(response.data, expected);
        assert_eq!(response.errors.len(), 1);
        assert_eq!(response.errors[0].message, "It has no name.");
        assert_eq!(
            response.errors[0].path(),
            [
                PathSegment::Field("all".into()),
                PathSegment::Index(1),
                PathSegment::Field("name".into()),
            ]
        );
    }
}

/// What a request has itself it can read once.
#[tokio::test]
async fn representations_are_counted() {
    let once = "query($of: [_Any!]!) { a: _entities(representations: $of) { __typename } }";
    let twice = "query($of: [_Any!]!) {
        a: _entities(representations: $of) { __typename }
        b: _entities(representations: $of) { __typename }
    }";
    for schema in both!(.limit_input_values(0)) {
        let (response, _) = ask(&schema, once, users(&[1; 100])).await;
        assert_eq!(response.errors, []);
        let found = Value::List(vec![value!({ "__typename": "User" }); 100]);
        assert_eq!(response.data, value!({ "a": found }));

        let (response, _) = ask(&schema, twice, users(&[1; 100])).await;
        assert_eq!(response.data, Value::Null);
        assert_eq!(response.errors.len(), 1);
        let error = &response.errors[0];
        assert_eq!(error.code, Some(ErrorCode::TooManyInputValues));
        assert_eq!(error.path(), [PathSegment::Field("b".into())]);
    }
}

/// Without all checks, a request may come this far without the argument.
#[tokio::test]
async fn no_resolver_is_called_without_representations() {
    for schema in both!(.validation_mode(ValidationMode::Fast)) {
        let (response, called) = ask(&schema, "{ _entities { __typename } }", Value::Null).await;
        assert_eq!(response.data, Value::Null);
        assert_eq!(response.errors.len(), 1);
        assert_eq!(
            response.errors[0].message,
            "Expected input type \"[_Any!]\", found null."
        );
        let path = [PathSegment::Field("_entities".into())];
        assert_eq!(response.errors[0].path(), path);
        assert_eq!(called, 0);
    }
}

/// Nothing says so before a request, as the entities may be there for others to refer to.
#[tokio::test]
async fn a_dynamic_schema_without_an_entity_resolver() {
    let schema = dynamic_types().finish().unwrap().into_any();
    let (response, _) = ask(&schema, ENTITIES, users(&[1])).await;
    assert_eq!(response.data, Value::Null);
    assert_eq!(response.errors.len(), 1);
    let error = &response.errors[0];
    assert_eq!(error.message, "internal: missing entity resolver");
    assert_eq!(error.code, Some(ErrorCode::InternalServerError));
    assert_eq!(error.path(), [PathSegment::Field("all".into())]);
}
