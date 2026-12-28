// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Lists whose items wait, with their futures in memory that several of them share: what
//! they give, and that each future is dropped once, wherever and whenever that happens.

#![cfg(feature = "resolvers")]

use std::{
    future::poll_fn,
    panic::{AssertUnwindSafe, catch_unwind},
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst},
    },
    task::{Context as Task, Poll, Wake, Waker},
    thread,
};

use graphql_turbo::*;

/// What happened to the futures of a request.
#[derive(Default)]
struct Log {
    made: AtomicUsize,
    dropped: AtomicUsize,
    /// Whether they may go on.
    is_open: AtomicBool,
    /// Whether each of them goes on after it waited once.
    waits_once: AtomicBool,
    /// Whether dropping the first of them panics.
    panics: AtomicBool,
    wakers: Mutex<Vec<Waker>>,
}

impl Log {
    /// Waits until they may go on.
    async fn wait(&self) {
        let mut waited = false;
        poll_fn(|cx| {
            let again = std::mem::replace(&mut waited, true);
            if self.is_open.load(SeqCst) || (again && self.waits_once.load(SeqCst)) {
                return Poll::Ready(());
            }
            self.wakers.lock().unwrap().push(cx.waker().clone());
            Poll::Pending
        })
        .await;
    }

    fn wake_all(&self) {
        for waker in std::mem::take(&mut *self.wakers.lock().unwrap()) {
            waker.wake();
        }
    }

    /// How many futures there are.
    fn there_are(&self) -> usize {
        self.made.load(SeqCst) - self.dropped.load(SeqCst)
    }

    fn all_are_dropped(&self) -> bool {
        self.made.load(SeqCst) > 0 && self.made.load(SeqCst) == self.dropped.load(SeqCst)
    }
}

/// Held by a future while it waits.
struct Held {
    log: Arc<Log>,
    value: Box<usize>,
}

impl Held {
    fn new(ctx: &Context<'_>) -> Self {
        let log = ctx.data_unchecked::<Arc<Log>>().clone();
        log.made.fetch_add(1, SeqCst);
        Self {
            log,
            value: Box::new(7),
        }
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        assert_eq!(*self.value, 7);
        let before = self.log.dropped.fetch_add(1, SeqCst);
        if before == 0 && self.log.panics.load(SeqCst) && !thread::panicking() {
            panic!("on purpose");
        }
    }
}

#[derive(Clone)]
struct Item {
    id: usize,
    name: String,
}

#[Object]
impl Item {
    async fn id(&self) -> usize {
        self.id
    }

    async fn late(&self, ctx: &Context<'_>, #[graphql(default)] add: usize) -> String {
        let held = Held::new(ctx);
        let field = ctx.field().name().to_owned();
        held.log.wait().await;
        format!("{field} {} {} {}", self.name, self.id + add, held.value)
    }

    /// It has a large future.
    async fn large(&self, ctx: &Context<'_>) -> usize {
        let held = Held::new(ctx);
        let filler = [self.id; 90];
        held.log.wait().await;
        filler.iter().sum::<usize>() + *held.value
    }

    /// Only every third one waits.
    async fn seldom(&self, ctx: &Context<'_>) -> usize {
        let held = Held::new(ctx);
        if self.id.is_multiple_of(3) {
            held.log.wait().await;
        }
        self.id * *held.value
    }

    async fn next(&self, ctx: &Context<'_>) -> Item {
        let held = Held::new(ctx);
        held.log.wait().await;
        Item {
            id: self.id + 1,
            name: self.name.clone(),
        }
    }

    async fn items(&self) -> Vec<Item> {
        items(3)
    }

    async fn never(&self, ctx: &Context<'_>) -> Result<usize> {
        let held = Held::new(ctx);
        held.log.wait().await;
        Err("never".into())
    }

    async fn fails(&self, ctx: &Context<'_>) -> Result<Option<usize>> {
        let held = Held::new(ctx);
        held.log.wait().await;
        match self.id {
            1 => Err("the second".into()),
            id => Ok(Some(id)),
        }
    }
}

/// Those of a list are resolved together if `twice` is selected.
#[derive(SimpleObject)]
#[graphql(complex)]
struct Row {
    id: usize,
}

#[ComplexObject]
impl Row {
    #[graphql(batch)]
    async fn twice(rows: &[&Self]) -> Vec<usize> {
        rows.iter().map(|row| row.id * 2).collect()
    }

    /// It waits once for all of them.
    #[graphql(batch)]
    async fn slow(rows: &[&Self], ctx: &Context<'_>) -> Vec<usize> {
        let held = Held::new(ctx);
        held.log.wait().await;
        rows.iter().map(|row| row.id * *held.value).collect()
    }

    async fn late(&self, ctx: &Context<'_>) -> usize {
        let held = Held::new(ctx);
        held.log.wait().await;
        self.id * *held.value
    }

    async fn never(&self, ctx: &Context<'_>) -> Result<usize> {
        let held = Held::new(ctx);
        held.log.wait().await;
        Err("never".into())
    }
}

/// The same for fields that are resolved in turn.
#[derive(SimpleObject)]
#[graphql(complex, serial)]
struct Turn {
    id: usize,
}

#[ComplexObject]
impl Turn {
    #[graphql(batch)]
    async fn slow(turns: &[&Self], ctx: &Context<'_>) -> Vec<usize> {
        let held = Held::new(ctx);
        held.log.wait().await;
        turns.iter().map(|turn| turn.id * *held.value).collect()
    }
}

fn rows(len: usize) -> Vec<Row> {
    (0..len).map(|id| Row { id }).collect()
}

fn items(len: usize) -> Vec<Item> {
    let item = |id| Item {
        id,
        name: format!("n{id}"),
    };
    (0..len).map(item).collect()
}

/// It holds what waits.
#[derive(SimpleObject)]
#[graphql(complex)]
struct Holder {
    row: Row,
}

#[ComplexObject]
impl Holder {
    async fn waits(&self, ctx: &Context<'_>) -> usize {
        let held = Held::new(ctx);
        held.log.wait().await;
        *held.value
    }
}

struct Query;

#[Object]
impl Query {
    async fn holders(&self, len: usize) -> Vec<Holder> {
        rows(len).into_iter().map(|row| Holder { row }).collect()
    }

    async fn items(&self, len: usize) -> Vec<Item> {
        items(len)
    }

    async fn rows(&self, len: usize) -> Vec<Row> {
        rows(len)
    }

    async fn turns(&self, len: usize) -> Vec<Turn> {
        (0..len).map(|id| Turn { id }).collect()
    }

    async fn maybe_items(&self, len: usize) -> Option<Vec<Item>> {
        Some(items(len))
    }

    async fn maybe_rows(&self, len: usize) -> Option<Vec<Row>> {
        Some(rows(len))
    }
}

type Tested = Schema<Query, EmptyMutation, EmptySubscription>;
type Answer = Pin<Box<dyn Future<Output = Response> + Send>>;

fn schema() -> Tested {
    Schema::new(Query, EmptyMutation, EmptySubscription).unwrap()
}

fn start(schema: &Tested, query: &str, log: &Arc<Log>) -> Answer {
    let schema = schema.clone();
    let request = Request::new(query).data(log.clone());
    Box::pin(async move { schema.execute(request).await })
}

struct Nobody;

impl Wake for Nobody {
    fn wake(self: Arc<Self>) {}
}

fn poll(answer: &mut Answer) -> Poll<Response> {
    let waker = Waker::from(Arc::new(Nobody));
    answer.as_mut().poll(&mut Task::from_waker(&waker))
}

/// Queries with what each item gives, without the braces around it.
const QUERIES: &[(&str, fn(usize) -> String)] = &[
    ("late", |id| format!(r#""late":"late n{id} {id} 7""#)),
    ("id late", |id| {
        format!(r#""id":{id},"late":"late n{id} {id} 7""#)
    }),
    ("late(add: 2) a: late b: late id", |id| {
        let of = |field: &str, sum| format!(r#""{field}":"late n{id} {sum} 7""#);
        let (late, a, b) = (of("late", id + 2), of("a", id), of("b", id));
        format!(r#"{late},{a},{b},"id":{id}"#)
    }),
    ("large", |id| format!(r#""large":{}"#, 90 * id + 7)),
    ("large late", |id| {
        format!(r#""large":{},"late":"late n{id} {id} 7""#, 90 * id + 7)
    }),
    ("seldom id", |id| {
        format!(r#""seldom":{},"id":{id}"#, 7 * id)
    }),
    ("next { late }", |id| {
        format!(r#""next":{{"late":"late n{id} {} 7"}}"#, id + 1)
    }),
    ("next { id late next { late } }", |id| {
        let late = |sum| format!(r#""late":"late n{id} {sum} 7""#);
        let next = format!(r#""next":{{{}}}"#, late(id + 2));
        format!(r#""next":{{"id":{},{},{next}}}"#, id + 1, late(id + 1))
    }),
    ("items { late }", |_| {
        let item = |id| format!(r#"{{"late":"late n{id} {id} 7"}}"#);
        format!(r#""items":[{},{},{}]"#, item(0), item(1), item(2))
    }),
];

/// Enough that the futures are in more than one piece of memory.
const LEN: usize = 9;

fn query(fields: &str) -> String {
    format!("{{ items(len: {LEN}) {{ {fields} }} }}")
}

#[test]
fn a_list_that_waits_is_done_on_another_thread() {
    let schema = schema();
    for (fields, expected) in QUERIES {
        let items: Vec<_> = (0..LEN).map(|id| format!("{{{}}}", expected(id))).collect();
        let expected = format!(r#"{{"data":{{"items":[{}]}}}}"#, items.join(","));
        // The first request does not know yet how much the futures take.
        for _ in 0..2 {
            let log = Arc::new(Log::default());
            let mut answer = start(&schema, &query(fields), &log);
            assert!(poll(&mut answer).is_pending());
            log.is_open.store(true, SeqCst);
            let other = log.clone();
            let text = thread::spawn(move || {
                other.wake_all();
                let Poll::Ready(response) = poll(&mut answer) else {
                    panic!("it still waits");
                };
                response.into_json_text()
            })
            .join()
            .unwrap();
            assert_eq!(String::from_utf8(text).unwrap(), expected);
            assert!(log.all_are_dropped());
        }
    }
}

#[test]
fn a_list_that_waits_is_dropped_anywhere() {
    let schema = schema();
    for (fields, _) in QUERIES {
        for (panics, is_away) in [(false, false), (false, true), (true, false), (true, true)] {
            let log = Arc::new(Log::default());
            let mut answer = start(&schema, &query(fields), &log);
            assert!(poll(&mut answer).is_pending());
            // Some are done and gone already in the query with some that do not wait.
            if panics && log.dropped.load(SeqCst) > 0 {
                continue;
            }
            log.panics.store(panics, SeqCst);
            let drop_it = move || catch_unwind(AssertUnwindSafe(move || drop(answer))).is_err();
            let did_panic = if is_away {
                thread::spawn(drop_it).join().unwrap()
            } else {
                drop_it()
            };
            assert_eq!(did_panic, panics, "{fields}");
            assert!(log.all_are_dropped(), "{fields}");
            // They are gone.
            log.wake_all();
        }
    }
}

#[test]
fn an_item_that_fails_after_it_waited_is_null() {
    let log = Arc::new(Log::default());
    let mut answer = start(&schema(), "{ items(len: 3) { fails } }", &log);
    assert!(poll(&mut answer).is_pending());
    log.is_open.store(true, SeqCst);
    log.wake_all();
    let Poll::Ready(response) = poll(&mut answer) else {
        panic!("it still waits");
    };
    assert_eq!(
        String::from_utf8(response.into_json_text()).unwrap(),
        concat!(
            r#"{"errors":[{"message":"the second","locations":[{"line":1,"column":19}],"#,
            r#""path":["items",1,"fails"]}],"#,
            r#""data":{"items":[{"fails":0},{"fails":null},{"fails":2}]}}"#
        )
    );
    assert!(log.all_are_dropped());
}

/// How many fields and items wait at once in a schema, and how many there are to resolve
/// so that some of them have to be begun later.
#[derive(Clone, Copy)]
struct Size {
    /// What the schema is told, if anything.
    limit: Option<usize>,
    at_once: usize,
    /// The items of a list.
    items: usize,
    /// The fields of each of [`Size::OBJECTS`] objects.
    fields: usize,
}

impl Size {
    const OBJECTS: usize = 4;

    /// The futures of a list are in pieces of memory for 1, 4, 8 and so on. This is as many
    /// as there have to be for the third of them.
    const LEAST: Self = Self {
        limit: Some(12),
        at_once: 12,
        items: 28,
        fields: 14,
    };

    const SMALL: Self = Self {
        limit: Some(32),
        at_once: 32,
        items: 80,
        fields: 40,
    };

    /// That of a schema that says nothing.
    const DEFAULT: Self = Self {
        limit: None,
        at_once: 16 * 1024,
        items: 40_000,
        fields: 20_000,
    };

    /// Miri would take hours for the futures of the default, and has the same code to run
    /// for the least.
    const ALL: &[Self] = if cfg!(miri) {
        &[Self::LEAST]
    } else {
        &[Self::LEAST, Self::SMALL, Self::DEFAULT]
    };

    /// For the tests that have limits of their own.
    const FEW: Self = if cfg!(miri) { Self::LEAST } else { Self::SMALL };

    fn schema(self) -> Tested {
        let schema = Schema::build(Query, EmptyMutation, EmptySubscription);
        match self.limit {
            Some(limit) => schema.limit_waiting(limit),
            None => schema,
        }
        .finish()
        .unwrap()
    }
}

/// Polls until the answer is there, and says after how many times that it was not. No more
/// than `most` futures are there in between.
fn finish(answer: &mut Answer, log: &Log, most: usize) -> (usize, String) {
    for waits in 0..1_000 {
        if let Poll::Ready(response) = poll(answer) {
            assert!(log.all_are_dropped());
            let text = String::from_utf8(response.into_json_text()).unwrap();
            return (waits, text);
        }
        assert!(log.there_are() <= most, "{}", log.there_are());
        log.wake_all();
    }
    panic!("it still waits");
}

#[test]
fn a_list_goes_on_as_its_items_are_done() {
    // The list and the fields of an item, how many of them wait, and what it gives.
    type Case = (&'static str, &'static str, usize, fn(usize) -> String);
    let cases: [Case; 5] = [
        ("items", "late", 1, |id| {
            format!(r#""late":"late n{id} {id} 7""#)
        }),
        ("items", "id a: large b: large", 2, |id| {
            let large = 90 * id + 7;
            format!(r#""id":{id},"a":{large},"b":{large}"#)
        }),
        ("items", "seldom", 1, |id| format!(r#""seldom":{}"#, 7 * id)),
        ("rows", "twice late", 1, |id| {
            format!(r#""twice":{},"late":{}"#, 2 * id, 7 * id)
        }),
        ("items", "items { late }", 3, |_| {
            let item = |id| format!(r#"{{"late":"late n{id} {id} 7"}}"#);
            format!(r#""items":[{},{},{}]"#, item(0), item(1), item(2))
        }),
    ];
    for size in Size::ALL {
        for (list, fields, each, expected) in cases {
            let items: Vec<_> = (0..size.items)
                .map(|id| format!("{{{}}}", expected(id)))
                .collect();
            let expected = format!(r#"{{"data":{{"{list}":[{}]}}}}"#, items.join(","));
            let log = Arc::new(Log::default());
            log.waits_once.store(true, SeqCst);
            let query = format!("{{ {list}(len: {}) {{ {fields} }} }}", size.items);
            let mut answer = start(&size.schema(), &query, &log);
            // The last item may have more fields than there was room for.
            let (waits, text) = finish(&mut answer, &log, size.at_once + each);
            assert!(waits > 0, "{fields}");
            assert!(text == expected, "{fields}");
            if fields != "seldom" {
                assert!(
                    waits >= size.items * each / size.at_once,
                    "{fields}: {waits}"
                );
            }
        }
    }
}

#[test]
fn a_long_list_that_waits_is_dropped() {
    for size in Size::ALL {
        for (list, fields) in [
            ("items", "late"),
            ("items", "a: late b: late"),
            ("items", "items { late }"),
            ("rows", "twice late"),
        ] {
            let log = Arc::new(Log::default());
            let query = format!("{{ {list}(len: {}) {{ {fields} }} }}", size.items);
            let mut answer = start(&size.schema(), &query, &log);
            assert!(poll(&mut answer).is_pending());
            let there_are = log.there_are();
            assert!(there_are > size.at_once / 2, "{fields}: {there_are}");
            assert!(there_are <= size.at_once + 3, "{fields}: {there_are}");
            drop(answer);
            assert!(log.all_are_dropped(), "{fields}");
        }
    }
}

/// The items of a list that ended with an error are gone, and leave their room to others.
#[test]
fn a_list_that_fails_leaves_none_that_waits() {
    for size in Size::ALL {
        for (list, fields) in [
            ("maybeItems", "never"),
            ("maybeItems", "a: never b: never"),
            ("maybeRows", "twice never"),
        ] {
            let log = Arc::new(Log::default());
            log.waits_once.store(true, SeqCst);
            let len = size.items;
            let query = format!(
                "{{ {list}(len: {len}) {{ {fields} }} more: items(len: {len}) {{ late }} }}"
            );
            let mut answer = start(&size.schema(), &query, &log);
            assert!(poll(&mut answer).is_pending());
            // There is no room for the last list but for one.
            let before = log.made.load(SeqCst);
            assert!(before <= size.at_once + 4, "{fields}: {before}");
            log.wake_all();
            assert!(poll(&mut answer).is_pending());
            log.wake_all();
            assert!(poll(&mut answer).is_pending());
            assert!(
                log.there_are() > size.at_once - 10,
                "{fields}: {}",
                log.there_are()
            );
            let (_, text) = finish(&mut answer, &log, size.at_once + 4);
            assert!(text.contains(r#""never""#), "{fields}");
            assert!(text.contains(":null,\"more\":[{"), "{fields}");
            let last = len - 1;
            let last = format!(r#"{{"late":"late n{last} {last} 7"}}]}}}}"#);
            assert!(text.ends_with(&last), "{fields}");
        }
    }
}

/// The fields of an object are begun as those before them are done, as the items of a list
/// are.
#[test]
fn an_object_goes_on_as_its_fields_are_done() {
    // The list, the field of an item that the fields are in, one of them, what it gives,
    // and whether there is another one after them.
    type Case = (
        &'static str,
        Option<&'static str>,
        &'static str,
        fn(usize) -> String,
        bool,
    );
    let held = |id| format!(r#"{{"late":{}}}"#, 7 * id);
    let cases: [Case; 5] = [
        (
            "items",
            None,
            "late",
            |id| format!(r#""late n{id} {id} 7""#),
            false,
        ),
        (
            "items",
            Some("next"),
            "late",
            |id| format!(r#""late n{id} {} 7""#, id + 1),
            false,
        ),
        // Not all of them wait.
        ("items", None, "seldom", |id| format!("{}", 7 * id), false),
        // The object holds what they are in, and the other one waits before them.
        ("holders", None, "row { late }", held, false),
        ("holders", None, "row { late }", held, true),
    ];
    for size in Size::ALL {
        for (list, inside, field, expected, has_last) in cases {
            let (last, last_given) = if has_last {
                ("waits", r#","waits":7"#)
            } else {
                ("", "")
            };
            let fields: String = (0..size.fields)
                .map(|at| format!("f{at}: {field} "))
                .collect();
            let fields = match inside {
                Some(inside) => format!("{inside} {{ {fields} }}"),
                None => fields + last,
            };
            let given = |id| {
                let value = expected(id);
                let fields: Vec<_> = (0..size.fields)
                    .map(|at| format!(r#""f{at}":{value}"#))
                    .collect();
                let fields = fields.join(",");
                match inside {
                    Some(inside) => format!(r#"{{"{inside}":{{{fields}}}}}"#),
                    None => format!("{{{fields}{last_given}}}"),
                }
            };
            let items: Vec<_> = (0..Size::OBJECTS).map(given).collect();
            let expected = format!(r#"{{"data":{{"{list}":[{}]}}}}"#, items.join(","));
            let query = format!("{{ {list}(len: {}) {{ {fields} }} }}", Size::OBJECTS);
            let schema = size.schema();
            // The first request does not know yet which fields wait.
            for _ in 0..2 {
                let log = Arc::new(Log::default());
                log.waits_once.store(true, SeqCst);
                let mut answer = start(&schema, &query, &log);
                // Each object has one that waits even so.
                let (waits, text) = finish(&mut answer, &log, size.at_once + Size::OBJECTS);
                assert!(text == expected, "{list} {inside:?} {field}");
                assert!(waits > 1, "{list} {inside:?} {field}: {waits}");
            }
        }
    }
}

/// The `items` of [`Query`] with their `late`, in a dynamic schema.
#[cfg(feature = "dynamic-schema")]
fn dynamic_items(waiting: usize) -> AnyExecutor {
    use graphql_turbo::dynamic::{
        Field, FieldFuture, FieldValue, InputValue, Object, Schema, TypeRef,
    };

    let late = Field::new("late", TypeRef::named_nn(TypeRef::STRING), |ctx| {
        FieldFuture::new(async move {
            let id = *ctx.parent_value.try_downcast_ref::<u64>()?;
            let held = Held::new(ctx.ctx);
            held.log.wait().await;
            Ok(Some(Value::from(format!("late n{id} {id} {}", held.value))))
        })
    });
    let items = Field::new("items", TypeRef::named_nn_list_nn("Item"), |ctx| {
        FieldFuture::new(async move {
            let len = ctx.args.try_get("len")?.u64()?;
            Ok(Some(FieldValue::list((0..len).map(FieldValue::owned_any))))
        })
    })
    .argument(InputValue::new("len", TypeRef::named_nn(TypeRef::INT)));
    Schema::build("Query", None, None)
        .register(Object::new("Item").field(late))
        .register(Object::new("Query").field(items))
        .limit_waiting(waiting)
        .finish()
        .unwrap()
        .into_any()
}

/// The schema says how many wait at once, and that refuses nothing.
#[test]
fn as_many_wait_as_the_schema_says() {
    const LEN: usize = Size::FEW.items;

    let schemas = |waiting| {
        [
            Schema::build(Query, EmptyMutation, EmptySubscription)
                .limit_waiting(waiting)
                .finish()
                .unwrap()
                .into_any(),
            #[cfg(feature = "dynamic-schema")]
            dynamic_items(waiting),
        ]
    };
    let fields: String = (0..LEN).map(|at| format!("f{at}: late ")).collect();
    let of_item = |id| format!(r#"{{"late":"late n{id} {id} 7"}}"#);
    let of_items: Vec<_> = (0..LEN).map(of_item).collect();
    let of_fields = |at| format!(r#""f{at}":"late n0 0 7""#);
    let of_fields: Vec<_> = (0..LEN).map(of_fields).collect();
    let of_fields = format!("{{{}}}", of_fields.join(","));
    let cases = [
        // One waits for each item.
        (
            format!("{{ items(len: {LEN}) {{ late }} }}"),
            of_items.join(","),
            [(0, 1), (1, 1), (3, 3), (1_000, LEN)],
        ),
        // The item that the fields are in counts for one of them, so there is one more.
        (
            format!("{{ items(len: 1) {{ {fields} }} }}"),
            of_fields,
            [(0, 1), (1, 2), (3, 4), (1_000, LEN)],
        ),
    ];
    for (query, items, begun) in cases {
        let expected = format!(r#"{{"data":{{"items":[{items}]}}}}"#);
        for (waiting, begun) in begun {
            for schema in schemas(waiting) {
                let log = Arc::new(Log::default());
                log.waits_once.store(true, SeqCst);
                let request = Request::new(&query).data(log.clone());
                let mut answer: Answer = Box::pin(async move { schema.execute(request).await });
                assert!(poll(&mut answer).is_pending());
                assert_eq!(log.made.load(SeqCst), begun, "{waiting}: {query}");
                log.wake_all();
                let (_, text) = finish(&mut answer, &log, begun);
                assert_eq!(text, expected);
            }
        }
    }
}

/// A field that takes all rows at once waits as any other field does.
#[test]
fn columns_wait_as_other_fields_do() {
    const COLUMNS: usize = Size::FEW.fields;

    let fields: String = (0..COLUMNS).map(|at| format!("f{at}: slow ")).collect();
    let row = |id| {
        let fields = (0..COLUMNS).map(|at| format!(r#""f{at}":{}"#, 7 * id));
        format!("{{{}}}", Vec::from_iter(fields).join(","))
    };
    for (list, begun) in [
        // The list that they are in counts for one of them.
        ("rows", [(0, 1), (1, 2), (3, 4), (1_000, COLUMNS)]),
        ("turns", [(0, 1), (1, 1), (3, 1), (1_000, 1)]),
    ] {
        let expected = format!(
            r#"{{"data":{{"{list}":[{},{},{}]}}}}"#,
            row(0),
            row(1),
            row(2)
        );
        let query = format!("{{ {list}(len: 3) {{ {fields} }} }}");
        for (waiting, begun) in begun {
            let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
                .limit_waiting(waiting)
                .finish()
                .unwrap();
            let log = Arc::new(Log::default());
            log.waits_once.store(true, SeqCst);
            let mut answer = start(&schema, &query, &log);
            assert!(poll(&mut answer).is_pending());
            assert_eq!(log.made.load(SeqCst), begun, "{waiting}: {list}");
            log.wake_all();
            let (_, text) = finish(&mut answer, &log, begun);
            assert_eq!(text, expected);
            assert_eq!(log.made.load(SeqCst), COLUMNS);

            // Those that wait are gone with the answer.
            let log = Arc::new(Log::default());
            let mut answer = start(&schema, &query, &log);
            assert!(poll(&mut answer).is_pending());
            drop(answer);
            assert_eq!(log.made.load(SeqCst), begun);
            assert!(log.all_are_dropped());
        }
    }
}

/// Values that are there before the first one is go to their places.
#[test]
fn items_that_are_done_before_the_first_keep_their_order() {
    const LONG: usize = 20_000;
    // Miri takes long for the text. Three of these are long ones.
    const ALL: usize = if cfg!(miri) { 30 } else { 100 };

    struct Texts;

    struct Text {
        id: usize,
    }

    #[Object]
    impl Text {
        async fn text(&self) -> String {
            for _ in 0..if self.id == 0 { 40 } else { self.id * 7 % 5 } {
                tokio::task::yield_now().await;
            }
            // Some are long enough to be kept on their own.
            let len = if self.id % 10 == 9 { LONG } else { self.id % 4 };
            format!("{}{}", self.id, "x".repeat(len))
        }
    }

    #[Object]
    impl Texts {
        async fn texts(&self, len: usize) -> Vec<Text> {
            (0..len).map(|id| Text { id }).collect()
        }
    }

    let text = |id: usize| {
        let len = if id % 10 == 9 { LONG } else { id % 4 };
        format!(r#"{{"text":"{id}{}"}}"#, "x".repeat(len))
    };
    let expected: Vec<_> = (0..ALL).map(text).collect();
    let expected = format!(r#"{{"data":{{"texts":[{}]}}}}"#, expected.join(","));
    // With few that wait, those that are done have to be let in as well.
    for waiting in [0, 1, 7, 1_000] {
        let schema = Schema::build(Texts, EmptyMutation, EmptySubscription)
            .limit_waiting(waiting)
            .finish()
            .unwrap();
        let query = format!("{{ texts(len: {ALL}) {{ text }} }}");
        let mut answer: Answer = Box::pin(async move { schema.execute(query).await });
        let text = loop {
            if let Poll::Ready(response) = poll(&mut answer) {
                break String::from_utf8(response.into_json_text()).unwrap();
            }
        };
        assert!(text == expected, "{waiting}");
    }
}

/// The fields of a mutation are begun one after the other, and none after one whose error
/// leaves nothing of the response.
#[test]
fn the_fields_of_a_mutation_are_begun_in_turn() {
    struct Mutation;

    #[Object]
    impl Mutation {
        async fn waits(&self, ctx: &Context<'_>) -> usize {
            let held = Held::new(ctx);
            held.log.wait().await;
            *held.value
        }

        async fn fails(&self, ctx: &Context<'_>) -> Result<usize> {
            let held = Held::new(ctx);
            held.log.wait().await;
            Err("no".into())
        }
    }

    #[cfg(feature = "dynamic-schema")]
    fn dynamic() -> AnyExecutor {
        use graphql_turbo::dynamic::{Field, FieldFuture, Object, Schema, TypeRef};

        let field = |name: &str, fails: bool| {
            Field::new(name, TypeRef::named_nn(TypeRef::INT), move |ctx| {
                FieldFuture::new(async move {
                    let held = Held::new(ctx.ctx);
                    held.log.wait().await;
                    if fails {
                        return Err("no".into());
                    }
                    Ok(Some(Value::from(*held.value)))
                })
            })
        };
        Schema::build("Query", Some("Mutation"), None)
            .register(Object::new("Query").field(field("waits", false)))
            .register(
                Object::new("Mutation")
                    .field(field("waits", false))
                    .field(field("fails", true)),
            )
            .finish()
            .unwrap()
            .into_any()
    }

    let schemas = [
        Schema::new(Query, Mutation, EmptySubscription)
            .unwrap()
            .into_any(),
        #[cfg(feature = "dynamic-schema")]
        dynamic(),
    ];
    for schema in schemas {
        for (query, made) in [
            ("mutation { a: waits b: waits c: waits }", 3),
            ("mutation { a: waits fails c: waits }", 2),
        ] {
            let log = Arc::new(Log::default());
            log.waits_once.store(true, SeqCst);
            let (schema, request) = (schema.clone(), Request::new(query).data(log.clone()));
            let mut answer: Answer = Box::pin(async move { schema.execute(request).await });
            let (waits, text) = finish(&mut answer, &log, 1);
            assert_eq!((waits, log.made.load(SeqCst)), (made, made), "{query}");
            let has_data = text.contains(r#""data":{"a":7,"b":7,"c":7}"#);
            assert_eq!(has_data, made == 3, "{text}");
        }
    }
}

struct Entities;

#[Object(name = "Query")]
impl Entities {
    #[graphql(entity)]
    async fn find_item(&self, id: usize) -> Item {
        Item {
            id,
            name: format!("n{id}"),
        }
    }
}

/// The same entities as those of [`Entities`].
#[cfg(feature = "dynamic-schema")]
fn dynamic_entities(size: Size) -> AnyExecutor {
    use graphql_turbo::dynamic::{Field, FieldFuture, FieldValue, Object, Schema, TypeRef};

    let late = Field::new("late", TypeRef::named_nn(TypeRef::STRING), |ctx| {
        FieldFuture::new(async move {
            let id = *ctx.parent_value.try_downcast_ref::<u64>()?;
            let held = Held::new(ctx.ctx);
            held.log.wait().await;
            Ok(Some(Value::from(format!("late n{id} {id} {}", held.value))))
        })
    });
    let id = Field::new("id", TypeRef::named_nn(TypeRef::INT), |ctx| {
        let id = ctx.parent_value.try_downcast_ref::<u64>();
        FieldFuture::from_value(id.ok().map(|id| Value::from(*id)))
    });
    let none = Field::new("none", TypeRef::named(TypeRef::INT), |_| {
        FieldFuture::from_value(None)
    });
    let schema = Schema::build("Query", None, None)
        .register(Object::new("Item").field(id).field(late).key("id"))
        .register(Object::new("Query").field(none))
        .entity_resolver(|ctx| {
            FieldFuture::new(async move {
                let mut items = Vec::new();
                for item in ctx.args.try_get("representations")?.list()?.iter() {
                    let id = item.object()?.try_get("id")?.u64()?;
                    items.push(FieldValue::owned_any(id).with_type("Item"));
                }
                Ok(Some(FieldValue::list(items)))
            })
        });
    match size.limit {
        Some(limit) => schema.limit_waiting(limit),
        None => schema,
    }
    .finish()
    .unwrap()
    .into_any()
}

fn static_entities(size: Size) -> AnyExecutor {
    let schema = Schema::build(Entities, EmptyMutation, EmptySubscription);
    match size.limit {
        Some(limit) => schema.limit_waiting(limit),
        None => schema,
    }
    .finish()
    .unwrap()
    .into_any()
}

/// They are a list as any other.
#[test]
fn the_entities_go_on_as_some_are_done() {
    for size in Size::ALL {
        let schemas = [
            static_entities(*size),
            #[cfg(feature = "dynamic-schema")]
            dynamic_entities(*size),
        ];
        let given = |id: usize| value!({ "__typename": "Item", "id": id });
        let given = Value::List((0..size.items).map(given).collect());
        let items = |id| format!(r#"{{"id":{id},"late":"late n{id} {id} 7"}}"#);
        let items: Vec<_> = (0..size.items).map(items).collect();
        let expected = format!(r#"{{"data":{{"_entities":[{}]}}}}"#, items.join(","));
        for schema in schemas {
            let log = Arc::new(Log::default());
            log.waits_once.store(true, SeqCst);
            let query = concat!(
                "query($r: [_Any!]!) ",
                "{ _entities(representations: $r) { ... on Item { id late } } }"
            );
            let request = Request::new(query)
                .variables(Variables::from_value(value!({ "r": (given.clone()) })))
                .data(log.clone());
            let mut answer: Answer = Box::pin(async move { schema.execute(request).await });
            let (waits, text) = finish(&mut answer, &log, size.at_once + 1);
            assert!(text == expected, "{}", &text[..200]);
            assert!(waits >= size.items / size.at_once, "{waits}");
        }
    }
}
