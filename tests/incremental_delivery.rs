// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What `@defer` and `@stream` leave for later, in every order in which it may come. The
//! stream is only asked again when it was woken, and no resolver is called twice.
#![cfg(feature = "incremental-delivery")]

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    future::poll_fn,
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context as Task, Poll, Wake, Waker},
};

use futures_util::{FutureExt, Stream, StreamExt};
use graphql_turbo::*;

#[derive(Default)]
struct State {
    open: HashSet<String>,
    wakers: HashMap<String, Waker>,
    calls: BTreeMap<String, usize>,
}

/// What resolvers wait for. Whatever is alive has a clone.
#[derive(Clone, Default)]
struct Gates(Arc<Mutex<State>>);

impl Gates {
    async fn pass(self, name: String) -> String {
        *self
            .0
            .lock()
            .unwrap()
            .calls
            .entry(name.clone())
            .or_default() += 1;
        poll_fn(|cx| {
            let mut state = self.0.lock().unwrap();
            if state.open.contains(&name) {
                return Poll::Ready(());
            }
            state.wakers.insert(name.clone(), cx.waker().clone());
            Poll::Pending
        })
        .await;
        name
    }

    fn open(&self, name: &str) {
        let mut state = self.0.lock().unwrap();
        state.open.insert(name.to_owned());
        let waker = state.wakers.remove(name);
        drop(state);
        if let Some(waker) = waker {
            waker.wake();
        }
    }

    fn calls(&self) -> Vec<String> {
        let state = self.0.lock().unwrap();
        assert!(state.calls.values().all(|calls| *calls == 1));
        state.calls.keys().cloned().collect()
    }
}

struct Node {
    id: i32,
    gates: Gates,
}

#[Object]
impl Node {
    async fn id(&self) -> i32 {
        self.id
    }
    async fn slow(&self) -> String {
        self.gates.clone().pass(format!("slow{}", self.id)).await
    }
    async fn other(&self) -> String {
        self.gates.clone().pass(format!("other{}", self.id)).await
    }
    async fn fail(&self) -> Result<Option<i32>> {
        Err("fail".into())
    }
    async fn hard(&self) -> Result<i32> {
        self.gates.clone().pass(format!("hard{}", self.id)).await;
        Err("hard".into())
    }
    async fn child(&self) -> Option<Node> {
        Some(node(&self.gates, self.id * 10))
    }
}

fn node(gates: &Gates, id: i32) -> Node {
    let gates = gates.clone();
    Node { id, gates }
}

struct Query(Gates);

#[Object]
impl Query {
    async fn node(&self, id: i32) -> Option<Node> {
        Some(node(&self.0, id))
    }
    async fn nodes(&self, count: i32) -> Vec<Node> {
        (1..=count).map(|id| node(&self.0, id)).collect()
    }
    async fn maybes(&self, count: i32) -> Vec<Option<Node>> {
        (1..=count).map(|id| Some(node(&self.0, id))).collect()
    }
    async fn nums(&self, count: i32) -> Vec<i32> {
        (0..count).collect()
    }
}

struct Woken(AtomicBool);

impl Wake for Woken {
    fn wake(self: Arc<Self>) {
        self.0.store(true, Ordering::SeqCst);
    }
}

struct Run {
    gates: Gates,
    stream: Pin<Box<dyn Stream<Item = Response> + Send>>,
    woken: Arc<Woken>,
    is_over: bool,
}

impl Run {
    fn new(gates: &Gates, stream: impl Stream<Item = Response> + Send + 'static) -> Self {
        Self {
            gates: gates.clone(),
            stream: Box::pin(stream),
            woken: Arc::new(Woken(AtomicBool::new(true))),
            is_over: false,
        }
    }

    /// The next payload, if there is one without waiting.
    fn next(&mut self) -> Option<String> {
        while !self.is_over && self.woken.0.swap(false, Ordering::SeqCst) {
            let waker = self.woken.clone().into();
            match self
                .stream
                .as_mut()
                .poll_next(&mut Task::from_waker(&waker))
            {
                Poll::Pending => {}
                Poll::Ready(None) => self.is_over = true,
                Poll::Ready(Some(response)) => {
                    self.woken.0.store(true, Ordering::SeqCst);
                    return Some(String::from_utf8(response.to_json()).unwrap());
                }
            }
        }
        None
    }

    #[track_caller]
    fn sends(&mut self, payload: &str) {
        assert_eq!(self.next().unwrap(), payload);
    }

    #[track_caller]
    fn waits(&mut self) {
        assert_eq!(self.next(), None);
        assert!(!self.is_over);
    }

    #[track_caller]
    fn ends(&mut self) {
        assert_eq!(self.next(), None);
        assert!(self.is_over);
        self.gates.calls();
    }
}

fn of_rust(query: &str) -> Run {
    let gates = Gates::default();
    let schema = Schema::new(Query(gates.clone()), EmptyMutation, EmptySubscription).unwrap();
    Run::new(&gates, schema.execute_stream(query))
}

#[cfg(feature = "dynamic-schema")]
fn of_names(query: &str) -> Run {
    use graphql_turbo::dynamic::{
        Field, FieldFuture, FieldValue, InputValue, Object, ResolverContext, Schema, TypeRef,
    };

    fn of<'a>(ctx: &ResolverContext<'a>) -> &'a Node {
        ctx.parent_value.try_downcast_ref().unwrap()
    }
    fn waits(name: &'static str) -> Field {
        Field::new(name, TypeRef::named_nn(TypeRef::STRING), move |ctx| {
            FieldFuture::new(async move {
                let node = of(&ctx);
                let text = node.gates.clone().pass(format!("{name}{}", node.id)).await;
                Ok(Some(Value::from(text)))
            })
        })
    }
    let count =
        |field: Field, name| field.argument(InputValue::new(name, TypeRef::named_nn("Int")));

    let gates = Gates::default();
    let object = Object::new("Node")
        .field(Field::new("id", TypeRef::named_nn("Int"), |ctx| {
            FieldFuture::from_value(Some(of(&ctx).id.into()))
        }))
        .field(waits("slow"))
        .field(waits("other"))
        .field(Field::new("child", TypeRef::named("Node"), |ctx| {
            let parent = of(&ctx);
            let child = node(&parent.gates, parent.id * 10);
            FieldFuture::Value(Some(FieldValue::owned_any(child)))
        }));
    let (one, many) = (gates.clone(), gates.clone());
    let query_object = Object::new("Query")
        .field(count(
            Field::new("node", TypeRef::named("Node"), move |ctx| {
                let id = ctx.args.get("id").unwrap().i64().unwrap() as i32;
                FieldFuture::Value(Some(FieldValue::owned_any(node(&one, id))))
            }),
            "id",
        ))
        .field(count(
            Field::new("nodes", TypeRef::named_nn_list_nn("Node"), move |ctx| {
                let count = ctx.args.get("count").unwrap().i64().unwrap() as i32;
                let all = (1..=count).map(|id| FieldValue::owned_any(node(&many, id)));
                FieldFuture::Value(Some(FieldValue::list(all.collect::<Vec<_>>())))
            }),
            "count",
        ))
        .field(count(
            Field::new("nums", TypeRef::named_nn_list_nn("Int"), |ctx| {
                let count = ctx.args.get("count").unwrap().i64().unwrap() as i32;
                let all = (0..count).map(|number| FieldValue::value(number));
                FieldFuture::Value(Some(FieldValue::list(all.collect::<Vec<_>>())))
            }),
            "count",
        ));
    let schema = Schema::build("Query", None, None)
        .register(object)
        .register(query_object)
        .finish()
        .unwrap();
    Run::new(&gates, schema.execute_stream(query))
}

/// A schema of Rust types and one made at run time do the same.
fn each(query: &str, check: impl Fn(Run)) {
    check(of_rust(query));
    #[cfg(feature = "dynamic-schema")]
    check(of_names(query));
}

#[test]
fn an_object_with_one_part() {
    let query = r#"{ node(id: 1) { id ... @defer(label: "p") { slow } } }"#;
    each(query, |mut run| {
        run.sends(
            r#"{"data":{"node":{"id":1}},"pending":[{"id":"0","path":["node"],"label":"p"}],"hasNext":true}"#,
        );
        assert!(run.gates.calls().is_empty());
        run.waits();
        run.gates.open("slow1");
        run.sends(
            r#"{"incremental":[{"id":"0","data":{"slow":"slow1"}}],"completed":[{"id":"0"}],"hasNext":false}"#,
        );
        run.ends();
    });
}

#[test]
fn the_text_waits_for_what_is_not_deferred() {
    each(
        "{ node(id: 1) { other ... @defer { slow } } }",
        |mut run| {
            run.waits();
            assert_eq!(run.gates.calls(), ["other1"]);
            run.gates.open("other1");
            run.sends(
            r#"{"data":{"node":{"other":"other1"}},"pending":[{"id":"0","path":["node"]}],"hasNext":true}"#,
        );
            run.gates.open("slow1");
            run.sends(
            r#"{"incremental":[{"id":"0","data":{"slow":"slow1"}}],"completed":[{"id":"0"}],"hasNext":false}"#,
        );
            run.ends();
        },
    );
}

#[test]
fn objects_in_each_other_each_with_a_part() {
    let query = "{ node(id: 1) { id child { id ... @defer { slow } } ... F @defer } } \
                 fragment F on Node { id slow }";
    each(query, |mut run| {
        run.sends(
            r#"{"data":{"node":{"id":1,"child":{"id":10}}},"pending":[{"id":"0","path":["node"]},{"id":"1","path":["node","child"]}],"hasNext":true}"#,
        );
        run.waits();
        run.gates.open("slow10");
        run.sends(
            r#"{"incremental":[{"id":"1","data":{"slow":"slow10"}}],"completed":[{"id":"1"}],"hasNext":true}"#,
        );
        run.waits();
        run.gates.open("slow1");
        run.sends(
            r#"{"incremental":[{"id":"0","data":{"slow":"slow1"}}],"completed":[{"id":"0"}],"hasNext":false}"#,
        );
        run.ends();
    });
}

#[test]
fn a_part_in_a_part() {
    let query = "{ node(id: 1) { id ... @defer { slow ... @defer { other } } } }";
    each(query, |mut run| {
        run.sends(
            r#"{"data":{"node":{"id":1}},"pending":[{"id":"0","path":["node"]}],"hasNext":true}"#,
        );
        run.waits();
        assert_eq!(run.gates.calls(), ["slow1"]);
        run.gates.open("slow1");
        run.sends(
            r#"{"pending":[{"id":"1","path":["node"]}],"incremental":[{"id":"0","data":{"slow":"slow1"}}],"completed":[{"id":"0"}],"hasNext":true}"#,
        );
        run.waits();
        run.gates.open("other1");
        run.sends(
            r#"{"incremental":[{"id":"1","data":{"other":"other1"}}],"completed":[{"id":"1"}],"hasNext":false}"#,
        );
        run.ends();
    });
}

#[test]
fn a_list_of_objects_each_with_a_part() {
    each(
        "{ nodes(count: 3) { id ... @defer { slow } } }",
        |mut run| {
            run.sends(
            r#"{"data":{"nodes":[{"id":1},{"id":2},{"id":3}]},"pending":[{"id":"0","path":["nodes",0]},{"id":"1","path":["nodes",1]},{"id":"2","path":["nodes",2]}],"hasNext":true}"#,
        );
            run.waits();
            run.gates.open("slow3");
            run.sends(
            r#"{"incremental":[{"id":"2","data":{"slow":"slow3"}}],"completed":[{"id":"2"}],"hasNext":true}"#,
        );
            run.waits();
            run.gates.open("slow2");
            run.gates.open("slow1");
            run.sends(
            r#"{"incremental":[{"id":"0","data":{"slow":"slow1"}},{"id":"1","data":{"slow":"slow2"}}],"completed":[{"id":"0"},{"id":"1"}],"hasNext":false}"#,
        );
            run.ends();
        },
    );
}

/// More than share a waker, with rows that wait before they give their text.
#[test]
fn many_objects_in_another_order() {
    let query = "{ nodes(count: 200) { other ... @defer { slow } } }";
    each(query, |mut run| {
        run.waits();
        for at in 0..200 {
            run.waits();
            run.gates.open(&format!("other{}", at * 77 % 200 + 1));
        }
        // Numbered in the order in which their texts were there.
        let first = run.next().unwrap();
        for id in 0..200 {
            let pending = format!(r#"{{"id":"{id}","path":["nodes",{}]}}"#, id * 77 % 200);
            assert!(first.contains(&pending));
        }
        for at in 0..200 {
            run.waits();
            let id = at * 33 % 200;
            let node = id * 77 % 200 + 1;
            run.gates.open(&format!("slow{node}"));
            let has_next = at < 199;
            run.sends(&format!(
                r#"{{"incremental":[{{"id":"{id}","data":{{"slow":"slow{node}"}}}}],"completed":[{{"id":"{id}"}}],"hasNext":{has_next}}}"#
            ));
        }
        run.ends();
        assert_eq!(run.gates.calls().len(), 400);
    });
}

#[test]
fn a_list_of_numbers_in_two_steps() {
    each("{ nums(count: 3) @stream(initialCount: 2) }", |mut run| {
        run.sends(
            r#"{"data":{"nums":[0,1]},"pending":[{"id":"0","path":["nums"]}],"hasNext":true}"#,
        );
        run.sends(
            r#"{"incremental":[{"id":"0","items":[2]}],"completed":[{"id":"0"}],"hasNext":false}"#,
        );
        run.ends();
    });
    // There is nothing left.
    each("{ nums(count: 3) @stream(initialCount: 5) }", |mut run| {
        assert_eq!(run.next().unwrap(), r#"{"data":{"nums":[0,1,2]}}"#);
        run.ends();
    });
}

#[test]
fn items_come_in_order() {
    let query = r#"{ nodes(count: 3) @stream(label: "s") { slow } }"#;
    each(query, |mut run| {
        run.sends(
            r#"{"data":{"nodes":[]},"pending":[{"id":"0","path":["nodes"],"label":"s"}],"hasNext":true}"#,
        );
        run.waits();
        run.gates.open("slow2");
        run.waits();
        run.gates.open("slow1");
        run.sends(
            r#"{"incremental":[{"id":"0","items":[{"slow":"slow1"},{"slow":"slow2"}]}],"hasNext":true}"#,
        );
        run.waits();
        run.gates.open("slow3");
        run.sends(
            r#"{"incremental":[{"id":"0","items":[{"slow":"slow3"}]}],"completed":[{"id":"0"}],"hasNext":false}"#,
        );
        run.ends();
    });
}

#[test]
fn items_of_a_stream_have_parts() {
    let query = "{ nodes(count: 3) @stream(initialCount: 1) { other ... @defer { slow } } }";
    each(query, |mut run| {
        run.gates.open("other1");
        run.sends(
            r#"{"data":{"nodes":[{"other":"other1"}]},"pending":[{"id":"0","path":["nodes"]},{"id":"1","path":["nodes",0]}],"hasNext":true}"#,
        );
        run.waits();
        // Its place is after one that waits, so nobody is told of its part yet.
        run.gates.open("other3");
        run.waits();
        assert_eq!(run.gates.calls(), ["other1", "other2", "other3", "slow1"]);
        run.gates.open("other2");
        run.sends(
            r#"{"pending":[{"id":"2","path":["nodes",2]},{"id":"3","path":["nodes",1]}],"incremental":[{"id":"0","items":[{"other":"other2"},{"other":"other3"}]}],"completed":[{"id":"0"}],"hasNext":true}"#,
        );
        run.waits();
        // Numbered in the order in which their texts were there.
        for (id, node, has_next) in [(3, 2, true), (1, 1, true), (2, 3, false)] {
            run.gates.open(&format!("slow{node}"));
            run.sends(&format!(
                r#"{{"incremental":[{{"id":"{id}","data":{{"slow":"slow{node}"}}}}],"completed":[{{"id":"{id}"}}],"hasNext":{has_next}}}"#
            ));
        }
        run.ends();
    });
}

/// A list in a part, streamed on its own.
#[test]
fn a_part_with_a_stream() {
    let query = "{ node(id: 1) { id } ... @defer { nums(count: 2) @stream(initialCount: 1) } }";
    each(query, |mut run| {
        run.sends(r#"{"data":{"node":{"id":1}},"pending":[{"id":"0","path":[]}],"hasNext":true}"#);
        run.sends(
            r#"{"pending":[{"id":"1","path":["nums"]}],"incremental":[{"id":"0","data":{"nums":[0]}}],"completed":[{"id":"0"}],"hasNext":true}"#,
        );
        run.sends(
            r#"{"incremental":[{"id":"1","items":[1]}],"completed":[{"id":"1"}],"hasNext":false}"#,
        );
        run.ends();
    });
}

#[test]
fn an_error_in_a_part() {
    let mut run = of_rust("{ node(id: 1) { id ... @defer { fail slow } } }");
    run.sends(
        r#"{"data":{"node":{"id":1}},"pending":[{"id":"0","path":["node"]}],"hasNext":true}"#,
    );
    run.gates.open("slow1");
    run.sends(
        r#"{"incremental":[{"id":"0","data":{"fail":null,"slow":"slow1"},"errors":[{"message":"fail","locations":[{"line":1,"column":33}],"path":["node","fail"]}]}],"completed":[{"id":"0"}],"hasNext":false}"#,
    );
    run.ends();
}

#[test]
fn an_error_that_a_part_cannot_hold() {
    let mut run =
        of_rust("{ node(id: 1) { id ... @defer { slow hard } child { ... @defer { slow } } } }");
    run.sends(
        r#"{"data":{"node":{"id":1,"child":{}}},"pending":[{"id":"0","path":["node"]},{"id":"1","path":["node","child"]}],"hasNext":true}"#,
    );
    run.waits();
    run.gates.open("hard1");
    run.sends(
        r#"{"completed":[{"id":"0","errors":[{"message":"hard","locations":[{"line":1,"column":38}],"path":["node","hard"]}]}],"hasNext":true}"#,
    );
    // The other one goes on.
    run.gates.open("slow10");
    run.sends(
        r#"{"incremental":[{"id":"1","data":{"slow":"slow10"}}],"completed":[{"id":"1"}],"hasNext":false}"#,
    );
    run.ends();
}

/// The part is there when an object around it becomes null, and nobody is told of it.
#[test]
fn a_part_of_something_that_is_null() {
    let mut run =
        of_rust("{ node(id: 1) { child { id ... @defer { slow } } hard } nums(count: 1) }");
    run.waits();
    run.gates.open("hard1");
    assert_eq!(
        run.next().unwrap(),
        r#"{"errors":[{"message":"hard","locations":[{"line":1,"column":50}],"path":["node","hard"]}],"data":{"node":null,"nums":[0]}}"#
    );
    run.ends();
    assert_eq!(run.gates.calls(), ["hard1"]);
}

#[test]
fn errors_of_items() {
    let mut run = of_rust("{ maybes(count: 2) @stream { hard } }");
    run.sends(r#"{"data":{"maybes":[]},"pending":[{"id":"0","path":["maybes"]}],"hasNext":true}"#);
    run.waits();
    run.gates.open("hard1");
    run.sends(
        r#"{"incremental":[{"id":"0","items":[null],"errors":[{"message":"hard","locations":[{"line":1,"column":30}],"path":["maybes",0,"hard"]}]}],"hasNext":true}"#,
    );
    run.gates.open("hard2");
    run.sends(
        r#"{"incremental":[{"id":"0","items":[null],"errors":[{"message":"hard","locations":[{"line":1,"column":30}],"path":["maybes",1,"hard"]}]}],"completed":[{"id":"0"}],"hasNext":false}"#,
    );
    run.ends();

    let mut run = of_rust("{ nodes(count: 2) @stream { hard } }");
    run.sends(r#"{"data":{"nodes":[]},"pending":[{"id":"0","path":["nodes"]}],"hasNext":true}"#);
    run.waits();
    run.gates.open("hard1");
    run.sends(
        r#"{"completed":[{"id":"0","errors":[{"message":"hard","locations":[{"line":1,"column":29}],"path":["nodes",0,"hard"]}]}],"hasNext":false}"#,
    );
    run.ends();

    let mut run = of_rust("{ nums(count: 1) @stream(initialCount: -1) }");
    assert!(run.next().unwrap().contains("must not be negative"));
    run.ends();
}

/// Whoever goes away after the first payload leaves nothing behind.
#[test]
fn all_is_dropped_with_the_stream() {
    let query = "{ node(id: 1) { id ... @defer { slow ... @defer { other } } } \
                 nodes(count: 3) @stream(initialCount: 1) { id ... @defer { slow } } }";
    for polls in 0..3 {
        each(query, |mut run| {
            for _ in 0..polls {
                run.next().unwrap();
            }
            let gates = run.gates.clone();
            if polls == 2 {
                run.waits();
                gates.open("slow1");
            }
            drop(run);
            gates.0.lock().unwrap().wakers.clear();
            assert_eq!(Arc::strong_count(&gates.0), 1);
        });
    }
}

fn schema() -> Schema<Query, EmptyMutation, EmptySubscription> {
    Schema::new(Query(Gates::default()), EmptyMutation, EmptySubscription).unwrap()
}

#[track_caller]
fn now<T>(future: impl Future<Output = T>) -> T {
    future.now_or_never().unwrap()
}

fn text(response: &Response) -> String {
    String::from_utf8(response.to_json()).unwrap()
}

const EVERYTHING: &str = "{ nums(count: 3) @stream(initialCount: 1) \
     ... @defer { node(id: 1) { ...F @defer } } nodes(count: 1) @stream { id } } \
     fragment F on Node { id child { ... @defer(label: \"c\") { id } } }";

/// Where a client can have one response only, it has all of the answer.
#[test]
fn one_response_with_all_of_it() {
    let whole = r#"{"data":{"nums":[0,1,2],"node":{"id":1,"child":{"id":10}},"nodes":[{"id":1}]}}"#;
    let schema = schema();
    // The second time it is known already, and the way to run it in parts is another one.
    for _ in 0..2 {
        assert_eq!(text(&now(schema.execute(EVERYTHING))), whole);
        let request = Request::new(EVERYTHING).single_response();
        let all: Vec<_> = now(schema.execute_stream(request).collect());
        assert_eq!(all.iter().map(text).collect::<Vec<_>>(), [whole]);

        let batch = BatchRequest::Batch(vec![EVERYTHING.into(), "{ nums(count: 1) }".into()]);
        let BatchResponse::Batch(all) = now(schema.execute_batch(batch)) else {
            panic!("a batch has the responses of a batch");
        };
        assert_eq!(
            all.iter().map(text).collect::<Vec<_>>(),
            [whole, r#"{"data":{"nums":[0]}}"#]
        );

        let all: Vec<_> = now(schema.execute_stream(EVERYTHING).collect());
        assert!(all.len() > 1);
        assert!(text(&all[0]).starts_with(r#"{"data":{"nums":[0],"nodes":[]},"pending":[{"#));
        assert!(!all.last().unwrap().delivery.as_ref().unwrap().has_next);
    }
}

/// The condition of a directive decides, whichever request made the document known.
#[test]
fn conditions() {
    let in_parts = r#"{"data":{"nums":[]},"pending":"#;
    let whole = r#"{"data":{"nums":[0]"#;
    let literal = |value| format!("{{ nums(count: 1) @stream(if: {value}) }}");
    let schema = schema();
    let first = |request: Request| {
        let all: Vec<_> = now(schema.execute_stream(request).collect());
        text(&all[0])
    };
    assert!(first(literal("true").into()).starts_with(in_parts));
    assert!(first(literal("false").into()).starts_with(whole));

    let with = |variables| Request::new(QUERY).variables(Variables::from_value(variables));
    const QUERY: &str = "query($a: Boolean, $b: Boolean! = false) { \
         nums(count: 1) @stream(if: $a) ... @defer(if: $b) { node(id: 1) { id } } }";
    for _ in 0..2 {
        // Without a value it is the default of the argument.
        let streamed = r#"{"data":{"nums":[],"node":{"id":1}},"pending":[{"id":"0","path":["nums"]}],"hasNext":true}"#;
        assert_eq!(first(with(value!({}))), streamed);
        assert_eq!(first(with(value!({ "a": true }))), streamed);
        assert_eq!(
            first(with(value!({ "a": false }))),
            r#"{"data":{"nums":[0],"node":{"id":1}}}"#
        );
        assert_eq!(
            first(with(value!({ "a": false, "b": true }))),
            r#"{"data":{"nums":[0]},"pending":[{"id":"0","path":[]}],"hasNext":true}"#
        );
        let null = first(with(value!({ "a": null })));
        assert!(
            null.contains(r#"The argument \"if\" of \"@stream\" must not be null."#),
            "{null}"
        );
    }
}

struct Events;

#[Subscription]
impl Events {
    async fn count(&self) -> impl Stream<Item = i32> {
        futures_util::stream::iter(0..2)
    }
}

#[test]
fn a_subscription_has_no_parts() {
    let schema = Schema::new(Query(Gates::default()), EmptyMutation, Events).unwrap();
    let query = "subscription($on: Boolean!) { ... @defer(if: $on) { count } }";
    let run = |on: bool, single: bool| {
        let mut request =
            Request::new(query).variables(Variables::from_value(value!({ "on": on })));
        request.single_response = single;
        let all: Vec<_> = now(schema.execute_stream(request).collect());
        all.iter().map(text).collect::<Vec<_>>()
    };
    for single in [false, true] {
        let refused = run(true, single);
        assert_eq!(refused.len(), 1);
        assert!(refused[0].contains("A subscription cannot have `@defer` or `@stream`."));
        assert_eq!(
            run(false, single),
            [r#"{"data":{"count":0}}"#, r#"{"data":{"count":1}}"#]
        );
    }
}

/// A response in parts goes through what the schema has for each response.
#[test]
fn mappers_and_extensions() {
    struct Notes(Arc<Mutex<Vec<String>>>);

    impl extensions::ExtensionFactory for Notes {
        fn create(&self) -> Arc<dyn extensions::Extension> {
            Arc::new(Self(self.0.clone()))
        }
    }

    impl extensions::Extension for Notes {
        fn execute<'a>(
            &'a self,
            ctx: &'a extensions::ExtensionContext<'_>,
            name: Option<&'a str>,
            next: extensions::NextExecute<'a>,
        ) -> BoxFuture<'a, Response> {
            Box::pin(async move {
                let response = next.run(ctx, name).await;
                self.0.lock().unwrap().push(response.data.to_string());
                response.extension("noted", Value::from(true))
            })
        }
    }

    let notes = Arc::<Mutex<Vec<String>>>::default();
    let schema = Schema::build(Query(Gates::default()), EmptyMutation, EmptySubscription)
        .extension(Notes(notes.clone()))
        .map_errors(|mut err| {
            err.message = "hidden".to_owned();
            err
        })
        .finish()
        .unwrap();
    let query = "{ node(id: 1) { id ... @defer { fail } } }";
    let all: Vec<_> = now(schema.execute_stream(query).collect());
    assert_eq!(
        all.iter().map(text).collect::<Vec<_>>(),
        [
            r#"{"data":{"node":{"id":1}},"pending":[{"id":"0","path":["node"]}],"hasNext":true,"extensions":{"noted":true}}"#,
            r#"{"incremental":[{"id":"0","data":{"fail":null},"errors":[{"message":"hidden","locations":[{"line":1,"column":33}],"path":["node","fail"]}]}],"completed":[{"id":"0"}],"hasNext":false}"#,
        ]
    );
    assert_eq!(*notes.lock().unwrap(), ["{node: {id: 1}}"]);
}

/// Each way to write a response has the same text.
#[cfg(feature = "serde_json")]
#[test]
fn a_response_as_json() {
    let all: Vec<_> = now(schema().execute_stream(EVERYTHING).collect());
    assert!(all.len() > 1);
    for response in all {
        let expected = text(&response);
        assert_eq!(serde_json::to_string(&response).unwrap(), expected);
        let mut written = Vec::new();
        response.write_json(&mut written).unwrap();
        assert_eq!(String::from_utf8(written).unwrap(), expected);
        assert_eq!(
            String::from_utf8(response.into_json_text()).unwrap(),
            expected
        );
    }
}
