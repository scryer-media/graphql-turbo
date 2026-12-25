// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What waits comes back in every order, and the executor is only asked again when
//! it was woken: nothing is forgotten, and no resolver is called twice.
#![cfg(feature = "resolvers")]

use std::{
    collections::{BTreeMap, HashMap},
    future::poll_fn,
    pin::pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context as Task, Poll, Wake, Waker},
};

use graphql_turbo::*;

/// Numbers that look like chance, the same ones for each seed.
struct Chance(u64);

impl Chance {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        usize::try_from(self.0 % n as u64).unwrap()
    }
}

/// Which resolvers wait, those that do, and how often each was called.
#[derive(Default)]
struct State {
    waits: Option<Box<dyn Fn(&str) -> bool + Send>>,
    open: HashMap<String, bool>,
    wakers: BTreeMap<String, Waker>,
    calls: HashMap<String, usize>,
}

#[derive(Clone, Default)]
struct Gates(Arc<Mutex<State>>);

impl Gates {
    fn call(&self, path: &str) {
        *self
            .0
            .lock()
            .unwrap()
            .calls
            .entry(path.to_string())
            .or_default() += 1;
    }

    async fn pass(&self, path: String) {
        self.call(&path);
        if !self.0.lock().unwrap().waits.as_ref().unwrap()(&path) {
            return;
        }
        poll_fn(|cx| {
            let mut state = self.0.lock().unwrap();
            if state.open.contains_key(&path) {
                return Poll::Ready(());
            }
            state.wakers.insert(path.clone(), cx.waker().clone());
            Poll::Pending
        })
        .await;
    }

    /// Opens the one that `pick` says. False if there is none.
    fn open(&self, pick: impl FnOnce(usize) -> usize) -> bool {
        let mut state = self.0.lock().unwrap();
        if state.wakers.is_empty() {
            return false;
        }
        let at = pick(state.wakers.len());
        let path = state.wakers.keys().nth(at).unwrap().clone();
        let waker = state.wakers.remove(&path).unwrap();
        state.open.insert(path, true);
        drop(state);
        waker.wake();
        true
    }
}

fn path(ctx: &Context<'_>) -> String {
    ctx.path_node.as_ref().unwrap().to_string()
}

fn gates<'a>(ctx: &Context<'a>) -> &'a Gates {
    ctx.data_unchecked()
}

#[derive(Clone, Copy)]
struct Node;

/// Only has what never waits.
#[derive(Clone, Copy)]
struct Calm;

#[Object]
impl Calm {
    fn quick(&self, ctx: &Context<'_>) -> i32 {
        gates(ctx).call(&path(ctx));
        1
    }
    fn calm(&self, ctx: &Context<'_>) -> Calm {
        gates(ctx).call(&path(ctx));
        Calm
    }
    fn calms(&self, ctx: &Context<'_>, count: usize) -> Vec<Calm> {
        gates(ctx).call(&path(ctx));
        vec![Calm; count]
    }
    /// The way out of what never waits.
    fn node(&self, ctx: &Context<'_>) -> Node {
        gates(ctx).call(&path(ctx));
        Node
    }
}

#[derive(SimpleObject)]
struct Holds {
    number: i32,
    node: Node,
    calm: Calm,
    nodes: Vec<Option<Node>>,
}

#[derive(Union)]
enum Either {
    Node(Node),
    Calm(Calm),
}

#[Object]
impl Node {
    fn quick(&self, ctx: &Context<'_>) -> i32 {
        gates(ctx).call(&path(ctx));
        1
    }
    async fn slow(&self, ctx: &Context<'_>) -> i32 {
        gates(ctx).pass(path(ctx)).await;
        2
    }
    fn node(&self, ctx: &Context<'_>) -> Node {
        gates(ctx).call(&path(ctx));
        Node
    }
    async fn later(&self, ctx: &Context<'_>) -> Node {
        gates(ctx).pass(path(ctx)).await;
        Node
    }
    fn calm(&self, ctx: &Context<'_>) -> Calm {
        gates(ctx).call(&path(ctx));
        Calm
    }
    fn holds(&self, ctx: &Context<'_>) -> Holds {
        gates(ctx).call(&path(ctx));
        Holds {
            number: 3,
            node: Node,
            calm: Calm,
            nodes: vec![Some(Node), None, Some(Node)],
        }
    }
    fn nodes(&self, ctx: &Context<'_>, count: usize) -> Vec<Node> {
        gates(ctx).call(&path(ctx));
        vec![Node; count]
    }
    fn nested(&self, ctx: &Context<'_>) -> Vec<Option<Vec<Node>>> {
        gates(ctx).call(&path(ctx));
        vec![
            Some(vec![Node; 2]),
            None,
            Some(Vec::new()),
            Some(vec![Node]),
        ]
    }
    fn either(&self, ctx: &Context<'_>, count: usize) -> Vec<Either> {
        gates(ctx).call(&path(ctx));
        let either = |n| {
            if n % 3 == 2 {
                Either::Node(Node)
            } else {
                Either::Calm(Calm)
            }
        };
        (0..count).map(either).collect()
    }
}

type Tested = Schema<Node, EmptyMutation, EmptySubscription>;

struct Woken(AtomicBool);

impl Wake for Woken {
    fn wake(self: Arc<Self>) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// Runs it, with the gates that `waits` names opened in the order of `chance`.
fn run(
    schema: &Tested,
    query: &str,
    chance: &mut Chance,
    waits: impl Fn(&str) -> bool + Send + 'static,
) -> String {
    let gates = Gates::default();
    gates.0.lock().unwrap().waits = Some(Box::new(waits));
    let woken = Arc::new(Woken(AtomicBool::new(true)));
    let waker = Waker::from(woken.clone());
    let mut future = pin!(schema.execute(Request::new(query).data(gates.clone())));
    let response = loop {
        assert!(woken.0.swap(false, Ordering::Relaxed), "not woken: {query}");
        if let Poll::Ready(response) = future.as_mut().poll(&mut Task::from_waker(&waker)) {
            break response;
        }
        // Several may come before it is asked again.
        for _ in 0..=chance.below(3) {
            if !gates.open(|len| chance.below(len)) {
                break;
            }
        }
    };
    let state = gates.0.lock().unwrap();
    assert!(state.wakers.is_empty(), "left waiting: {query}");
    for (path, calls) in &state.calls {
        assert_eq!(*calls, 1, "{path} of {query}");
    }
    assert!(response.errors.is_empty(), "{:?}", response.errors);
    // Each call left something in the answer.
    let text = response.data.to_string();
    let calls = state.calls.len();
    drop(state);
    format!("{calls} {text}")
}

fn schema() -> Tested {
    Schema::build(Node, EmptyMutation, EmptySubscription)
        .finish()
        .unwrap()
}

/// What nothing waits for is what everything has to be, however it comes.
fn check(query: &str, seeds: u64) {
    let mut chance = Chance(0x9e37_79b9_7f4a_7c15);
    let expected = run(&schema(), query, &mut chance, |_| false);
    let schema = schema();
    for seed in 1..=seeds {
        let mut chance = Chance(seed.wrapping_mul(0x2545_f491_4f6c_dd1d));
        let of = seed % 4;
        let waits = move |path: &str| {
            let sum = path
                .bytes()
                .fold(seed, |sum, byte| sum.wrapping_mul(31) ^ u64::from(byte));
            sum % 4 < of
        };
        assert_eq!(
            run(&schema, query, &mut chance, waits),
            expected,
            "seed {seed}: {query}"
        );
    }
}

#[test]
fn only_the_last_field_of_the_first_object_waits() {
    let schema = schema();
    let mut chance = Chance(1);
    let query = "{ a: node { quick node { quick calm { quick } slow } } \
        b: node { quick node { quick calm { quick } slow } } }";
    let expected = run(&schema, query, &mut chance, |_| false);
    for waits in ["a.node.slow", "b.node.slow", "a.node.slow"] {
        let schema = self::schema();
        for _ in 0..3 {
            assert_eq!(
                run(&schema, query, &mut chance, move |path| path == waits),
                expected
            );
        }
    }
}

#[test]
fn a_late_item_is_the_first_to_wait() {
    let query = "{ nodes(count: 600) { quick slow node { calm { quick } slow } } \
        either(count: 600) { ... on Node { slow } ... on Calm { calm { quick } } } }";
    let expected = run(&schema(), query, &mut Chance(1), |_| false);
    for waits in [
        "nodes.500.slow",
        "nodes.500.node.slow",
        "either.500.slow",
        "nodes.599.slow",
    ] {
        let schema = schema();
        for _ in 0..2 {
            let waits = move |path: &str| path == waits;
            assert_eq!(run(&schema, query, &mut Chance(1), waits), expected);
        }
    }
}

#[test]
fn fragments_and_lists_in_lists() {
    for query in [
        "{ node { ...a ...b } } fragment a on Node { node { quick } holds { calm { quick } } } \
         fragment b on Node { node { slow } holds { node { slow } nodes { slow quick } } }",
        "{ x: node { ...a } y: later { ...a } nested { ...a } } \
         fragment a on Node { quick nested { slow calm { quick } } node { later { slow } } }",
        "{ either(count: 5) { ... on Calm { node { ...a } } ... on Node { ...a } __typename } } \
         fragment a on Node { nested { slow } calm { calms(count: 3) { quick node { slow } } } }",
        "{ calm { calms(count: 4) { calm { quick } node { quick } } } nodes(count: 3) { quick } }",
    ] {
        check(query, 200);
    }
}

/// Selects something, of what the type has.
fn select(chance: &mut Chance, calm: bool, depth: usize, out: &mut String) {
    out.push_str("{ quick ");
    for alias in 0..=chance.below(4) {
        let fields: &[&str] = match (calm, depth) {
            (true, 0) => &["quick"],
            (false, 0) => &["quick", "slow", "slow"],
            (true, _) => &["quick", "calm", "calms(count: 2)", "node"],
            (false, _) => &[
                "slow",
                "node",
                "later",
                "calm",
                "holds",
                "nodes(count: 3)",
                "nested",
                "either(count: 4)",
            ],
        };
        let field = fields[chance.below(fields.len())];
        out.push_str(&format!(
            "f{alias}_{depth}_{}: {field} ",
            chance.below(1000)
        ));
        match field {
            "quick" | "slow" => {}
            "calm" | "calms(count: 2)" => select(chance, true, depth - 1, out),
            "holds" => {
                out.push_str("{ number node ");
                select(chance, false, depth - 1, out);
                out.push_str("calm ");
                select(chance, true, depth - 1, out);
                out.push_str("nodes ");
                select(chance, false, depth - 1, out);
                out.push_str("} ");
            }
            "either(count: 4)" => {
                out.push_str("{ ... on Node ");
                select(chance, false, depth - 1, out);
                out.push_str("... on Calm ");
                select(chance, true, depth - 1, out);
                out.push_str("} ");
            }
            _ => select(chance, false, depth - 1, out),
        }
    }
    out.push_str("} ");
}

#[test]
fn any_query_in_any_order() {
    let mut chance = Chance(20_251_225);
    for _ in 0..if cfg!(miri) { 4 } else { 250 } {
        let mut query = String::new();
        select(&mut chance, false, 3, &mut query);
        check(&query, if cfg!(miri) { 3 } else { 12 });
    }
}
