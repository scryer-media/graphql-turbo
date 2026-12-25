// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Values that are only made when they are written. Nobody who asks can tell
//! them from values that were there before.

#![cfg(feature = "resolvers")]

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use graphql_turbo::{
    connection::{Connection, Edge, EmptyFields},
    extensions::{
        BoxFuture, Extension, ExtensionContext, ExtensionFactory, NextResolve, ResolveInfo,
    },
    *,
};

const SAVES: i32 = 40;

/// How many saves were made, how many are there now, and the most at once.
#[derive(Default)]
struct Counts {
    made: AtomicUsize,
    alive: AtomicUsize,
    most: AtomicUsize,
}

struct Alive(Arc<Counts>);

impl Alive {
    fn new(counts: &Arc<Counts>) -> Self {
        counts.made.fetch_add(1, Ordering::Relaxed);
        let alive = counts.alive.fetch_add(1, Ordering::Relaxed) + 1;
        counts.most.fetch_max(alive, Ordering::Relaxed);
        Self(counts.clone())
    }
}

impl Drop for Alive {
    fn drop(&mut self) {
        self.0.alive.fetch_sub(1, Ordering::Relaxed);
    }
}

#[derive(SimpleObject)]
struct Place {
    name: String,
}

/// What the video shows.
#[derive(SimpleObject)]
#[graphql(complex)]
struct Save {
    id: ID,
    /// May be long, or have characters JSON escapes.
    title: String,
    places: Vec<Place>,
    #[graphql(skip)]
    number: i32,
    #[graphql(skip)]
    _alive: Alive,
}

#[ComplexObject]
impl Save {
    async fn later(&self) -> i32 {
        tokio::task::yield_now().await;
        self.number * 2
    }

    #[graphql(batch)]
    async fn together(saves: &[&Self]) -> Vec<usize> {
        vec![saves.len(); saves.len()]
    }
}

struct SaveRow {
    number: i32,
    counts: Arc<Counts>,
}

fn make(number: i32, counts: &Arc<Counts>) -> Save {
    Save {
        id: number.into(),
        title: format!("\"{number}\"\n").repeat(number as usize * 20),
        places: (0..number % 3)
            .map(|place| Place {
                name: format!("place {place}"),
            })
            .collect(),
        number,
        _alive: Alive::new(counts),
    }
}

impl MakeOutput for SaveRow {
    type Output = Save;

    fn make(&self) -> Save {
        make(self.number, &self.counts)
    }
}

/// A row that may be broken.
struct Broken(SaveRow);

impl MakeOutput for Broken {
    type Output = Result<Save>;

    fn make(&self) -> Result<Save> {
        if self.0.number == 7 {
            return Err("broken row".into());
        }
        Ok(self.0.make())
    }
}

struct Whole(Arc<Counts>);
struct Late(Arc<Counts>);

#[Object(name = "Query")]
impl Whole {
    async fn saves(&self) -> Vec<Save> {
        (0..SAVES).map(|number| make(number, &self.0)).collect()
    }

    async fn save(&self) -> Option<Save> {
        Some(make(3, &self.0))
    }

    async fn page(&self) -> Connection<i32, Save> {
        let mut page = Connection::new(false, true);
        page.edges
            .extend((0..SAVES).map(|number| Edge::new(number, make(number, &self.0))));
        page
    }

    async fn broken(&self, only: Option<i32>) -> Option<Vec<Result<Save>>> {
        let rows = (0..SAVES).filter(|number| only.is_none_or(|only| only == *number));
        Some(
            rows.map(|number| {
                if number == 7 {
                    return Err("broken row".into());
                }
                Ok(make(number, &self.0))
            })
            .collect(),
        )
    }
}

impl Late {
    fn row(&self, number: i32) -> SaveRow {
        SaveRow {
            number,
            counts: self.0.clone(),
        }
    }
}

#[Object(name = "Query")]
impl Late {
    async fn saves(&self) -> Vec<MadeLate<SaveRow>> {
        (0..SAVES)
            .map(|number| MadeLate(self.row(number)))
            .collect()
    }

    async fn save(&self) -> Option<MadeLate<SaveRow>> {
        Some(MadeLate(self.row(3)))
    }

    async fn page(&self) -> Connection<i32, MadeLate<SaveRow>, EmptyFields, EmptyFields> {
        let mut page = Connection::new(false, true);
        page.edges
            .extend((0..SAVES).map(|number| Edge::new(number, MadeLate(self.row(number)))));
        page
    }

    async fn broken(&self, only: Option<i32>) -> Option<Vec<MadeLate<Broken>>> {
        let rows = (0..SAVES).filter(|number| only.is_none_or(|only| only == *number));
        Some(
            rows.map(|number| MadeLate(Broken(self.row(number))))
                .collect(),
        )
    }
}

/// Makes the executor ask for every value on its own.
struct Hooks;

impl ExtensionFactory for Hooks {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(Hooks)
    }
}

impl Extension for Hooks {
    fn resolve<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        info: ResolveInfo<'a>,
        next: NextResolve<'a>,
    ) -> BoxFuture<'a, ServerResult<Option<Value>>> {
        Box::pin(async move { next.run(ctx, info).await })
    }
}

/// Runs a query both ways, with and without hooks, and gives what the late one
/// counted.
async fn same(query: &str) -> (Response, Arc<Counts>) {
    let counts = Arc::new(Counts::default());
    let whole = Schema::new(Whole(Arc::default()), EmptyMutation, EmptySubscription).unwrap();
    let late = Schema::new(Late(counts.clone()), EmptyMutation, EmptySubscription).unwrap();
    let (expected, got) = (whole.execute(query).await, late.execute(query).await);
    assert_eq!(text(&expected), text(&got), "{query}");
    assert_eq!(counts.alive.load(Ordering::Relaxed), 0);

    let whole = Schema::build(Whole(Arc::default()), EmptyMutation, EmptySubscription)
        .extension(Hooks)
        .finish()
        .unwrap();
    let late = Schema::build(Late(Arc::default()), EmptyMutation, EmptySubscription)
        .extension(Hooks)
        .finish()
        .unwrap();
    let (expected, hooked) = (whole.execute(query).await, late.execute(query).await);
    assert_eq!(text(&expected), text(&hooked), "{query}");
    (got, counts)
}

fn text(response: &Response) -> String {
    String::from_utf8(response.to_json()).unwrap()
}

#[tokio::test]
pub async fn test_schema_is_the_same() {
    let whole = Schema::new(Whole(Arc::default()), EmptyMutation, EmptySubscription).unwrap();
    let late = Schema::new(Late(Arc::default()), EmptyMutation, EmptySubscription).unwrap();
    assert_eq!(whole.sdl(), late.sdl());
}

#[tokio::test]
pub async fn test_only_one_is_there_at_a_time() {
    for query in [
        "{ saves { id title places { name } } }",
        "{ page { edges { cursor node { __typename id title } } pageInfo { hasNextPage } } }",
        "{ page { nodes { id places { name } } } }",
    ] {
        let (response, counts) = same(query).await;
        assert!(response.is_ok());
        // One more to see whether the query selects a batch resolver.
        let made = counts.made.load(Ordering::Relaxed);
        assert!(made <= SAVES as usize + 1, "{query}: {made}");
        assert_eq!(counts.most.load(Ordering::Relaxed), 1, "{query}");
    }
}

#[tokio::test]
pub async fn test_fields_that_wait() {
    for query in [
        "{ saves { id later } }",
        "{ saves { id together later places { name } } }",
        "{ page { edges { node { together } } nodes { later } } }",
        "{ save { id later together } again: save { title } }",
    ] {
        assert!(same(query).await.0.is_ok());
    }
}

#[tokio::test]
pub async fn test_errors() {
    for query in [
        "{ broken { id } save { id } }",
        "{ broken { id later } }",
        "{ broken(only: 7) { id } }",
    ] {
        let (response, _) = same(query).await;
        assert_eq!(response.errors.len(), 1, "{query}");
        assert_eq!(response.errors[0].message, "broken row");
    }
    assert!(same("{ broken(only: 8) { id } }").await.0.is_ok());
}
