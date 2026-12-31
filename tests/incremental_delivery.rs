// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What `@defer` and `@stream` leave for later, in every order in which it may come. The
//! stream is only asked again when it was woken, and no resolver is called twice.
#![cfg(feature = "incremental-delivery")]

#[path = "support/own_sdl.rs"]
mod own_sdl;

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
use graphql_turbo::{
    delivery::{CompletedPart, DeliveredPart, Delivery, PartContent, PartId},
    *,
};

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
    async fn nums(&self) -> Vec<i32> {
        vec![0, 1]
    }
    /// Fails without waiting, once some of the object may have been written.
    fn strict(&self) -> Result<i32> {
        match self.id {
            2 => Err("strict".into()),
            id => Ok(id),
        }
    }
    async fn nothing(&self) -> Option<Node> {
        None
    }
    async fn children(&self) -> Vec<Node> {
        let ids = 1..=2;
        ids.map(|id| node(&self.gates, self.id * 10 + id)).collect()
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
        let mut polls = 0;
        while !self.is_over && self.woken.0.swap(false, Ordering::SeqCst) {
            polls += 1;
            assert!(polls < 10_000, "it wakes itself and gets nowhere");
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
                    return Some(text(&response));
                }
            }
        }
        None
    }

    #[track_caller]
    fn sends(&mut self, payload: &str) {
        assert_eq!(self.next().unwrap(), payload);
    }

    /// All that is left, none of which has to wait.
    #[track_caller]
    fn rest(&mut self) -> String {
        let rest = std::iter::from_fn(|| self.next()).collect();
        assert!(self.is_over, "nothing wakes it");
        rest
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
    Run::new(
        &gates,
        schema.execute_stream(Request::new(query).accept_parts()),
    )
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
        }))
        .field(Field::new("fail", TypeRef::named("Int"), |_| {
            FieldFuture::new(async { Err::<Option<Value>, _>("fail".into()) })
        }))
        .field(Field::new("hard", TypeRef::named_nn("Int"), |ctx| {
            FieldFuture::new(async move {
                let node = of(&ctx);
                node.gates.clone().pass(format!("hard{}", node.id)).await;
                Err::<Option<Value>, _>("hard".into())
            })
        }))
        .field(Field::new("strict", TypeRef::named_nn("Int"), |ctx| {
            FieldFuture::new(async move {
                match of(&ctx).id {
                    2 => Err("strict".into()),
                    id => Ok(Some(Value::from(id))),
                }
            })
        }))
        .field(Field::new("nothing", TypeRef::named("Node"), |_| {
            FieldFuture::Value(None)
        }))
        .field(Field::new(
            "children",
            TypeRef::named_nn_list_nn("Node"),
            |ctx| {
                let parent = of(&ctx);
                let children = [1, 2].map(|id| node(&parent.gates, parent.id * 10 + id));
                FieldFuture::Value(Some(FieldValue::list(children.map(FieldValue::owned_any))))
            },
        ))
        .field(Field::new("nums", TypeRef::named_nn_list_nn("Int"), |_| {
            let all = [0, 1].map(|number| FieldValue::value(number));
            FieldFuture::Value(Some(FieldValue::list(all)))
        }));
    let (one, many, maybe) = (gates.clone(), gates.clone(), gates.clone());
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
            Field::new("maybes", TypeRef::named_list_nn("Node"), move |ctx| {
                let count = ctx.args.get("count").unwrap().i64().unwrap() as i32;
                let all = (1..=count).map(|id| FieldValue::owned_any(node(&maybe, id)));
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
    Run::new(
        &gates,
        schema.execute_stream(Request::new(query).accept_parts()),
    )
}

/// The same query for a schema of Rust types and for one made at run time.
fn both(query: &str) -> Vec<Run> {
    vec![
        of_rust(query),
        #[cfg(feature = "dynamic-schema")]
        of_names(query),
    ]
}

/// The two do the same.
fn each(query: &str, check: impl Fn(Run)) {
    both(query).into_iter().for_each(check);
}

#[test]
fn empty_selection_sets() {
    each("{ node(id: 1) { id ... @defer {} } }", |mut run| {
        // What is left for later is nothing, so there is no telling of it.
        run.sends(r#"{"data":{"node":{"id":1}}}"#);
        run.ends();
    });
    each(
        "{ node(id: 1) {} ... @defer { node(id: 1) { slow } } }",
        |mut run| {
            run.sends(r#"{"data":{"node":{}},"pending":[{"id":"0","path":[]}],"hasNext":true}"#);
            run.waits();
            run.gates.open("slow1");
            run.sends(
            r#"{"incremental":[{"id":"0","subPath":["node"],"data":{"slow":"slow1"}}],"completed":[{"id":"0"}],"hasNext":false}"#,
        );
            run.ends();
        },
    );
    each(
        "{ node(id: 1) { id } ... @defer { nodes(count: 2) {} } }",
        |mut run| {
            run.sends(
                r#"{"data":{"node":{"id":1}},"pending":[{"id":"0","path":[]}],"hasNext":true}"#,
            );
            run.sends(
            r#"{"incremental":[{"id":"0","data":{"nodes":[{},{}]}}],"completed":[{"id":"0"}],"hasNext":false}"#,
        );
            run.ends();
        },
    );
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

/// What would be in more than 16 others is not left for later, and comes with the last one.
#[test]
fn parts_in_too_many_others() {
    for (times, inside, data) in [
        (
            15,
            "id ... @defer { child { slow ... @defer { other } } }",
            r#""child":{"slow":"slow10","other":"other10"}"#,
        ),
        (16, "nums @stream", r#""nums":[0,1]"#),
    ] {
        let mut query = inside.to_owned();
        for at in (1..=times).rev() {
            query = format!("a{at}: id ... @defer {{ {query} }}");
        }
        each(&format!("{{ node(id: 1) {{ {query} }} }}"), |mut run| {
            run.gates.open("slow10");
            run.gates.open("other10");
            let all: Vec<_> = std::iter::from_fn(|| run.next()).collect();
            assert_eq!(all.len(), 17);
            assert_eq!(
                all[16],
                format!(
                    r#"{{"incremental":[{{"id":"15","data":{{{data}}}}}],"completed":[{{"id":"15"}}],"hasNext":false}}"#
                )
            );
            run.ends();
        });
    }
}

/// The same within one object, however many of the others are around that.
#[test]
fn fragments_in_too_many_others() {
    for (around, depth) in [
        (0, 15),
        (0, 16),
        (0, 17),
        (0, 20),
        (1, 16),
        (8, 8),
        (8, 9),
        (8, 20),
    ] {
        let mut query = String::new();
        for at in (1..=depth).rev() {
            query = format!("... @defer {{ b{at}: id {query} }}");
        }
        query = format!("b0: id {query}");
        for at in 0..around {
            query = format!("a{at}: id ... @defer {{ child {{ {query} }} }}");
        }
        each(&format!("{{ node(id: 1) {{ {query} }} }}"), |mut run| {
            let all: Vec<_> = std::iter::from_fn(|| run.next()).collect();
            // Each that is not deeper than 16 comes by itself, and the last has the others.
            let parts = (around + depth).min(16);
            assert_eq!(all.len(), parts + 1, "{around} {depth}: {all:#?}");
            for (number, text) in all.iter().enumerate().skip(around + 1) {
                let at = number - around;
                let last = if number == parts { depth } else { at };
                let fields: Vec<_> = (at..=last).map(|at| format!("\"b{at}\":")).collect();
                for at in 0..=depth {
                    let field = format!("\"b{at}\":");
                    assert_eq!(text.contains(&field), fields.contains(&field), "{text}");
                }
            }
            assert!(all[parts].contains(r#""hasNext":false"#));
            run.ends();
        });
    }
}

/// What such a fragment asks of an object that is there already is of the one around it.
#[test]
fn a_fragment_in_too_many_others_adds_to_an_object() {
    let mut query = "... @defer(label: \"deep\") { other child { slow } }".to_owned();
    for at in (1..=16).rev() {
        query = format!("... @defer {{ b{at}: id {query} }}");
    }
    each(
        &format!("{{ node(id: 1) {{ child {{ id }} {query} }} }}"),
        |mut run| {
            for _ in 0..16 {
                run.next().unwrap();
            }
            run.gates.open("slow10");
            run.waits();
            run.gates.open("other1");
            run.sends(
                r#"{"incremental":[{"id":"15","subPath":["child"],"data":{"slow":"slow10"}},{"id":"15","data":{"b16":1,"other":"other1"}}],"completed":[{"id":"15"}],"hasNext":false}"#,
            );
            run.ends();
        },
    );
}

/// Each field is resolved once, and sent with the first fragment that has all of its own.
#[test]
fn fragments_with_the_same_field() {
    let query = r#"{ node(id: 1) { id ... @defer(label: "a") { slow other }
        ... @defer(label: "b") { other } } }"#;
    let first = r#"{"data":{"node":{"id":1}},"pending":[{"id":"0","path":["node"],"label":"a"},{"id":"1","path":["node"],"label":"b"}],"hasNext":true}"#;
    each(query, |mut run| {
        run.sends(first);
        run.waits();
        run.gates.open("other1");
        run.sends(
            r#"{"incremental":[{"id":"1","data":{"other":"other1"}}],"completed":[{"id":"1"}],"hasNext":true}"#,
        );
        run.gates.open("slow1");
        run.sends(
            r#"{"incremental":[{"id":"0","data":{"slow":"slow1"}}],"completed":[{"id":"0"}],"hasNext":false}"#,
        );
        run.ends();
    });
    each(query, |mut run| {
        run.sends(first);
        // It is held, as the fragment does not have all of its fields.
        run.gates.open("slow1");
        run.waits();
        run.gates.open("other1");
        run.sends(
            r#"{"incremental":[{"id":"0","data":{"slow":"slow1"}},{"id":"0","data":{"other":"other1"}}],"completed":[{"id":"0"},{"id":"1"}],"hasNext":false}"#,
        );
        run.ends();
    });
}

/// What a fragment adds to an object that is there without it comes with a path to that.
#[test]
fn a_part_of_an_object_that_is_there() {
    let query = "{ node(id: 1) { child { id } ... @defer { child { slow } other } } }";
    each(query, |mut run| {
        run.sends(
            r#"{"data":{"node":{"child":{"id":10}}},"pending":[{"id":"0","path":["node"]}],"hasNext":true}"#,
        );
        run.waits();
        run.gates.open("slow10");
        run.waits();
        run.gates.open("other1");
        run.sends(
            r#"{"incremental":[{"id":"0","subPath":["child"],"data":{"slow":"slow10"}},{"id":"0","data":{"other":"other1"}}],"completed":[{"id":"0"}],"hasNext":false}"#,
        );
        run.ends();
    });
}

/// The same for the objects of a list, which are at different paths.
#[test]
fn a_part_of_objects_in_a_list() {
    let query = "{ nodes(count: 2) { id } ... @defer { nodes(count: 2) { slow } } }";
    each(query, |mut run| {
        run.sends(
            r#"{"data":{"nodes":[{"id":1},{"id":2}]},"pending":[{"id":"0","path":[]}],"hasNext":true}"#,
        );
        run.gates.open("slow2");
        run.waits();
        run.gates.open("slow1");
        run.sends(
            r#"{"incremental":[{"id":"0","subPath":["nodes",1],"data":{"slow":"slow2"}},{"id":"0","subPath":["nodes",0],"data":{"slow":"slow1"}}],"completed":[{"id":"0"}],"hasNext":false}"#,
        );
        run.ends();
    });
}

/// Nobody is told of a fragment that has nothing to add.
#[test]
fn a_part_of_nothing() {
    each(
        "{ nodes(count: 0) { id } ... @defer { nodes(count: 0) { slow } } }",
        |mut run| {
            run.sends(r#"{"data":{"nodes":[]}}"#);
            run.ends();
        },
    );
    each(
        "{ node(id: 1) { id ... @defer { id } ... @defer { ... @defer { slow } } } }",
        |mut run| {
            run.sends(
                r#"{"data":{"node":{"id":1}},"pending":[{"id":"0","path":["node"]}],"hasNext":true}"#,
            );
            run.gates.open("slow1");
            run.sends(
                r#"{"incremental":[{"id":"0","data":{"slow":"slow1"}}],"completed":[{"id":"0"}],"hasNext":false}"#,
            );
            run.ends();
        },
    );
    for mut run in both("{ node(id: 1) { nothing { id } ... @defer { nothing { slow } } } }") {
        run.sends(r#"{"data":{"node":{"nothing":null}}}"#);
        run.ends();
    }
}

/// The inner one has only what the outer one does not have.
#[test]
fn a_fragment_in_one_with_the_same_field() {
    let query = r#"{ node(id: 1) { id ...F @defer(label: "f") } }
        fragment F on Node { slow child { id } ... @defer(label: "g") { slow other child { other } } }"#;
    each(query, |mut run| {
        run.sends(
            r#"{"data":{"node":{"id":1}},"pending":[{"id":"0","path":["node"],"label":"f"}],"hasNext":true}"#,
        );
        run.gates.open("slow1");
        run.sends(
            r#"{"pending":[{"id":"1","path":["node"],"label":"g"}],"incremental":[{"id":"0","data":{"slow":"slow1","child":{"id":10}}}],"completed":[{"id":"0"}],"hasNext":true}"#,
        );
        run.gates.open("other1");
        run.waits();
        run.gates.open("other10");
        run.sends(
            r#"{"incremental":[{"id":"1","data":{"other":"other1"}},{"id":"1","subPath":["child"],"data":{"other":"other10"}}],"completed":[{"id":"1"}],"hasNext":false}"#,
        );
        run.ends();
    });
}

/// An object that two fragments ask for, with a field that only one of them wants.
#[test]
fn an_object_in_two_fragments() {
    let query =
        "{ node(id: 1) { id ... @defer { child { id slow } } ... @defer { child { id other } } } }";
    each(query, |mut run| {
        run.sends(
            r#"{"data":{"node":{"id":1}},"pending":[{"id":"0","path":["node"]},{"id":"1","path":["node"]}],"hasNext":true}"#,
        );
        run.waits();
        run.gates.open("other10");
        run.sends(
            r#"{"incremental":[{"id":"1","data":{"child":{"id":10}}},{"id":"1","subPath":["child"],"data":{"other":"other10"}}],"completed":[{"id":"1"}],"hasNext":true}"#,
        );
        run.gates.open("slow10");
        run.sends(
            r#"{"incremental":[{"id":"0","subPath":["child"],"data":{"slow":"slow10"}}],"completed":[{"id":"0"}],"hasNext":false}"#,
        );
        run.ends();
    });
}

/// All fragments that ask for a field fail with it, and what is in them is not sent.
#[test]
fn a_field_of_two_fragments_that_fails() {
    let error =
        r#"[{"message":"hard","locations":[{"line":1,"column":34}],"path":["node","hard"]}]"#;
    let first = r#"{"data":{"node":{"id":1}},"pending":[{"id":"0","path":["node"]},{"id":"1","path":["node"]}],"hasNext":true}"#;
    for mut run in both(
        "{ node(id: 1) { id ... @defer {  hard slow ... @defer { other } } ... @defer { hard } } }",
    ) {
        run.sends(first);
        run.gates.open("slow1");
        run.waits();
        assert_eq!(run.gates.calls(), ["hard1", "other1", "slow1"]);
        run.gates.open("other1");
        run.waits();
        run.gates.open("hard1");
        run.sends(&format!(
        r#"{{"completed":[{{"id":"0","errors":{error}}},{{"id":"1","errors":{error}}}],"hasNext":false}}"#
    ));
        run.ends();

        // One of them has another field, which is sent.
    }
    for mut run in both("{ node(id: 1) { id ... @defer {  hard slow } ... @defer { slow } } }") {
        run.sends(first);
        run.gates.open("hard1");
        run.sends(&format!(
            r#"{{"completed":[{{"id":"0","errors":{error}}}],"hasNext":true}}"#
        ));
        run.gates.open("slow1");
        run.sends(
        r#"{"incremental":[{"id":"1","data":{"slow":"slow1"}}],"completed":[{"id":"1"}],"hasNext":false}"#,
    );
        run.ends();
    }
}

/// What else a fragment has is of no use once it failed. Its other groups end without the
/// parts in them, and another fragment has all that it asks for.
#[test]
fn a_fragment_that_fails_with_parts_in_it() {
    let query = "{ node(id: 1) { id }
        ... @defer { node(id: 1) { hard }
            nodes(count: 50) { other ... @defer { slow id } ... @defer { nums id } } }
        ... @defer { last: node(id: 99) { slow } } }";
    each(query, |mut run| {
        run.sends(
            r#"{"data":{"node":{"id":1}},"pending":[{"id":"0","path":[]},{"id":"1","path":[]}],"hasNext":true}"#,
        );
        run.gates.open("hard1");
        let failed = run.next().unwrap();
        assert!(
            failed.starts_with(r#"{"completed":[{"id":"0","errors":[{"message":"hard""#),
            "{failed}"
        );
        for id in 1..=50 {
            run.gates.open(&format!("other{id}"));
        }
        run.waits();
        // `hard`, each `other`, and the `slow` that is still asked for.
        assert_eq!(run.gates.calls().len(), 1 + 50 + 1);
        run.gates.open("slow99");
        run.sends(
            r#"{"incremental":[{"id":"1","data":{"last":{"slow":"slow99"}}}],"completed":[{"id":"1"}],"hasNext":false}"#,
        );
        run.ends();
    });
}

/// The client is told of a fragment that failed before its turn once it is its turn.
#[test]
fn a_part_that_fails_early() {
    for mut run in
        both("{ node(id: 1) { child { id } ... @defer { slow ... @defer { child { hard } } } } }")
    {
        run.sends(
        r#"{"data":{"node":{"child":{"id":10}}},"pending":[{"id":"0","path":["node"]}],"hasNext":true}"#,
    );
        run.gates.open("hard10");
        run.waits();
        run.gates.open("slow1");
        run.sends(
        r#"{"pending":[{"id":"1","path":["node"]}],"incremental":[{"id":"0","data":{"slow":"slow1"}}],"completed":[{"id":"0"},{"id":"1","errors":[{"message":"hard","locations":[{"line":1,"column":69}],"path":["node","child","hard"]}]}],"hasNext":false}"#,
    );
        run.ends();
    }
}

/// A stream is not told of before the list it is about, although its items are there.
#[test]
fn a_stream_in_a_part_that_is_held() {
    for mut run in both(
        "{ node(id: 1) { id ... @defer { children @stream(initialCount: 1) { id ... @defer { other } } slow }
        ... @defer { slow } } }",
    ) {
    run.sends(
        r#"{"data":{"node":{"id":1}},"pending":[{"id":"0","path":["node"]},{"id":"1","path":["node"]}],"hasNext":true}"#,
    );
    run.waits();
    run.gates.open("other12");
    run.waits();
    run.gates.open("slow1");
    run.sends(
        r#"{"pending":[{"id":"2","path":["node","children"]},{"id":"3","path":["node","children",0]},{"id":"4","path":["node","children",1]}],"incremental":[{"id":"0","data":{"children":[{"id":11}]}},{"id":"0","data":{"slow":"slow1"}},{"id":"2","items":[{"id":12}]},{"id":"4","data":{"other":"other12"}}],"completed":[{"id":"0"},{"id":"1"},{"id":"2"},{"id":"4"}],"hasNext":true}"#,
    );
    run.gates.open("other11");
    run.sends(
        r#"{"incremental":[{"id":"3","data":{"other":"other11"}}],"completed":[{"id":"3"}],"hasNext":false}"#,
    );
    run.ends();
    }
}

/// What is there anyway is not sent again, however many fragments are around it.
#[test]
fn a_field_of_an_object_in_a_part_in_a_part() {
    let query = "{ node(id: 1) { id ... @defer { slow ... @defer { id slow other } } } }";
    each(query, |mut run| {
        run.sends(
            r#"{"data":{"node":{"id":1}},"pending":[{"id":"0","path":["node"]}],"hasNext":true}"#,
        );
        run.gates.open("slow1");
        run.sends(
            r#"{"pending":[{"id":"1","path":["node"]}],"incremental":[{"id":"0","data":{"slow":"slow1"}}],"completed":[{"id":"0"}],"hasNext":true}"#,
        );
        run.gates.open("other1");
        run.sends(
            r#"{"incremental":[{"id":"1","data":{"other":"other1"}}],"completed":[{"id":"1"}],"hasNext":false}"#,
        );
        assert_eq!(run.gates.calls(), ["other1", "slow1"]);
        run.ends();
    });
}

/// One that is there without `@defer` is not there once more with it.
#[test]
fn a_fragment_that_is_deferred_as_well() {
    let query = r#"{ node(id: 1) { ...F ...F @defer(label: "y") } }
        fragment F on Node { child { id ... @defer(label: "x") { slow } } }"#;
    each(query, |mut run| {
        run.sends(
            r#"{"data":{"node":{"child":{"id":10}}},"pending":[{"id":"0","path":["node","child"],"label":"x"}],"hasNext":true}"#,
        );
        run.gates.open("slow10");
        run.sends(
            r#"{"incremental":[{"id":"0","data":{"slow":"slow10"}}],"completed":[{"id":"0"}],"hasNext":false}"#,
        );
        assert_eq!(run.gates.calls(), ["slow10"]);
        run.ends();
    });
}

/// What is added to an object that is there counts, whether that comes later or not.
#[test]
fn merged_selections_of_fragments() {
    let fields: String = (0..100).map(|at| format!(" f{at}: id")).collect();
    let gates = Gates::default();
    let build = || Schema::build(Query(gates.clone()), EmptyMutation, EmptySubscription);
    let schema = build().limit_selections(5_000).finish().unwrap();
    for directive in ["", " @defer"] {
        let spreads: String = (0..100).map(|at| format!(" ...F{at}{directive}")).collect();
        let fragments = (0..100)
            .map(|at| format!(" fragment F{at} on Node {{ child {{ {fields} }} }}"))
            .collect::<String>();
        let query = format!("{{ node(id: 1) {{ child {{ id }} {spreads} }} }}{fragments}");
        let request = Request::new(query).accept_parts();
        let mut run = Run::new(&gates, schema.execute_stream(request));
        let refused = run.next().unwrap();
        assert!(refused.contains("TOO_MANY_SELECTIONS"), "{refused}");
        run.ends();
    }
}

/// Many fragments with many fields that all of them ask for: what is planned has a limit,
/// and there is no more work than that.
#[test]
fn many_fragments_with_the_same_fields() {
    let fields: String = (0..300).map(|at| format!(" f{at}: id")).collect();
    let spreads = " ... @defer { ...F }".repeat(300);
    let query = format!("{{ node(id: 1) {{ slow {spreads} }} }} fragment F on Node {{ {fields} }}");
    let gates = Gates::default();
    let build = || Schema::build(Query(gates.clone()), EmptyMutation, EmptySubscription);
    let schema = build().limit_selections(20_000).finish().unwrap();
    let mut run = Run::new(
        &gates,
        schema.execute_stream(Request::new(query.as_str()).accept_parts()),
    );
    let refused = run.next().unwrap();
    assert!(refused.contains("TOO_MANY_SELECTIONS"), "{refused}");
    run.ends();
    assert!(run.gates.calls().is_empty());

    // With room for it, all of them have one group.
    let schema = build().limit_selections(200_000).finish().unwrap();
    let mut run = Run::new(
        &gates,
        schema.execute_stream(Request::new(query.as_str()).accept_parts()),
    );
    run.gates.open("slow1");
    let first = run.next().unwrap();
    assert_eq!(first.matches(r#""path":["node"]"#).count(), 300, "{first}");
    let second = run.next().unwrap();
    assert_eq!(second.matches(r#""f299":1"#).count(), 1);
    assert_eq!(second.matches(r#"{"id":"#).count(), 301);
    run.ends();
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

/// More than share a waker. What is told of in a later payload goes on by itself.
#[test]
fn many_objects_with_a_part_in_a_part() {
    let query = "{ nodes(count: 100) { id ... @defer { a: id ... @defer { b: id } } } }";
    each(query, |mut run| {
        let rest = run.rest();
        assert_eq!(rest.matches(r#""data":{"a":"#).count(), 100);
        assert_eq!(rest.matches(r#""data":{"b":"#).count(), 100);
        run.ends();
    });
}

/// The same when the parts around them are there one by one.
#[test]
fn many_parts_in_parts_one_by_one() {
    let query = "{ nodes(count: 40) { id ... @defer { slow ... @defer { b: id } } } }";
    each(query, |mut run| {
        run.next().unwrap();
        run.waits();
        for id in 1..=40 {
            run.gates.open(&format!("slow{id}"));
            assert!(run.next().unwrap().contains(&format!(r#""slow{id}""#)));
            let inner = run.next().unwrap();
            assert!(inner.contains(&format!(r#""data":{{"b":{id}}}"#)));
            if id < 40 {
                run.waits();
            }
        }
        run.ends();
    });
}

/// Each goes on once its first part is sent, also when none of the others is woken.
#[test]
fn many_objects_that_go_on_one_by_one() {
    let query = "{ nodes(count: 200) { id ... @defer { slow ... @defer { other } } } }";
    each(query, |mut run| {
        run.next().unwrap();
        for node in 1..=200 {
            run.waits();
            run.gates.open(&format!("slow{node}"));
            assert!(run.next().unwrap().contains(r#""pending":[{"id":"#));
            run.waits();
            assert_eq!(run.gates.calls().len(), 200 + node);
        }
        for node in 1..=200 {
            run.gates.open(&format!("other{node}"));
        }
        assert!(run.next().unwrap().ends_with(r#""hasNext":false}"#));
        run.ends();
    });
}

/// The same with lists in the parts.
#[test]
fn many_parts_with_a_stream() {
    let query = "{ nodes(count: 100) { id ... @defer { nums @stream(initialCount: 1) } } }";
    each(query, |mut run| {
        let rest = run.rest();
        assert_eq!(rest.matches(r#""data":{"nums":[0]}"#).count(), 100);
        assert_eq!(rest.matches(r#""items":[1]"#).count(), 100);
        run.ends();
    });
}

/// What an item had written before its error is not sent.
#[test]
fn an_item_that_fails_without_waiting() {
    for mut run in both("{ nodes(count: 3) @stream { id strict } }") {
        run.sends(
            r#"{"data":{"nodes":[]},"pending":[{"id":"0","path":["nodes"]}],"hasNext":true}"#,
        );
        run.sends(
        r#"{"incremental":[{"id":"0","items":[{"id":1,"strict":1}]}],"completed":[{"id":"0","errors":[{"message":"strict","locations":[{"line":1,"column":32}],"path":["nodes",1,"strict"]}]}],"hasNext":false}"#,
    );
        run.ends();
    }
}

/// Those before it are sent, however long they take, and none after it goes on.
#[test]
fn an_item_that_fails_before_the_ones_before_it() {
    for mut run in both("{ nodes(count: 4) @stream { slow strict } }") {
        run.sends(
            r#"{"data":{"nodes":[]},"pending":[{"id":"0","path":["nodes"]}],"hasNext":true}"#,
        );
        // The second one has failed now.
        run.waits();
        run.gates.open("slow3");
        run.waits();
        run.gates.open("slow1");
        run.sends(
        r#"{"incremental":[{"id":"0","items":[{"slow":"slow1","strict":1}]}],"completed":[{"id":"0","errors":[{"message":"strict","locations":[{"line":1,"column":34}],"path":["nodes",1,"strict"]}]}],"hasNext":false}"#,
    );
        run.ends();
    }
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
            r#"{"pending":[{"id":"2","path":["nodes",1]},{"id":"3","path":["nodes",2]}],"incremental":[{"id":"0","items":[{"other":"other2"},{"other":"other3"}]}],"completed":[{"id":"0"}],"hasNext":true}"#,
        );
        run.waits();
        // Numbered in the order of the list, whichever text was there first.
        for (id, node, has_next) in [(2, 2, true), (1, 1, true), (3, 3, false)] {
            run.gates.open(&format!("slow{node}"));
            run.sends(&format!(
                r#"{{"incremental":[{{"id":"{id}","data":{{"slow":"slow{node}"}}}}],"completed":[{{"id":"{id}"}}],"hasNext":{has_next}}}"#
            ));
        }
        run.ends();
    });
}

/// The client is told of a list in an item with the item, and gets the two in any order.
#[test]
fn items_of_a_stream_have_streams() {
    let query = "{ nodes(count: 2) @stream { id children @stream(initialCount: 1) { id slow } } }";
    each(query, |mut run| {
        run.sends(
            r#"{"data":{"nodes":[]},"pending":[{"id":"0","path":["nodes"]}],"hasNext":true}"#,
        );
        run.waits();
        // The items before it are not there.
        run.gates.open("slow21");
        run.waits();
        run.gates.open("slow11");
        run.sends(
            r#"{"pending":[{"id":"1","path":["nodes",0,"children"]},{"id":"2","path":["nodes",1,"children"]}],"incremental":[{"id":"0","items":[{"id":1,"children":[{"id":11,"slow":"slow11"}]},{"id":2,"children":[{"id":21,"slow":"slow21"}]}]}],"completed":[{"id":"0"}],"hasNext":true}"#,
        );
        run.waits();
        run.gates.open("slow22");
        run.sends(
            r#"{"incremental":[{"id":"2","items":[{"id":22,"slow":"slow22"}]}],"completed":[{"id":"2"}],"hasNext":true}"#,
        );
        run.gates.open("slow12");
        run.sends(
            r#"{"incremental":[{"id":"1","items":[{"id":12,"slow":"slow12"}]}],"completed":[{"id":"1"}],"hasNext":false}"#,
        );
        run.ends();
    });
    // Items of a list in an item are sent with it if they are there, after it.
    let query = "{ nodes(count: 2) @stream { slow children @stream { id } } }";
    each(query, |mut run| {
        run.sends(
            r#"{"data":{"nodes":[]},"pending":[{"id":"0","path":["nodes"]}],"hasNext":true}"#,
        );
        run.gates.open("slow1");
        run.sends(
            r#"{"pending":[{"id":"1","path":["nodes",0,"children"]}],"incremental":[{"id":"0","items":[{"slow":"slow1","children":[]}]},{"id":"1","items":[{"id":11},{"id":12}]}],"completed":[{"id":"1"}],"hasNext":true}"#,
        );
        run.waits();
        run.gates.open("slow2");
        run.sends(
            r#"{"pending":[{"id":"2","path":["nodes",1,"children"]}],"incremental":[{"id":"0","items":[{"slow":"slow2","children":[]}]},{"id":"2","items":[{"id":21},{"id":22}]}],"completed":[{"id":"0"},{"id":"2"}],"hasNext":false}"#,
        );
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
    for mut run in both("{ node(id: 1) { id ... @defer { fail slow } } }") {
        run.sends(
            r#"{"data":{"node":{"id":1}},"pending":[{"id":"0","path":["node"]}],"hasNext":true}"#,
        );
        run.gates.open("slow1");
        run.sends(
        r#"{"incremental":[{"id":"0","data":{"fail":null,"slow":"slow1"},"errors":[{"message":"fail","locations":[{"line":1,"column":33}],"path":["node","fail"]}]}],"completed":[{"id":"0"}],"hasNext":false}"#,
    );
        run.ends();
    }
}

#[test]
fn an_error_that_a_part_cannot_hold() {
    for mut run in
        both("{ node(id: 1) { id ... @defer { slow hard } child { ... @defer { slow } } } }")
    {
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
}

/// The part is there when an object around it becomes null, and nobody is told of it.
#[test]
fn a_part_of_something_that_is_null() {
    for mut run in both("{ node(id: 1) { child { id ... @defer { slow } } hard } nums(count: 1) }")
    {
        run.waits();
        run.gates.open("hard1");
        assert_eq!(
            run.next().unwrap(),
            r#"{"errors":[{"message":"hard","locations":[{"line":1,"column":50}],"path":["node","hard"]}],"data":{"node":null,"nums":[0]}}"#
        );
        run.ends();
        assert_eq!(run.gates.calls(), ["hard1"]);
    }
}

#[test]
fn errors_of_items() {
    for mut run in both("{ maybes(count: 2) @stream { hard } }") {
        run.sends(
            r#"{"data":{"maybes":[]},"pending":[{"id":"0","path":["maybes"]}],"hasNext":true}"#,
        );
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
    }
    for mut run in both("{ nodes(count: 2) @stream { hard } }") {
        run.sends(
            r#"{"data":{"nodes":[]},"pending":[{"id":"0","path":["nodes"]}],"hasNext":true}"#,
        );
        run.waits();
        run.gates.open("hard1");
        run.sends(
        r#"{"completed":[{"id":"0","errors":[{"message":"hard","locations":[{"line":1,"column":29}],"path":["nodes",0,"hard"]}]}],"hasNext":false}"#,
    );
        run.ends();
    }
    for mut run in both("{ nums(count: 1) @stream(initialCount: -1) }") {
        assert!(
            run.next()
                .unwrap()
                .contains("must be a number that is not negative")
        );
        run.ends();
    }
}

/// An error of an item goes with it, also if that one waits for others when it has the error.
/// The client has none for an item that it does not get.
#[test]
fn an_error_of_an_item_waits_for_it() {
    let failed = |name: &str, column: usize, index: usize| {
        format!(
            r#"{{"message":"{name}","locations":[{{"line":1,"column":{column}}}],"path":["nodes",{index},"{name}"]}}"#
        )
    };
    let first = r#"{"data":{"nodes":[]},"pending":[{"id":"0","path":["nodes"]}],"hasNext":true}"#;
    each("{ nodes(count: 3) @stream { slow fail } }", |mut run| {
        run.sends(first);
        // Each has failed by now.
        run.waits();
        run.gates.open("slow1");
        for (index, slow) in [(0, "slow2"), (1, "slow3"), (2, "")] {
            let end = if index == 2 {
                r#""completed":[{"id":"0"}],"hasNext":false"#
            } else {
                r#""hasNext":true"#
            };
            run.sends(&format!(
                r#"{{"incremental":[{{"id":"0","items":[{{"slow":"slow{}","fail":null}}],"errors":[{}]}}],{end}}}"#,
                index + 1,
                failed("fail", 34, index),
            ));
            run.gates.open(slow);
        }
        run.ends();
    });
    each("{ nodes(count: 3) @stream { hard fail } }", |mut run| {
        run.sends(first);
        run.waits();
        run.gates.open("hard1");
        run.sends(&format!(
            r#"{{"completed":[{{"id":"0","errors":[{},{}]}}],"hasNext":false}}"#,
            failed("hard", 29, 0),
            failed("fail", 34, 0),
        ));
        run.ends();
    });
}

/// Sends what is there, and then says why there is no more.
#[track_caller]
fn is_refused(mut run: Run, ids: usize) {
    let first = run.next().unwrap();
    assert!(first.starts_with(r#"{"data":"#), "{first}");
    let errors = r#""errors":[{"message":"The response is too large."#;
    let last = run.next().unwrap();
    assert!(!last.contains("incremental"), "{last}");
    assert_eq!(last.matches(errors).count(), ids, "{last}");
    assert!(last.ends_with(r#""hasNext":false}"#), "{last}");
    run.ends();
}

/// What is too long is not there, and neither is a `null` in its place.
#[test]
fn a_part_or_items_over_a_limit() {
    for query in [
        "{ nums(count: 1000) @stream }",
        "{ nums(count: 1000) @stream(initialCount: 1) }",
        "{ ... @defer { nums(count: 1000) } }",
    ] {
        let gates = Gates::default();
        let schema = Schema::build(Query(gates.clone()), EmptyMutation, EmptySubscription)
            .limit_response_bytes(1000)
            .finish()
            .unwrap();
        is_refused(
            Run::new(
                &gates,
                schema.execute_stream(Request::new(query).accept_parts()),
            ),
            1,
        );
    }
}

/// The client is told of a part for each object or list, with its path and the label. That is
/// some of the response, so it is refused before any of it is there.
#[track_caller]
fn what_is_told_is_too_long(mut run: Run) {
    let only = run.next().unwrap();
    let start = r#"{"errors":[{"message":"The response is too large."#;
    assert!(only.starts_with(start), "{only}");
    assert!(!only.contains("pending"), "{only}");
    run.ends();
}

#[test]
fn what_the_client_is_told_counts_for_the_limit() {
    let label = "l".repeat(1_000);
    for query in [
        format!("{{ nodes(count: 200) {{ id ... @defer(label: \"{label}\") {{ slow }} }} }}"),
        format!("{{ nodes(count: 200) {{ id nums @stream(label: \"{label}\") }} }}"),
    ] {
        let of = |max_bytes| {
            let gates = Gates::default();
            let schema = Schema::build(Query(gates.clone()), EmptyMutation, EmptySubscription)
                .limit_response_bytes(max_bytes)
                .finish()
                .unwrap();
            Run::new(
                &gates,
                schema.execute_stream(Request::new(query.as_str()).accept_parts()),
            )
        };
        what_is_told_is_too_long(of(200_000));
        let first = of(300_000).next().unwrap();
        assert_eq!(first.matches(&label).count(), 200);
        assert!((200_000..300_000).contains(&first.len()), "{}", first.len());
    }
}

/// What a label is escaped as counts, and each digit of an index.
#[test]
fn what_is_escaped_in_a_label_counts_for_the_limit() {
    let label = "\\u0000".repeat(1_000);
    let query =
        format!("{{ nodes(count: 200) {{ id ... @defer(label: \"{label}\") {{ slow }} }} }}");
    let of = |max_bytes| {
        let gates = Gates::default();
        let schema = Schema::build(Query(gates.clone()), EmptyMutation, EmptySubscription)
            .limit_response_bytes(max_bytes)
            .finish()
            .unwrap();
        let request = Request::new(query.as_str()).accept_parts();
        Run::new(&gates, schema.execute_stream(request))
    };
    what_is_told_is_too_long(of(1_200_000));
    let first = of(1_300_000).next().unwrap();
    assert!(
        (1_200_000..1_300_000).contains(&first.len()),
        "{}",
        first.len()
    );
}

/// No more parts are begun at once than may wait, and all of them come in the end. Those of
/// the items of a list count as the items do.
#[test]
fn parts_wait_for_their_turn() {
    for (query, at_once) in [
        ("{ nodes(count: 6) { id ... @defer { slow } } }", 2),
        ("{ nodes(count: 6) @stream { slow } }", 2),
    ] {
        let gates = Gates::default();
        let schema = Schema::build(Query(gates.clone()), EmptyMutation, EmptySubscription)
            .limit_waiting(2)
            .finish()
            .unwrap();
        let mut run = Run::new(
            &gates,
            schema.execute_stream(Request::new(query).accept_parts()),
        );
        run.next().unwrap();
        let mut all = String::new();
        for id in 1..=6 {
            run.waits();
            let begun = 6.min(id - 1 + at_once);
            assert_eq!(gates.calls().len(), begun, "{query}");
            gates.open(&format!("slow{id}"));
            all += &run.next().unwrap();
        }
        run.ends();
        for id in 1..=6 {
            assert_eq!(all.matches(&format!(r#"{{"slow":"slow{id}"}}"#)).count(), 1);
        }
    }
}

/// The parts are resolved side by side, so what they load is loaded at once.
#[cfg(all(feature = "dataloader", feature = "tokio"))]
#[tokio::test]
async fn parts_load_together() {
    use dataloader::{DataLoader, Loader};
    use runtime::{TokioSpawner, TokioTimer};

    #[derive(Clone, Default)]
    struct Names(Arc<Mutex<Vec<Vec<i32>>>>);

    impl Loader<i32> for Names {
        type Value = String;
        type Error = std::convert::Infallible;

        async fn load(&self, keys: &[i32]) -> Result<Vec<Option<String>>, Self::Error> {
            let mut sorted = keys.to_vec();
            sorted.sort_unstable();
            self.0.lock().unwrap().push(sorted);
            Ok(keys.iter().map(|key| Some(format!("n{key}"))).collect())
        }
    }

    struct Person(i32);

    #[Object]
    impl Person {
        async fn name(&self, ctx: &Context<'_>) -> Option<String> {
            let names = ctx.data_unchecked::<DataLoader<Names>>();
            names.load_one(self.0).await.unwrap()
        }
    }

    struct People;

    #[Object]
    impl People {
        async fn people(&self) -> Vec<Person> {
            (1..=5).map(Person).collect()
        }
    }

    let names = Names::default();
    let schema = Schema::build(People, EmptyMutation, EmptySubscription)
        .data(DataLoader::new(
            names.clone(),
            TokioSpawner::current(),
            TokioTimer::default(),
        ))
        .finish()
        .unwrap();
    for query in [
        "{ people { __typename ... @defer { name } } }",
        "{ people @stream { name } }",
    ] {
        let all = schema.execute_stream(Request::new(query).accept_parts());
        let all: String = all.map(|it| text(&it)).collect().await;
        for id in 1..=5 {
            assert!(all.contains(&format!(r#"{{"name":"n{id}"}}"#)), "{all}");
        }
        let loads = std::mem::take(&mut *names.0.lock().unwrap());
        assert_eq!(loads, [[1, 2, 3, 4, 5]], "{query}");
    }
}

/// A panic goes to whoever polls the answer, as it does without parts. What was there is
/// dropped, and the schema goes on.
#[test]
fn a_resolver_that_panics_in_a_part() {
    use std::panic::{AssertUnwindSafe, catch_unwind};

    #[expect(dead_code, reason = "it is only counted")]
    struct Held(Arc<()>);

    #[Object]
    impl Held {
        async fn id(&self) -> i32 {
            1
        }

        async fn waits(&self) -> i32 {
            std::future::pending().await
        }

        async fn panics(&self) -> i32 {
            panic!("it panics")
        }
    }

    struct Root(Arc<()>);

    #[Object]
    impl Root {
        async fn held(&self) -> Vec<Held> {
            vec![Held(self.0.clone()), Held(self.0.clone())]
        }
    }

    let held = Arc::new(());
    let schema = Schema::new(Root(held.clone()), EmptyMutation, EmptySubscription).unwrap();
    let first = Arc::strong_count(&held);
    for query in [
        "{ held { id ... @defer { waits } ... @defer { panics } } }",
        "{ held @stream(initialCount: 1) { id ... @defer { waits panics } } }",
        "{ held { id ... @defer { id ... @defer { panics } } } }",
    ] {
        let mut all = Box::pin(schema.execute_stream(Request::new(query).accept_parts()));
        let run = catch_unwind(AssertUnwindSafe(|| while now(all.next()).is_some() {}));
        assert!(run.is_err(), "{query}");
        drop(all);
        assert_eq!(Arc::strong_count(&held), first, "{query}");
        assert!(now(schema.execute("{ held { id } }")).is_ok());
    }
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

/// The JSON of a payload, which has to be JSON whatever else a test expects of it.
fn text(response: &Response) -> String {
    let text = String::from_utf8(response.to_json()).unwrap();
    if let Err(err) = serde_json::from_str::<serde_json::Value>(&text) {
        panic!("{err}: {text}");
    }
    text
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
        let request = Request::new(EVERYTHING);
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

        let all: Vec<_> = now(schema
            .execute_stream(Request::new(EVERYTHING).accept_parts())
            .collect());
        assert!(all.len() > 1);
        assert!(text(&all[0]).starts_with(r#"{"data":{"nums":[0],"nodes":[]},"pending":[{"#));
        assert!(!all.last().unwrap().has_next());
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
        let all: Vec<_> = now(schema.execute_stream(request.accept_parts()).collect());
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

#[derive(SimpleObject)]
struct Event {
    count: i32,
    list: Vec<i32>,
}

#[Subscription]
impl Events {
    async fn event(&self) -> impl Stream<Item = Event> {
        futures_util::stream::iter(0..2).map(|count| Event {
            count,
            list: vec![count],
        })
    }
}

#[test]
fn a_subscription_has_no_parts() {
    let schema = Schema::new(Query(Gates::default()), EmptyMutation, Events).unwrap();
    let query = "subscription($on: Boolean!) \
                 { event { ... @defer(if: $on) { count } list @stream(if: $on) } }";
    let run = |on: bool, parts: bool| {
        let mut request =
            Request::new(query).variables(Variables::from_value(value!({ "on": on })));
        request.accept_parts = parts;
        let all: Vec<_> = now(schema.execute_stream(request).collect());
        all.iter().map(text).collect::<Vec<_>>()
    };
    let refused = run(true, false);
    assert_eq!(refused.len(), 1);
    assert!(refused[0].contains("A subscription cannot have `@defer` or `@stream`."));
    assert_eq!(
        run(false, false),
        [
            r#"{"data":{"event":{"count":0,"list":[0]}}}"#,
            r#"{"data":{"event":{"count":1,"list":[1]}}}"#
        ]
    );
    for on in [false, true] {
        let refused = run(on, true);
        assert_eq!(refused.len(), 1);
        assert!(refused[0].contains("Subscriptions are not supported on this transport."));
    }
}

/// What another operation of the document leaves for later, or a fragment that is not
/// spread this time, is nothing to it.
#[test]
fn a_subscription_beside_what_comes_later() {
    let schema = Schema::new(Query(Gates::default()), EmptyMutation, Events).unwrap();
    let beside = "query Q { node(id: 1) { ...F } } fragment F on Node { ... @defer { id } } \
                  subscription S { event { count } }";
    let skipped = "subscription S($on: Boolean!, $later: Boolean!) \
                   { event { count ...F @include(if: $on) } } \
                   fragment F on Event { ... @defer(if: $later) { list } }";
    // The second time the document is known.
    for query in [beside, beside, skipped, skipped] {
        let request = Request::new(query)
            .operation_name("S")
            .variables(Variables::from_value(
                value!({ "on": false, "later": true }),
            ));
        let all: Vec<_> = now(schema.execute_stream(request).collect());
        let all: Vec<_> = all.iter().map(text).collect();
        assert!(
            all[0].starts_with(r#"{"data":{"event":{"count":"#),
            "{all:?}"
        );
    }
}

/// Those that cannot be turned off are refused before anything runs, in both modes.
#[test]
fn operations_that_cannot_have_parts() {
    struct Writes;

    #[Object]
    impl Writes {
        async fn write(&self) -> Vec<i32> {
            panic!("it ran")
        }
    }

    for mode in [ValidationMode::Strict, ValidationMode::Fast] {
        let schema = Schema::build(Query(Gates::default()), Writes, Events)
            .validation_mode(mode)
            .finish()
            .unwrap();
        for (query, message) in [
            (
                "subscription { event { ... @defer { count } } }",
                r#"\"@defer\" in a subscription needs an argument \"if\""#,
            ),
            (
                "subscription { event { list @stream(if: true) } }",
                r#"\"@stream\" in a subscription needs an argument \"if\""#,
            ),
            (
                "subscription { ... @defer(if: false) { event { count } } }",
                r#"\"@defer\" is not allowed at the root"#,
            ),
            (
                "mutation { write @stream }",
                r#"\"@stream\" is not allowed at the root"#,
            ),
            (
                "mutation { ...F } fragment F on Writes { ... @defer { write } }",
                r#"\"@defer\" is not allowed at the root"#,
            ),
        ] {
            let all: Vec<_> = now(schema
                .execute_stream(Request::new(query).accept_parts())
                .collect());
            assert_eq!(all.len(), 1, "{query}");
            let error = text(&all[0]);
            assert!(error.contains(message), "{error}");
            assert!(!error.contains(r#""data""#), "{error}");
        }
    }
}

#[test]
fn the_rules_for_labels_and_lists() {
    let of_mode = |mode| {
        let schema = Schema::build(Query(Gates::default()), EmptyMutation, EmptySubscription);
        schema.validation_mode(mode).finish().unwrap()
    };
    let error = |schema: &Schema<_, _, _>, query: &str| {
        let all: Vec<_> = now(schema
            .execute_stream(Request::new(query).accept_parts())
            .collect());
        assert_eq!(all.len(), 1, "{query}");
        text(&all[0])
    };
    let schema = of_mode(ValidationMode::Strict);
    let fast = of_mode(ValidationMode::Fast);
    for (query, message) in [
        (
            r#"{ node(id: 1) { ... @defer(label: "a") { id } } nums(count: 1) @stream(label: "a") }"#,
            "The label is there more than once.",
        ),
        (
            "query($a: String) { nums(count: 1) @stream(label: $a) }",
            r#"The label of \"@stream\" must not be a variable."#,
        ),
        (
            "{ node(id: 1) @stream { id } }",
            r#"\"@stream\" is only allowed on a field that is a list."#,
        ),
    ] {
        for schema in [&schema, &fast] {
            let error = error(schema, query);
            assert!(error.contains(message), "{error}");
        }
    }
    for (query, message) in [
        // A list is streamed once, even if both say the same.
        (
            "{ nums(count: 1) @stream nums(count: 1) @stream }",
            "one of them is streamed",
        ),
        (
            "{ nums(count: 1) nums(count: 1) @stream }",
            "one of them is streamed",
        ),
    ] {
        let error = error(&schema, query);
        assert!(error.contains(message), "{error}");
    }
    // One field in a fragment that is spread twice is no other field.
    let query = "{ ...F ...F } fragment F on Query { nums(count: 1) @stream }";
    assert_eq!(
        now(schema
            .execute_stream(Request::new(query).accept_parts())
            .collect::<Vec<_>>())
        .len(),
        2
    );
}

#[test]
fn number_of_a_stream_from_a_variable() {
    let schema = schema();
    let first = |variables| {
        let query = "query($n: Int) { nums(count: 2) @stream(initialCount: $n) }";
        let request = Request::new(query)
            .variables(Variables::from_value(variables))
            .accept_parts();
        let all: Vec<_> = now(schema.execute_stream(request).collect());
        text(&all[0])
    };
    assert!(first(value!({})).starts_with(r#"{"data":{"nums":[]},"pending""#));
    assert!(first(value!({ "n": 1 })).starts_with(r#"{"data":{"nums":[0]},"pending""#));
    let null = first(value!({ "n": null }));
    assert!(
        null.contains("must be a number that is not negative"),
        "{null}"
    );
}

/// Whoever asks, the first time or again, in parts or not.
#[test]
fn a_number_of_a_stream_that_is_wrong() {
    let schema = schema();
    let refused = r#"{"errors":[{"message":"`initialCount` of `@stream` must be a number that is not negative.""#;
    for query in [
        "{ nums(count: 2) @stream(initialCount: -1) }",
        "query($n: Int! = 1) { ...F } \
         fragment F on Query { nums(count: 2) @stream(initialCount: $n) }",
        // It is so whether there is such a list or not.
        "query($n: Int! = 1) { nodes(count: 0) { nums @stream(initialCount: $n) } }",
    ] {
        for _ in 0..2 {
            let request =
                || Request::new(query).variables(Variables::from_value(value!({ "n": -1 })));
            let mut all: Vec<_> = now(schema.execute_stream(request()).collect());
            all.extend(now(schema
                .execute_stream(request().accept_parts())
                .collect::<Vec<_>>()));
            all.push(now(schema.execute(request())));
            match now(schema.execute_batch(BatchRequest::Batch(vec![request()]))) {
                BatchResponse::Batch(batch) => all.extend(batch),
                BatchResponse::Single(_) => panic!("a batch has the responses of a batch"),
            }
            assert_eq!(all.len(), 4);
            for response in &all {
                assert!(text(response).starts_with(refused), "{}", text(response));
            }
        }
    }
}

#[test]
fn the_schema_has_the_directives() {
    let query = "{ __schema { directives { name locations isRepeatable \
                 args { name defaultValue type { kind name ofType { name } } } } } }";
    let all = text(&now(schema().execute(query)));
    let defer = r#"{"name":"defer","locations":["FRAGMENT_SPREAD","INLINE_FRAGMENT"],"isRepeatable":false,"args":[{"name":"if","defaultValue":"true","type":{"kind":"NON_NULL","name":null,"ofType":{"name":"Boolean"}}},{"name":"label","defaultValue":null,"type":{"kind":"SCALAR","name":"String","ofType":null}}]}"#;
    let stream = r#"{"name":"stream","locations":["FIELD"],"isRepeatable":false,"args":[{"name":"if","defaultValue":"true","type":{"kind":"NON_NULL","name":null,"ofType":{"name":"Boolean"}}},{"name":"label","defaultValue":null,"type":{"kind":"SCALAR","name":"String","ofType":null}},{"name":"initialCount","defaultValue":"0","type":{"kind":"NON_NULL","name":null,"ofType":{"name":"Int"}}}]}"#;
    assert!(all.contains(defer), "{all}");
    assert!(all.contains(stream), "{all}");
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
    let all: Vec<_> = now(schema
        .execute_stream(Request::new(query).accept_parts())
        .collect());
    assert_eq!(
        all.iter().map(text).collect::<Vec<_>>(),
        [
            r#"{"data":{"node":{"id":1}},"pending":[{"id":"0","path":["node"]}],"hasNext":true,"extensions":{"noted":true}}"#,
            r#"{"incremental":[{"id":"0","data":{"fail":null},"errors":[{"message":"hidden","locations":[{"line":1,"column":33}],"path":["node","fail"]}]}],"completed":[{"id":"0"}],"hasNext":false}"#,
        ]
    );
    assert_eq!(*notes.lock().unwrap(), ["{node: {id: 1}}"]);
}

/// A client and its tools learn of the directives from the schema.
#[test]
fn introspection_has_the_directives() {
    let query = "{ __schema { directives { name locations args { name defaultValue } } } }";
    let data = now(schema().execute(query)).into_result().unwrap().data;
    let all = data.to_string();
    for directive in [
        "{name: \"defer\", locations: [\"FRAGMENT_SPREAD\", \"INLINE_FRAGMENT\"], \
         args: [{name: \"if\", defaultValue: \"true\"}, {name: \"label\", defaultValue: null}]}",
        "{name: \"stream\", locations: [\"FIELD\"], \
         args: [{name: \"if\", defaultValue: \"true\"}, {name: \"label\", defaultValue: null}, \
         {name: \"initialCount\", defaultValue: \"0\"}]}",
    ] {
        assert_eq!(all.matches(directive).count(), 1, "{all}");
    }
}

#[test]
fn the_sdl_has_the_directives() {
    let sdl = schema().sdl();
    for directive in own_sdl::DIRECTIVES {
        assert_eq!(sdl.matches(directive).count(), 1, "{sdl}");
    }
    let sdl = own_sdl::own_sdl(sdl);
    assert!(!sdl.contains("directive @"), "{sdl}");
}

/// A gateway has them itself, and may refuse a subgraph that defines them.
#[test]
fn the_sdl_for_federation_has_none_of_them() {
    let sdl = schema().sdl_with_options(SDLExportOptions::new().federation());
    assert!(!sdl.contains("directive @"), "{sdl}");
    let schema = Schema::build(Query(Gates::default()), EmptyMutation, EmptySubscription)
        .enable_federation()
        .finish()
        .unwrap();
    let data = now(schema.execute("{ _service { sdl } }")).into_result();
    let sdl = data.unwrap().data.to_string();
    assert!(sdl.contains("type Node"), "{sdl}");
    assert!(!sdl.contains("directive @"), "{sdl}");
}

/// The events of a subscription are no parts of an answer. It is the operation that counts,
/// whatever the text looks like, and also if the request has none.
#[test]
fn a_subscription_for_a_client_that_takes_parts() {
    struct Events;

    #[Subscription]
    impl Events {
        async fn numbers(&self) -> impl Stream<Item = i32> {
            futures_util::stream::iter([1, 2])
        }
    }

    let schema = Schema::build(Query(Gates::default()), EmptyMutation, Events);
    #[cfg(feature = "persisted-queries")]
    let schema =
        schema.persisted_queries(persisted_queries::PersistedQueries::Automatic { store: None });
    let schema = schema.finish().unwrap();
    let all = |request: Request| -> Vec<_> {
        let all = now(schema.execute_stream(request).collect::<Vec<_>>());
        all.iter().map(text).collect()
    };
    let refused = r#"{"errors":[{"message":"Subscriptions are not supported on this transport.","extensions":{"code":"OPERATION_NOT_SUPPORTED"}}]}"#;

    let query = "subscription { numbers }";
    assert_eq!(all(query.into()).len(), 2);
    for _ in 0..2 {
        assert_eq!(all(Request::new(query).accept_parts()), [refused]);
    }
    let both = "query subscription { nums(count: 1) } subscription other { numbers }";
    let named = |name| Request::new(both).operation_name(name).accept_parts();
    assert_eq!(all(named("subscription")), [r#"{"data":{"nums":[0]}}"#]);
    assert_eq!(all(named("other")), [refused]);

    #[cfg(feature = "persisted-queries")]
    {
        let hash = persisted_queries::QueryHash::of(query).to_string();
        let extension = value!({ "version": 1, "sha256Hash": hash });
        let hashed = |query: &str| {
            let mut request = Request::new(query);
            request
                .extensions
                .insert("persistedQuery".to_owned(), extension.clone());
            request
        };
        assert_eq!(all(hashed(query)).len(), 2);
        assert_eq!(all(hashed("")).len(), 2);
        assert_eq!(all(hashed("").accept_parts()), [refused]);
    }
}

/// An operation is executed once and has one end, however many responses it has.
#[test]
fn what_an_extension_is_told_of_an_operation() {
    use extensions::*;

    #[derive(Clone, Default)]
    struct Told(Arc<Mutex<Vec<String>>>);

    impl Told {
        fn note(&self, what: impl Into<String>) {
            self.0.lock().unwrap().push(what.into());
        }
    }

    impl ExtensionFactory for Told {
        fn create(&self) -> Arc<dyn Extension> {
            Arc::new(self.clone())
        }
    }

    impl Extension for Told {
        fn execute<'a>(
            &'a self,
            ctx: &'a ExtensionContext<'_>,
            name: Option<&'a str>,
            next: NextExecute<'a>,
        ) -> BoxFuture<'a, Response> {
            Box::pin(async move {
                let response = next.run(ctx, name).await;
                self.note(format!("executed {}", response.data));
                response
            })
        }

        fn wants_limits_used(&self, _: &ExtensionContext<'_>) -> bool {
            true
        }

        fn limits_used(&self, _: &ExtensionContext<'_>, usage: &LimitUsage<'_>) {
            assert!(usage.used(LimitKind::ResponseBytes).is_some());
            self.note("limits");
        }

        fn delivered(&self, _: &ExtensionContext<'_>, response: &Response) {
            self.note(text(response));
        }
    }

    let told = Told::default();
    let gates = Gates::default();
    let schema = Schema::build(Query(gates.clone()), EmptyMutation, EmptySubscription)
        .extension(told.clone())
        .extension(LimitReport::always())
        .finish()
        .unwrap();
    let take = || std::mem::take(&mut *told.0.lock().unwrap());
    let reports = |all: &[Response]| -> Vec<_> {
        let has = |it: &Response| it.extensions.contains_key("limits");
        all.iter().map(has).collect()
    };

    let query = "{ nums(count: 1) @stream ... @defer { node(id: 1) { id } } }";
    let request = || Request::new(query).accept_parts();
    let all: Vec<_> = now(schema.execute_stream(request()).collect());
    let mut expected = vec!["executed {nums: []}".to_owned()];
    expected.extend(all[1..].iter().map(text));
    expected.insert(expected.len() - 1, "limits".to_owned());
    assert!(all.len() > 1);
    assert_eq!(take(), expected);
    assert!(
        reports(&all)
            .into_iter()
            .eq((0..all.len()).map(|at| at == 0))
    );

    // In one response, and in an operation that turns out to have only one.
    let whole = now(schema.execute(request()));
    assert_eq!(take(), ["limits", "executed {nums: [0], node: {id: 1}}"]);
    assert_eq!(reports(&[whole]), [true]);
    let query = "query($no: Boolean! = false) { ... @defer(if: $no) { node(id: 1) { id } } }";
    let all: Vec<_> = now(schema
        .execute_stream(Request::new(query).accept_parts())
        .collect());
    let ends = take().iter().filter(|it| *it == "limits").count();
    assert_eq!((all.len(), ends), (1, 1));
    assert_eq!(reports(&all), [true]);

    // The client leaves after the first response.
    let mut stream = schema.execute_stream(request());
    now(stream.next()).unwrap();
    drop(stream);
    assert_eq!(take(), ["executed {nums: []}"]);
}

/// A response is only fine if the parts in it are.
#[test]
fn errors_of_a_response_with_parts() {
    let error = |message: &str| ServerError::new(message, None);
    let mut delivery = Delivery::default();
    delivery.incremental.push(DeliveredPart::new(
        PartId::new(0),
        PartContent::items(value!([1])),
    ));
    delivery.completed.push(CompletedPart::new(PartId::new(0)));
    let later = |delivery: &Delivery| Response::from_delivery(delivery.clone(), false);
    assert!(later(&delivery).is_ok());
    assert!(later(&delivery).into_result().is_ok());
    assert_eq!(
        text(&later(&delivery)),
        r#"{"incremental":[{"id":"0","items":[1]}],"completed":[{"id":"0"}],"hasNext":false}"#
    );

    delivery.incremental[0].errors.push(error("item"));
    delivery.completed[0].errors.push(error("end"));
    let mut response = later(&delivery);
    assert!(response.is_err());
    response.errors.push(error("own"));
    let messages = |errors: Vec<ServerError>| -> Vec<_> {
        errors.into_iter().map(|error| error.message).collect()
    };
    let all = messages(response.all_errors().cloned().collect());
    assert_eq!(all, ["own", "item", "end"]);
    assert_eq!(messages(response.into_result().unwrap_err()), all);
}

/// Each way to write a response has the same text.
#[cfg(feature = "serde_json")]
#[test]
fn a_response_as_json() {
    let request = Request::new(EVERYTHING).accept_parts();
    let all: Vec<_> = now(schema().execute_stream(request).collect());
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

/// What is resolved for many rows at once.
mod rows {
    use super::*;

    type Calls = Arc<Mutex<Vec<String>>>;

    #[derive(SimpleObject)]
    #[graphql(complex)]
    struct Row {
        id: i32,
        #[graphql(skip)]
        gates: Gates,
        #[graphql(skip)]
        calls: Calls,
    }

    fn row(gates: &Gates, calls: &Calls, id: i32) -> Row {
        let (gates, calls) = (gates.clone(), calls.clone());
        Row { id, gates, calls }
    }

    fn called(rows: &[&Row], name: &str) {
        let ids: Vec<_> = rows.iter().map(|row| row.id.to_string()).collect();
        let call = format!("{name} {}", ids.join(" "));
        rows[0].calls.lock().unwrap().push(call);
    }

    /// Refuses the second row.
    struct NotTheSecond(i32);

    impl Guard for NotTheSecond {
        async fn check(&self, _: &Context<'_>) -> Result<()> {
            if self.0 == 2 {
                return Err("not for you".into());
            }
            Ok(())
        }
    }

    #[ComplexObject]
    impl Row {
        async fn slow(&self) -> String {
            self.gates.clone().pass(format!("slow{}", self.id)).await
        }
        /// The second row has none.
        async fn hard(&self) -> Result<i32> {
            if self.id == 2 {
                return Err("hard".into());
            }
            Ok(self.id)
        }
        #[graphql(batch)]
        async fn total(rows: &[&Self]) -> Vec<i32> {
            called(rows, "total");
            rows[0]
                .gates
                .clone()
                .pass(format!("total{}", rows[0].id))
                .await;
            rows.iter().map(|row| row.id * 100).collect()
        }
        /// Has an error that is of no row.
        #[graphql(batch)]
        async fn noted(rows: &[&Self], ctx: &Context<'_>) -> Vec<i32> {
            let gates = rows[0].gates.clone();
            gates.pass("noted".to_string()).await;
            ctx.add_error(ServerError::new("note", None));
            rows.iter().map(|row| row.id).collect()
        }
        #[graphql(batch)]
        async fn inner(rows: &[&Self]) -> Vec<Option<Row>> {
            called(rows, "inner");
            let row = |of: &&Self| Some(row(&of.gates, &of.calls, of.id * 10));
            rows.iter().map(row).collect()
        }
        #[graphql(batch)]
        async fn kids(rows: &[&Self]) -> Vec<Vec<Option<Row>>> {
            called(rows, "kids");
            let kids = |of: &&Self| {
                let kid = |at| Some(row(&of.gates, &of.calls, of.id * 10 + at));
                (0..2).map(kid).collect()
            };
            rows.iter().map(kids).collect()
        }
        #[graphql(batch, guard = "NotTheSecond(self.id)")]
        async fn guarded(rows: &[&Self]) -> Vec<Option<Row>> {
            called(rows, "guarded");
            let row = |of: &&Self| Some(row(&of.gates, &of.calls, of.id * 10));
            rows.iter().map(row).collect()
        }
        #[graphql(batch)]
        async fn odd(rows: &[&Self]) -> Vec<Option<Result<i32>>> {
            called(rows, "odd");
            let odd = |row: &&Self| match row.id % 2 {
                0 => Some(Err("even".into())),
                _ => Some(Ok(row.id)),
            };
            rows.iter().map(odd).collect()
        }
        #[graphql(batch)]
        async fn strict(rows: &[&Self]) -> Vec<Result<i32>> {
            called(rows, "strict");
            let odd = |row: &&Self| match row.id % 2 {
                0 => Err("even".into()),
                _ => Ok(row.id),
            };
            rows.iter().map(odd).collect()
        }
    }

    struct Query(Gates, Calls);

    #[Object]
    impl Query {
        async fn rows(&self, count: i32) -> Vec<Option<Row>> {
            let row = |id| Some(row(&self.0, &self.1, id));
            (1..=count).map(row).collect()
        }
        async fn grid(&self) -> Vec<Vec<Option<Row>>> {
            let row = |id| Some(row(&self.0, &self.1, id));
            vec![vec![row(1), row(2)], vec![row(3)]]
        }
        async fn all(&self, count: i32) -> Vec<Row> {
            (1..=count).map(|id| row(&self.0, &self.1, id)).collect()
        }
    }

    fn of(query: &str) -> (Run, Calls) {
        let (gates, calls) = (Gates::default(), Calls::default());
        let query_object = Query(gates.clone(), calls.clone());
        let schema = Schema::new(query_object, EmptyMutation, EmptySubscription).unwrap();
        (
            Run::new(
                &gates,
                schema.execute_stream(Request::new(query).accept_parts()),
            ),
            calls,
        )
    }

    #[test]
    fn a_part_or_rows_over_a_limit() {
        // Room for the parts to end is taken from the limit as well.
        for (query, ids, max_bytes) in [
            ("{ all(count: 100) @stream { inner { id } } }", 1, 1000),
            (
                "{ rows(count: 8) { id ... @defer { a: inner { ...F } b: inner { ...F } } } } \
                 fragment F on Row { a: id b: id c: id d: id e: id f: id g: id h: id i: id }",
                8,
                3300,
            ),
        ] {
            let gates = Gates::default();
            let query_object = Query(gates.clone(), Calls::default());
            let schema = Schema::build(query_object, EmptyMutation, EmptySubscription)
                .limit_response_bytes(max_bytes)
                .finish()
                .unwrap();
            is_refused(
                Run::new(
                    &gates,
                    schema.execute_stream(Request::new(query).accept_parts()),
                ),
                ids,
            );
        }
    }

    #[test]
    fn what_the_client_is_told_of_rows_counts_for_the_limit() {
        let label = "l".repeat(1_000);
        for query in [
            format!(
                "{{ all(count: 200) {{ total: id ... @defer(label: \"{label}\") {{ slow }} inner {{ id }} }} }}"
            ),
            format!("{{ all(count: 200) {{ kids @stream(label: \"{label}\") {{ id }} }} }}"),
        ] {
            let gates = Gates::default();
            let query_object = Query(gates.clone(), Calls::default());
            let schema = Schema::build(query_object, EmptyMutation, EmptySubscription)
                .limit_response_bytes(200_000)
                .finish()
                .unwrap();
            let run = Run::new(
                &gates,
                schema.execute_stream(Request::new(query.as_str()).accept_parts()),
            );
            what_is_told_is_too_long(run);
        }
    }

    #[test]
    fn rows_are_dropped_with_the_stream() {
        for query in [
            "{ rows(count: 3) { id ... @defer { total } } }",
            "{ rows(count: 3) { inner { id ... @defer { total } } } }",
            "{ rows(count: 3) @stream(initialCount: 1) { total slow } }",
        ] {
            for polls in 0..3 {
                let (mut run, calls) = of(query);
                for _ in 0..polls {
                    run.next();
                }
                let gates = run.gates.clone();
                drop(run);
                gates.0.lock().unwrap().wakers.clear();
                assert_eq!(Arc::strong_count(&gates.0), 1, "{query}");
                assert_eq!(Arc::strong_count(&calls), 1, "{query}");
            }
        }
    }

    /// More columns than share a waker, each with something left of it.
    #[test]
    fn many_columns_with_parts() {
        let columns: String = (0..70)
            .map(|at| format!("c{at}: inner {{ id ... @defer {{ inner {{ id }} }} }} "))
            .collect();
        let (mut run, _) = of(&format!("{{ rows(count: 2) {{ {columns} }} }}"));
        let first = run.next().unwrap();
        assert_eq!(first.matches(r#""path""#).count(), 140);
        let rest = run.rest();
        assert_eq!(rest.matches(r#"{"inner":{"id":"#).count(), 140);
    }

    #[track_caller]
    fn were(calls: &Calls, expected: &[&str]) {
        assert_eq!(*calls.lock().unwrap(), expected);
    }

    #[test]
    fn a_part_is_resolved_for_all_rows() {
        let (mut run, calls) = of("{ rows(count: 3) { id ... @defer { total } } }");
        run.sends(
            r#"{"data":{"rows":[{"id":1},{"id":2},{"id":3}]},"pending":[{"id":"0","path":["rows",0]},{"id":"1","path":["rows",1]},{"id":"2","path":["rows",2]}],"hasNext":true}"#,
        );
        run.waits();
        run.gates.open("total1");
        run.sends(
            r#"{"incremental":[{"id":"0","data":{"total":100}},{"id":"1","data":{"total":200}},{"id":"2","data":{"total":300}}],"completed":[{"id":"0"},{"id":"1"},{"id":"2"}],"hasNext":false}"#,
        );
        run.ends();
        were(&calls, &["total 1 2 3"]);
    }

    #[test]
    fn rows_with_a_part_of_their_own() {
        let (mut run, calls) = of("{ rows(count: 2) { total ... @defer { slow } } }");
        run.waits();
        run.gates.open("total1");
        run.sends(
            r#"{"data":{"rows":[{"total":100},{"total":200}]},"pending":[{"id":"0","path":["rows",0]},{"id":"1","path":["rows",1]}],"hasNext":true}"#,
        );
        run.waits();
        run.gates.open("slow2");
        run.sends(
            r#"{"incremental":[{"id":"1","data":{"slow":"slow2"}}],"completed":[{"id":"1"}],"hasNext":true}"#,
        );
        run.waits();
        run.gates.open("slow1");
        run.sends(
            r#"{"incremental":[{"id":"0","data":{"slow":"slow1"}}],"completed":[{"id":"0"}],"hasNext":false}"#,
        );
        run.ends();
        were(&calls, &["total 1 2"]);
    }

    #[test]
    fn a_part_of_what_all_rows_have() {
        let (mut run, calls) =
            of("{ rows(count: 2) { inner { id ... @defer { inner { id } } } } }");
        run.sends(
            r#"{"data":{"rows":[{"inner":{"id":10}},{"inner":{"id":20}}]},"pending":[{"id":"0","path":["rows",0,"inner"]},{"id":"1","path":["rows",1,"inner"]}],"hasNext":true}"#,
        );
        run.sends(
            r#"{"incremental":[{"id":"0","data":{"inner":{"id":100}}},{"id":"1","data":{"inner":{"id":200}}}],"completed":[{"id":"0"},{"id":"1"}],"hasNext":false}"#,
        );
        run.ends();
        were(&calls, &["inner 1 2", "inner 10 20"]);
    }

    #[test]
    fn a_part_in_a_part() {
        let (mut run, calls) =
            of("{ rows(count: 2) { id ... @defer { inner { id ... @defer { total } } } } }");
        run.sends(
            r#"{"data":{"rows":[{"id":1},{"id":2}]},"pending":[{"id":"0","path":["rows",0]},{"id":"1","path":["rows",1]}],"hasNext":true}"#,
        );
        run.sends(
            r#"{"pending":[{"id":"2","path":["rows",0,"inner"]},{"id":"3","path":["rows",1,"inner"]}],"incremental":[{"id":"0","data":{"inner":{"id":10}}},{"id":"1","data":{"inner":{"id":20}}}],"completed":[{"id":"0"},{"id":"1"}],"hasNext":true}"#,
        );
        run.waits();
        run.gates.open("total10");
        run.sends(
            r#"{"incremental":[{"id":"2","data":{"total":1000}},{"id":"3","data":{"total":2000}}],"completed":[{"id":"2"},{"id":"3"}],"hasNext":false}"#,
        );
        run.ends();
        were(&calls, &["inner 1 2", "total 10 20"]);
    }

    /// Nobody is told of a part of something that turned out to be null.
    #[test]
    fn rows_that_are_null() {
        let (mut run, calls) =
            of("{ rows(count: 3) { hard inner { id ... @defer { slow } } ... @defer { odd } } }");
        run.sends(
            r#"{"errors":[{"message":"hard","locations":[{"line":1,"column":20}],"path":["rows",1,"hard"]}],"data":{"rows":[{"hard":1,"inner":{"id":10}},null,{"hard":3,"inner":{"id":30}}]},"pending":[{"id":"0","path":["rows",0]},{"id":"1","path":["rows",2]},{"id":"2","path":["rows",0,"inner"]},{"id":"3","path":["rows",2,"inner"]}],"hasNext":true}"#,
        );
        run.sends(
            r#"{"incremental":[{"id":"0","data":{"odd":1}},{"id":"1","data":{"odd":3}}],"completed":[{"id":"0"},{"id":"1"}],"hasNext":true}"#,
        );
        run.waits();
        run.gates.open("slow10");
        run.gates.open("slow30");
        run.sends(
            r#"{"incremental":[{"id":"2","data":{"slow":"slow10"}},{"id":"3","data":{"slow":"slow30"}}],"completed":[{"id":"2"},{"id":"3"}],"hasNext":false}"#,
        );
        run.ends();
        assert_eq!(run.gates.calls(), ["slow10", "slow30"]);
        were(&calls, &["inner 1 2 3", "odd 1 3"]);
    }

    /// The client has it, though it has nothing of the first row.
    #[test]
    fn an_error_of_no_row() {
        let (mut run, _) = of(
            "{ rows(count: 1) { kids { id ... @defer { a: strict noted } ... @defer { b: strict noted } } } }",
        );
        run.next().unwrap();
        let refused = run.next().unwrap();
        assert_eq!(
            refused.matches(r#""message":"even""#).count(),
            2,
            "{refused}"
        );
        run.waits();
        run.gates.open("noted");
        let rest = run.rest();
        assert_eq!(rest.matches(r#""message":"note""#).count(), 1, "{rest}");
        assert!(rest.contains(r#""noted":11"#), "{rest}");
        assert!(!rest.contains(r#""noted":10"#), "{rest}");
    }

    /// With the whole list there is nothing to come.
    #[test]
    fn a_list_that_is_null() {
        let (mut run, _) = of("{ all(count: 3) { hard inner { id ... @defer { slow } } } }");
        assert_eq!(
            run.next().unwrap(),
            r#"{"errors":[{"message":"hard","locations":[{"line":1,"column":19}],"path":["all",1,"hard"]}],"data":null}"#
        );
        run.ends();
        assert!(run.gates.calls().is_empty());
    }

    #[test]
    fn rows_that_a_guard_refuses() {
        let (mut run, calls) = of("{ rows(count: 3) { guarded { id ... @defer { slow } } } }");
        run.sends(
            r#"{"errors":[{"message":"not for you","locations":[{"line":1,"column":20}],"path":["rows",1,"guarded"]}],"data":{"rows":[{"guarded":{"id":10}},{"guarded":null},{"guarded":{"id":30}}]},"pending":[{"id":"0","path":["rows",0,"guarded"]},{"id":"1","path":["rows",2,"guarded"]}],"hasNext":true}"#,
        );
        run.waits();
        run.gates.open("slow30");
        run.sends(
            r#"{"incremental":[{"id":"1","data":{"slow":"slow30"}}],"completed":[{"id":"1"}],"hasNext":true}"#,
        );
        run.waits();
        run.gates.open("slow10");
        run.sends(
            r#"{"incremental":[{"id":"0","data":{"slow":"slow10"}}],"completed":[{"id":"0"}],"hasNext":false}"#,
        );
        run.ends();
        were(&calls, &["guarded 1 3"]);
    }

    /// Each part has the errors at its own rows.
    #[test]
    fn errors_of_a_part_of_all_rows() {
        let (mut run, calls) = of("{ rows(count: 3) { id ... @defer { odd } } }");
        run.next().unwrap();
        run.sends(
            r#"{"incremental":[{"id":"0","data":{"odd":1}},{"id":"1","data":{"odd":null},"errors":[{"message":"even","locations":[{"line":1,"column":36}],"path":["rows",1,"odd"]}]},{"id":"2","data":{"odd":3}}],"completed":[{"id":"0"},{"id":"1"},{"id":"2"}],"hasNext":false}"#,
        );
        run.ends();
        were(&calls, &["odd 1 2 3"]);

        let (mut run, _) = of("{ rows(count: 3) { id ... @defer { strict } } }");
        run.next().unwrap();
        run.sends(
            r#"{"incremental":[{"id":"0","data":{"strict":1}},{"id":"2","data":{"strict":3}}],"completed":[{"id":"0"},{"id":"1","errors":[{"message":"even","locations":[{"line":1,"column":36}],"path":["rows",1,"strict"]}]},{"id":"2"}],"hasNext":false}"#,
        );
        run.ends();
    }

    /// The first ones are resolved together, and so are the others.
    #[test]
    fn rows_of_a_stream() {
        let (mut run, calls) = of("{ rows(count: 4) @stream(initialCount: 2) { total } }");
        run.gates.open("total1");
        run.sends(
            r#"{"data":{"rows":[{"total":100},{"total":200}]},"pending":[{"id":"0","path":["rows"]}],"hasNext":true}"#,
        );
        run.waits();
        run.gates.open("total3");
        run.sends(
            r#"{"incremental":[{"id":"0","items":[{"total":300},{"total":400}]}],"completed":[{"id":"0"}],"hasNext":false}"#,
        );
        run.ends();
        were(&calls, &["total 1 2", "total 3 4"]);
    }

    /// A resolver for many objects gives a list for each, and each is a stream of its own.
    #[test]
    fn a_stream_of_each_row() {
        let (mut run, calls) =
            of("{ rows(count: 2) { kids @stream(initialCount: 1, label: \"k\") { id } } }");
        run.sends(
            r#"{"data":{"rows":[{"kids":[{"id":10}]},{"kids":[{"id":20}]}]},"pending":[{"id":"0","path":["rows",0,"kids"],"label":"k"},{"id":"1","path":["rows",1,"kids"],"label":"k"}],"hasNext":true}"#,
        );
        run.sends(
            r#"{"incremental":[{"id":"0","items":[{"id":11}]},{"id":"1","items":[{"id":21}]}],"completed":[{"id":"0"},{"id":"1"}],"hasNext":false}"#,
        );
        run.ends();
        were(&calls, &["kids 1 2"]);
    }

    /// The lists in a list are sent as its items.
    #[test]
    fn a_stream_of_lists() {
        let (mut run, _) = of("{ grid @stream(initialCount: 1) { id } }");
        run.sends(
            r#"{"data":{"grid":[[{"id":1},{"id":2}]]},"pending":[{"id":"0","path":["grid"]}],"hasNext":true}"#,
        );
        run.sends(
            r#"{"incremental":[{"id":"0","items":[[{"id":3}]]}],"completed":[{"id":"0"}],"hasNext":false}"#,
        );
        run.ends();
    }

    #[test]
    fn rows_of_a_stream_with_parts() {
        let (mut run, calls) =
            of("{ rows(count: 3) @stream(initialCount: 1) { id ... @defer { odd } } }");
        run.sends(
            r#"{"data":{"rows":[{"id":1}]},"pending":[{"id":"0","path":["rows"]},{"id":"1","path":["rows",0]}],"hasNext":true}"#,
        );
        run.sends(
            r#"{"pending":[{"id":"2","path":["rows",1]},{"id":"3","path":["rows",2]}],"incremental":[{"id":"1","data":{"odd":1}},{"id":"0","items":[{"id":2},{"id":3}]}],"completed":[{"id":"1"},{"id":"0"}],"hasNext":true}"#,
        );
        run.sends(
            r#"{"incremental":[{"id":"2","data":{"odd":null},"errors":[{"message":"even","locations":[{"line":1,"column":61}],"path":["rows",1,"odd"]}]},{"id":"3","data":{"odd":3}}],"completed":[{"id":"2"},{"id":"3"}],"hasNext":false}"#,
        );
        run.ends();
        were(&calls, &["odd 1", "odd 2 3"]);
    }

    /// The list ends with an item that has an error and may not be null. Nobody is told of
    /// the parts of those behind it.
    #[test]
    fn a_stream_with_a_row_that_fails() {
        let (mut run, _) = of(
            "{ all(count: 4) @stream(initialCount: 1) { id strict inner { id ... @defer { slow } } } }",
        );
        run.sends(
            r#"{"data":{"all":[{"id":1,"strict":1,"inner":{"id":10}}]},"pending":[{"id":"0","path":["all"]},{"id":"1","path":["all",0,"inner"]}],"hasNext":true}"#,
        );
        run.sends(
            r#"{"completed":[{"id":"0","errors":[{"message":"even","locations":[{"line":1,"column":47}],"path":["all",1,"strict"]}]}],"hasNext":true}"#,
        );
        run.waits();
        run.gates.open("slow10");
        run.sends(
            r#"{"incremental":[{"id":"1","data":{"slow":"slow10"}}],"completed":[{"id":"1"}],"hasNext":false}"#,
        );
        run.ends();
        assert_eq!(run.gates.calls(), ["slow10"]);
    }
}

/// What a hook does with the values of `node`.
#[derive(Clone, Copy)]
enum Hook {
    Passes,
    Fails,
    Hides,
}

impl Hook {
    fn on(self, value: ServerResult<Option<Value>>) -> ServerResult<Option<Value>> {
        match self {
            Self::Passes => value,
            Self::Fails => Err(ServerError::new("hook", None)),
            Self::Hides => Ok(None),
        }
    }
}

struct Hooked {
    seen: Arc<Mutex<Vec<String>>>,
    hook: Hook,
}

impl extensions::ExtensionFactory for Hooked {
    fn create(&self) -> Arc<dyn extensions::Extension> {
        let seen = self.seen.clone();
        Arc::new(Self { seen, ..*self })
    }
}

impl extensions::Extension for Hooked {
    fn resolve<'a>(
        &'a self,
        ctx: &'a extensions::ExtensionContext<'_>,
        info: extensions::ResolveInfo<'a>,
        next: extensions::NextResolve<'a>,
    ) -> BoxFuture<'a, ServerResult<Option<Value>>> {
        Box::pin(async move {
            let path = info.path_node.to_string();
            let value = next.run(ctx, info).await;
            let text = value.as_ref().map(|it| it.as_ref().map(Value::to_string));
            let text = text.ok().flatten().unwrap_or_default();
            let hooked = path.ends_with("node") || path.ends_with(".1");
            self.seen.lock().unwrap().push(format!("{path} {text}"));
            if hooked { self.hook.on(value) } else { value }
        })
    }
}

fn hooked(hook: Hook, query: &str) -> (Run, Arc<Mutex<Vec<String>>>) {
    let (gates, seen) = (Gates::default(), Arc::<Mutex<Vec<String>>>::default());
    let schema = Schema::build(Query(gates.clone()), EmptyMutation, EmptySubscription)
        .extension(Hooked {
            seen: seen.clone(),
            hook,
        })
        .finish()
        .unwrap();
    (
        Run::new(
            &gates,
            schema.execute_stream(Request::new(query).accept_parts()),
        ),
        seen,
    )
}

/// Extensions have the value of a field as soon as it is there, and those of its parts
/// when these are.
#[test]
fn extensions_see_what_is_there() {
    let (mut run, seen) = hooked(Hook::Passes, "{ node(id: 1) { id ... @defer { slow } } }");
    run.sends(
        r#"{"data":{"node":{"id":1}},"pending":[{"id":"0","path":["node"]}],"hasNext":true}"#,
    );
    run.waits();
    assert_eq!(*seen.lock().unwrap(), ["node.id 1", "node {id: 1}"]);
    run.gates.open("slow1");
    run.sends(
        r#"{"incremental":[{"id":"0","data":{"slow":"slow1"}}],"completed":[{"id":"0"}],"hasNext":false}"#,
    );
    run.ends();
    assert_eq!(seen.lock().unwrap()[2..], [r#"node.slow "slow1""#]);
}

/// What they make of the value is what counts: there are parts of an object only.
#[test]
fn extensions_that_give_another_value() {
    let query = "{ node(id: 1) { id ... @defer { slow } } }";
    let error = r#"{"errors":[{"message":"hook","path":["node"]}],"data":{"node":null}}"#;
    let cases = [
        (Hook::Fails, error),
        (Hook::Hides, r#"{"data":{"node":null}}"#),
    ];
    for (hook, expected) in cases {
        let (mut run, _) = hooked(hook, query);
        assert_eq!(run.next().unwrap(), expected);
        run.ends();
        assert!(run.gates.calls().is_empty());
    }
}

#[test]
fn extensions_and_the_items_of_a_list() {
    let query = "{ maybes(count: 2) { id ... @defer { slow } } }";
    let (mut run, seen) = hooked(Hook::Passes, query);
    run.sends(
        r#"{"data":{"maybes":[{"id":1},{"id":2}]},"pending":[{"id":"0","path":["maybes",0]},{"id":"1","path":["maybes",1]}],"hasNext":true}"#,
    );
    run.waits();
    let seen = seen.lock().unwrap().clone();
    assert!(seen.contains(&"maybes.1 {id: 2}".to_owned()));
    assert!(seen.contains(&"maybes [{id: 1}, {id: 2}]".to_owned()));
    run.gates.open("slow1");
    run.gates.open("slow2");
    run.sends(
        r#"{"incremental":[{"id":"0","data":{"slow":"slow1"}},{"id":"1","data":{"slow":"slow2"}}],"completed":[{"id":"0"},{"id":"1"}],"hasNext":false}"#,
    );
    run.ends();

    let (mut run, _) = hooked(Hook::Hides, query);
    run.sends(
        r#"{"data":{"maybes":[{"id":1},null]},"pending":[{"id":"0","path":["maybes",0]}],"hasNext":true}"#,
    );
    run.gates.open("slow1");
    run.sends(
        r#"{"incremental":[{"id":"0","data":{"slow":"slow1"}}],"completed":[{"id":"0"}],"hasNext":false}"#,
    );
    run.ends();
    assert_eq!(run.gates.calls(), ["slow1"]);
}

struct Applies(Hook);

impl CustomDirective for Applies {
    fn resolve_field<'a>(
        &'a self,
        _ctx: &'a Context<'_>,
        resolve: extensions::ResolveFut<'a>,
    ) -> BoxFuture<'a, ServerResult<Option<Value>>> {
        Box::pin(async move { self.0.on(resolve.await) })
    }
}

#[Directive(location = "Field")]
fn applies(fails: bool) -> impl CustomDirective {
    Applies(if fails { Hook::Fails } else { Hook::Passes })
}

#[test]
fn directives_of_the_schema() {
    let of = |query: &str| {
        let gates = Gates::default();
        let schema = Schema::build(Query(gates.clone()), EmptyMutation, EmptySubscription)
            .directive(applies)
            .finish()
            .unwrap();
        Run::new(
            &gates,
            schema.execute_stream(Request::new(query).accept_parts()),
        )
    };
    let mut run = of("{ node(id: 1) @applies(fails: false) { id ... @defer { slow } } }");
    run.sends(
        r#"{"data":{"node":{"id":1}},"pending":[{"id":"0","path":["node"]}],"hasNext":true}"#,
    );
    run.waits();
    run.gates.open("slow1");
    run.sends(
        r#"{"incremental":[{"id":"0","data":{"slow":"slow1"}}],"completed":[{"id":"0"}],"hasNext":false}"#,
    );
    run.ends();

    let mut run = of("{ node(id: 1) @applies(fails: true) { id ... @defer { slow } } }");
    let error = run.next().unwrap();
    assert!(error.starts_with(r#"{"errors":[{"message":"hook""#));
    assert!(error.contains(r#""data":{"node":null}"#));
    assert!(!error.contains("pending"));
    run.ends();
    assert!(run.gates.calls().is_empty());
}

/// The answer to the same question is kept, but not one with some of it missing.
#[test]
fn introspection_in_parts() {
    let schema = schema();
    let query = r#"{ __schema { queryType { name ... @defer { kind } } } }"#;
    for _ in 0..2 {
        let all: Vec<_> = now(schema
            .execute_stream(Request::new(query).accept_parts())
            .collect());
        assert_eq!(
            all.iter().map(text).collect::<Vec<_>>(),
            [
                r#"{"data":{"__schema":{"queryType":{"name":"Query"}}},"pending":[{"id":"0","path":["__schema","queryType"]}],"hasNext":true}"#,
                r#"{"incremental":[{"id":"0","data":{"kind":"OBJECT"}}],"completed":[{"id":"0"}],"hasNext":false}"#,
            ]
        );
        assert_eq!(
            text(&now(schema.execute(query))),
            r#"{"data":{"__schema":{"queryType":{"name":"Query","kind":"OBJECT"}}}}"#
        );
    }
}

#[test]
fn entities_with_parts() {
    #[derive(SimpleObject)]
    #[graphql(complex)]
    struct Film {
        id: i32,
        #[graphql(skip)]
        gates: Gates,
    }

    #[ComplexObject]
    impl Film {
        async fn slow(&self) -> String {
            self.gates.clone().pass(format!("slow{}", self.id)).await
        }
    }

    struct Films(Gates);

    #[Object]
    impl Films {
        async fn count(&self) -> i32 {
            2
        }
        #[graphql(entity)]
        async fn film(&self, id: i32) -> Film {
            let gates = self.0.clone();
            Film { id, gates }
        }
    }

    for directive in ["", "@stream"] {
        let gates = Gates::default();
        let schema = Schema::build(Films(gates.clone()), EmptyMutation, EmptySubscription)
            .enable_federation()
            .finish()
            .unwrap();
        let query = format!(
            r#"{{ _entities(representations: [{{__typename: "Film", id: 1}}, {{__typename: "Film", id: 2}}]) {directive} {{ ... on Film {{ id ... @defer {{ slow }} }} }} }}"#
        );
        let mut run = Run::new(
            &gates,
            schema.execute_stream(Request::new(query).accept_parts()),
        );
        run.sends(
            r#"{"data":{"_entities":[{"id":1},{"id":2}]},"pending":[{"id":"0","path":["_entities",0]},{"id":"1","path":["_entities",1]}],"hasNext":true}"#,
        );
        run.waits();
        run.gates.open("slow2");
        run.sends(
            r#"{"incremental":[{"id":"1","data":{"slow":"slow2"}}],"completed":[{"id":"1"}],"hasNext":true}"#,
        );
        run.waits();
        run.gates.open("slow1");
        run.sends(
            r#"{"incremental":[{"id":"0","data":{"slow":"slow1"}}],"completed":[{"id":"0"}],"hasNext":false}"#,
        );
        run.ends();
    }
}

#[tokio::test]
async fn a_label_has_a_length() {
    let of = |len: usize, mode| {
        let label = "l".repeat(len);
        let query = format!("{{ ... @defer(label: \"{label}\") {{ nodes(count: 1) {{ id }} }} }}");
        Request::new(query).limit_mode(mode)
    };
    let modes = [ValidationMode::Strict, ValidationMode::Fast];
    let limits = [(None, 1_024), (Some(4), 4)];
    for (validation, (max_bytes, longest)) in modes
        .into_iter()
        .flat_map(|mode| limits.map(|limit| (mode, limit)))
    {
        let gates = Gates::default();
        let mut schema = Schema::build(Query(gates), EmptyMutation, EmptySubscription);
        if let Some(max_bytes) = max_bytes {
            schema = schema.limit_label_bytes(max_bytes);
        }
        let schema = schema.validation_mode(validation).finish().unwrap();
        let strict = schema.execute(of(longest, LimitMode::Strict)).await;
        assert!(strict.is_ok(), "{:?}", strict.errors);
        for (mode, is_ok) in [(LimitMode::Strict, false), (LimitMode::SafeMax, true)] {
            let response = schema.execute(of(longest + 1, mode)).await;
            assert_eq!(response.is_ok(), is_ok, "{max_bytes:?} {mode:?}");
            for error in response.errors {
                assert_eq!(error.code, Some(ErrorCode::BadUserInput));
                assert_eq!(error.message, "The label is too long.");
            }
        }
    }
}
