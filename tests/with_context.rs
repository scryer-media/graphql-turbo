// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! A `Context` outside of a request, for tests of what takes one.

#![cfg(feature = "resolvers")]

use graphql_turbo::{
    extensions::{Extension, ExtensionContext, ExtensionFactory, NextRequest},
    *,
};

struct Role(&'static str);

struct Is(&'static str);

impl Guard for Is {
    async fn check(&self, ctx: &Context<'_>) -> Result<()> {
        match ctx.data::<Role>()?.0 == self.0 {
            true => Ok(()),
            false => Err(format!("only for {}", self.0).into()),
        }
    }
}

#[derive(SimpleObject)]
#[graphql(complex)]
struct Movie {
    title: String,
}

#[ComplexObject]
impl Movie {
    async fn cast(&self, ctx: &Context<'_>, first: i32) -> Vec<Person> {
        let role = ctx.data_unchecked::<Role>().0;
        let person = |at| Person {
            name: format!("{role} {at} of {}", self.title),
        };
        (0..first).map(person).collect()
    }
}

#[derive(SimpleObject)]
struct Person {
    name: String,
}

struct Query;

#[Object]
impl Query {
    async fn movie(&self) -> Movie {
        panic!("nothing is resolved")
    }

    async fn greeting(&self, ctx: &Context<'_>, name: String) -> Result<String> {
        Ok(format!("{} {name}", ctx.data::<Role>()?.0))
    }

    /// It has none itself, and is called with one.
    async fn sum(&self, a: i32, b: i32) -> i32 {
        a + b
    }
}

struct Events;

#[Subscription]
impl Events {
    async fn count(&self, to: i32) -> impl futures_util::Stream<Item = i32> {
        futures_util::stream::iter(0..to)
    }
}

/// It would show in a request.
struct Refuses;

impl ExtensionFactory for Refuses {
    fn create(&self) -> std::sync::Arc<dyn Extension> {
        std::sync::Arc::new(Refuses)
    }
}

impl Extension for Refuses {
    fn request<'a>(
        &'a self,
        _: &'a ExtensionContext<'_>,
        _: NextRequest<'a>,
    ) -> futures_util::future::BoxFuture<'a, Response> {
        panic!("no extension is asked")
    }
}

fn schema() -> Schema<Query, EmptyMutation, Events> {
    Schema::build(Query, EmptyMutation, Events)
        .data(Role("guest"))
        .extension(Refuses)
        .finish()
        .unwrap()
}

#[tokio::test]
async fn resolvers_and_guards_are_called() {
    let schema = schema();
    let greeting = schema
        .with_context("{ __typename }", async |ctx| {
            Query.greeting(ctx, "Ada".into()).await.unwrap()
        })
        .await;
    assert_eq!(greeting.unwrap(), "guest Ada");

    // The data of the request goes first.
    let request = || Request::new("{ __typename }").data(Role("admin"));
    let cast = schema
        .with_context(request(), async |ctx| {
            let movie = Movie {
                title: "Alien".into(),
            };
            let cast = movie.cast(ctx, 2).await;
            (cast[1].name.clone(), Query.sum(ctx, 1, 2).await)
        })
        .await;
    assert_eq!(cast.unwrap(), ("admin 1 of Alien".to_owned(), 3));

    let allowed = schema
        .with_context(request(), async |ctx| Is("admin").check(ctx).await)
        .await;
    assert!(allowed.unwrap().is_ok());
    let refused = schema
        .with_context(request(), async |ctx| Is("owner").check(ctx).await)
        .await;
    assert_eq!(refused.unwrap().unwrap_err().message, "only for owner");
}

#[tokio::test]
async fn it_is_that_of_a_field_of_the_request() {
    let query = "query($n: Int = 3, $not: Boolean!) {
        greeting(name: \"a\") @include(if: $not)
        film: movie { ...Of title }
    }
    fragment Of on Movie { cast(first: $n) { name } }";
    let request = |n: Value| {
        let variables = value!({ "n": n, "not": false });
        Request::new(query).variables(Variables::from_value(variables))
    };
    let seen = async |ctx: &Context<'_>| {
        let field = ctx.field();
        let names: Vec<_> = field.selection_set().map(|it| it.name()).collect();
        let arguments = field.arguments().unwrap();
        (
            ctx.path_node.unwrap().to_string(),
            field.name().to_owned(),
            arguments,
            names.join(" "),
        )
    };
    // The field that is left out is not in the operation.
    let schema = schema();
    assert_eq!(
        schema.with_context(request(value!(5)), seen).await.unwrap(),
        (
            "film".to_owned(),
            "movie".to_owned(),
            vec![],
            "cast title".to_owned()
        )
    );
    assert_eq!(
        schema
            .with_context_at(request(value!(5)), &["film", "cast"], seen)
            .await
            .unwrap(),
        (
            "film.cast".to_owned(),
            "cast".to_owned(),
            vec![(Name::new("first"), value!(5))],
            "name".to_owned()
        )
    );
    assert_eq!(
        schema
            .with_context("subscription { count(to: 2) }", seen)
            .await
            .unwrap(),
        (
            "count".to_owned(),
            "count".to_owned(),
            vec![(Name::new("to"), value!(2))],
            String::new()
        )
    );
}

#[tokio::test]
async fn a_request_that_would_not_run_has_none() {
    let schema = schema();
    let never = async |_: &Context<'_>| panic!("there is no context");
    for (request, code) in [
        (Request::new("{ movie"), ErrorCode::ParseFailed),
        (Request::new("{ nothing }"), ErrorCode::ValidationFailed),
        (
            Request::new("query($n: Int!) { sum(a: $n, b: 1) }"),
            ErrorCode::BadUserInput,
        ),
    ] {
        let errors = schema.with_context(request, never).await.unwrap_err();
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(errors[0].code, Some(code), "{errors:?}");
    }
    for path in [&["film"][..], &["movie", "cast"], &["movie", "title", "a"]] {
        let errors = schema
            .with_context_at("{ movie { title } }", path, never)
            .await
            .unwrap_err();
        let [error] = &errors[..] else {
            panic!("{errors:?}");
        };
        assert_eq!(error.code, Some(ErrorCode::BadRequest));
        let last = path.last().unwrap();
        let expected = format!("The operation has no field \"{last}\" there.");
        assert_eq!(error.message, expected);
    }
}

#[cfg(feature = "dynamic-schema")]
#[tokio::test]
async fn a_dynamic_schema_has_one() {
    use graphql_turbo::dynamic::{Field, FieldFuture, InputValue, Object, Schema, TypeRef};

    let field = Field::new("movie", TypeRef::named(TypeRef::STRING), |_| {
        FieldFuture::from_value(None)
    });
    let field = field.argument(InputValue::new("id", TypeRef::named_nn(TypeRef::INT)));
    let schema = Schema::build("Query", None, None)
        .register(Object::new("Query").field(field))
        .finish()
        .unwrap();
    let request = || Request::new("{ a: movie(id: 7) }").data(Role("admin"));
    let checked = schema
        .with_context(request(), async |ctx| {
            Is("admin").check(ctx).await.unwrap();
            ctx.field().arguments().unwrap()
        })
        .await;
    assert_eq!(checked.unwrap(), [(Name::new("id"), value!(7))]);
    let path = schema
        .with_context_at(request(), &["a"], async |ctx| {
            ctx.path_node.unwrap().to_string()
        })
        .await;
    assert_eq!(path.unwrap(), "a");
    let missing = schema
        .with_context_at(request(), &["movie"], async |_| ())
        .await;
    assert_eq!(missing.unwrap_err()[0].code, Some(ErrorCode::BadRequest));
}
