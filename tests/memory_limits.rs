// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! How much memory one request takes at most with the limits that a schema has unless it
//! says otherwise. On its own, since it counts every allocation of the thread.

#![cfg(feature = "resolvers")]

use std::{
    future::Future,
    pin::pin,
    sync::atomic::{AtomicUsize, Ordering},
    task::{Context as Task, Poll, Waker},
};

use graphql_turbo::*;

#[allow(dead_code, unsafe_code)] // Only the peak is looked at.
#[path = "support/counting.rs"]
mod counting;

const MB: usize = 1024 * 1024;

thread_local! {
    /// How many lists of things were asked for.
    static LISTS: AtomicUsize = const { AtomicUsize::new(0) };
}

fn asked() -> usize {
    LISTS.with(|lists| lists.load(Ordering::Relaxed))
}

fn ask() {
    LISTS.with(|lists| lists.fetch_add(1, Ordering::Relaxed));
}

macro_rules! things {
    ($($ty:ident)*) => {
        $(
            struct $ty;

            #[Object]
            impl $ty {
                async fn id(&self) -> i32 {
                    1
                }

                async fn node(&self) -> Node {
                    Node
                }
            }
        )*

        #[derive(Interface)]
        #[graphql(field(name = "id", ty = "i32"), field(name = "node", ty = "Node"))]
        enum Thing {
            $($ty($ty),)*
        }

        const THINGS: &[fn() -> Thing] = &[$(|| Thing::$ty($ty)),*];
        #[cfg(feature = "dynamic-schema")]
        const NAMES: &[&str] = &[$(stringify!($ty)),*];
    };
}

things!(
    T0 T1 T2 T3 T4 T5 T6 T7 T8 T9 T10 T11 T12 T13 T14 T15 T16 T17 T18 T19 T20 T21 T22 T23 T24
    T25 T26 T27 T28 T29 T30 T31 T32 T33 T34 T35 T36 T37 T38 T39 T40 T41 T42 T43 T44 T45 T46
    T47 T48 T49
);

struct Node;

#[Object]
impl Node {
    async fn id(&self) -> i32 {
        1
    }

    async fn node(&self) -> Node {
        Node
    }

    async fn later(&self) -> i32 {
        tokio::task::yield_now().await;
        1
    }

    /// The same as `node`, but not at once.
    async fn soon(&self) -> Node {
        tokio::task::yield_now().await;
        Node
    }

    async fn nodes(&self, n: usize) -> Vec<Node> {
        (0..n).map(|_| Node).collect()
    }

    /// One thing of each of the first types.
    async fn things(&self, types: usize) -> Vec<Thing> {
        ask();
        THINGS[..types].iter().map(|thing| thing()).collect()
    }
}

type Static = Schema<Node, EmptyMutation, EmptySubscription>;

fn of_rust(selections: Option<usize>) -> Static {
    let schema = Schema::build(Node, EmptyMutation, EmptySubscription);
    match selections {
        Some(selections) => schema.limit_selections(selections),
        None => schema,
    }
    .finish()
    .unwrap()
}

/// The same schema. The list of things may be `null` here, so that an error in one does
/// not end the object that has it.
#[cfg(feature = "dynamic-schema")]
fn of_names(selections: Option<usize>) -> dynamic::Schema {
    use dynamic::*;

    fn number(ctx: &ResolverContext<'_>, name: &str) -> usize {
        ctx.args.try_get(name).unwrap().u64().unwrap() as usize
    }
    fn now<'a>(value: FieldValue<'static>) -> FieldFuture<'a> {
        FieldFuture::Value(Some(value))
    }
    let int = || TypeRef::named_nn(TypeRef::INT);
    let id = || Field::new("id", int(), |_| now(FieldValue::value(1)));
    let node = || {
        Field::new("node", TypeRef::named_nn("Node"), |_| {
            now(FieldValue::owned_any(Node))
        })
    };
    fn nodes<'a>(ctx: ResolverContext<'a>) -> FieldFuture<'a> {
        let nodes = (0..number(&ctx, "n")).map(|_| FieldValue::owned_any(Node));
        FieldFuture::Value(Some(FieldValue::list(nodes)))
    }
    fn things<'a>(ctx: ResolverContext<'a>) -> FieldFuture<'a> {
        ask();
        let names = NAMES[..number(&ctx, "types")].iter();
        let things = names.map(|name| FieldValue::owned_any(()).with_type(*name));
        FieldFuture::Value(Some(FieldValue::list(things)))
    }
    let object = Object::new("Node")
        .field(id())
        .field(node())
        .field(Field::new("later", int(), |_| {
            FieldFuture::new(async {
                tokio::task::yield_now().await;
                Ok(Some(FieldValue::value(1)))
            })
        }))
        .field(Field::new("soon", TypeRef::named_nn("Node"), |_| {
            FieldFuture::new(async {
                tokio::task::yield_now().await;
                Ok(Some(FieldValue::owned_any(Node)))
            })
        }))
        .field(
            Field::new("nodes", TypeRef::named_nn_list_nn("Node"), nodes)
                .argument(InputValue::new("n", int())),
        )
        .field(
            Field::new("things", TypeRef::named_nn_list("Thing"), things)
                .argument(InputValue::new("types", int())),
        );
    let thing = Interface::new("Thing")
        .field(InterfaceField::new("id", int()))
        .field(InterfaceField::new("node", TypeRef::named_nn("Node")));
    let mut schema = Schema::build("Node", None, None)
        .register(object)
        .register(thing);
    for name in NAMES {
        let thing = Object::new(*name).implement("Thing");
        schema = schema.register(thing.field(id()).field(node()));
    }
    if let Some(selections) = selections {
        // This does not depend on the other limit.
        schema = schema
            .limit_selections(selections)
            .limit_response_bytes(usize::MAX);
    }
    schema.finish().unwrap()
}

/// What a request came to.
struct Ran {
    /// The most memory that it took at once.
    peak: usize,
    codes: Vec<Option<ErrorCode>>,
    len: usize,
}

fn run(answer: impl Future<Output = Response>) -> Ran {
    let start = counting::Start::now();
    let response = {
        let mut answer = pin!(answer);
        loop {
            // `yield_now` wakes outside of a runtime as well.
            let polled = answer.as_mut().poll(&mut Task::from_waker(Waker::noop()));
            if let Poll::Ready(response) = polled {
                break response;
            }
        }
    };
    let codes = response.errors.iter().map(|err| err.code).collect();
    let len = response.into_json_text().len();
    let peak = usize::try_from(start.cost().peak).unwrap();
    Ran { peak, codes, len }
}

/// Runs a query with both kinds of schema.
fn run_each(selections: Option<usize>, query: &str, check: impl Fn(&str, Ran)) {
    let schema = of_rust(selections);
    // What the first request sets up is not about the query.
    run(schema.execute("{ id }"));
    check("static", run(schema.execute(query)));
    #[cfg(feature = "dynamic-schema")]
    {
        let schema = of_names(selections);
        run(schema.execute("{ id }"));
        check("dynamic", run(schema.execute(query)));
    }
}

fn repeated(count: usize, each: impl Fn(usize) -> String) -> String {
    (0..count).map(each).collect()
}

const TOO_MANY: [Option<ErrorCode>; 1] = [Some(ErrorCode::TooManySelections)];

/// A selection counts for each type of object that it is resolved on, and only for those
/// that there are in the data.
#[test]
fn selections_count_for_each_type_they_are_resolved_on() {
    // One for the root, and two for each thing.
    let query = |types| format!("{{ things(types: {types}) {{ id b: id }} }}");
    for (limit, types, codes) in [
        (7, 3, &[][..]),
        (7, 4, &TOO_MANY),
        (6, 3, &TOO_MANY),
        (3, 1, &[]),
    ] {
        run_each(Some(limit), &query(types), |schema, ran| {
            assert_eq!(ran.codes, codes, "{schema}: {limit} for {types}");
        });
    }
}

/// The selection sets of fields with one name are copied into one, and count for that.
#[test]
fn selections_count_where_they_are_merged() {
    let query = "{ things(types: 3) { node { id } node { id } node { id } node { id } } }";
    // Four for each thing, more than there are fields.
    for (limit, codes) in [(12, &[][..]), (11, &TOO_MANY)] {
        run_each(Some(limit), query, |schema, ran| {
            assert_eq!(ran.codes, codes, "{schema}: {limit}");
        });
    }
}

/// That is so as well if there is data that could go on without the field.
#[cfg(feature = "dynamic-schema")]
#[test]
fn there_is_no_data_beside_a_list_with_too_many() {
    // Two for the root, two for each thing, and one for the other field.
    let query = "{ things(types: 4) { id b: id } more: things(types: 1) { id } }";
    for (limit, codes) in [(11, &[][..]), (10, &TOO_MANY), (9, &TOO_MANY)] {
        let schema = of_names(Some(limit));
        let response = futures_util::FutureExt::now_or_never(schema.execute(query)).unwrap();
        let codes_of: Vec<_> = response.errors.iter().map(|err| err.code).collect();
        assert_eq!(codes_of, codes, "{limit}");
        assert_eq!(response.data == Value::Null, !codes.is_empty(), "{limit}");
    }
}

/// What a refused request had planned is not there for the next one, which is refused
/// like it.
#[test]
fn a_request_with_too_many_is_refused_each_time() {
    let schema = of_rust(Some(6));
    for _ in 0..4 {
        let ran = run(schema.execute("{ things(types: 3) { id b: id } }"));
        assert_eq!(ran.codes, TOO_MANY);
    }
    // As often as it likes if it is not.
    for _ in 0..4 {
        let ran = run(schema.execute("{ things(types: 2) { id b: id } }"));
        assert_eq!(ran.codes, []);
    }
}

#[test]
fn plans_for_many_types_take_no_more_than_there_may_be() {
    let fields = repeated(248, |at| format!("a{at}: id "));
    let places = repeated(900, |at| {
        format!("p{at}: things(types: 50) {{ ...F z: id }} ")
    });
    let spread = format!("{{ {places} }} fragment F on Thing {{ {fields} }}");
    let places = repeated(450, |at| {
        format!("p{at}: things(types: 50) {{ ...F ...G }} ")
    });
    let [one, other] =
        ["id", "b: id"].map(|of| repeated(124, |at| format!("a{at}: node {{ {of} }} ")));
    let merged =
        format!("{{ {places} }} fragment F on Thing {{ {one} }} fragment G on Thing {{ {other} }}");
    for query in [spread, merged] {
        let before = asked();
        run_each(None, &query, |schema, ran| {
            println!("{schema}: {} MB", ran.peak / MB);
            assert_eq!(ran.codes, TOO_MANY, "{schema}");
            assert!(ran.peak < 256 * MB, "{schema}: {} MB", ran.peak / MB);
            assert!(ran.len < 1000, "{schema}: {} bytes", ran.len);
        });
        // Each of them has 12,000 or more, so the others are not begun.
        let schemas = 1 + usize::from(cfg!(feature = "dynamic-schema"));
        let lists = asked() - before;
        assert!(lists >= schemas, "none was begun");
        assert!(lists <= schemas * 25, "{lists} lists");
    }
}

/// Each of these rows waits for one field, which is far inside of it. That counts once, and
/// what the objects around it take counts as well.
#[test]
fn rows_with_many_fields_inside_of_each_other_take_little() {
    const ROWS: usize = 1500;
    const LEVELS: usize = 28;
    let fields = repeated(100, |at| format!("a{at}: id "));
    for (inner, last) in [("node", "later"), ("soon", "id")] {
        let open = repeated(LEVELS, |_| format!("{inner} {{ {fields} "));
        let close = "}".repeat(LEVELS);
        let query = format!("{{ nodes(n: {ROWS}) {{ {open} {last} {close} }} }}");
        run_each(None, &query, |schema, ran| {
            println!("{schema} {inner}: {} of {} MB", ran.peak / MB, ran.len / MB);
            assert_eq!(ran.codes, [], "{schema} {inner}");
            let values = (0..100)
                .map(|at| format!("\"a{at}\":1,").len())
                .sum::<usize>();
            let level = values + format!("\"{inner}\":{{}}").len();
            let row = LEVELS * level + format!("{{\"{last}\":1}},").len();
            // The last one of a list has no comma.
            assert_eq!(ran.len, "{\"data\":{\"nodes\":[]}}".len() + ROWS * row - 1);
            assert!(
                ran.peak < 256 * MB,
                "{schema} {inner}: {} MB",
                ran.peak / MB
            );
        });
    }
}
