// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! How many instructions a request takes, which is the same every time, also on a
//! machine that has other work.
//!
//! ```sh
//! cargo bench --bench instructions
//! cargo bench --bench instructions --features dataloader # and a `DataLoader`
//! cargo bench --bench instructions --features dynamic-schema # and dynamic schemas, one of
//!                                                            # them of 3,200 types
//! ```
//!
//! `cargo xtask run-bench` runs it for a default build and for one with
//! `codegen-units = 1`. Report both: LLVM inlines other functions in each, and a
//! change that helps one can cost as much in the other.
//!
//! With the name of a case, that one runs over and over, for a profiler.

#[path = "../tests/support/instructions.rs"]
mod instructions;
#[cfg(feature = "dynamic-schema")]
#[path = "../tests/support/shape.rs"]
mod shape;
#[allow(dead_code)]
#[path = "static_schema.rs"]
mod star_wars;

use std::{
    cell::Cell,
    future::ready,
    hint::black_box,
    pin::pin,
    task::{Context as TaskContext, Poll, Waker},
    time::{Duration, Instant},
};

use futures_util::{
    FutureExt, Stream, StreamExt,
    future::BoxFuture,
    stream,
    task::{FutureObj, Spawn, SpawnError},
};
use graphql_turbo::{
    connection::{Connection, Edge},
    http::{
        AcceptedWebSocket, RequestHead, WebSocketConnection, WebSocketOptions, WsClosed, WsFrame,
        WsMessage, WsTransport,
    },
    runtime::{Runtime, Timer},
    *,
};

/// A row that is there already, with fields of the usual types.
#[derive(SimpleObject, Clone)]
struct Held {
    a: i32,
    b: String,
    c: bool,
    d: f64,
    e: Option<i32>,
    f: String,
    g: i64,
    h: Option<String>,
    i: u32,
    j: String,
}

/// The same with a resolver for each field.
struct Called(Held);

/// The same with resolvers that wait.
struct Later(Held);

macro_rules! resolvers {
    ($object:ident { $($wait:tt)* }) => {
        #[Object]
        impl $object {
            async fn a(&self) -> i32 { $($wait)* self.0.a }
            async fn b(&self) -> &str { $($wait)* &self.0.b }
            async fn c(&self) -> bool { $($wait)* self.0.c }
            async fn d(&self) -> f64 { $($wait)* self.0.d }
            async fn e(&self) -> Option<i32> { $($wait)* self.0.e }
            async fn f(&self) -> &String { $($wait)* &self.0.f }
            async fn g(&self) -> i64 { $($wait)* self.0.g }
            async fn h(&self) -> &Option<String> { $($wait)* &self.0.h }
            async fn i(&self) -> u32 { $($wait)* self.0.i }
            async fn j(&self) -> &str { $($wait)* &self.0.j }
        }
    };
}
resolvers!(Called {});
resolvers!(Later { ready(()).await; });

#[derive(Enum, Clone, Copy, PartialEq, Eq)]
enum Kind {
    New,
    Open,
    Waiting,
    Done,
}

/// A row that a client sends.
#[derive(InputObject)]
struct Sent {
    a: i32,
    #[graphql(validator(max_length = 100))]
    b: String,
    c: bool,
    d: f64,
    e: Option<i32>,
    #[graphql(default)]
    f: String,
    g: Vec<i64>,
    h: Option<String>,
    kind: Kind,
    other: Option<Kind>,
}

/// Types with more fields than the library has at once in a tuple, and one with as many.
macro_rules! wide {
    ($held:ident, $sent:ident: $($field:ident)*) => {
        #[derive(SimpleObject, Clone, Default)]
        struct $held { $($field: i32,)* }

        #[derive(InputObject)]
        struct $sent { $($field: i32,)* }

        impl $held {
            const FIELDS: &[&str] = &[$(stringify!($field)),*];
        }
    };
}
wide!(Wide16, WideSent16:
    f1 f2 f3 f4 f5 f6 f7 f8 f9 f10 f11 f12 f13 f14 f15 f16
);
wide!(Wide33, WideSent33:
    f1 f2 f3 f4 f5 f6 f7 f8 f9 f10 f11 f12 f13 f14 f15 f16 f17 f18 f19 f20 f21 f22
    f23 f24 f25 f26 f27 f28 f29 f30 f31 f32 f33
);
wide!(Wide57, WideSent57:
    f1 f2 f3 f4 f5 f6 f7 f8 f9 f10 f11 f12 f13 f14 f15 f16 f17 f18 f19 f20 f21 f22
    f23 f24 f25 f26 f27 f28 f29 f30 f31 f32 f33 f34 f35 f36 f37 f38 f39 f40 f41 f42
    f43 f44 f45 f46 f47 f48 f49 f50 f51 f52 f53 f54 f55 f56 f57
);

struct Wide {
    of16: Vec<Wide16>,
    of33: Vec<Wide33>,
    of57: Vec<Wide57>,
}

#[Object]
impl Wide {
    async fn of16(&self) -> &Vec<Wide16> {
        &self.of16
    }

    async fn of33(&self) -> &Vec<Wide33> {
        &self.of33
    }

    async fn of57(&self) -> &Vec<Wide57> {
        &self.of57
    }

    async fn sent16(&self, rows: Vec<WideSent16>) -> usize {
        black_box(rows).len()
    }

    async fn sent33(&self, rows: Vec<WideSent33>) -> usize {
        black_box(rows).len()
    }

    async fn sent57(&self, rows: Vec<WideSent57>) -> usize {
        black_box(rows).len()
    }
}

/// A row of long integers, as ids, times and counters are. The last three are negative.
#[derive(SimpleObject, Clone)]
struct Long16 {
    id: i64,
    account: u64,
    owner: i64,
    parent: u64,
    trace: u64,
    created: i64,
    updated: i64,
    seen: i64,
    created_ms: i64,
    updated_ms: i64,
    views: u32,
    bytes: u64,
    hits: i32,
    balance: i64,
    change: i32,
    offset: i64,
}

/// Lists of 1,000 integers whose lengths cannot be foreseen.
struct Long {
    rows: Vec<Long16>,
    ints: Vec<i32>,
    any: Vec<i64>,
    signed: Vec<i32>,
}

#[Object]
impl Long {
    async fn rows(&self) -> &Vec<Long16> {
        &self.rows
    }

    /// Of 5 to 10 digits.
    async fn ints(&self) -> &Vec<i32> {
        &self.ints
    }

    /// Of 1 to 19 digits.
    async fn any(&self) -> &Vec<i64> {
        &self.any
    }

    /// Of 1 to 10 digits, half of them negative.
    async fn signed(&self) -> &Vec<i32> {
        &self.signed
    }
}

/// What comes in pages, and what comes one after the other.
struct Pages(Held);

#[Object]
impl Pages {
    /// 50 edges.
    async fn page(&self) -> Connection<i32, Held> {
        let mut page = Connection::new(false, true);
        let edges = (0..50).map(|cursor| Edge::new(cursor, self.0.clone()));
        page.edges.extend(edges);
        page
    }
}

struct Events(Held);

#[Subscription]
impl Events {
    /// 100 events.
    async fn held(&self) -> impl Stream<Item = Held> + use<> {
        stream::iter(vec![self.0.clone(); 100])
    }
}

/// Rows with one field.
#[derive(SimpleObject, Clone)]
struct Row {
    text: String,
    texts: Vec<String>,
    numbers: Vec<i32>,
}

/// A resolver that returns an object.
struct Nesting(Held);

#[Object]
impl Nesting {
    async fn child(&self) -> &Held {
        &self.0
    }
}

/// Resolvers that return an object whose type registers itself in code, for a
/// reason each.
#[derive(SimpleObject)]
#[graphql(complex)]
struct Shapes {
    id: i32,
    #[graphql(skip)]
    held: Held,
}

#[derive(SimpleObject)]
#[graphql(concrete(name = "HeldGeneric", params(Held)))]
struct Generic<T: OutputType> {
    value: T,
}

#[derive(MergedObject)]
struct Merged(Held, Text);

#[derive(SimpleObject)]
struct Text {
    text: String,
}

#[derive(Union)]
enum Inner {
    Held(Held),
    Text(Text),
}

#[derive(Union)]
enum Flattened {
    #[graphql(flatten)]
    Inner(Inner),
    Row(Row),
}

// The complexity is why the fields are not in a table.
#[ComplexObject]
impl Shapes {
    #[graphql(complexity = 1)]
    async fn plain(&self) -> Held {
        self.held.clone()
    }

    async fn generic(&self) -> Generic<Held> {
        Generic {
            value: self.held.clone(),
        }
    }

    async fn merged(&self) -> Merged {
        let text = self.held.b.clone();
        Merged(self.held.clone(), Text { text })
    }

    async fn flattened(&self) -> Flattened {
        let text = &self.held.b;
        match self.id % 3 {
            0 => Flattened::Inner(Inner::Held(self.held.clone())),
            1 => Flattened::Inner(Inner::Text(Text { text: text.clone() })),
            _ => Flattened::Row(Row {
                text: text.clone(),
                texts: Vec::new(),
                numbers: Vec::new(),
            }),
        }
    }
}

/// Resolvers with an argument.
struct Arguments;

#[Object]
impl Arguments {
    async fn none(&self) -> i32 {
        7
    }

    async fn int(&self, value: i32) -> i32 {
        value
    }

    async fn borrowed(&self, value: &str) -> usize {
        value.len()
    }

    async fn boolean(&self, value: bool) -> bool {
        value
    }

    async fn id(&self, value: ID) -> bool {
        value.is_empty()
    }

    async fn text(&self, value: String) -> bool {
        value.is_empty()
    }
}

struct Asked;

#[Object]
impl Asked {
    async fn arguments(&self) -> [Arguments; 100] {
        [const { Arguments }; 100]
    }
}

/// 100 objects that each load a value, for 10 different keys.
#[cfg(feature = "dataloader")]
mod loads {
    use std::{
        convert::Infallible,
        pin::pin,
        sync::{Arc, Mutex},
        task::{Context as Task, Poll, Waker},
        time::Duration,
    };

    use futures_util::{
        future::BoxFuture,
        task::{FutureObj, Spawn, SpawnError},
    };
    use graphql_turbo::{
        dataloader::{CacheFactory, DataLoader, HashMapCache, Loader, NoCache},
        runtime::Timer,
        *,
    };

    /// Runs tasks when the request waits, and lets no time pass.
    #[derive(Clone, Default)]
    pub struct Here(Arc<Mutex<Vec<FutureObj<'static, ()>>>>);

    impl Spawn for Here {
        fn spawn_obj(&self, task: FutureObj<'static, ()>) -> Result<(), SpawnError> {
            self.0.lock().unwrap().push(task);
            Ok(())
        }
    }

    impl Timer for Here {
        fn delay(&self, _: Duration) -> BoxFuture<'static, ()> {
            Box::pin(std::future::ready(()))
        }
    }

    impl Here {
        pub fn run<T>(&self, request: impl Future<Output = T>) -> T {
            let mut request = pin!(request);
            let mut cx = Task::from_waker(Waker::noop());
            loop {
                if let Poll::Ready(result) = request.as_mut().poll(&mut cx) {
                    return result;
                }
                let task = self.0.lock().unwrap().pop();
                if let Some(mut task) = task {
                    assert!(pin!(&mut task).poll(&mut cx).is_ready());
                }
            }
        }
    }

    pub struct Names;

    impl Loader<i32> for Names {
        type Value = Arc<str>;
        type Error = Infallible;

        async fn load(&self, keys: &[i32]) -> Result<Vec<Option<Arc<str>>>, Infallible> {
            assert!(keys.len() % 10 == 0);
            Ok(keys.iter().map(|_| Some("a name".into())).collect())
        }
    }

    impl Loader<i64> for Names {
        type Value = i64;
        type Error = Infallible;

        async fn load(&self, keys: &[i64]) -> Result<Vec<Option<i64>>, Infallible> {
            assert_eq!(keys.len(), 10);
            Ok(keys.iter().map(|key| Some(key * 1000)).collect())
        }
    }

    /// Who waits for a turn, and how many had one.
    struct Turns {
        done: usize,
        waiting: Vec<Option<Waker>>,
    }

    static TURNS: Mutex<Turns> = Mutex::new(Turns {
        done: 0,
        waiting: Vec::new(),
    });

    /// Gives a turn to one after the other.
    fn run_turns<T>(request: impl Future<Output = T>) -> T {
        let mut request = pin!(request);
        let mut cx = Task::from_waker(Waker::noop());
        TURNS.lock().unwrap().done = 0;
        loop {
            if let Poll::Ready(result) = request.as_mut().poll(&mut cx) {
                return result;
            }
            let next = {
                let mut turns = TURNS.lock().unwrap();
                turns.done += 1;
                let at = turns.done - 1;
                turns.waiting[at].take()
            };
            next.unwrap().wake();
        }
    }

    pub struct Loading(i32);

    #[Object]
    impl Loading {
        /// Waits as long, and loads nothing.
        async fn waits(&self) -> Result<Option<Arc<str>>> {
            let mut waited = false;
            let wait = std::future::poll_fn(|cx| {
                cx.waker().wake_by_ref();
                let done = std::mem::replace(&mut waited, true);
                if done { Poll::Ready(()) } else { Poll::Pending }
            });
            wait.await;
            Ok(None)
        }

        /// Waits until as many others are done as there are before it.
        async fn turn(&self) -> i32 {
            let at = self.0 as usize;
            std::future::poll_fn(|cx| {
                let mut turns = TURNS.lock().unwrap();
                if turns.done > at {
                    return Poll::Ready(());
                }
                if turns.waiting.len() <= at {
                    turns.waiting.resize(at + 1, None);
                }
                turns.waiting[at] = Some(cx.waker().clone());
                Poll::Pending
            })
            .await;
            self.0
        }

        async fn name(&self, ctx: &Context<'_>) -> Result<Option<Arc<str>>> {
            let names = ctx.data_unchecked::<DataLoader<Names>>();
            Ok(names.load_one(self.0 % 10).await?)
        }

        /// 100 keys.
        async fn own(&self, ctx: &Context<'_>) -> Result<Option<Arc<str>>> {
            let names = ctx.data_unchecked::<DataLoader<Names>>();
            Ok(names.load_one(self.0).await?)
        }

        /// A load of 100 keys, in one call.
        async fn many(&self, ctx: &Context<'_>) -> Result<usize> {
            let names = ctx.data_unchecked::<DataLoader<Names>>();
            Ok(names.load_many(0..100_i32).await?.len())
        }

        async fn each(&self, ctx: &Context<'_>) -> Result<usize> {
            let names = ctx.data_unchecked::<DataLoader<Names>>();
            Ok(names.load_each((0..100_i32).map(Some)).await?.len())
        }

        async fn size(&self, ctx: &Context<'_>) -> Result<Option<i64>> {
            let names = ctx.data_unchecked::<DataLoader<Names>>();
            Ok(names.load_one(i64::from(self.0) % 10).await?)
        }

        async fn kept(&self, ctx: &Context<'_>) -> Result<Option<Arc<str>>> {
            let names = ctx.data_unchecked::<DataLoader<Names, HashMapCache>>();
            Ok(names.load_one(self.0 % 10).await?)
        }
    }

    pub struct Objects;

    #[Object]
    impl Objects {
        async fn one(&self) -> Loading {
            Loading(0)
        }

        async fn objects(&self) -> Vec<Loading> {
            (0..100).map(Loading).collect()
        }
    }

    pub fn loader<C: CacheFactory>(here: &Here, cache: C) -> DataLoader<Names, C> {
        DataLoader::with_cache(Names, here.clone(), here.clone(), cache)
    }

    pub fn cases() {
        let here = Here::default();
        let schema = Schema::build(Objects, EmptyMutation, EmptySubscription)
            .document_cache(super::cache())
            .data(loader(&here, NoCache))
            .data(loader(&here, HashMapCache::default()))
            .finish()
            .unwrap();
        let delayed = Schema::build(Objects, EmptyMutation, EmptySubscription)
            .document_cache(super::cache())
            .data(loader(&here, NoCache).delay(Duration::from_millis(1)))
            .finish()
            .unwrap();
        let run_with = |schema: &Schema<_, _, _>, query: &str| {
            let response = here.run(schema.execute(query));
            assert!(response.is_ok(), "{:?}", response.errors);
        };
        let run = |query: &str| run_with(&schema, query);
        super::measure("load-none", 1000, || run("{ objects { waits } }"));
        super::measure("load-turns", 200, || {
            assert!(run_turns(schema.execute("{ objects { turn } }")).is_ok());
        });
        super::measure("load", 1000, || run("{ objects { name } }"));
        super::measure("load-delayed", 1000, || {
            run_with(&delayed, "{ objects { name } }");
        });
        super::measure("load-own", 1000, || run("{ objects { own } }"));
        super::measure("load-many", 1000, || run("{ one { many } }"));
        super::measure("load-each", 1000, || run("{ one { each } }"));
        super::measure("load-two", 1000, || run("{ objects { name size } }"));
        let kept = schema.data::<DataLoader<Names, HashMapCache>>().unwrap();
        super::measure("load-miss", 1000, || {
            kept.clear::<i32>();
            run("{ objects { kept } }");
        });
        super::measure("load-hit", 1000, || run("{ objects { kept } }"));
    }
}

/// What a subscription costs, and what each message of it does.
struct Messages;

#[Subscription]
impl Messages {
    async fn numbers(&self, count: i32) -> impl Stream<Item = i32> {
        stream::iter(0..count)
    }

    async fn rows(&self, count: i32) -> impl Stream<Item = Row> {
        stream::iter(0..count).map(|_| Row {
            text: "hello world".to_owned(),
            texts: Vec::new(),
            numbers: Vec::new(),
        })
    }
}

struct Lists {
    rows: Vec<Row>,
    held: Vec<Held>,
    nested: Vec<Nesting>,
    shapes: Vec<Shapes>,
    arguments: Vec<Arguments>,
    numbers: Vec<i32>,
    strings: Vec<String>,
    called: Vec<Called>,
    later: Vec<Later>,
}

#[Object]
impl Lists {
    async fn held(&self) -> &Vec<Held> {
        &self.held
    }

    async fn rows(&self) -> &Vec<Row> {
        &self.rows
    }

    async fn nested(&self) -> &Vec<Nesting> {
        &self.nested
    }

    async fn shapes(&self) -> &Vec<Shapes> {
        &self.shapes
    }

    async fn arguments(&self) -> &Vec<Arguments> {
        &self.arguments
    }

    async fn numbers(&self) -> &Vec<i32> {
        &self.numbers
    }

    async fn strings(&self) -> &Vec<String> {
        &self.strings
    }

    async fn called(&self) -> &Vec<Called> {
        &self.called
    }

    async fn later(&self) -> &Vec<Later> {
        &self.later
    }

    async fn sent(&self, rows: Vec<Sent>) -> usize {
        black_box(rows).len()
    }
}

/// Requests to a dynamic schema, with the rows and values of the static ones.
#[cfg(feature = "dynamic-schema")]
mod named {
    use std::{future::ready, hint::black_box};

    use futures_util::{FutureExt, StreamExt, stream};
    use graphql_turbo::{ScalarType, Value, dynamic::*};

    use super::Held;

    /// What the fields of a row give.
    const LEAVES: [(&str, fn(&Held) -> Value); 5] = [
        ("a", |row| Value::from(row.a)),
        ("b", |row| Value::from(row.b.as_str())),
        ("c", |row| Value::from(row.c)),
        ("d", |row| ScalarType::to_value(&row.d)),
        ("e", |row| Value::from(row.e)),
    ];

    fn type_of(field: &str) -> TypeRef {
        match field {
            "a" => TypeRef::named_nn(TypeRef::INT),
            "b" => TypeRef::named_nn(TypeRef::STRING),
            "c" => TypeRef::named_nn(TypeRef::BOOLEAN),
            "d" => TypeRef::named_nn(TypeRef::FLOAT),
            _ => TypeRef::named(TypeRef::INT),
        }
    }

    /// Rows whose values are there at once.
    fn held() -> Object {
        LEAVES
            .into_iter()
            .fold(Object::new("Held"), |it, (name, leaf)| {
                it.field(Field::new(name, type_of(name), move |ctx| {
                    let row = ctx.parent_value.downcast_ref::<Held>();
                    FieldFuture::from_value(row.map(leaf))
                }))
            })
    }

    /// The same with a future for each field.
    fn called() -> Object {
        LEAVES
            .into_iter()
            .fold(Object::new("Called"), |it, (name, leaf)| {
                it.field(Field::new(name, type_of(name), move |ctx| {
                    FieldFuture::new(async move {
                        let row = ctx.parent_value.try_downcast_ref::<Held>()?;
                        Ok(Some(leaf(row)))
                    })
                }))
            })
    }

    /// Resolvers that return an object.
    fn nesting() -> Object {
        let held = TypeRef::named_nn("Held");
        Object::new("Nesting").field(Field::new("child", held, |ctx| {
            let row = ctx.parent_value.downcast_ref::<Held>();
            FieldFuture::Value(row.map(|row| FieldValue::borrowed_any(row)))
        }))
    }

    /// Resolvers with an argument.
    fn arguments() -> Object {
        let int = TypeRef::named_nn(TypeRef::INT);
        let text = TypeRef::named_nn(TypeRef::STRING);
        let boolean = TypeRef::named_nn(TypeRef::BOOLEAN);
        Object::new("Arguments")
            .field(
                Field::new("int", int.clone(), |ctx| {
                    FieldFuture::new(ready(
                        ctx.args
                            .try_get("value")
                            .and_then(|value| value.i64())
                            .map(|value| Some(Value::from(value))),
                    ))
                })
                .argument(InputValue::new("value", int.clone())),
            )
            .field(
                Field::new("text", boolean, |ctx| {
                    FieldFuture::new(ready(
                        ctx.args
                            .try_get("value")
                            .and_then(|value| Ok(Some(Value::from(value.string()?.is_empty())))),
                    ))
                })
                .argument(InputValue::new("value", text)),
            )
            .field(
                Field::new("sent", int, |ctx| {
                    FieldFuture::new(ready(ctx.args.try_get("row").and_then(|row| {
                        let row = black_box(row.object()?);
                        Ok(Some(Value::from(row.try_get("a")?.i64()?)))
                    })))
                })
                .argument(InputValue::new("row", TypeRef::named_nn("Sent"))),
            )
    }

    fn sent() -> InputObject {
        LEAVES
            .into_iter()
            .fold(InputObject::new("Sent"), |it, (name, _)| {
                it.field(InputValue::new(name, type_of(name)))
            })
    }

    pub fn cases(row: &Held) {
        let rows = |name: &str, of: &str| {
            Field::new(name, TypeRef::named_nn_list_nn(of), move |ctx| {
                let rows = ctx.data_unchecked::<Vec<Held>>().iter();
                let rows = rows.map(|row| FieldValue::borrowed_any(row));
                FieldFuture::Value(Some(FieldValue::list(rows)))
            })
        };
        let query = Object::new("Query")
            .field(rows("held", "Held"))
            .field(rows("called", "Called"))
            .field(rows("nested", "Nesting"))
            .field(rows("arguments", "Arguments"));
        // 100 events.
        let events = SubscriptionField::new("held", TypeRef::named_nn("Held"), |ctx| {
            SubscriptionFieldFuture::new(async move {
                let rows = ctx.data::<Vec<Held>>()?.iter();
                Ok(stream::iter(
                    rows.map(|row| Ok(FieldValue::borrowed_any(row))),
                ))
            })
        });
        let builder = Schema::build("Query", None, Some("Events"));
        let schema = [held(), called(), nesting(), arguments(), query]
            .into_iter()
            .fold(builder, SchemaBuilder::register)
            .register(sent())
            .register(Subscription::new("Events").field(events))
            .data(vec![row.clone(); 100])
            .document_cache(super::cache())
            .finish()
            .unwrap();
        for (name, query) in [
            ("dyn-held", "{ held { a b c d e } }"),
            ("dyn-called", "{ called { a b c d e } }"),
            ("dyn-nested", "{ nested { child { a b c d e } } }"),
            (
                "dyn-args",
                r#"{ arguments {
                    int(value: 7)
                    text(value: "7")
                    sent(row: { a: 1, b: "hello world", c: true, d: 1.5, e: 7 })
                } }"#,
            ),
        ] {
            super::measure(name, 1000, || {
                let response = schema.execute(query).now_or_never().unwrap();
                assert!(response.is_ok(), "{:?}", response.errors);
            });
        }
        super::measure("dyn-events", 1000, || {
            let events = schema.execute_stream("subscription { held { a b c } }");
            let events = events.filter(|event| ready(event.is_ok())).count();
            assert_eq!(events.now_or_never(), Some(100));
        });
    }
}

/// The making of a schema that is as large and as mixed as that of a large application,
/// see `shape`, and of its SDL, which takes about 1.3 MB. One of twice the size shows
/// whether anything takes more time for each type then.
#[cfg(feature = "dynamic-schema")]
mod large {
    use std::hint::black_box;

    use graphql_turbo::{Name, Result, Value, dynamic::*, value};

    use super::shape::{
        self, DefaultValue, Input, Named, Of, Scalar as ScalarShape, Shape, Type, Wrap,
    };

    /// A field, an argument, an input field or a value of an enum, with all its texts. They
    /// are made before anything is counted: a program has them in it, or reads them.
    struct Row {
        name: String,
        description: Option<String>,
        deprecation: Option<String>,
        /// The name of its type, and what is around that. An enum's value has none.
        ty: (String, Wrap),
        default: Option<Value>,
        arguments: Vec<Row>,
    }

    struct Table {
        name: String,
        description: String,
        one_of: bool,
        rows: Vec<Row>,
    }

    struct Texts {
        objects: Vec<Table>,
        unions: Vec<Table>,
        inputs: Vec<Table>,
        enums: Vec<Table>,
        query: Table,
        mutation: Table,
        subscription: Table,
    }

    /// The name of a field or an argument.
    fn camel(named: &Named) -> String {
        let name = named.pascal();
        name[..1].to_lowercase() + &name[1..]
    }

    /// The name of a value of an enum.
    fn upper(named: &Named) -> String {
        named.snake().to_uppercase()
    }

    fn name_of(shape: &Shape, of: Of) -> String {
        match of {
            Of::Scalar(scalar) => match scalar {
                ScalarShape::Id => TypeRef::ID,
                ScalarShape::String => TypeRef::STRING,
                ScalarShape::Int => TypeRef::INT,
                ScalarShape::Float => TypeRef::FLOAT,
                ScalarShape::Boolean => TypeRef::BOOLEAN,
                ScalarShape::Long => "Long",
                ScalarShape::DateTime => "DateTime",
                ScalarShape::Date => "Date",
                ScalarShape::Json => "JSON",
            }
            .to_owned(),
            Of::Enum(at) => shape.enums[at].named.pascal(),
            Of::Object(at) => shape.objects[at].named.pascal(),
            Of::Union(at) => shape.unions[at].0.pascal(),
            Of::Input(at) => shape.inputs[at].named.pascal(),
        }
    }

    fn row(named: &Named, name: String, ty: (String, Wrap)) -> Row {
        Row {
            name,
            description: named.description.clone(),
            deprecation: named.deprecation.clone(),
            ty,
            default: None,
            arguments: Vec::new(),
        }
    }

    fn typed(shape: &Shape, named: &Named, ty: Type) -> Row {
        row(named, camel(named), (name_of(shape, ty.of), ty.wrap))
    }

    fn input_row(shape: &Shape, input: &Input) -> Row {
        let default = input.default.map(|default| match default {
            DefaultValue::Empty => value!([]),
            DefaultValue::False => value!(false),
            DefaultValue::Text => value!("amber"),
            DefaultValue::Number => value!(25),
            DefaultValue::First => match input.ty.of {
                Of::Enum(at) => Value::Enum(Name::new(upper(&shape.enums[at].values[0]))),
                _ => Value::Null,
            },
        });
        Row {
            default,
            ..typed(shape, &input.named, input.ty)
        }
    }

    fn table(named: &Named, rows: Vec<Row>) -> Table {
        Table {
            name: named.pascal(),
            description: named.description.clone().unwrap_or_default(),
            one_of: false,
            rows,
        }
    }

    fn field_rows(shape: &Shape, fields: &[shape::Field]) -> Vec<Row> {
        let row = |it: &shape::Field| Row {
            arguments: it.arguments.iter().map(|it| input_row(shape, it)).collect(),
            ..typed(shape, &it.named, it.ty)
        };
        fields.iter().map(row).collect()
    }

    fn root(shape: &Shape, name: &str, fields: &[shape::Field]) -> Table {
        Table {
            name: name.to_owned(),
            description: String::new(),
            one_of: false,
            rows: field_rows(shape, fields),
        }
    }

    fn texts(shape: &Shape) -> Texts {
        let objects = shape.objects.iter();
        let unions = shape.unions.iter();
        let inputs = shape.inputs.iter();
        let enums = shape.enums.iter();
        Texts {
            objects: objects
                .map(|it| table(&it.named, field_rows(shape, &it.fields)))
                .collect(),
            unions: unions
                .map(|(named, members)| {
                    let members = members.iter().map(|at| {
                        let member = &shape.objects[*at].named;
                        row(member, member.pascal(), (String::new(), Wrap::Nullable))
                    });
                    table(named, members.collect())
                })
                .collect(),
            inputs: inputs
                .map(|it| Table {
                    one_of: it.one_of,
                    ..table(
                        &it.named,
                        it.fields.iter().map(|it| input_row(shape, it)).collect(),
                    )
                })
                .collect(),
            enums: enums
                .map(|it| {
                    let values = it.values.iter();
                    let values =
                        values.map(|it| row(it, upper(it), (String::new(), Wrap::Nullable)));
                    table(&it.named, values.collect())
                })
                .collect(),
            query: root(shape, "Query", &shape.queries),
            mutation: root(shape, "Mutation", &shape.mutations),
            subscription: root(shape, "Subscription", &shape.subscriptions),
        }
    }

    fn ty((name, wrap): &(String, Wrap)) -> TypeRef {
        match wrap {
            Wrap::Nullable => TypeRef::named(name),
            Wrap::Required => TypeRef::named_nn(name),
            Wrap::List => TypeRef::named_nn_list(name),
            Wrap::RequiredList => TypeRef::named_nn_list_nn(name),
        }
    }

    /// With the description and the deprecation, if there are any.
    macro_rules! described {
        ($item:expr, $row:expr) => {{
            let mut item = $item;
            if let Some(description) = &$row.description {
                item = item.description(description);
            }
            if let Some(reason) = &$row.deprecation {
                item = item.deprecation(Some(reason));
            }
            item
        }};
    }

    fn input(row: &Row) -> InputValue {
        let value = described!(InputValue::new(&row.name, ty(&row.ty)), row);
        match &row.default {
            Some(default) => value.default_value(default.clone()),
            None => value,
        }
    }

    macro_rules! field {
        ($row:expr, $kind:ident, $resolver:expr) => {{
            let row = $row;
            let field = described!($kind::new(&row.name, ty(&row.ty), $resolver), row);
            row.arguments
                .iter()
                .fold(field, |field, it| field.argument(input(it)))
        }};
    }

    fn object(object: Object, table: &Table) -> Object {
        table.rows.iter().fold(object, |object, it| {
            object.field(field!(it, Field, |_| FieldFuture::Value(None)))
        })
    }

    fn enumeration(table: &Table) -> Enum {
        let made = Enum::new(&table.name).description(&table.description);
        let items = table.rows.iter();
        made.items(items.map(|it| described!(EnumItem::new(&it.name), it)))
    }

    fn schema(texts: &Texts) -> SchemaBuilder {
        let mut schema = Schema::build("Query", Some("Mutation"), Some("Subscription"));
        for name in ["Long", "DateTime", "Date", "JSON"] {
            schema = schema.register(Scalar::new(name));
        }
        for it in &texts.objects {
            let made = Object::new(&it.name).description(&it.description);
            schema = schema.register(object(made, it));
        }
        for it in &texts.unions {
            let made = Union::new(&it.name).description(&it.description);
            let members = it.rows.iter().map(|member| &member.name);
            schema = schema.register(members.fold(made, Union::possible_type));
        }
        for it in &texts.inputs {
            let made = InputObject::new(&it.name).description(&it.description);
            let made = if it.one_of { made.oneof() } else { made };
            schema = schema.register(it.rows.iter().map(input).fold(made, InputObject::field));
        }
        for it in &texts.enums {
            schema = schema.register(enumeration(it));
        }
        let subscription = texts.subscription.rows.iter();
        let subscription = subscription.fold(Subscription::new("Subscription"), |all, it| {
            all.field(field!(it, SubscriptionField, |_| {
                SubscriptionFieldFuture::new(async {
                    Ok(futures_util::stream::empty::<Result<Value>>())
                })
            }))
        });
        schema
            .register(object(Object::new(&texts.query.name), &texts.query))
            .register(object(Object::new(&texts.mutation.name), &texts.mutation))
            .register(subscription)
    }

    pub fn cases() {
        for (types, [make, build, sdl]) in [
            (shape::LARGE, ["make-1600", "build-1600", "sdl-1600"]),
            (2 * shape::LARGE, ["make-3200", "build-3200", "sdl-3200"]),
        ] {
            let texts = texts(&shape::shape(types));
            let made = schema(&texts).finish().unwrap();
            super::measure(make, 4, || {
                black_box(schema(&texts));
            });
            super::measure(build, 4, || {
                black_box(schema(&texts).finish().unwrap());
            });
            super::measure(sdl, 8, || {
                black_box(made.sdl());
            });
            println!("{sdl:>13} | {:>8} bytes", made.sdl().len());
        }
    }
}

fn measure(name: &str, times: u32, mut run: impl FnMut()) {
    if let Some(only) = std::env::args().skip(1).find(|arg| !arg.starts_with('-')) {
        while only == name {
            run();
        }
        return;
    }
    for _ in 0..times / 4 {
        run();
    }
    let mut best = (u64::MAX, u128::MAX);
    for _ in 0..3 {
        let (before, start) = (instructions::retired(), Instant::now());
        for _ in 0..times {
            run();
        }
        let time = start.elapsed().as_nanos() / u128::from(times);
        let after = instructions::retired();
        let count = after.unwrap_or(0) - before.unwrap_or(0);
        best = (best.0.min(count / u64::from(times)), best.1.min(time));
    }
    println!("{name:>13} | {:>8} instructions | {:>7} ns", best.0, best.1);
}

/// The socket of a server in memory. It has the messages of the client, and place for every
/// message of the server, of which it counts the responses.
struct InMemory<'a> {
    sent: std::slice::Iter<'a, &'a str>,
    responses: &'a Cell<usize>,
    is_complete: &'a Cell<bool>,
}

impl WsTransport for InMemory<'_> {
    fn poll_next(&mut self, _: &mut TaskContext<'_>) -> Poll<Option<WsFrame>> {
        match self.sent.next() {
            Some(text) => Poll::Ready(Some(WsFrame::Message(text.as_bytes().to_vec().into()))),
            None => Poll::Pending,
        }
    }

    fn poll_ready(&mut self, _: &mut TaskContext<'_>) -> Poll<Result<(), WsClosed>> {
        Poll::Ready(Ok(()))
    }

    fn start_send(&mut self, message: WsMessage) -> Result<(), WsClosed> {
        let WsMessage::Text(text) = message else {
            panic!("{message:?}");
        };
        if text.starts_with(r#"{"type":"next""#) {
            self.responses.set(self.responses.get() + 1);
        } else if text.starts_with(r#"{"type":"complete""#) {
            self.is_complete.set(true);
        }
        Ok(())
    }

    fn poll_flush(&mut self, _: &mut TaskContext<'_>) -> Poll<Result<(), WsClosed>> {
        Poll::Ready(Ok(()))
    }
}

/// Lets no time pass, and has nothing to spawn.
struct Still;

impl Spawn for Still {
    fn spawn_obj(&self, _: FutureObj<'static, ()>) -> Result<(), SpawnError> {
        Err(SpawnError::shutdown())
    }
}

impl Timer for Still {
    fn delay(&self, _: Duration) -> BoxFuture<'static, ()> {
        Box::pin(std::future::pending())
    }
}

fn accepted() -> AcceptedWebSocket {
    let headers = [
        ("host", "localhost"),
        ("sec-websocket-protocol", "graphql-transport-ws"),
    ];
    let head = RequestHead::new("GET", "", headers);
    WebSocketOptions::default().accept(&head).unwrap()
}

fn cache() -> DocumentCacheOptions {
    DocumentCacheOptions {
        entries: 16,
        ..Default::default()
    }
}

fn main() {
    measure("parse", 2000, || {
        black_box(parser::parse_query(star_wars::Q).unwrap());
    });

    let star = || {
        Schema::build(star_wars::QueryRoot, EmptyMutation, EmptySubscription)
            .data(star_wars::StarWars::new())
    };
    measure("build", 200, || {
        black_box(star().finish().unwrap());
    });
    let uncached = star().finish().unwrap();
    let cached = star().document_cache(cache()).finish().unwrap();
    for (name, schema) in [("star", uncached), ("star-cached", cached)] {
        measure(name, 2000, || {
            let response = schema.execute(star_wars::Q).now_or_never().unwrap();
            assert!(response.is_ok());
        });
    }

    let row = Held {
        a: 1234,
        b: "hello world".to_owned(),
        c: true,
        d: 1.5,
        e: Some(7),
        f: "another string of text".to_owned(),
        g: 123_456_789,
        h: None,
        i: 42,
        j: "last".to_owned(),
    };
    let lists = Lists {
        rows: vec![
            Row {
                text: row.b.clone(),
                texts: vec![row.b.clone(); 2],
                numbers: vec![7, 1234],
            };
            100
        ],
        held: vec![row.clone(); 100],
        nested: (0..100).map(|_| Nesting(row.clone())).collect(),
        shapes: (0..100)
            .map(|id| Shapes {
                id,
                held: row.clone(),
            })
            .collect(),
        arguments: (0..100).map(|_| Arguments).collect(),
        numbers: (0..1000).collect(),
        strings: vec![row.b.clone(); 1000],
        called: (0..100).map(|_| Called(row.clone())).collect(),
        later: (0..100).map(|_| Later(row.clone())).collect(),
    };
    let schema = Schema::build(lists, EmptyMutation, EmptySubscription)
        .document_cache(cache())
        .finish()
        .unwrap();
    const FIELDS: &str = "a b c d e f g h i j";
    let cases = [
        ("held", format!("{{ held {{ {FIELDS} }} }}")),
        ("called", format!("{{ called {{ {FIELDS} }} }}")),
        ("later", format!("{{ later {{ {FIELDS} }} }}")),
        ("nested", format!("{{ nested {{ child {{ {FIELDS} }} }} }}")),
        (
            "in-code",
            format!("{{ shapes {{ plain {{ {FIELDS} }} }} }}"),
        ),
        (
            "generic",
            format!("{{ shapes {{ generic {{ value {{ {FIELDS} }} }} }} }}"),
        ),
        (
            "merged",
            format!("{{ shapes {{ merged {{ {FIELDS} }} }} }}"),
        ),
        (
            "flattened",
            format!(
                "{{ shapes {{ flattened {{ ... on Held {{ {FIELDS} }} ... on Text {{ text }} }} }} }}"
            ),
        ),
        ("no-argument", "{ arguments { none } }".to_owned()),
        ("int", "{ arguments { int(value: 7) } }".to_owned()),
        ("bool", "{ arguments { boolean(value: true) } }".to_owned()),
        ("id", r#"{ arguments { id(value: "7") } }"#.to_owned()),
        ("text", r#"{ arguments { text(value: "7") } }"#.to_owned()),
        (
            "borrowed",
            r#"{ arguments { borrowed(value: "7") } }"#.to_owned(),
        ),
        ("numbers", "{ numbers }".to_owned()),
        ("strings", "{ strings }".to_owned()),
        ("row", "{ rows { __typename } }".to_owned()),
        ("row-text", "{ rows { __typename text } }".to_owned()),
        ("row-texts", "{ rows { __typename texts } }".to_owned()),
        ("row-numbers", "{ rows { __typename numbers } }".to_owned()),
        ("nothing", "{ __typename }".to_owned()),
    ];
    for (name, query) in cases {
        measure(name, 1000, || {
            let response = schema.execute(&*query).now_or_never().unwrap();
            assert!(response.is_ok());
        });
    }

    let messages = Schema::build(star_wars::QueryRoot, EmptyMutation, Messages)
        .document_cache(cache())
        .finish()
        .unwrap();
    for (name, count, query) in [
        ("subscribe", 1, "subscription { numbers(count: 1) }"),
        ("messages", 100, "subscription { numbers(count: 100) }"),
        (
            "messages-rows",
            100,
            "subscription { rows(count: 100) { text } }",
        ),
    ] {
        measure(name, 1000, || {
            let responses = messages.execute_stream(query);
            let is_ok = |response: Response| assert!(response.is_ok());
            let responses = responses.map(is_ok).count().now_or_never().unwrap();
            assert_eq!(responses, count);
        });
    }

    // The same as messages of a WebSocket connection, which counts what its operations have
    // together: with what begins it, and the text of each response. It is served as an
    // integration does it, on a socket in memory.
    let runtime = Runtime::new(Still, Still);
    for (name, query) in [
        ("ws-messages", "{ numbers(count: 100) }"),
        ("ws-rows", "{ rows(count: 100) { text } }"),
    ] {
        let start = format!(
            r#"{{"type":"subscribe","id":"1","payload":{{"query":"subscription {query}"}}}}"#
        );
        measure(name, 1000, || {
            let (responses, is_complete) = (Cell::new(0), Cell::new(false));
            let sent = [r#"{"type":"connection_init"}"#, &*start];
            let socket = InMemory {
                sent: sent.iter(),
                responses: &responses,
                is_complete: &is_complete,
            };
            let connection = WebSocketConnection::new(messages.clone(), accepted());
            let mut served = pin!(connection.serve(socket, &runtime));
            let mut cx = TaskContext::from_waker(Waker::noop());
            // It may let others go first now and then.
            for _ in 0..1_000 {
                assert!(served.as_mut().poll(&mut cx).is_pending());
                if is_complete.get() {
                    break;
                }
            }
            assert!(is_complete.get());
            assert_eq!(responses.get(), 100);
        });
    }

    let sent: Vec<Value> = (0..100)
        .map(|_| {
            value!({
                "a": 1, "b": "hello world", "c": true, "d": 1.5, "e": 7, "g": [1, 2, 3],
                "h": "text", "kind": "DONE", "other": "OPEN",
            })
        })
        .collect();
    let mut seven = Variables::default();
    seven.insert(Name::new("value"), Value::from(7));
    measure("variable", 1000, || {
        let request = Request::new("query($value: Int!) { arguments { int(value: $value) } }");
        let request = request.variables(seven.clone());
        let response = schema.execute(request).now_or_never().unwrap();
        assert!(response.is_ok());
    });
    let mut variables = Variables::default();
    variables.insert(Name::new("rows"), Value::List(sent));
    measure("sent", 1000, || {
        let request = Request::new("query($rows: [Sent!]!) { sent(rows: $rows) }");
        let response = schema
            .execute(request.variables(variables.clone()))
            .now_or_never()
            .unwrap();
        assert!(response.is_ok(), "{:?}", response.errors);
    });

    // An argument has to know the rules of a schema that has other ones.
    let schema = Schema::build(Asked, EmptyMutation, EmptySubscription)
        .document_cache(cache())
        .int_width(IntWidth::Bits64)
        .finish()
        .unwrap();
    for (name, query) in [
        ("wide-int", "{ arguments { int(value: 7) } }"),
        ("wide-text", r#"{ arguments { text(value: "7") } }"#),
    ] {
        measure(name, 1000, || {
            let response = schema.execute(query).now_or_never().unwrap();
            assert!(response.is_ok());
        });
    }

    wide();
    long();
    pages(&row);
    #[cfg(feature = "shared-subscriptions")]
    shared(&row);
    #[cfg(feature = "tracing")]
    traced();
    #[cfg(feature = "dataloader")]
    loads::cases();
    #[cfg(feature = "dynamic-schema")]
    {
        named::cases(&row);
        large::cases();
    }
}

fn wide() {
    let wide = Wide {
        of16: vec![Wide16::default(); 100],
        of33: vec![Wide33::default(); 100],
        of57: vec![Wide57::default(); 100],
    };
    let schema = Schema::build(wide, EmptyMutation, EmptySubscription)
        .document_cache(cache())
        .finish()
        .unwrap();
    for (name, sent, fields) in [
        ("wide-16", "wide-sent-16", Wide16::FIELDS),
        ("wide-33", "wide-sent-33", Wide33::FIELDS),
        ("wide-57", "wide-sent-57", Wide57::FIELDS),
    ] {
        let count = fields.len();
        let query = format!("{{ of{count} {{ {} }} }}", fields.join(" "));
        measure(name, 500, || {
            let response = schema.execute(&*query).now_or_never().unwrap();
            assert!(response.is_ok());
        });
        let query = format!("query($rows: [WideSent{count}!]!) {{ sent{count}(rows: $rows) }}");
        let row = fields.iter().map(|field| (Name::new(*field), value!(7)));
        let rows = vec![Value::Object(row.collect()); 100];
        let mut variables = Variables::default();
        variables.insert(Name::new("rows"), Value::List(rows));
        measure(sent, 500, || {
            let request = Request::new(&*query).variables(variables.clone());
            let response = schema.execute(request).now_or_never().unwrap();
            assert!(response.is_ok(), "{:?}", response.errors);
        });
    }
}

/// Integers of many digits, in objects and in lists.
fn long() {
    let mut state = 1_u64;
    // One of so many digits.
    let mut digits = |count: u32| {
        // The constants of splitmix64.
        state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut mixed = state;
        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        mixed ^= mixed >> 31;
        let least = 10_u64.pow(count - 1);
        let most = (9 * least).min(i64::MAX as u64 - least);
        (least + mixed % most) as i64
    };
    // Of ten digits, those that an `i32` has.
    let small = |value: i64| (value % i64::from(i32::MAX)) as i32;

    let rows = (0..100).map(|_| Long16 {
        id: digits(10),
        account: digits(12) as u64,
        owner: digits(18),
        parent: digits(19) as u64,
        trace: digits(16) as u64,
        created: 1_700_000_000 + digits(7),
        updated: 1_700_000_000 + digits(8),
        seen: 1_700_000_000 + digits(6),
        created_ms: 1_700_000_000_000 + digits(10),
        updated_ms: 1_700_000_000_000 + digits(11),
        views: digits(6) as u32,
        bytes: digits(8) as u64,
        hits: digits(7) as i32,
        balance: -digits(9),
        change: -digits(5) as i32,
        offset: -digits(12),
    });
    let rows = rows.collect();
    let mut length = 0;
    // Each length as often as the others, in an order without a pattern.
    let mut lengths = |from: u32, to: u32| {
        length = (length * 21 + 13) % 1009;
        from + length % (to - from + 1)
    };
    let long = Long {
        rows,
        ints: (0..1000).map(|_| small(digits(lengths(5, 10)))).collect(),
        any: (0..1000).map(|_| digits(lengths(1, 19))).collect(),
        signed: (0..1000)
            .map(|at| {
                let value = small(digits(lengths(1, 10)));
                if lengths(0, 1) == at % 2 {
                    -value
                } else {
                    value
                }
            })
            .collect(),
    };
    let schema = Schema::build(long, EmptyMutation, EmptySubscription)
        .document_cache(cache())
        .int_width(IntWidth::Bits64)
        .finish()
        .unwrap();
    for (name, query) in [
        (
            "long-16",
            "{ rows { id account owner parent trace created updated seen createdMs updatedMs \
             views bytes hits balance change offset } }",
        ),
        ("list-5-10", "{ ints }"),
        ("list-1-19", "{ any }"),
        ("list-signed", "{ signed }"),
    ] {
        measure(name, 1000, || {
            let response = schema.execute(query).now_or_never().unwrap();
            assert!(response.is_ok());
        });
    }
}

fn pages(row: &Held) {
    let schema = Schema::build(Pages(row.clone()), EmptyMutation, Events(row.clone()))
        .document_cache(cache())
        .finish()
        .unwrap();
    let query = "{ page { edges { cursor node { a b c } } pageInfo { hasNextPage endCursor } } }";
    measure("page", 1000, || {
        let response = schema.execute(query).now_or_never().unwrap();
        assert!(response.is_ok());
    });
    measure("events", 1000, || {
        let events = schema.execute_stream("subscription { held { a b c } }");
        let events = events.filter(|event| ready(event.is_ok())).count();
        assert_eq!(events.now_or_never(), Some(100));
    });
}

/// Writes a response as the transports do, over the one before.
#[cfg(feature = "shared-subscriptions")]
fn write_to(out: &mut Vec<u8>, response: &Response) {
    assert!(response.is_ok());
    out.clear();
    response.write_json(out).unwrap();
    black_box(out);
}

/// What one event costs for many subscribers that ask for the same, one of whose resolvers waits:
/// resolved once for all of them, and once for each. Each subscriber is polled as a task is,
/// which is when it was woken, and its answer is written.
#[cfg(feature = "shared-subscriptions")]
fn shared(row: &Held) {
    use std::sync::{
        Arc, LazyLock, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    };

    use futures_channel::mpsc;
    use graphql_turbo::{
        runtime::{FutureObj, Spawn, SpawnError, Timer},
        shared_subscriptions::{Delivery, Lag, SharedEvents, SharedOptions, SharedStream},
    };

    /// How often the resolver waits.
    const WAITS: usize = 4;

    /// With its key.
    #[derive(Clone)]
    struct Waiting(Held, usize);

    #[Object]
    impl Waiting {
        async fn a(&self) -> i32 {
            for _ in 0..WAITS {
                let mut is_woken = false;
                std::future::poll_fn(|cx| {
                    if std::mem::replace(&mut is_woken, true) {
                        return Poll::Ready(());
                    }
                    cx.waker().wake_by_ref();
                    Poll::Pending
                })
                .await;
            }
            self.0.a
        }

        async fn b(&self) -> &str {
            &self.0.b
        }

        async fn c(&self) -> bool {
            self.0.c
        }
    }

    type Senders = Arc<Mutex<Vec<mpsc::UnboundedSender<Waiting>>>>;

    struct Hub(SharedEvents<Waiting>, Senders);

    #[Subscription]
    impl Hub {
        #[graphql(shared)]
        async fn shared(&self) -> SharedStream<Waiting> {
            self.0.subscribe()
        }

        async fn apart(&self) -> mpsc::UnboundedReceiver<Waiting> {
            let (sender, receiver) = mpsc::unbounded();
            self.1.lock().unwrap().push(sender);
            receiver
        }
    }

    /// Those that were woken and not polled since.
    type Queue = Arc<Mutex<Vec<usize>>>;

    struct Task {
        at: usize,
        is_queued: AtomicBool,
        queue: Queue,
    }

    impl std::task::Wake for Task {
        fn wake(self: Arc<Self>) {
            if !self.is_queued.swap(true, Ordering::Relaxed) {
                self.queue.lock().unwrap().push(self.at);
            }
        }
    }

    /// The tasks of the hub, each polled until it is done: what its resolvers wait for wakes
    /// them at once.
    #[derive(Clone, Default)]
    struct Tasks(Arc<Mutex<Vec<FutureObj<'static, ()>>>>);

    impl Spawn for Tasks {
        fn spawn_obj(&self, future: FutureObj<'static, ()>) -> Result<(), SpawnError> {
            self.0.lock().unwrap().push(future);
            Ok(())
        }
    }

    /// The hours that went by.
    static TIME: AtomicU64 = AtomicU64::new(0);

    const HOUR: std::time::Duration = std::time::Duration::from_secs(3_600);

    /// A delay is never over, so what is held goes out with the next event.
    struct NoTimer;

    impl Timer for NoTimer {
        fn delay(
            &self,
            _duration: std::time::Duration,
        ) -> futures_util::future::BoxFuture<'static, ()> {
            Box::pin(std::future::pending())
        }

        fn now(&self) -> std::time::Instant {
            static STARTED: LazyLock<std::time::Instant> = LazyLock::new(std::time::Instant::now);
            *STARTED + HOUR * TIME.load(Ordering::Relaxed) as u32
        }
    }

    impl Tasks {
        fn run(&self) {
            let tasks = std::mem::take(&mut *self.0.lock().unwrap());
            for mut task in tasks {
                let mut cx = TaskContext::from_waker(Waker::noop());
                let mut polls = 0;
                while std::pin::Pin::new(&mut task).poll(&mut cx).is_pending() {
                    polls += 1;
                    // It is the one that waits for the interval.
                    if polls > WAITS {
                        self.0.lock().unwrap().push(task);
                        break;
                    }
                }
            }
        }
    }

    let new = |options| {
        let tasks = Tasks::default();
        let hub = SharedEvents::new(tasks.clone(), NoTimer, options);
        let senders = Senders::default();
        let root = Hub(hub.clone(), senders.clone());
        let schema = Schema::build(Pages(row.clone()), EmptyMutation, root)
            .document_cache(cache())
            .finish()
            .unwrap();
        (tasks, hub, senders, schema)
    };
    let start = |schema: &Schema<Pages, EmptyMutation, Hub>, query, subscribers| {
        let queue = Queue::default();
        let all: Vec<_> = (0..subscribers)
            .map(|at| {
                let task = Arc::new(Task {
                    at,
                    is_queued: AtomicBool::new(false),
                    queue: queue.clone(),
                });
                let waker = Waker::from(task.clone());
                (schema.execute_stream(query).boxed(), task, waker)
            })
            .collect();
        (queue, all)
    };

    for (name, query, subscribers, times) in [
        (
            "shared-1000",
            "subscription { shared { a b c } }",
            1_000,
            100,
        ),
        ("apart-1000", "subscription { apart { a b c } }", 1_000, 100),
        (
            "shared-10000",
            "subscription { shared { a b c } }",
            10_000,
            12,
        ),
        (
            "apart-10000",
            "subscription { apart { a b c } }",
            10_000,
            12,
        ),
    ] {
        let (tasks, hub, senders, schema) = new(SharedOptions::new(1, Lag::Skip));
        let (queue, mut all) = start(&schema, query, subscribers);
        let mut out = Vec::new();
        let mut run = |at: usize| {
            let (responses, task, waker) = &mut all[at];
            task.is_queued.store(false, Ordering::Relaxed);
            let mut answers = 0;
            while let Poll::Ready(response) = responses
                .as_mut()
                .poll_next(&mut TaskContext::from_waker(waker))
            {
                write_to(&mut out, &response.unwrap());
                answers += 1;
            }
            answers
        };
        assert_eq!((0..subscribers).map(&mut run).sum::<usize>(), 0);
        measure(name, times, || {
            hub.send(Waiting(row.clone(), 0)).unwrap();
            for sender in &*senders.lock().unwrap() {
                sender.unbounded_send(Waiting(row.clone(), 0)).unwrap();
            }
            let mut answers = 0;
            loop {
                let woken = std::mem::take(&mut *queue.lock().unwrap());
                if woken.is_empty() {
                    break;
                }
                answers += woken.into_iter().map(&mut run).sum::<usize>();
                tasks.run();
            }
            assert_eq!(answers, subscribers);
        });
    }

    // Four events with two keys. A tenth of the subscribers look only after the last one.
    let options = || SharedOptions::new(8, Lag::Skip);
    let by_key = Delivery::latest_by_key(8, |event: &Waiting| event.1);
    for (name, options, of_slow) in [
        ("every-10000", options(), 4),
        ("latest-10000", options().delivery(Delivery::Latest), 1),
        ("by-key-10000", options().delivery(by_key), 2),
    ] {
        let subscribers = 10_000;
        let (tasks, hub, _senders, schema) = new(options);
        let query = "subscription { shared { a b c } }";
        let (queue, mut all) = start(&schema, query, subscribers);
        let mut out = Vec::new();
        let mut run = |at: usize| {
            let (responses, task, waker) = &mut all[at];
            task.is_queued.store(false, Ordering::Relaxed);
            let mut answers = 0;
            while let Poll::Ready(response) = responses
                .as_mut()
                .poll_next(&mut TaskContext::from_waker(waker))
            {
                write_to(&mut out, &response.unwrap());
                answers += 1;
            }
            answers
        };
        assert_eq!((0..subscribers).map(&mut run).sum::<usize>(), 0);
        measure(name, 3, || {
            let mut answers = 0;
            let mut slow = Vec::new();
            for event in 0..4 {
                hub.send(Waiting(row.clone(), event % 2)).unwrap();
                loop {
                    let mut woken = std::mem::take(&mut *queue.lock().unwrap());
                    if event < 3 {
                        slow.extend(woken.extract_if(.., |at| *at % 10 == 0));
                    } else {
                        woken.append(&mut slow);
                    }
                    if woken.is_empty() {
                        break;
                    }
                    answers += woken.into_iter().map(&mut run).sum::<usize>();
                    tasks.run();
                }
            }
            assert_eq!(answers, subscribers / 10 * (9 * 4 + of_slow));
        });
    }

    type Subscriber = (BoxStream<'static, Response>, Arc<Task>, Waker);

    /// Until nobody is woken any more. Says how many answers there were.
    fn settle(
        all: &mut [Subscriber],
        queue: &Queue,
        tasks: &Tasks,
        out: &mut Vec<u8>,
        is_there: fn(usize) -> bool,
    ) -> usize {
        let mut answers = 0;
        let mut later = Vec::new();
        loop {
            let mut woken = std::mem::take(&mut *queue.lock().unwrap());
            later.extend(woken.extract_if(.., |at| !is_there(*at)));
            if woken.is_empty() {
                queue.lock().unwrap().append(&mut later);
                return answers;
            }
            for at in woken {
                let (responses, task, waker) = &mut all[at];
                task.is_queued.store(false, Ordering::Relaxed);
                let mut cx = TaskContext::from_waker(waker);
                while let Poll::Ready(response) = responses.as_mut().poll_next(&mut cx) {
                    write_to(out, &response.unwrap());
                    answers += 1;
                }
            }
            tasks.run();
        }
    }

    const QUERY: &str = "subscription { shared { a b c } }";
    const EVERYONE: fn(usize) -> bool = |_| true;
    let mut out = Vec::new();
    let subscribe = |schema: &Schema<Pages, EmptyMutation, Hub>, tasks: &Tasks, subscribers| {
        let (queue, mut all) = start(schema, QUERY, subscribers);
        queue.lock().unwrap().extend(0..subscribers);
        assert_eq!(
            settle(&mut all, &queue, tasks, &mut Vec::new(), EVERYONE),
            0
        );
        (queue, all)
    };
    let by_key = || {
        let key = |event: &Waiting| event.1;
        SharedOptions::new(8, Lag::Skip).delivery(Delivery::latest_by_key(1_000, key))
    };

    // An event for each of a thousand keys. A tenth of the subscribers look only after the last
    // one.
    let (tasks, hub, _senders, schema) = new(by_key());
    let (queue, mut all) = subscribe(&schema, &tasks, 100);
    measure("keys-1000", 1, || {
        let mut answers = 0;
        for key in 0..1_000 {
            hub.send(Waiting(row.clone(), key)).unwrap();
            answers += settle(&mut all, &queue, &tasks, &mut out, |at| at % 10 != 0);
        }
        answers += settle(&mut all, &queue, &tasks, &mut out, EVERYONE);
        assert_eq!(answers, 100 * 1_000);
    });

    // Four events for each of a hundred keys within an interval, of which one goes out.
    let (tasks, hub, _senders, schema) = new(by_key().min_interval(HOUR));
    let (queue, mut all) = subscribe(&schema, &tasks, 100);
    measure("paced-100", 3, || {
        TIME.fetch_add(1, Ordering::Relaxed);
        for event in 0..400 {
            hub.send(Waiting(row.clone(), event % 100)).unwrap();
        }
        let answers = settle(&mut all, &queue, &tasks, &mut out, EVERYONE);
        assert_eq!(answers, 100 * 100);
    });

    // Four events, of which every other one has the same answer as the one before.
    let (tasks, hub, _senders, schema) = new(SharedOptions::new(8, Lag::Skip).distinct());
    let (queue, mut all) = subscribe(&schema, &tasks, 1_000);
    measure("distinct-1000", 10, || {
        let mut answers = 0;
        for event in 0..4 {
            let mut row = row.clone();
            row.a = event / 2;
            hub.send(Waiting(row, 0)).unwrap();
            answers += settle(&mut all, &queue, &tasks, &mut out, EVERYONE);
        }
        assert_eq!(answers, 1_000 * 2);
    });

    // Ten subscribers come, get the newest event of each of a thousand keys, and leave.
    let (tasks, hub, _senders, schema) = new(by_key().replay());
    for key in 0..1_000 {
        hub.send(Waiting(row.clone(), key)).unwrap();
    }
    measure("replay-10", 3, || {
        let (queue, mut all) = start(&schema, QUERY, 10);
        queue.lock().unwrap().extend(0..10);
        let answers = settle(&mut all, &queue, &tasks, &mut out, EVERYONE);
        assert_eq!(answers, 10 * 1_000);
    });
}

/// The cost of the spans, for a subscriber that takes all of them and keeps none.
#[cfg(feature = "tracing")]
fn traced() {
    use graphql_turbo::extensions::Tracing;
    use tracing::{Event, Metadata, Subscriber, span};

    struct Takes;

    impl Subscriber for Takes {
        fn enabled(&self, _: &Metadata<'_>) -> bool {
            true
        }

        fn new_span(&self, _: &span::Attributes<'_>) -> span::Id {
            span::Id::from_u64(1)
        }

        fn record(&self, _: &span::Id, _: &span::Record<'_>) {}

        fn record_follows_from(&self, _: &span::Id, _: &span::Id) {}

        fn event(&self, _: &Event<'_>) {}

        fn enter(&self, _: &span::Id) {}

        fn exit(&self, _: &span::Id) {}
    }

    let schema = Schema::build(Rows::new(), EmptyMutation, EmptySubscription)
        .document_cache(cache())
        .extension(Tracing)
        .finish()
        .unwrap();
    tracing::subscriber::with_default(Takes, || {
        measure("traced", 1000, || {
            let response = schema
                .execute("{ rows { id name } }")
                .now_or_never()
                .unwrap();
            assert!(response.is_ok());
        });
    });

    struct Rows(Vec<Traced>);

    #[derive(SimpleObject)]
    struct Traced {
        id: i32,
        name: String,
    }

    impl Rows {
        fn new() -> Self {
            Self(
                (0..50)
                    .map(|id| Traced {
                        id,
                        name: "a row".to_owned(),
                    })
                    .collect(),
            )
        }
    }

    #[Object]
    impl Rows {
        async fn rows(&self) -> &Vec<Traced> {
            &self.0
        }
    }
}
