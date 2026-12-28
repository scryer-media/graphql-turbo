// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The guard of a resolver for many objects decides for each of them: the resolver is
//! given those that it let through, and no others.

#![cfg(feature = "resolvers")]

use std::sync::{Arc, Mutex};

use graphql_turbo::*;

/// The objects that resolvers were given, and the paths that guards were asked at.
#[derive(Clone, Default)]
struct Seen {
    given: Arc<Mutex<Vec<Vec<i32>>>>,
    asked: Arc<Mutex<Vec<String>>>,
}

impl Seen {
    fn given(&self) -> Vec<Vec<i32>> {
        self.given.lock().unwrap().clone()
    }

    fn asked(&self) -> Vec<String> {
        self.asked.lock().unwrap().clone()
    }
}

/// Lets the owner through, at once or after it had to wait.
struct OwnerGuard {
    owner: i32,
    waits: bool,
}

impl OwnerGuard {
    fn new(owner: i32) -> Self {
        let waits = owner % 2 == 0;
        Self { owner, waits }
    }
}

impl Guard for OwnerGuard {
    async fn check(&self, ctx: &Context<'_>) -> Result<()> {
        if self.waits {
            tokio::task::yield_now().await;
        }
        let path = ctx.path_node.as_ref().unwrap().to_string();
        ctx.data_unchecked::<Seen>()
            .asked
            .lock()
            .unwrap()
            .push(path);
        if self.owner == 1 {
            Ok(())
        } else {
            Err(format!("{} may not", self.owner).into())
        }
    }
}

/// Does not look at an object.
struct Door(bool);

impl Guard for Door {
    async fn check(&self, ctx: &Context<'_>) -> Result<()> {
        let path = ctx.path_node.as_ref().unwrap().to_string();
        ctx.data_unchecked::<Seen>()
            .asked
            .lock()
            .unwrap()
            .push(path);
        if self.0 { Ok(()) } else { Err("closed".into()) }
    }
}

#[derive(SimpleObject, Clone)]
#[graphql(complex)]
struct Doc {
    id: i32,
    #[graphql(skip)]
    owner: i32,
}

fn note(ctx: &Context<'_>, docs: &[&Doc]) {
    let ids = docs.iter().map(|doc| doc.id).collect();
    ctx.data_unchecked::<Seen>().given.lock().unwrap().push(ids);
}

#[ComplexObject]
impl Doc {
    #[graphql(batch, guard = "OwnerGuard::new(self.owner)")]
    async fn secret(docs: &[&Self], ctx: &Context<'_>) -> Vec<Option<String>> {
        note(ctx, docs);
        docs.iter().map(|it| Some(format!("s{}", it.id))).collect()
    }

    #[graphql(batch, guard = "OwnerGuard::new(self.owner)")]
    async fn strict(docs: &[&Self], ctx: &Context<'_>) -> Vec<String> {
        note(ctx, docs);
        docs.iter().map(|it| format!("s{}", it.id)).collect()
    }

    #[graphql(batch, guard = "OwnerGuard::new(self.owner + by)")]
    async fn moved(docs: &[&Self], ctx: &Context<'_>, by: i32) -> Vec<Option<i32>> {
        note(ctx, docs);
        vec![Some(by); docs.len()]
    }

    #[graphql(batch, guard = "OwnerGuard::new(self.owner)")]
    async fn failing(docs: &[&Self], ctx: &Context<'_>) -> Result<Vec<Option<i32>>> {
        note(ctx, docs);
        Err("all of them".into())
    }

    #[graphql(batch, guard = "Door(true)")]
    async fn open(docs: &[&Self], ctx: &Context<'_>) -> Vec<i32> {
        note(ctx, docs);
        vec![1; docs.len()]
    }

    #[graphql(batch, guard = "Door(false)")]
    async fn closed(docs: &[&Self], ctx: &Context<'_>) -> Vec<Option<i32>> {
        note(ctx, docs);
        vec![Some(1); docs.len()]
    }
}

/// The guard is that of the object, for all of its fields.
#[derive(SimpleObject, Clone)]
#[graphql(complex)]
struct Whole {
    id: i32,
    #[graphql(skip)]
    owner: i32,
}

#[ComplexObject(guard = "OwnerGuard::new(self.owner)")]
impl Whole {
    #[graphql(batch)]
    async fn secret(all: &[&Self], ctx: &Context<'_>) -> Vec<Option<i32>> {
        let ids = all.iter().map(|it| it.id).collect();
        ctx.data_unchecked::<Seen>().given.lock().unwrap().push(ids);
        all.iter().map(|it| Some(it.id)).collect()
    }
}

struct Query;

#[Object]
impl Query {
    async fn docs(&self, owners: Vec<i32>) -> Vec<Option<Doc>> {
        let docs = (0..).zip(owners);
        docs.map(|(id, owner)| Some(Doc { id, owner })).collect()
    }

    async fn whole(&self, owners: Vec<i32>) -> Vec<Whole> {
        let all = (0..).zip(owners);
        all.map(|(id, owner)| Whole { id, owner }).collect()
    }

    /// The same document three times, with another one between.
    async fn shared(&self, owner: i32) -> Vec<Arc<Doc>> {
        let same = Arc::new(Doc { id: 7, owner });
        let other = Arc::new(Doc { id: 8, owner: 1 });
        vec![same.clone(), other, same.clone(), same]
    }
}

async fn run(query: &str) -> (Value, Vec<(String, String)>, Seen) {
    let seen = Seen::default();
    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let response = schema.execute(Request::new(query).data(seen.clone())).await;
    let errors = response.errors.iter().map(|err| {
        let path = err.path().iter().map(|segment| match segment {
            PathSegment::Field(name) => name.clone(),
            PathSegment::Index(index) => index.to_string(),
        });
        let path: Vec<_> = path.collect();
        (path.join("."), err.message.clone())
    });
    let errors = errors.collect();
    (response.data.into_tree().unwrap(), errors, seen)
}

fn errors(all: &[(&str, &str)]) -> Vec<(String, String)> {
    all.iter()
        .map(|(path, message)| ((*path).to_string(), (*message).to_string()))
        .collect()
}

#[tokio::test]
async fn each_object_is_asked_about() {
    let (data, errs, seen) = run("{ docs(owners: [1, 2]) { id secret } }").await;
    assert_eq!(
        data,
        value!({ "docs": [{ "id": 0, "secret": "s0" }, { "id": 1, "secret": null }] })
    );
    assert_eq!(errs, errors(&[("docs.1.secret", "2 may not")]));
    assert_eq!(seen.given(), [vec![0]]);

    let (data, errs, seen) = run("{ docs(owners: [2, 1]) { id secret } }").await;
    assert_eq!(
        data,
        value!({ "docs": [{ "id": 0, "secret": null }, { "id": 1, "secret": "s1" }] })
    );
    assert_eq!(errs, errors(&[("docs.0.secret", "2 may not")]));
    assert_eq!(seen.given(), [vec![1]]);

    let (data, errs, seen) = run("{ docs(owners: [3, 1, 2, 1, 5]) { secret } }").await;
    assert_eq!(
        data,
        value!({ "docs": [
            { "secret": null }, { "secret": "s1" }, { "secret": null },
            { "secret": "s3" }, { "secret": null },
        ] })
    );
    assert_eq!(
        errs,
        errors(&[
            ("docs.0.secret", "3 may not"),
            ("docs.2.secret", "2 may not"),
            ("docs.4.secret", "5 may not"),
        ])
    );
    assert_eq!(seen.given(), [vec![1, 3]]);
    let mut asked = seen.asked();
    asked.sort();
    assert_eq!(
        asked,
        [0, 1, 2, 3, 4].map(|at| format!("docs.{at}.secret")),
        "each at its own place"
    );
}

#[tokio::test]
async fn a_refused_field_that_is_not_null_takes_its_object() {
    let (data, errs, seen) = run("{ docs(owners: [1, 2, 1]) { id strict } }").await;
    assert_eq!(
        data,
        value!({ "docs": [{ "id": 0, "strict": "s0" }, null, { "id": 2, "strict": "s2" }] })
    );
    assert_eq!(errs, errors(&[("docs.1.strict", "2 may not")]));
    assert_eq!(seen.given(), [vec![0, 2]]);
}

#[tokio::test]
async fn nobody_calls_the_resolver_for_nothing() {
    let (data, errs, seen) = run("{ docs(owners: [2, 3]) { secret } }").await;
    assert_eq!(
        data,
        value!({ "docs": [{ "secret": null }, { "secret": null }] })
    );
    assert_eq!(errs.len(), 2);
    assert!(seen.given().is_empty());
}

#[tokio::test]
async fn the_guard_can_use_an_argument() {
    let (data, errs, seen) = run("{ docs(owners: [1, 0]) { moved(by: 1) } }").await;
    assert_eq!(
        data,
        value!({ "docs": [{ "moved": null }, { "moved": 1 }] })
    );
    assert_eq!(errs, errors(&[("docs.0.moved", "2 may not")]));
    assert_eq!(seen.given(), [vec![1]]);
}

#[tokio::test]
async fn an_error_of_the_resolver_is_that_of_the_objects_it_was_given() {
    let (data, errs, seen) = run("{ docs(owners: [1, 2, 1]) { failing } }").await;
    assert_eq!(
        data,
        value!({ "docs": [{ "failing": null }, { "failing": null }, { "failing": null }] })
    );
    let mut errs = errs;
    errs.sort();
    assert_eq!(
        errs,
        errors(&[
            ("docs.0.failing", "all of them"),
            ("docs.1.failing", "2 may not"),
            ("docs.2.failing", "all of them"),
        ])
    );
    assert_eq!(seen.given(), [vec![0, 2]]);
}

#[tokio::test]
async fn the_guard_of_the_object_is_one_too() {
    for (query, data, path, given) in [
        (
            "{ whole(owners: [1, 2]) { secret } }",
            value!({ "whole": [{ "secret": 0 }, { "secret": null }] }),
            "whole.1.secret",
            0,
        ),
        (
            "{ whole(owners: [2, 1]) { secret } }",
            value!({ "whole": [{ "secret": null }, { "secret": 1 }] }),
            "whole.0.secret",
            1,
        ),
    ] {
        let (found, errs, seen) = run(query).await;
        assert_eq!(found, data);
        assert_eq!(errs, errors(&[(path, "2 may not")]));
        assert_eq!(seen.given(), [vec![given]]);
    }
}

#[tokio::test]
async fn an_object_that_is_there_often_is_given_once() {
    let (data, errs, seen) = run("{ shared(owner: 1) { secret } }").await;
    assert_eq!(
        data,
        value!({ "shared": [
            { "secret": "s7" }, { "secret": "s8" }, { "secret": "s7" }, { "secret": "s7" },
        ] })
    );
    assert!(errs.is_empty());
    assert_eq!(seen.given(), [vec![7, 8]]);

    let (data, errs, seen) = run("{ shared(owner: 2) { secret } }").await;
    assert_eq!(
        data,
        value!({ "shared": [
            { "secret": null }, { "secret": "s8" }, { "secret": null }, { "secret": null },
        ] })
    );
    assert_eq!(
        errs,
        errors(&[
            ("shared.0.secret", "2 may not"),
            ("shared.2.secret", "2 may not"),
            ("shared.3.secret", "2 may not"),
        ])
    );
    assert_eq!(seen.given(), [vec![8]]);
}

/// A guard that has nothing of the object gives one answer for all of them.
#[tokio::test]
async fn a_guard_without_the_object_is_asked_once() {
    let (data, errs, seen) = run("{ docs(owners: [1, 2]) { open } }").await;
    assert_eq!(data, value!({ "docs": [{ "open": 1 }, { "open": 1 }] }));
    assert!(errs.is_empty());
    assert_eq!(seen.given(), [vec![0, 1]]);
    assert_eq!(seen.asked(), ["docs.0.open"]);

    let (data, errs, seen) = run("{ docs(owners: [1, 2]) { closed } }").await;
    assert_eq!(
        data,
        value!({ "docs": [{ "closed": null }, { "closed": null }] })
    );
    assert_eq!(
        errs,
        errors(&[("docs.0.closed", "closed"), ("docs.1.closed", "closed")])
    );
    assert!(seen.given().is_empty());
    assert_eq!(seen.asked(), ["docs.0.closed"]);
}
