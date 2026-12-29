// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Resolvers with `#[graphql(batch)]`, which answer a field for many objects at
//! once. Most tests run a query against such a schema and against the same one
//! with plain resolvers: nobody who asks can tell them apart.

#![cfg(all(feature = "resolvers", feature = "dataloader"))]

use std::{
    collections::HashMap,
    convert::Infallible,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use graphql_turbo::{
    dataloader::{DataLoader, Loader},
    extensions::{
        BoxFuture, Extension, ExtensionContext, ExtensionFactory, NextResolve, ResolveInfo,
    },
    runtime::{TokioSpawner, TokioTimer},
    *,
};

const SAVES: i32 = 200;

#[derive(Default)]
struct Calls {
    places: AtomicUsize,
    names: AtomicUsize,
}

struct Owners;

impl Loader<i32> for Owners {
    type Value = String;
    type Error = Infallible;

    async fn load(&self, keys: &[i32]) -> Result<Vec<Option<String>>, Infallible> {
        Ok(keys
            .iter()
            .map(|key| (*key != 5).then(|| format!("owner {key}")))
            .collect())
    }
}

/// A place no one may see fails, and is `null`.
fn check(id: i32) -> Result<()> {
    if id % 11 == 7 {
        return Err("not for you".into());
    }
    Ok(())
}

/// The schema, with `$batch` resolvers or plain ones.
macro_rules! schema {
    ($name:ident, { $($save:tt)* }, { $($place:tt)* }) => {
        mod $name {
            use super::*;

            #[derive(SimpleObject, Clone)]
            #[graphql(complex, getters)]
            pub struct Save {
                pub id: ID,
                #[graphql(skip)]
                pub place_id: Option<i32>,
                note: Result<String, Error>,
                part: Part,
            }

            /// Held by a save, and has to wait itself.
            #[derive(SimpleObject, Clone)]
            #[graphql(complex)]
            struct Part {
                number: i32,
            }

            #[ComplexObject]
            impl Part {
                async fn twice(&self) -> i32 {
                    tokio::task::yield_now().await;
                    self.number * 2
                }

                /// Fails, and may not be `null`.
                async fn strict(&self) -> Result<i32> {
                    check(self.number + 7).map(|()| 1)
                }
            }

            #[derive(SimpleObject)]
            #[graphql(complex)]
            pub struct Place {
                pub id: ID,
                #[graphql(skip)]
                pub number: i32,
                tags: Vec<String>,
            }

            #[derive(SimpleObject)]
            #[graphql(getters)]
            struct Other {
                id: ID,
            }

            #[derive(Interface)]
            #[graphql(field(name = "id", ty = "&ID"))]
            enum Node {
                Save(Save),
                Other(Other),
            }

            #[derive(Union)]
            enum Thing {
                Save(Save),
                Other(Other),
            }

            #[ComplexObject]
            impl Save {
                $($save)*

                /// A plain resolver beside the others.
                async fn slow(&self, by: i32) -> String {
                    tokio::task::yield_now().await;
                    format!("{} {by}", *self.id)
                }

                /// Fails, and may not be `null`.
                async fn strict(&self) -> Result<i32> {
                    check(self.part.number + 7).map(|()| 1)
                }
            }

            #[ComplexObject]
            impl Place {
                $($place)*
            }

            pub fn save(n: i32) -> Save {
                Save {
                    id: format!("s{n}").into(),
                    place_id: (n % 9 != 4).then_some(n % 30),
                    note: Ok(format!("note \"{n}\"")),
                    part: Part { number: n },
                }
            }

            pub fn place(n: i32) -> Place {
                Place {
                    id: format!("p{n}").into(),
                    number: n,
                    tags: vec!["a".into(), n.to_string()],
                }
            }

            pub struct Query;

            #[Object]
            impl Query {
                async fn saves(&self, first: i32) -> Vec<Save> {
                    (0..first).map(save).collect()
                }

                async fn shared(&self, first: i32) -> Vec<Arc<Save>> {
                    let same = Arc::new(save(3));
                    (0..first).map(|_| same.clone()).collect()
                }

                async fn maybe(&self, first: i32) -> Vec<Option<Save>> {
                    (0..first).map(|n| (n % 3 != 1).then(|| save(n))).collect()
                }

                async fn broken(&self, first: i32) -> Vec<Option<Save>> {
                    let broken = |n| Save {
                        note: if n % 4 == 1 { Err("no note".into()) } else { Ok(String::new()) },
                        ..save(n)
                    };
                    (0..first).map(|n| Some(broken(n))).collect()
                }

                async fn lists(&self) -> Vec<Vec<Save>> {
                    vec![vec![save(1), save(2)], vec![], vec![save(3)]]
                }

                async fn one(&self) -> Save {
                    save(8)
                }

                async fn nodes(&self) -> Vec<Node> {
                    vec![save(1).into(), Other { id: "o".into() }.into(), save(2).into()]
                }

                async fn things(&self) -> Vec<Thing> {
                    vec![save(1).into(), Other { id: "o".into() }.into(), save(2).into()]
                }
            }

            pub fn build() -> SchemaBuilder<Query, EmptyMutation, EmptySubscription> {
                Schema::build(Query, EmptyMutation, EmptySubscription)
                    .data(Arc::new(Calls::default()))
                    .data(DataLoader::new(Owners, TokioSpawner::current(), TokioTimer::default()))
            }
        }
    };
}

schema!(
    plain,
    {
        async fn place(&self) -> Result<Option<Arc<Place>>> {
            tokio::task::yield_now().await;
            Ok(self.place_id.map(|id| Arc::new(place(id))))
        }

        async fn label(
            &self,
            #[graphql(default = 2, validator(maximum = 5))] times: i32,
        ) -> String {
            "x".repeat(times as usize)
        }

        async fn failing(&self) -> Result<Option<i32>> {
            Err("all of them".into())
        }
    },
    {
        async fn owner(&self, ctx: &Context<'_>) -> Result<Option<String>> {
            Ok(ctx
                .data_unchecked::<DataLoader<Owners>>()
                .load_one(self.number % 7)
                .await?)
        }

        async fn secret(&self) -> Option<Result<String>> {
            Some(check(self.number).map(|()| "secret".into()))
        }

        async fn near(&self) -> Vec<Save> {
            (0..self.number % 3).map(save).collect()
        }
    }
);

schema!(
    batch,
    {
        #[graphql(batch)]
        async fn place(saves: &[&Self], ctx: &Context<'_>) -> Result<Vec<Option<Arc<Place>>>> {
            ctx.data_unchecked::<Arc<Calls>>()
                .places
                .fetch_add(1, Ordering::Relaxed);
            tokio::task::yield_now().await;
            let mut places = HashMap::new();
            Ok(saves
                .iter()
                .map(|save| {
                    save.place_id.map(|id| {
                        places
                            .entry(id)
                            .or_insert_with(|| Arc::new(place(id)))
                            .clone()
                    })
                })
                .collect())
        }

        #[graphql(batch)]
        async fn label(
            saves: &[&Self],
            #[graphql(default = 2, validator(maximum = 5))] times: i32,
        ) -> Vec<String> {
            vec!["x".repeat(times as usize); saves.len()]
        }

        #[graphql(batch)]
        async fn failing(_saves: &[&Self]) -> Result<Vec<Option<i32>>> {
            Err("all of them".into())
        }

        /// Returns too few.
        #[graphql(batch)]
        async fn short(saves: &[&Self]) -> Vec<Option<i32>> {
            vec![None; saves.len() - 1]
        }

        #[graphql(batch, guard = "Never")]
        async fn guarded(saves: &[&Self]) -> Vec<Option<i32>> {
            vec![None; saves.len()]
        }
    },
    {
        #[graphql(batch)]
        async fn owner(places: &[&Self], ctx: &Context<'_>) -> Result<Vec<Option<String>>> {
            ctx.data_unchecked::<Arc<Calls>>()
                .names
                .fetch_add(1, Ordering::Relaxed);
            Ok(ctx
                .data_unchecked::<DataLoader<Owners>>()
                .load_each(places.iter().map(|place| Some(place.number % 7)))
                .await?)
        }

        #[graphql(batch)]
        async fn secret(places: &[&Self]) -> Vec<Option<Result<String>>> {
            places
                .iter()
                .map(|place| Some(check(place.number).map(|()| "secret".into())))
                .collect()
        }

        #[graphql(batch)]
        async fn near(places: &[&Self]) -> Vec<Vec<Save>> {
            places
                .iter()
                .map(|place| (0..place.number % 3).map(save).collect())
                .collect()
        }
    }
);

struct Never;

impl Guard for Never {
    async fn check(&self, _: &Context<'_>) -> Result<()> {
        Err("never".into())
    }
}

/// The answers of both schemas to a query that has no errors.
async fn same(query: &str) -> String {
    let plain = plain::build().finish().unwrap().execute(query).await;
    let batch = batch::build().finish().unwrap().execute(query).await;
    assert!(plain.errors.is_empty(), "{:?}", plain.errors);
    assert!(batch.errors.is_empty(), "{:?}", batch.errors);
    let text = |response: &Response| String::from_utf8(response.to_json()).unwrap();
    assert_eq!(text(&plain), text(&batch), "{query}");
    serde_json::from_str::<serde_json::Value>(&text(&batch)).unwrap();
    text(&batch)
}

#[tokio::test]
async fn answers_are_the_same() {
    for query in [
        "{ saves(first: 200) { id place { id } } }",
        "{ saves(first: 200) { __typename id note place { __typename id tags owner } } }",
        "{ saves(first: 200) { place { owner near { id place { id near { id } } } } slow(by: 3) } }",
        "{ saves(first: 70) { id part { number twice } place { id } } }",
        "{ saves(first: 70) { id part { number } a: place { id } b: place { owner } a: place { tags } } }",
        "{ saves(first: 3) { label } }",
        "{ saves(first: 3) { a: label(times: 1) b: label(times: 3) } }",
        "query { saves(first: 9) { ...F ... on Save { place { owner } } } } fragment F on Save { place { id } }",
        "{ saves(first: 1) { place { id } } }",
        "{ saves(first: 0) { place { id } } }",
        "{ saves(first: 9) { id place @skip(if: true) { id } } }",
        "{ saves(first: 9) { id place @include(if: true) { id } } }",
        "{ shared(first: 40) { id place { id owner } } }",
        "{ maybe(first: 90) { id place { id owner } } }",
        "{ lists { id place { id owner } } }",
        "{ one { id place { id owner near { id place { id } } } label } }",
        "{ nodes { id ... on Save { place { id } } } }",
        "{ things { ... on Save { id place { id } } ... on Other { id } } }",
        "{ saves(first: 2) { id } }",
    ] {
        same(query).await;
    }
}

#[tokio::test]
async fn a_field_is_asked_for_once() {
    let calls = Arc::new(Calls::default());
    let schema = batch::build().data(calls.clone()).finish().unwrap();
    let query = format!("{{ saves(first: {SAVES}) {{ place {{ owner }} }} }}");
    for round in 1..3 {
        let response = schema.execute(&query).await;
        assert!(response.errors.is_empty());
        assert_eq!(calls.places.load(Ordering::Relaxed), round);
        assert_eq!(calls.names.load(Ordering::Relaxed), round);
    }
}

/// Every error, and the answer.
async fn errors(schema: &str, query: &str) -> (Vec<(String, String)>, String) {
    let response = match schema {
        "plain" => plain::build().finish().unwrap().execute(query).await,
        _ => batch::build().finish().unwrap().execute(query).await,
    };
    let mut errors: Vec<_> = response
        .errors
        .iter()
        .map(|err| {
            assert!(!err.locations().is_empty());
            (format!("{:?}", err.path()), err.message.clone())
        })
        .collect();
    errors.sort();
    (
        errors,
        serde_json::to_string(&response.data.into_tree().unwrap()).unwrap(),
    )
}

#[tokio::test]
async fn errors_are_where_they_belong() {
    for query in [
        // Each value is an error of its own.
        "{ saves(first: 20) { id place { id secret } } }",
        // A field the object holds is an error.
        "{ broken(first: 20) { id note place { id } } }",
        // The resolver fails, for objects that may be null.
        "{ maybe(first: 5) { id failing } }",
        "{ one { id failing } }",
        // An error further down, whose nearest object that may be null is here.
        "{ maybe(first: 30) { place { id } strict } }",
        "{ maybe(first: 30) { place { id } part { number strict } } }",
        "{ maybe(first: 30) { place { id near { id strict } } } }",
        "{ maybe(first: 30) { place { id near { id part { strict } place { id } } } } }",
        "{ saves(first: 3) { place { id } strict } }",
        "{ lists { place { id near { strict } } } }",
        "{ one { place { id near { place { id } strict } } } }",
    ] {
        let (plain, batch) = (errors("plain", query).await, errors("batch", query).await);
        assert!(!plain.0.is_empty());
        assert_eq!(plain, batch, "{query}");
    }
    let (errors_, _) = errors("batch", "{ maybe(first: 3) { place { near { strict } } } }").await;
    assert_eq!(
        errors_[0].0,
        r#"[Field("maybe"), Index(2), Field("place"), Field("near"), Index(0), Field("strict")]"#
    );
    // One error is that of every object, and each of them says so.
    let (errors, data) = errors("batch", "{ saves(first: 20) { id failing } }").await;
    assert_eq!(errors.len(), 20);
    for (at, (path, _)) in (0..20).zip(&errors) {
        // They are sorted as text.
        let mut indexes: Vec<_> = (0..20).map(|at| format!("Index({at})")).collect();
        indexes.sort();
        assert!(path.contains(&indexes[at]), "{errors:?}");
    }
    assert_eq!(data.matches(r#""failing":null"#).count(), 20);
}

#[tokio::test]
async fn a_shared_object_reports_an_error_at_each_place() {
    let query = "{ saves(first: 60) { place { id secret } } }";
    let (errors, data) = errors("batch", query).await;
    // Places 7, 18 and 29, each in two saves.
    let mut expected: Vec<_> = [7, 18, 29, 37, 48, 59]
        .map(|at| format!(r#"[Field("saves"), Index({at}), Field("place"), Field("secret")]"#))
        .into();
    expected.sort();
    let paths: Vec<_> = errors.into_iter().map(|(path, _)| path).collect();
    assert_eq!(paths, expected);
    assert_eq!(data.matches(r#""secret":null"#).count(), 6);
}

#[tokio::test]
async fn what_the_resolver_must_not_do() {
    for (query, count, message) in [
        (
            "{ saves(first: 3) { short } }",
            3,
            "The resolver returned 2 values for 3 objects.",
        ),
        (
            "{ one { short } }",
            1,
            "The resolver returned 0 values for 1 objects.",
        ),
        ("{ saves(first: 3) { guarded } }", 3, "never"),
        ("{ one { guarded } }", 1, "never"),
        (
            "{ saves(first: 3) { label(times: 6) } }",
            1,
            "Failed to parse \"Int\": the value is 6, must be less than or equal to 5",
        ),
    ] {
        let (errors, _) = errors("batch", query).await;
        assert_eq!(errors.len(), count, "{errors:?}");
        assert!(errors.iter().all(|error| error.1 == message), "{errors:?}");
    }
}

/// A guard on a field that may be null does not take the objects with it.
#[tokio::test]
async fn a_failed_guard_makes_the_field_null() {
    for (query, data, paths) in [
        (
            "{ saves(first: 2) { id guarded } }",
            r#"{"saves":[{"id":"s0","guarded":null},{"id":"s1","guarded":null}]}"#,
            r#"[["saves",0,"guarded"],["saves",1,"guarded"]]"#,
        ),
        (
            "{ one { id guarded } }",
            r#"{"one":{"id":"s8","guarded":null}}"#,
            r#"[["one","guarded"]]"#,
        ),
    ] {
        let response = batch::build().finish().unwrap().execute(query).await;
        assert_eq!(serde_json::to_string(&response.data).unwrap(), data);
        assert!(response.errors.iter().all(|err| err.message == "never"));
        let found: Vec<_> = response.errors.iter().map(|err| err.path()).collect();
        assert_eq!(serde_json::to_string(&found).unwrap(), paths);
    }
}

#[tokio::test]
async fn the_schema_is_the_same() {
    let fields = |sdl: String| -> Vec<String> {
        sdl.lines()
            .filter(|line| !line.contains("short") && !line.contains("guarded"))
            .filter(|line| !line.contains("Returns too few") && !line.contains("\"\"\""))
            .map(str::to_owned)
            .collect()
    };
    assert_eq!(
        fields(plain::build().finish().unwrap().sdl()),
        fields(batch::build().finish().unwrap().sdl())
    );
}

/// An extension that looks at each field, so nothing may be left out.
struct Seen(Arc<AtomicUsize>);

impl ExtensionFactory for Seen {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(Seen(self.0.clone()))
    }
}

impl Extension for Seen {
    fn resolve<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        info: ResolveInfo<'a>,
        next: NextResolve<'a>,
    ) -> BoxFuture<'a, ServerResult<Option<Value>>> {
        Box::pin(async move {
            self.0.fetch_add(1, Ordering::Relaxed);
            next.run(ctx, info).await
        })
    }
}

#[tokio::test]
async fn extensions_see_every_field() {
    let query = "{ saves(first: 20) { id place { id owner } } }";
    let (one, two) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let plain = plain::build()
        .extension(Seen(one.clone()))
        .finish()
        .unwrap();
    let batch = batch::build()
        .extension(Seen(two.clone()))
        .finish()
        .unwrap();
    let (plain, batch) = (plain.execute(query).await, batch.execute(query).await);
    assert_eq!(plain.to_json(), batch.to_json());
    assert_eq!(one.load(Ordering::Relaxed), two.load(Ordering::Relaxed));
    assert!(one.load(Ordering::Relaxed) > 60);
}
