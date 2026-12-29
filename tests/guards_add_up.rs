// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The guard of an object and that of its field are both asked, in this order, and
//! nothing runs unless all of them agree. `tests/both_kinds.rs` has the same for the
//! kinds of field that a schema made at run time has as well.

#![cfg(feature = "resolvers")]

use std::sync::{Arc, Mutex};

use futures_util::stream::{self, Stream, StreamExt};
use graphql_turbo::*;

/// What happened for a request: the guards that were asked, and the resolvers that ran.
#[derive(Clone, Default)]
struct Log(Arc<Mutex<(Vec<String>, usize)>>);

/// The guards that refuse.
struct Refuse(Vec<String>);

fn ran(ctx: &Context<'_>) -> i32 {
    ctx.data_unchecked::<Log>().0.lock().unwrap().1 += 1;
    1
}

fn ask(ctx: &Context<'_>, name: String) -> Result<()> {
    let refuses = ctx.data_unchecked::<Refuse>().0.contains(&name);
    let log = ctx.data_unchecked::<Log>();
    log.0.lock().unwrap().0.push(name.clone());
    if refuses { Err(name.into()) } else { Ok(()) }
}

/// Answers at once.
struct Now(&'static str);

impl Guard for Now {
    async fn check(&self, ctx: &Context<'_>) -> Result<()> {
        ask(ctx, self.0.to_owned())
    }
}

/// Has to wait first.
struct Later(&'static str);

impl Guard for Later {
    async fn check(&self, ctx: &Context<'_>) -> Result<()> {
        tokio::task::yield_now().await;
        ask(ctx, self.0.to_owned())
    }
}

/// Looks at the object.
struct Of(&'static str, i32);

impl Guard for Of {
    async fn check(&self, ctx: &Context<'_>) -> Result<()> {
        ask(ctx, format!("{}{}", self.0, self.1))
    }
}

#[derive(SimpleObject, Clone)]
#[graphql(complex, getters, guard = "Later(\"object\")")]
struct Doc {
    held: i32,
    #[graphql(guard = "Now(\"own\")")]
    held_own: i32,
    #[graphql(skip_object_guard)]
    held_skips: i32,
    #[graphql(skip_object_guard, guard = "Later(\"own\")")]
    held_skips_own: i32,
}

#[ComplexObject(guard = "Now(\"impl\")")]
impl Doc {
    async fn more(&self, ctx: &Context<'_>) -> i32 {
        ran(ctx)
    }

    #[graphql(guard = "Later(\"own\")")]
    fn more_own(&self, ctx: &Context<'_>) -> i32 {
        ran(ctx)
    }

    #[graphql(skip_object_guard)]
    async fn more_skips(&self, ctx: &Context<'_>) -> i32 {
        ran(ctx)
    }

    #[graphql(skip_object_guard, guard = "Now(\"own\")")]
    async fn more_skips_own(&self, ctx: &Context<'_>) -> i32 {
        ran(ctx)
    }

    #[graphql(batch, guard = "Now(\"own\")")]
    async fn batch_own(docs: &[&Self], ctx: &Context<'_>) -> Vec<i32> {
        vec![ran(ctx); docs.len()]
    }

    #[graphql(batch, skip_object_guard)]
    async fn batch_skips(docs: &[&Self], ctx: &Context<'_>) -> Vec<i32> {
        vec![ran(ctx); docs.len()]
    }

    #[graphql(flatten, guard = "Now(\"own\")")]
    async fn part(&self) -> Part {
        Part
    }
}

struct Part;

#[Object(guard = "Now(\"part\")")]
impl Part {
    async fn in_part(&self, ctx: &Context<'_>) -> i32 {
        ran(ctx)
    }

    #[graphql(guard = "Now(\"inner\")")]
    async fn in_part_own(&self, ctx: &Context<'_>) -> i32 {
        ran(ctx)
    }

    #[graphql(skip_object_guard)]
    async fn in_part_skips(&self, ctx: &Context<'_>) -> i32 {
        ran(ctx)
    }
}

/// Holds an object whose fields are its own as well.
macro_rules! holds_part {
    ($name:ident, $(#[$guard:meta])*) => {
        #[derive(SimpleObject)]
        #[graphql(guard = "Now(\"object\")")]
        struct $name {
            $(#[$guard])*
            #[graphql(flatten)]
            part: Part,
        }
    };
}

holds_part!(Holds,);
holds_part!(HoldsOwn, #[graphql(guard = "Later(\"own\")")]);
holds_part!(HoldsSkips, #[graphql(skip_object_guard)]);
holds_part!(HoldsSkipsOwn, #[graphql(skip_object_guard, guard = "Now(\"own\")")]);

#[derive(Interface)]
#[graphql(field(name = "held_own", ty = "&i32"))]
enum Node {
    Doc(Doc),
}

#[derive(Union)]
enum Any {
    Doc(Doc),
}

struct First;

#[Object(guard = "Now(\"first\")")]
impl First {
    #[graphql(guard = "Now(\"own\")")]
    async fn first_own(&self, ctx: &Context<'_>) -> i32 {
        ran(ctx)
    }
}

struct Second;

#[Object]
impl Second {
    #[graphql(guard = "Now(\"own\")")]
    async fn second_own(&self, ctx: &Context<'_>) -> i32 {
        ran(ctx)
    }
}

#[derive(MergedObject)]
struct Merged(First, Second);

/// The guard of the impl looks at the object, and those around it do not.
#[derive(SimpleObject, Clone)]
#[graphql(complex, guard = "Now(\"object\")")]
struct Row {
    id: i32,
}

#[ComplexObject(guard = "Of(\"row\", self.id)")]
impl Row {
    #[graphql(batch, guard = "Now(\"own\")")]
    async fn twice(rows: &[&Self], ctx: &Context<'_>) -> Vec<Option<i32>> {
        ran(ctx);
        rows.iter().map(|row| Some(row.id * 2)).collect()
    }
}

#[derive(SimpleObject)]
struct Found {
    #[graphql(guard = "Now(\"found\")")]
    id: i32,
}

fn doc() -> Doc {
    Doc {
        held: 1,
        held_own: 1,
        held_skips: 1,
        held_skips_own: 1,
    }
}

struct Query;

#[Object(guard = "Now(\"query\")")]
impl Query {
    async fn plain(&self, ctx: &Context<'_>) -> i32 {
        ran(ctx)
    }

    /// The object's guard does not have the argument, and this one does.
    #[graphql(guard = "Of(\"own\", of)")]
    async fn own(&self, ctx: &Context<'_>, of: i32) -> i32 {
        ran(ctx) * of
    }

    #[graphql(skip_object_guard)]
    async fn doc(&self) -> Doc {
        doc()
    }

    #[graphql(skip_object_guard)]
    async fn docs(&self) -> Vec<Doc> {
        vec![doc(); 2]
    }

    #[graphql(skip_object_guard)]
    async fn node(&self) -> Node {
        doc().into()
    }

    #[graphql(skip_object_guard)]
    async fn any(&self) -> Any {
        doc().into()
    }

    #[graphql(skip_object_guard)]
    async fn merged(&self) -> Merged {
        Merged(First, Second)
    }

    #[graphql(skip_object_guard)]
    async fn holds(&self) -> Holds {
        Holds { part: Part }
    }

    #[graphql(skip_object_guard)]
    async fn holds_own(&self) -> HoldsOwn {
        HoldsOwn { part: Part }
    }

    #[graphql(skip_object_guard)]
    async fn holds_skips(&self) -> HoldsSkips {
        HoldsSkips { part: Part }
    }

    #[graphql(skip_object_guard)]
    async fn holds_skips_own(&self) -> HoldsSkipsOwn {
        HoldsSkipsOwn { part: Part }
    }

    #[graphql(skip_object_guard)]
    async fn rows(&self) -> Vec<Row> {
        vec![Row { id: 1 }, Row { id: 2 }]
    }

    #[graphql(entity)]
    async fn find_by_a(&self, ctx: &Context<'_>, a: i32) -> Found {
        Found { id: ran(ctx) * a }
    }

    #[graphql(entity, guard = "Later(\"own\")")]
    async fn find_by_b(&self, ctx: &Context<'_>, b: i32) -> Found {
        Found { id: ran(ctx) * b }
    }

    #[graphql(entity, skip_object_guard)]
    async fn find_by_c(&self, ctx: &Context<'_>, c: i32) -> Found {
        Found { id: ran(ctx) * c }
    }

    #[graphql(entity, skip_object_guard, guard = "Now(\"own\")")]
    async fn find_by_d(&self, ctx: &Context<'_>, d: i32) -> Found {
        Found { id: ran(ctx) * d }
    }
}

struct Mutation;

#[Object(guard = "Later(\"mutation\")")]
impl Mutation {
    #[graphql(guard = "Later(\"own\")")]
    async fn change(&self, ctx: &Context<'_>) -> i32 {
        ran(ctx)
    }
}

struct Ticks;

#[Subscription(guard = "Later(\"ticks\")")]
impl Ticks {
    async fn ticks(&self, ctx: &Context<'_>) -> impl Stream<Item = i32> + use<> {
        stream::iter([ran(ctx)])
    }

    #[graphql(guard = "Of(\"own\", of)")]
    async fn ticks_own(&self, ctx: &Context<'_>, of: i32) -> impl Stream<Item = i32> + use<> {
        stream::iter([ran(ctx) * of])
    }

    #[graphql(skip_object_guard)]
    async fn ticks_skips(&self, ctx: &Context<'_>) -> impl Stream<Item = i32> + use<> {
        stream::iter([ran(ctx)])
    }

    #[graphql(skip_object_guard, guard = "Now(\"own\")")]
    async fn ticks_skips_own(&self, ctx: &Context<'_>) -> impl Stream<Item = i32> + use<> {
        stream::iter([ran(ctx)])
    }
}

struct Beats;

#[Subscription]
impl Beats {
    #[graphql(guard = "Now(\"own\")")]
    async fn beats_own(&self, ctx: &Context<'_>) -> impl Stream<Item = i32> + use<> {
        stream::iter([ran(ctx)])
    }
}

#[derive(MergedSubscription)]
struct Events(Beats, Ticks);

/// The guards that were asked, how many resolvers ran, the messages, and the data.
async fn run(query: &str, refuse: &[&str]) -> (Vec<String>, usize, Vec<String>, Value) {
    let log = Log::default();
    let schema = Schema::new(Query, Mutation, Events(Beats, Ticks)).unwrap();
    let refuse = refuse.iter().map(|&name| name.to_owned()).collect();
    let request = Request::new(query).data(log.clone()).data(Refuse(refuse));
    let mut responses = schema.execute_stream(request);
    let response = responses.next().await.unwrap();
    let errors = response.errors.iter().map(|err| err.message.clone());
    let (asked, ran) = log.0.lock().unwrap().clone();
    (
        asked,
        ran,
        errors.collect(),
        response.data.into_tree().unwrap(),
    )
}

fn entity(key: &str) -> String {
    format!(
        "{{ _entities(representations: [{{ __typename: \"Found\", {key}: 1 }}]) \
         {{ __typename }} }}"
    )
}

/// Each of the guards is asked if those before it agree, and the resolver runs if all do.
/// The error is that of the first that refuses, and no other one is asked after it.
#[tokio::test]
async fn all_guards_are_asked_in_order_until_one_refuses() {
    // The query, whether there is a resolver to run, and the guards.
    let cases: &[(&str, bool, &[&str])] = &[
        ("{ plain }", true, &["query"]),
        ("{ own(of: 3) }", true, &["query", "own3"]),
        ("mutation { change }", true, &["mutation", "own"]),
        ("{ doc { held } }", false, &["object"]),
        ("{ doc { heldOwn } }", false, &["object", "own"]),
        ("{ doc { heldSkips } }", false, &[]),
        ("{ doc { heldSkipsOwn } }", false, &["own"]),
        ("{ doc { more } }", true, &["object", "impl"]),
        ("{ doc { moreOwn } }", true, &["object", "impl", "own"]),
        ("{ doc { moreSkips } }", true, &[]),
        ("{ doc { moreSkipsOwn } }", true, &["own"]),
        ("{ doc { batchOwn } }", true, &["object", "impl", "own"]),
        ("{ doc { batchSkips } }", true, &[]),
        (
            "{ doc { inPart } }",
            true,
            &["object", "impl", "own", "part"],
        ),
        (
            "{ doc { inPartOwn } }",
            true,
            &["object", "impl", "own", "part", "inner"],
        ),
        ("{ doc { inPartSkips } }", true, &["object", "impl", "own"]),
        ("{ holds { inPart } }", true, &["object", "part"]),
        ("{ holdsOwn { inPart } }", true, &["object", "own", "part"]),
        ("{ holdsSkips { inPart } }", true, &["part"]),
        ("{ holdsSkips { inPartSkips } }", true, &[]),
        ("{ holdsSkipsOwn { inPart } }", true, &["own", "part"]),
        ("{ node { heldOwn } }", false, &["object", "own"]),
        (
            "{ node { ... on Doc { moreOwn } } }",
            true,
            &["object", "impl", "own"],
        ),
        (
            "{ any { ... on Doc { moreOwn } } }",
            true,
            &["object", "impl", "own"],
        ),
        ("{ merged { firstOwn } }", true, &["first", "own"]),
        ("{ merged { secondOwn } }", true, &["own"]),
        (&entity("a"), true, &["query"]),
        (&entity("b"), true, &["query", "own"]),
        (&entity("c"), true, &[]),
        (&entity("d"), true, &["own"]),
        ("subscription { ticks }", true, &["ticks"]),
        ("subscription { ticksOwn(of: 2) }", true, &["ticks", "own2"]),
        ("subscription { ticksSkips }", true, &[]),
        ("subscription { ticksSkipsOwn }", true, &["own"]),
        ("subscription { beatsOwn }", true, &["own"]),
    ];
    for &(query, has_resolver, guards) in cases {
        let (asked, count, errors, _) = run(query, &[]).await;
        assert_eq!(asked, guards, "{query}");
        assert_eq!(count, usize::from(has_resolver), "{query}");
        assert!(errors.is_empty(), "{query}: {errors:?}");

        for (number, first) in guards.iter().enumerate() {
            // Those after it would refuse as well.
            let (asked, count, errors, _) = run(query, &guards[number..]).await;
            assert_eq!(asked, guards[..=number], "{query}: {first}");
            assert_eq!(count, 0, "{query}: {first}: the resolver ran");
            assert_eq!(errors, [*first], "{query}");
        }
    }
}

/// What does not look at the objects is asked once for all of them, up to the first guard
/// that does.
#[tokio::test]
async fn the_guards_of_a_batch() {
    const DOCS: &str = "{ docs { batchOwn } }";
    let (asked, count, errors, _) = run(DOCS, &[]).await;
    assert_eq!((asked.join(" "), count), ("object impl own".to_owned(), 1));
    assert!(errors.is_empty());
    for (refuse, asked) in [("object", "object"), ("own", "object impl own")] {
        let (found, count, errors, _) = run(DOCS, &[refuse]).await;
        assert_eq!((found.join(" ").as_str(), count), (asked, 0));
        // Two objects, and the first `null` takes the list with it.
        assert!(!errors.is_empty() && errors.iter().all(|err| err == refuse));
    }

    const ROWS: &str = "{ rows { twice } }";
    let rows =
        |a: Option<i32>, b: Option<i32>| value!({ "rows": [{ "twice": a }, { "twice": b }] });
    let all = "object row1 own row2 own";
    for (refuse, asked, count, errors, data) in [
        (None, all, 1, &[][..], rows(Some(2), Some(4))),
        (
            Some("object"),
            "object",
            0,
            &["object"; 2],
            rows(None, None),
        ),
        (
            Some("row1"),
            "object row1 row2 own",
            1,
            &["row1"],
            rows(None, Some(4)),
        ),
        (
            Some("row2"),
            "object row1 own row2",
            1,
            &["row2"],
            rows(Some(2), None),
        ),
        (Some("own"), all, 0, &["own"; 2], rows(None, None)),
    ] {
        let refuse: Vec<_> = refuse.into_iter().collect();
        let found = run(ROWS, &refuse).await;
        assert_eq!(found.0.join(" "), asked, "{refuse:?}");
        assert_eq!(found.1, count, "{refuse:?}");
        assert_eq!(found.2, errors, "{refuse:?}");
        assert_eq!(found.3, data, "{refuse:?}");
    }
}

/// A field whose guard refuses is in the schema all the same.
#[tokio::test]
async fn a_guard_hides_nothing() {
    let (_, _, errors, data) = run(
        "{ __type(name: \"Mutation\") { fields { name } } }",
        &["query", "mutation", "own"],
    )
    .await;
    assert!(errors.is_empty());
    assert_eq!(
        data,
        value!({ "__type": { "fields": [{ "name": "change" }] } })
    );
}
