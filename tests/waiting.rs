// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What waits, in every order it can come back: nothing may end up in the
//! wrong place, and nothing may start later than it could.
#![cfg(all(feature = "resolvers", feature = "dataloader", feature = "tokio"))]

use std::{
    convert::Infallible,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use graphql_turbo::{
    dataloader::{DataLoader, Loader},
    runtime::{TokioSpawner, TokioTimer},
    *,
};

/// Notes every batch it loads.
#[derive(Clone, Default)]
struct Names(Arc<Mutex<Vec<usize>>>);

impl Loader<usize> for Names {
    type Value = String;
    type Error = Infallible;

    async fn load(&self, keys: &[usize]) -> Result<Vec<Option<String>>, Infallible> {
        self.0.lock().unwrap().push(keys.len());
        Ok(keys.iter().map(|key| Some(format!("name {key}"))).collect())
    }
}

/// Lets others go first, for as many turns as `n` says in a scrambled order.
async fn wait(n: usize) {
    for _ in 0..n * 7919 % 5 {
        tokio::task::yield_now().await;
    }
}

async fn name(ctx: &Context<'_>, n: usize) -> Option<String> {
    let names = ctx.data_unchecked::<DataLoader<Names>>();
    names.load_one(n).await.unwrap()
}

#[derive(SimpleObject, Clone)]
#[graphql(complex)]
struct Leaf {
    id: ID,
    n: usize,
}

#[ComplexObject]
impl Leaf {
    async fn name(&self, ctx: &Context<'_>) -> Option<String> {
        name(ctx, self.n).await
    }

    async fn slow(&self) -> usize {
        wait(self.n).await;
        self.n
    }
}

#[derive(SimpleObject, Clone)]
struct Plain {
    n: usize,
}

#[derive(Union, Clone)]
enum Any {
    Leaf(Leaf),
    Plain(Plain),
}

/// Holds objects that may have to wait next to a field that does.
#[derive(SimpleObject, Clone)]
#[graphql(complex)]
struct Branch {
    id: ID,
    n: usize,
    leaf: Leaf,
    leaves: Vec<Leaf>,
    plain: Plain,
}

#[ComplexObject]
impl Branch {
    async fn slow(&self) -> usize {
        wait(self.n + 3).await;
        self.n
    }

    async fn name(&self, ctx: &Context<'_>) -> Option<String> {
        name(ctx, self.n).await
    }

    async fn ready(&self) -> usize {
        self.n
    }
}

fn leaf(n: usize) -> Leaf {
    Leaf {
        id: format!("leaf {n}").into(),
        n,
    }
}

struct Query;

#[Object]
impl Query {
    async fn branches(&self, count: usize) -> Vec<Branch> {
        (0..count)
            .map(|n| Branch {
                id: format!("branch {n}").into(),
                n,
                leaf: leaf(n + 1000),
                leaves: (0..n % 3).map(leaf).collect(),
                plain: Plain { n },
            })
            .collect()
    }

    /// Some of them wait, some do not, and some are not there.
    async fn mixed(&self, count: usize) -> Vec<Option<Any>> {
        (0..count)
            .map(|n| match n % 4 {
                0 | 1 => Some(Any::Leaf(leaf(n))),
                2 => Some(Any::Plain(Plain { n })),
                _ => None,
            })
            .collect()
    }

    async fn long(&self, count: usize) -> Vec<Long> {
        (0..count).map(|_| Long).collect()
    }

    /// Items that are done one at a time, the last one first.
    async fn backwards(&self, count: usize) -> Vec<Late> {
        (0..count).map(|n| Late(count - n)).collect()
    }
}

struct Long;

#[Object]
impl Long {
    async fn text(&self) -> String {
        "long ".repeat(5000)
    }
}

struct Late(usize);

#[Object]
impl Late {
    async fn after(&self) -> usize {
        tokio::time::sleep(Duration::from_millis(self.0 as u64)).await;
        self.0
    }
}

fn schema(names: &Names) -> Schema<Query, EmptyMutation, EmptySubscription> {
    Schema::build(Query, EmptyMutation, EmptySubscription)
        .data(DataLoader::new(
            names.clone(),
            TokioSpawner::current(),
            TokioTimer::default(),
        ))
        .finish()
        .unwrap()
}

/// The answer as sent, which has to be JSON.
async fn ask(query: &str) -> serde_json::Value {
    let response = schema(&Names::default()).execute(query).await;
    assert!(response.errors.is_empty(), "{:?}", response.errors);
    let sent: serde_json::Value = serde_json::from_slice(&response.to_json()).unwrap();
    sent["data"].clone()
}

fn leaf_json(n: usize) -> serde_json::Value {
    serde_json::json!({"n": n, "slow": n, "name": format!("name {n}"), "id": format!("leaf {n}")})
}

#[tokio::test]
async fn values_come_back_in_any_order() {
    // Around the number of items that share a waker, and well past it.
    for count in [0, 1, 2, 63, 64, 65, 128, 129, 1000] {
        let sent = ask(&format!(
            "{{ branches(count: {count}) {{ id slow leaf {{ ...L }} plain {{ n }} n \
             leaves {{ ...L }} name ready }} }} fragment L on Leaf {{ n slow name id }}"
        ))
        .await;
        let expected: Vec<_> = (0..count)
            .map(|n| {
                serde_json::json!({
                    "id": format!("branch {n}"), "slow": n, "leaf": leaf_json(n + 1000),
                    "plain": {"n": n}, "n": n, "name": format!("name {n}"), "ready": n,
                    "leaves": (0..n % 3).map(leaf_json).collect::<Vec<_>>(),
                })
            })
            .collect();
        assert_eq!(sent, serde_json::json!({"branches": expected}));
    }
}

#[tokio::test]
async fn items_that_wait_and_items_that_do_not() {
    for count in [1, 5, 200] {
        let sent = ask(&format!(
            "{{ mixed(count: {count}) {{ ... on Leaf {{ n slow }} ... on Plain {{ n }} }} }}"
        ))
        .await;
        let expected: Vec<_> = (0..count)
            .map(|n| match n % 4 {
                0 | 1 => serde_json::json!({"n": n, "slow": n}),
                2 => serde_json::json!({"n": n}),
                _ => serde_json::Value::Null,
            })
            .collect();
        assert_eq!(sent, serde_json::json!({"mixed": expected}));
    }
}

#[tokio::test]
async fn the_last_item_may_be_done_first() {
    let sent = ask("{ backwards(count: 300) { after } }").await;
    let expected: Vec<_> = (0..300)
        .map(|n| serde_json::json!({"after": 300 - n}))
        .collect();
    assert_eq!(sent, serde_json::json!({"backwards": expected}));
}

#[tokio::test]
async fn long_text_is_not_lost() {
    let sent =
        ask("{ a: long(count: 3) { text } branches(count: 1) { n } b: long(count: 1) { text } }")
            .await;
    let long = serde_json::json!({"text": "long ".repeat(5000)});
    assert_eq!(
        sent,
        serde_json::json!({"a": [long, long, long], "branches": [{"n": 0}], "b": [long]})
    );
}

/// What an object holds may have to wait as well. It has to start with the
/// others, or every object would load its own batch.
#[tokio::test]
async fn everything_is_asked_for_at_once() {
    for fields in [
        "leaf { name }",
        "leaf { name } name",
        "slow leaf { name }",
        "ready leaf { name }",
        "ready slow leaf { name } leaves { name }",
    ] {
        let names = Names::default();
        let schema = schema(&names);
        // The second time the plan knows that the leaves wait.
        for _ in 0..2 {
            let query = format!("{{ branches(count: 200) {{ {fields} }} }}");
            let response = schema.execute(query).await;
            assert!(response.errors.is_empty(), "{:?}", response.errors);
            assert_eq!(names.0.lock().unwrap().drain(..).count(), 1, "{fields}");
        }
    }
}

/// An item that waits is not asked again and again while others come back.
#[tokio::test]
async fn a_long_list_is_not_polled_all_over() {
    static POLLS: AtomicUsize = AtomicUsize::new(0);

    struct Counted(u64);

    #[Object]
    impl Counted {
        async fn value(&self) -> u64 {
            let mut sleep = Box::pin(tokio::time::sleep(Duration::from_millis(self.0)));
            std::future::poll_fn(|cx| {
                POLLS.fetch_add(1, Ordering::Relaxed);
                sleep.as_mut().poll(cx)
            })
            .await;
            self.0
        }
    }

    struct Query;

    #[Object]
    impl Query {
        async fn items(&self) -> Vec<Counted> {
            (0..2000).map(|n| Counted(n / 4)).collect()
        }
    }

    use std::future::Future;

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let response = schema.execute("{ items { value } }").await;
    assert!(response.errors.is_empty(), "{:?}", response.errors);
    let polls = POLLS.load(Ordering::Relaxed);
    // All of them each time would be two million.
    assert!(polls < 2000 * 100, "{polls} polls");
}

/// An object in which each field takes as many turns as the query says.
struct Turns;

async fn turns(turns: usize) {
    for _ in 0..turns {
        tokio::task::yield_now().await;
    }
}

#[Object]
impl Turns {
    async fn number(&self, turns: usize) -> usize {
        self::turns(turns).await;
        turns
    }

    async fn text(&self, turns: usize) -> String {
        self::turns(turns).await;
        "\"é\n".repeat(turns)
    }

    /// Something in it waits once it is there.
    async fn more(&self, turns: usize) -> Vec<Turns> {
        self::turns(turns).await;
        vec![Turns, Turns]
    }

    async fn fails(&self, turns: usize) -> Option<Fails> {
        self::turns(turns).await;
        Some(Fails)
    }

    async fn now(&self) -> bool {
        true
    }

    /// Fails at some items once it is there.
    async fn floats(&self, turns: usize) -> Vec<Option<f64>> {
        self::turns(turns).await;
        vec![Some(0.5), Some(f64::NAN), None]
    }

    async fn id(&self) -> ID {
        "\"7\"".into()
    }
}

struct Fails;

#[Object]
impl Fails {
    async fn always(&self) -> Result<usize> {
        turns(1).await;
        Err("no".into())
    }
}

struct TurnsQuery;

#[Object]
impl TurnsQuery {
    async fn turns(&self) -> Vec<Turns> {
        // The second one runs with what the first one told of the query.
        vec![Turns, Turns]
    }
}

struct TurnsMutation;

#[Object]
impl TurnsMutation {
    async fn turns(&self, turns: usize) -> usize {
        self::turns(turns).await;
        turns
    }
}

/// The text of the data, as it is sent.
fn data(response: &Response) -> String {
    let data = Response::new(response.data.clone());
    let text = String::from_utf8(data.to_json()).unwrap();
    let text = text.strip_prefix(r#"{"data":"#).unwrap();
    text.strip_suffix('}').unwrap().to_owned()
}

#[tokio::test]
async fn fields_of_one_object_are_done_in_any_order() {
    let schema = Schema::new(TurnsQuery, TurnsMutation, EmptySubscription).unwrap();
    for order in 0..4_usize.pow(4) {
        let [a, b, c, d] = [order % 4, order / 4 % 4, order / 16 % 4, order / 64];
        let query = format!(
            "{{ turns {{ __typename a: number(turns: {a}) now b: text(turns: {b})
                c: more(turns: {c}) {{ now n: number(turns: 1) }}
                d: fails(turns: {d}) {{ always }} floats(turns: {a}) id last: __typename }} }}"
        );
        let response = schema.execute(&query).await;
        let text = "\\\"é\\n".repeat(b);
        let more = r#"{"now":true,"n":1}"#;
        let object = format!(
            r#"{{"__typename":"Turns","a":{a},"now":true,"b":"{text}","c":[{more},{more}],"d":null,"floats":[0.5,null,null],"id":"\"7\"","last":"Turns"}}"#
        );
        assert_eq!(
            data(&response),
            format!(r#"{{"turns":[{object},{object}]}}"#),
            "{query}"
        );
        let mut paths: Vec<_> = response
            .errors
            .iter()
            .map(|err| serde_json::to_string(err.path()).unwrap())
            .collect();
        paths.sort();
        assert_eq!(
            paths,
            [
                r#"["turns",0,"d","always"]"#,
                r#"["turns",0,"floats",1]"#,
                r#"["turns",1,"d","always"]"#,
                r#"["turns",1,"floats",1]"#,
            ],
            "{query}"
        );
    }

    let response = schema
        .execute("mutation { a: turns(turns: 3) __typename b: turns(turns: 0) c: turns(turns: 1) }")
        .await;
    assert_eq!(
        data(&response),
        r#"{"a":3,"__typename":"TurnsMutation","b":0,"c":1}"#
    );
}
