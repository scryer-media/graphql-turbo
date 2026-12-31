// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! `#[graphql(entity, batch)]`: one call for all representations that a resolver takes, and
//! an answer for each of them.

#![cfg(feature = "resolvers")]

use std::sync::{Arc, Mutex};

use graphql_turbo::*;

/// What the resolvers were called with, in the order in which they were.
#[derive(Clone, Default)]
struct Calls(Arc<Mutex<Vec<String>>>);

impl Calls {
    fn add(ctx: &Context<'_>, call: String) {
        let calls = ctx.data_unchecked::<Self>();
        calls.0.lock().unwrap().push(call);
    }

    fn taken(&self) -> Vec<String> {
        std::mem::take(&mut self.0.lock().unwrap())
    }
}

/// Waits until it is polled again, as a resolver that asks a database does.
async fn waits() {
    let mut waited = false;
    std::future::poll_fn(|cx| {
        if std::mem::replace(&mut waited, true) {
            return std::task::Poll::Ready(());
        }
        cx.waker().wake_by_ref();
        std::task::Poll::Pending
    })
    .await;
}

struct User(i32);

#[Object]
impl User {
    async fn id(&self) -> i32 {
        self.0
    }

    async fn name(&self) -> Result<String> {
        waits().await;
        match self.0 {
            7 => Err("It has no name.".into()),
            id => Ok(format!("n{id}")),
        }
    }
}

#[derive(SimpleObject)]
struct Product {
    sku: String,
    shop: i32,
    by: &'static str,
}

#[derive(SimpleObject)]
struct Shop {
    id: i32,
}

#[derive(SimpleObject)]
struct Broken {
    id: i32,
}

#[derive(SimpleObject)]
struct Secret {
    id: i32,
}

/// Refuses requests without a `bool` that is `true`.
struct Allowed;

impl Guard for Allowed {
    async fn check(&self, ctx: &Context<'_>) -> Result<()> {
        Calls::add(ctx, "guard".to_owned());
        match ctx.data_opt::<bool>() {
            Some(true) => Ok(()),
            _ => Err("Not allowed.".into()),
        }
    }
}

struct Query;

#[Object]
impl Query {
    async fn value(&self) -> i32 {
        1
    }

    #[graphql(entity, batch)]
    async fn users(
        &self,
        ctx: &Context<'_>,
        #[graphql(name = "id", validator(maximum = 100))] ids: Vec<i32>,
    ) -> Result<Vec<Result<Option<User>>>> {
        Calls::add(ctx, format!("users {ids:?}"));
        waits().await;
        let user = |id| match id {
            0 => Ok(None),
            13 => Err(Error::new("Unlucky.").extend_with(|_, more| more.set("code", "UNLUCKY"))),
            id => Ok(Some(User(id))),
        };
        Ok(ids.into_iter().map(user).collect())
    }

    /// The more keys it takes, the earlier it is asked.
    #[graphql(entity, batch)]
    async fn products(&self, ctx: &Context<'_>, sku: Vec<String>, shop: Vec<i32>) -> Vec<Product> {
        Calls::add(ctx, format!("products {sku:?} {shop:?}"));
        let both = sku.into_iter().zip(shop);
        both.map(|(sku, shop)| Product {
            sku,
            shop,
            by: "many",
        })
        .collect()
    }

    #[graphql(entity)]
    async fn product(&self, ctx: &Context<'_>, sku: String) -> Product {
        Calls::add(ctx, format!("product {sku:?}"));
        Product {
            sku,
            shop: 0,
            by: "one",
        }
    }

    #[graphql(entity)]
    async fn shop(&self, ctx: &Context<'_>, id: i32) -> Shop {
        Calls::add(ctx, format!("shop {id}"));
        Shop { id }
    }

    #[graphql(entity, batch)]
    async fn broken(&self, id: Vec<i32>) -> Result<Vec<Broken>> {
        match id.contains(&1) {
            true => Err("The database is gone.".into()),
            // One is missing.
            false => Ok(id.into_iter().skip(1).map(|id| Broken { id }).collect()),
        }
    }

    #[graphql(entity, batch, guard = "Allowed")]
    async fn secret(&self, ctx: &Context<'_>, id: Vec<i32>) -> Vec<Secret> {
        Calls::add(ctx, format!("secret {id:?}"));
        id.into_iter().map(|id| Secret { id }).collect()
    }
}

const ENTITIES: &str = "query($of: [_Any!]!) {
    all: _entities(representations: $of) {
        ... on User { id name }
        ... on Product { sku shop by }
        ... on Shop { id }
        ... on Broken { id }
        ... on Secret { id }
    }
}";

/// Asks [`Query`].
async fn ask(allowed: bool, representations: Value) -> (Response, Vec<String>) {
    ask_of(Query, ENTITIES, allowed, representations).await
}

async fn ask_of<Q: ObjectType + 'static>(
    query: Q,
    document: &str,
    allowed: bool,
    representations: Value,
) -> (Response, Vec<String>) {
    let calls = Calls::default();
    let schema = Schema::build(query, EmptyMutation, EmptySubscription)
        .data(calls.clone())
        .finish()
        .unwrap();
    let variables = Variables::from_value(value!({ "of": representations }));
    let request = Request::new(document).variables(variables).data(allowed);
    (schema.execute(request).await, calls.taken())
}

/// The errors with their paths, in the order of these.
fn errors(response: &Response) -> Vec<(String, String)> {
    let path = |error: &ServerError| {
        let segments = error.path().iter().map(|segment| match segment {
            PathSegment::Field(name) => name.to_string(),
            PathSegment::Index(at) => at.to_string(),
        });
        segments.collect::<Vec<_>>().join(".")
    };
    let error = |error: &ServerError| (path(error), error.message.to_string());
    let mut errors: Vec<_> = response.errors.iter().map(error).collect();
    errors.sort();
    errors
}

fn error(path: &str, message: &str) -> (String, String) {
    (path.to_owned(), message.to_owned())
}

/// Those of other types between them do not matter, and one that comes twice is there twice.
#[tokio::test]
async fn one_call_has_all_of_a_type() {
    let (response, calls) = ask(
        true,
        value!([
            { "__typename": "User", "id": 3 },
            { "__typename": "Shop", "id": 1 },
            { "__typename": "User", "id": 1 },
            { "__typename": "Product", "sku": "a", "shop": 5 },
            { "__typename": "User", "id": 3 },
            { "__typename": "Shop", "id": 2 },
            { "__typename": "Product", "shop": 6, "sku": "b" },
        ]),
    )
    .await;
    assert_eq!(response.errors, []);
    assert_eq!(
        response.data,
        value!({ "all": [
            { "id": 3, "name": "n3" },
            { "id": 1 },
            { "id": 1, "name": "n1" },
            { "sku": "a", "shop": 5, "by": "many" },
            { "id": 3, "name": "n3" },
            { "id": 2 },
            { "sku": "b", "shop": 6, "by": "many" },
        ] })
    );
    let mut calls = calls;
    calls.sort();
    assert_eq!(
        calls,
        [
            "products [\"a\", \"b\"] [5, 6]",
            "shop 1",
            "shop 2",
            "users [3, 1, 3]"
        ]
    );
}

/// Not found, an error of the resolver for one, an error below one, and keys that cannot be
/// read: only that one is null.
#[tokio::test]
async fn each_has_an_answer_of_its_own() {
    let (response, calls) = ask(
        true,
        value!([
            { "__typename": "User", "id": 0 },
            { "__typename": "User", "id": "x" },
            { "__typename": "User", "id": 1 },
            { "__typename": "User", "id": 13 },
            { "__typename": "User", "id": 101 },
            { "__typename": "User", "id": 7 },
            { "__typename": "User" },
            { "__typename": "Nobody", "id": 1 },
            { "__typename": "User", "id": 2 },
        ]),
    )
    .await;
    assert_eq!(calls, ["users [0, 1, 13, 7, 2]"]);
    let user = |id: i32| value!({ "id": id, "name": format!("n{id}") });
    let mut expected = vec![Value::Null; 9];
    expected[2] = user(1);
    expected[8] = user(2);
    assert_eq!(response.data, value!({ "all": expected }));

    let errors = errors(&response);
    let paths: Vec<_> = errors.iter().map(|(path, _)| path.as_str()).collect();
    assert_eq!(
        paths,
        ["all.1", "all.3", "all.4", "all.5.name", "all.6", "all.7"]
    );
    assert_eq!(errors[1].1, "Unlucky.");
    assert_eq!(errors[3].1, "It has no name.");
    let none = "No entity resolver takes this representation.";
    assert_eq!((&*errors[4].1, &*errors[5].1), (none, none));
}

/// The resolver is not called if there is nothing that it could read.
#[tokio::test]
async fn no_call_without_keys() {
    let of = value!([{ "__typename": "User", "id": "x" }, { "__typename": "User", "id": 101 }]);
    let (response, calls) = ask(true, of).await;
    assert!(calls.is_empty());
    assert_eq!(response.data, value!({ "all": [null, null] }));
    assert_eq!(response.errors.len(), 2);
}

/// The one with the most keys that are there, as for resolvers that take one.
#[tokio::test]
async fn the_resolver_with_the_most_keys_is_asked() {
    let of = value!([
        { "__typename": "Product", "sku": "a" },
        { "__typename": "Product", "sku": "b", "shop": 1 },
    ]);
    let (response, mut calls) = ask(true, of).await;
    calls.sort();
    assert_eq!(calls, ["product \"a\"", "products [\"b\"] [1]"]);
    assert_eq!(
        response.data,
        value!({ "all": [
            { "sku": "a", "shop": 0, "by": "one" },
            { "sku": "b", "shop": 1, "by": "many" },
        ] })
    );
}

/// An error of the whole call, or another number of values, is an error of each.
#[tokio::test]
async fn a_call_that_fails_is_an_error_of_each() {
    let broken = |id: i32| value!({ "__typename": "Broken", "id": id });
    let user = value!({ "__typename": "User", "id": 1 });
    let expected = value!({ "all": [null, { "id": 1, "name": "n1" }, null] });
    for (id, message) in [
        (1, "The database is gone."),
        (2, "The resolver returned 1 values for 2 objects."),
    ] {
        let of = value!([broken(id), user.clone(), broken(id)]);
        let (response, _) = ask(true, of).await;
        assert_eq!(response.data, expected);
        assert_eq!(
            errors(&response),
            [error("all.0", message), error("all.2", message)]
        );
    }
}

/// A guard is asked before the call, and once for it. One that refuses stops the resolver.
#[tokio::test]
async fn a_guard_is_asked_first() {
    let secret = |id: i32| value!({ "__typename": "Secret", "id": id });
    let of = value!([secret(1), secret(2)]);
    let (response, calls) = ask(true, of.clone()).await;
    assert_eq!(response.errors, []);
    assert_eq!(response.data, value!({ "all": [{ "id": 1 }, { "id": 2 }] }));
    assert_eq!(calls, ["guard", "secret [1, 2]"]);

    let (response, calls) = ask(false, of).await;
    assert_eq!(response.data, value!({ "all": [null, null] }));
    assert_eq!(
        errors(&response),
        [
            error("all.0", "Not allowed."),
            error("all.1", "Not allowed.")
        ]
    );
    assert_eq!(calls, ["guard"]);
}

/// So is the guard of the object, unless the resolver skips it.
#[tokio::test]
async fn the_guard_of_the_object_is_asked_too() {
    struct Guarded;

    #[Object(guard = "Allowed")]
    impl Guarded {
        #[graphql(entity, batch)]
        async fn shops(&self, ctx: &Context<'_>, id: Vec<i32>) -> Vec<Shop> {
            Calls::add(ctx, format!("shops {id:?}"));
            id.into_iter().map(|id| Shop { id }).collect()
        }

        #[graphql(entity, batch, skip_object_guard)]
        async fn secrets(&self, ctx: &Context<'_>, id: Vec<i32>) -> Vec<Secret> {
            Calls::add(ctx, format!("secrets {id:?}"));
            id.into_iter().map(|id| Secret { id }).collect()
        }

        #[graphql(skip_object_guard)]
        async fn value(&self) -> i32 {
            1
        }
    }

    let of = value!([{ "__typename": "Shop", "id": 1 }, { "__typename": "Secret", "id": 2 }]);
    let (response, mut calls) = ask_of(
        Guarded,
        "query($of: [_Any!]!) {
            all: _entities(representations: $of) { ... on Shop { id } ... on Secret { id } }
        }",
        false,
        of,
    )
    .await;
    calls.sort();
    assert_eq!(errors(&response), [error("all.0", "Not allowed.")]);
    assert_eq!(response.data, value!({ "all": [null, { "id": 2 }] }));
    assert_eq!(calls, ["guard", "secrets [2]"]);
}

/// The objects of a merged one have resolvers of their own. The last that takes a
/// representation finds the entity, as with fields, whether it takes one or many.
#[tokio::test]
async fn the_parts_of_a_merged_object() {
    #[derive(Default)]
    struct First;

    #[Object]
    impl First {
        #[graphql(entity)]
        async fn shop(&self, ctx: &Context<'_>, id: i32) -> Shop {
            Calls::add(ctx, format!("shop {id}"));
            Shop { id }
        }

        #[graphql(entity, batch)]
        async fn broken(&self, ctx: &Context<'_>, id: Vec<i32>) -> Vec<Broken> {
            Calls::add(ctx, format!("broken {id:?}"));
            id.into_iter().map(|id| Broken { id }).collect()
        }

        async fn value(&self) -> i32 {
            1
        }
    }

    #[derive(Default)]
    struct Second;

    #[Object]
    impl Second {
        #[graphql(entity, batch)]
        async fn shops(&self, ctx: &Context<'_>, id: Vec<i32>) -> Vec<Shop> {
            Calls::add(ctx, format!("shops {id:?}"));
            id.into_iter().map(|id| Shop { id }).collect()
        }

        #[graphql(entity, batch)]
        async fn secrets(&self, ctx: &Context<'_>, id: Vec<i32>) -> Vec<Secret> {
            Calls::add(ctx, format!("secrets {id:?}"));
            id.into_iter().map(|id| Secret { id }).collect()
        }

        async fn other(&self) -> i32 {
            1
        }
    }

    #[derive(MergedObject, Default)]
    struct ManyFirst(First, Second);

    #[derive(MergedObject, Default)]
    struct OneFirst(Second, First);

    const DOCUMENT: &str = "query($of: [_Any!]!) {
        all: _entities(representations: $of) {
            ... on Shop { id }
            ... on Broken { id }
            ... on Secret { id }
        }
    }";
    let of = value!([
        { "__typename": "Secret", "id": 1 },
        { "__typename": "Shop", "id": 2 },
        { "__typename": "Broken", "id": 3 },
        { "__typename": "Secret", "id": 4 },
        { "__typename": "Broken", "id": 5 },
        { "__typename": "Shop", "id": 6 },
    ]);
    let expected = (1..=6).map(|id| value!({ "id": id })).collect();
    let expected = value!({ "all": Value::List(expected) });

    let (response, mut calls) = ask_of(ManyFirst::default(), DOCUMENT, true, of.clone()).await;
    calls.sort();
    assert_eq!(response.errors, []);
    assert_eq!(response.data, expected);
    assert_eq!(calls, ["broken [3, 5]", "secrets [1, 4]", "shops [2, 6]"]);

    let (response, mut calls) = ask_of(OneFirst::default(), DOCUMENT, true, of).await;
    calls.sort();
    assert_eq!(response.errors, []);
    assert_eq!(response.data, expected);
    assert_eq!(
        calls,
        ["broken [3, 5]", "secrets [1, 4]", "shop 2", "shop 6"]
    );
}

/// More than may wait at once.
#[tokio::test]
async fn many_representations_are_one_call() {
    let ids = (0..5000).map(|at| at % 90 + 14);
    let user = |id: i32| value!({ "__typename": "User", "id": id });
    let of = Value::List(ids.clone().map(user).collect());
    let (response, calls) = ask(true, of).await;
    assert_eq!(calls.len(), 1);
    assert_eq!(
        response.errors.len(),
        ids.clone().filter(|id| *id > 100).count()
    );
    let found = |id: i32| match id > 100 {
        true => Value::Null,
        false => value!({ "id": id, "name": format!("n{id}") }),
    };
    let expected = Value::List(ids.map(found).collect());
    assert_eq!(response.data, value!({ "all": expected }));
}

/// The schema is that of a resolver for one.
#[test]
fn the_keys_are_those_of_a_resolver_for_one() {
    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let sdl = schema.sdl_with_options(SDLExportOptions::new().federation());
    for expected in [
        "type User @key(fields: \"id\") {",
        "type Product @key(fields: \"sku shop\") @key(fields: \"sku\") {",
    ] {
        assert!(sdl.contains(expected), "{expected}\n{sdl}");
    }
    assert!(!sdl.contains("users"), "{sdl}");
}
