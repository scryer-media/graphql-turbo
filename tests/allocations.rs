// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! How often the library allocates while it builds a schema and while it
//! answers a request. On its own, since it counts every allocation of a thread.

#![cfg(feature = "resolvers")]

use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    future::poll_fn,
    pin::pin,
    task::{Poll, Waker},
};

use futures_util::{FutureExt, Stream, StreamExt};
use graphql_turbo::{
    connection::{Connection, Edge},
    *,
};

struct Counting;

thread_local! {
    static ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
    static BYTES: Cell<usize> = const { Cell::new(0) };
}

// SAFETY: every call goes on to the allocator of the system as it is.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATIONS.set(ALLOCATIONS.get() + 1);
        BYTES.set(BYTES.get() + layout.size());
        // SAFETY: the caller keeps the rules of `alloc`.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, memory: *mut u8, layout: Layout) {
        // SAFETY: the memory is from `alloc`, which got it from `System`.
        unsafe { System.dealloc(memory, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

fn count<T>(work: impl FnOnce() -> T) -> (usize, usize, T) {
    let before = (ALLOCATIONS.get(), BYTES.get());
    let done = work();
    (ALLOCATIONS.get() - before.0, BYTES.get() - before.1, done)
}

/// An item of a list.
#[derive(SimpleObject)]
struct Item {
    /// The id.
    id: i32,
    /// The title, which has a quote to escape.
    title: String,
    /// The note.
    note: Option<String>,
    /// The score.
    score: f64,
}

struct Shown<'a>(&'a Item);

#[Object]
impl Shown<'_> {
    /// Borrowed from the item.
    async fn title(&self) -> &str {
        &self.0.title
    }

    /// Not a number the item holds.
    async fn double(&self, #[graphql(default = 2)] by: i32) -> i32 {
        self.0.id * by
    }

    /// Waits for one turn.
    async fn waits(&self) -> i32 {
        let mut is_over = false;
        poll_fn(|cx| {
            if std::mem::replace(&mut is_over, true) {
                return Poll::Ready(());
            }
            cx.waker().wake_by_ref();
            Poll::Pending
        })
        .await;
        self.0.id
    }

    /// Waits for something.
    async fn late(&self) -> i32 {
        futures_util::future::ready(self.0.id).await
    }
}

struct Query {
    items: Vec<Item>,
}

#[Object]
impl Query {
    /// The items as they are held.
    async fn items(&self, first: usize) -> &[Item] {
        &self.items[..first]
    }

    /// The items as a page of them.
    async fn page(&self, first: usize) -> Connection<i32, &Item> {
        let mut page = Connection::new(false, true);
        page.edges.reserve_exact(first);
        for item in &self.items[..first] {
            page.edges.push(Edge::new(item.id, item));
        }
        page
    }

    /// As a number of 64 bits, in the three ways to make a scalar of it.
    async fn longs(&self, first: usize) -> Vec<Longs> {
        let long = |id: i32| i64::MAX - i64::from(id);
        self.items[..first]
            .iter()
            .map(|item| Longs {
                new_type: Long(long(item.id)),
                serde: Tick(long(item.id)),
                by_hand: Mask(long(item.id)),
            })
            .collect()
    }

    /// Scalars that are text, each made by a resolver.
    async fn made(&self, first: usize) -> Vec<Made> {
        self.items[..first]
            .iter()
            .map(|item| Made(item.id))
            .collect()
    }

    /// The items behind resolvers.
    async fn shown(&self, first: usize) -> Vec<Shown<'_>> {
        self.items[..first].iter().map(Shown).collect()
    }
}

struct Made(i32);

/// As resolvers return them: none is held by the object.
#[Object]
impl Made {
    async fn at(&self) -> DateTime {
        DateTime::from_unix(i64::from(self.0), 999_999_999).unwrap()
    }

    async fn day(&self) -> Option<Date> {
        Date::new(2026, 12, 24).ok()
    }

    async fn time(&self) -> Result<LocalTime> {
        Ok(LocalTime::new(23, 59, 59, 999_999_999)?)
    }

    async fn uuid(&self) -> Uuid {
        Uuid([0xab; 16])
    }

    async fn took(&self) -> std::time::Duration {
        std::time::Duration::MAX
    }
}

#[cfg(feature = "chrono")]
struct ChronoMade;

#[cfg(feature = "chrono")]
#[Object]
impl ChronoMade {
    async fn at(&self) -> chrono::DateTime<chrono::Utc> {
        chrono::DateTime::from_timestamp(0, 999_999_999).unwrap()
    }

    async fn day(&self) -> chrono::NaiveDate {
        chrono::NaiveDate::from_ymd_opt(1, 2, 3).unwrap()
    }

    async fn time(&self) -> chrono::NaiveTime {
        chrono::NaiveTime::MIN
    }
}

#[derive(NewType)]
#[graphql(name = "Long")]
struct Long(i64);

#[derive(serde::Serialize, serde::Deserialize)]
struct Tick(i64);

scalar!(Tick);

struct Mask(i64);

#[Scalar]
impl ScalarType for Mask {
    fn parse(value: Value) -> InputValueResult<Self> {
        Err(InputValueError::expected_type(value))
    }

    fn to_value(&self) -> Value {
        self.0.into()
    }
}

#[derive(SimpleObject)]
#[graphql(complex)]
struct Longs {
    new_type: Long,
    serde: Tick,
    by_hand: Mask,
}

#[ComplexObject]
impl Longs {
    async fn returned(&self) -> Long {
        Long(self.new_type.0)
    }

    async fn returned_serde(&self) -> Tick {
        Tick(self.serde.0)
    }
}

type Items = Schema<Query, EmptyMutation, EmptySubscription>;

fn schema() -> Items {
    let items = (0..400)
        .map(|id| Item {
            id,
            title: format!("The \"title\" of item {id}"),
            note: (id % 2 == 0).then(|| "A note".repeat(10)),
            score: f64::from(id) / 4.0,
        })
        .collect();
    Schema::build(Query { items }, EmptyMutation, EmptySubscription)
        .document_cache(DocumentCacheOptions {
            entries: 1 << 20,
            ..Default::default()
        })
        .finish()
        .unwrap()
}

/// The allocations and their bytes for a query that the schema has seen.
fn run(schema: &Items, fields: &str, first: usize) -> (usize, usize) {
    let request = || {
        Request::new(format!("query($first: Int!) {{ {fields} }}"))
            .variables(Variables::from_value(value!({ "first": first })))
    };
    let execute = |request| {
        let response = schema.execute(request).now_or_never().unwrap();
        assert!(response.is_ok(), "{:?}", response.errors);
        response
    };
    execute(request());
    let request = request();
    let (allocations, bytes, _response) = count(|| execute(request));
    println!("{first} of {fields}: {allocations} allocations, {bytes} bytes");
    (allocations, bytes)
}

/// The text of the query, the future of the request and that of its execution, the
/// state that all resolvers share, and the text of the response.
#[test]
fn the_smallest_query_takes_four_allocations() {
    let schema = schema();
    let answer = || {
        let response = schema.execute("{ __typename }").now_or_never().unwrap();
        response.into_json_text()
    };
    for _ in 0..3 {
        answer();
    }
    let (allocations, bytes, text) = count(answer);
    assert_eq!(text, br#"{"data":{"__typename":"Query"}}"#);
    assert_eq!(allocations, 4, "{bytes} bytes");
    // What a request that runs takes in all. With a box for the future that runs
    // the operation it was 1,451.
    // What a response can leave for later is a pointer in it and what its parts share.
    let most = if cfg!(feature = "incremental-delivery") {
        992
    } else {
        976
    };
    assert!(bytes <= most, "{bytes} bytes");
}

/// The text of a list is moved out once all items are in it, and nothing is made in its
/// place. Each of the ten lists has an item that waits, so none is written at once.
/// A body without variables is read with as little as one that does not name them.
#[test]
fn variables_that_are_not_there_take_nothing() {
    let read = |members: &str| {
        let body = format!(r#"{{"query":"{{ a }}"{members}}}"#);
        let (allocations, bytes, request) = count(|| {
            let body = http::receive_json(body.as_bytes());
            body.now_or_never().unwrap().unwrap()
        });
        assert!(request.variables.is_empty());
        (allocations, bytes)
    };
    let without = read("");
    for members in [
        r#","variables":{}"#,
        r#","variables":null"#,
        r#","variables": { }"#,
    ] {
        assert_eq!(read(members), without, "{members}");
    }
}

#[test]
fn a_list_that_waits_leaves_no_text_behind() {
    let schema = schema();
    let run = |lists: usize| {
        let lists: String = (0..lists)
            .map(|at| format!("l{at}: shown(first: 1) {{ waits }} "))
            .collect();
        let request = || Request::new(format!("{{ {lists}}}"));
        let execute = |request| {
            let mut response = pin!(schema.execute(request));
            let mut cx = std::task::Context::from_waker(Waker::noop());
            for _ in 0..100 {
                if let Poll::Ready(response) = response.as_mut().poll(&mut cx) {
                    assert!(response.is_ok(), "{:?}", response.errors);
                    return;
                }
            }
            panic!("it still waits");
        };
        // Buffers of a thread that were used before are used again.
        for _ in 0..3 {
            execute(request());
        }
        let request = request();
        let (allocations, bytes, ()) = count(|| execute(request));
        println!("{allocations} allocations, {bytes} bytes");
        allocations
    };
    // Without optimizations the future of a list beside others has a box of its own.
    let boxes = if cfg!(unoptimized) { 9 } else { 0 };
    assert_eq!((run(1), run(10)), (10, 29 + boxes));
}

/// Buffers double, so more objects take a few more allocations at most.
const GROWTH: usize = 12;
/// For the wakers of 300 more items that wait: at most two for each 64 of them, and the
/// list of them.
const WAKERS: usize = 14;

#[test]
fn held_fields_and_resolvers_that_do_not_wait_allocate_nothing() {
    let schema = schema();
    for fields in [
        "items(first: $first) { id title note score }",
        "items(first: $first) { id id2: id t2: title title note score n: note }",
        "shown(first: $first) { title double t: double(by: 3) }",
        "made(first: $first) { at day time uuid took }",
        "longs(first: $first) { newType serde byHand returned returnedSerde }",
    ] {
        let (few, _) = run(&schema, fields, 100);
        let (many, _) = run(&schema, fields, 400);
        assert!(few <= 60, "{fields}: {few}");
        assert!(
            many <= few + GROWTH,
            "{fields}: {few} for 100, {many} for 400"
        );
    }
}

#[cfg(feature = "chrono")]
#[test]
fn dates_of_chrono_are_not_made_into_strings() {
    struct Query;

    #[Object]
    impl Query {
        async fn made(&self, first: usize) -> Vec<ChronoMade> {
            (0..first).map(|_| ChronoMade).collect()
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let run = |first: usize| {
        let request = || format!("{{ made(first: {first}) {{ at time }} }}");
        schema.execute(request()).now_or_never().unwrap();
        let request = request();
        let (allocations, _, response) = count(|| schema.execute(request).now_or_never().unwrap());
        assert!(response.is_ok(), "{:?}", response.errors);
        allocations
    };
    let (few, many) = (run(100), run(400));
    assert!(many <= few + GROWTH, "{few} for 100, {many} for 400");
    let response = schema
        .execute("{ made(first: 1) { at day } }")
        .now_or_never()
        .unwrap();
    let made = value!([{
        "at": "1970-01-01T00:00:00.999999999Z",
        "day": "0001-02-03",
    }]);
    assert_eq!(response.data, value!({ "made": made }));
}

#[cfg(all(feature = "time", feature = "jiff"))]
#[test]
fn times_of_time_and_jiff_are_not_made_into_strings() {
    use jiff::civil;

    struct Made;

    #[Object]
    impl Made {
        async fn at(&self) -> time::OffsetDateTime {
            time::OffsetDateTime::UNIX_EPOCH + time::Duration::milliseconds(1_250)
        }

        async fn day(&self) -> time::Date {
            time::OffsetDateTime::UNIX_EPOCH.date()
        }

        async fn local(&self) -> time::PrimitiveDateTime {
            time::OffsetDateTime::UNIX_EPOCH.date().midnight()
        }

        async fn utc(&self) -> time::UtcDateTime {
            time::UtcDateTime::UNIX_EPOCH
        }

        async fn instant(&self) -> time::Timestamp {
            time::OffsetDateTime::UNIX_EPOCH.into()
        }

        async fn time(&self) -> time::Time {
            time::Time::MIDNIGHT
        }

        async fn took(&self) -> time::Duration {
            time::Duration::minutes(90)
        }

        async fn jiff_at(&self) -> jiff::Timestamp {
            jiff::Timestamp::UNIX_EPOCH
        }

        async fn jiff_day(&self) -> civil::Date {
            civil::Date::ZERO
        }

        async fn jiff_time(&self) -> civil::Time {
            civil::Time::MAX
        }

        async fn jiff_local(&self) -> civil::DateTime {
            civil::DateTime::ZERO
        }

        async fn zone(&self) -> jiff::tz::TimeZone {
            jiff::tz::TimeZone::UTC
        }

        async fn span(&self) -> jiff::Span {
            jiff::Span::new()
                .years(1)
                .months(2)
                .days(10)
                .hours(2)
                .minutes(30)
        }

        async fn no_span(&self) -> jiff::Span {
            jiff::Span::new()
        }
    }

    struct Query;

    #[Object]
    impl Query {
        async fn made(&self, first: usize) -> Vec<Made> {
            (0..first).map(|_| Made).collect()
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let run = |first: usize| {
        let fields = "at day local utc instant time took jiffAt jiffDay jiffTime jiffLocal \
                      zone span noSpan";
        let request = || format!("{{ made(first: {first}) {{ {fields} }} }}");
        schema.execute(request()).now_or_never().unwrap();
        let request = request();
        let (allocations, _, response) = count(|| schema.execute(request).now_or_never().unwrap());
        assert!(response.is_ok(), "{:?}", response.errors);
        (allocations, response.data)
    };
    let ((few, _), (many, _)) = (run(100), run(400));
    assert!(many <= few + GROWTH, "{few} for 100, {many} for 400");
    let made = value!([{
        "at": "1970-01-01T00:00:01.250Z",
        "day": "1970-01-01",
        "local": "1970-01-01T00:00:00",
        "utc": "1970-01-01T00:00:00Z",
        "instant": "1970-01-01T00:00:00Z",
        "time": "00:00:00",
        "took": "PT1H30M",
        "jiffAt": "1970-01-01T00:00:00Z",
        "jiffDay": "0000-01-01",
        "jiffTime": "23:59:59.999999999",
        "jiffLocal": "0000-01-01T00:00:00",
        "zone": "UTC",
        "span": "P1Y2M10DT2H30M",
        "noSpan": "PT0S",
    }]);
    assert_eq!(run(1).1, value!({ "made": made }));
}

#[test]
fn an_edge_allocates_nothing() {
    let schema = schema();
    let fields =
        "page(first: $first) { edges { cursor node { id title } } pageInfo { endCursor } }";
    let (few, _) = run(&schema, fields, 100);
    let (many, _) = run(&schema, fields, 400);
    assert!(few <= 60, "{few}");
    assert!(many <= few + GROWTH, "{few} for 100, {many} for 400");
}

/// The text of a list is not made by doubling a small one over and over, which
/// takes more than twice the memory of the answer.
#[test]
fn the_text_of_a_list_is_made_once() {
    let schema = schema();
    let answer = |first: usize| {
        let request = Request::new(format!("{{ items(first: {first}) {{ id title note }} }}"));
        schema.execute(request).now_or_never().unwrap()
    };
    let text = answer(400).to_json().len();
    let fields = "items(first: $first) { id title note }";
    let (_, few) = run(&schema, fields, 1);
    let (_, many) = run(&schema, fields, 400);
    assert!(text > 30_000, "{text}");
    // It grows twice, to four times what there is. By doubling it would take more than
    // two times the text.
    assert!(
        many - few < 7 * text / 4,
        "{few} for 1, {many} for 400, which are {text} long"
    );
}

/// An object that waits takes its own future, and one piece of memory for all else:
/// what its fields borrow, where they are up to, and their futures, also if there is
/// only one.
#[test]
fn fields_that_wait_share_their_memory() {
    let schema = schema();
    for fields in [
        "shown(first: $first) { late }",
        "shown(first: $first) { late title }",
        "shown(first: $first) { late l2: late title l3: late }",
    ] {
        let (few, _) = run(&schema, fields, 100);
        let (many, _) = run(&schema, fields, 400);
        assert!(
            many <= few + 2 * 300 + GROWTH,
            "{fields}: {few} for 100, {many} for 400"
        );
    }
}

/// In a list that waits, the futures of the items and the memory of their objects are
/// together, for more of them each time.
#[test]
fn items_that_wait_share_their_memory() {
    /// Each piece is at most this large, with a few hundred bytes for an item.
    const PIECE: usize = 32 * 1024;
    let schema = schema();
    let query = "query($first: Int!) { shown(first: $first) { waits } }";
    let take = |first: usize| {
        let request =
            || Request::new(query).variables(Variables::from_value(value!({ "first": first })));
        let execute = |request| {
            let mut response = pin!(schema.execute(request));
            let mut cx = std::task::Context::from_waker(Waker::noop());
            assert!(response.as_mut().poll(&mut cx).is_pending());
            let Poll::Ready(response) = response.as_mut().poll(&mut cx) else {
                panic!("it still waits");
            };
            assert!(response.is_ok(), "{:?}", response.errors);
        };
        execute(request());
        let request = request();
        let (allocations, bytes, ()) = count(|| execute(request));
        println!("{first}: {allocations} allocations, {bytes} bytes");
        (allocations, bytes)
    };
    let ((few, few_bytes), (many, many_bytes)) = (take(100), take(400));
    let pieces = (many_bytes - few_bytes).div_ceil(PIECE);
    // Those that wait are 300 more.
    assert!(
        many <= few + pieces + GROWTH + WAKERS,
        "{few} for 100, {many} for 400"
    );
}

#[test]
fn a_schema_borrows_what_the_program_holds() {
    let (allocations, bytes, _schema) = count(schema);
    println!("schema: {allocations} allocations, {bytes} bytes");
    // 600 of them are the texts of the items.
    assert!(allocations <= 600 + 250, "{allocations}");
}

/// The text of an argument is in the document or in the variables, so a
/// resolver that borrows it costs what one that takes a number does.
#[test]
fn borrowed_text_allocates_nothing() {
    use std::borrow::Cow;

    struct Query;

    #[Object]
    impl Query {
        async fn number(&self, it: i32) -> i32 {
            it
        }

        async fn owned(&self, it: String) -> usize {
            it.len()
        }

        async fn borrowed(&self, #[graphql(validator(min_length = 1))] it: &str) -> usize {
            it.len()
        }

        async fn optional(&self, #[graphql(default = "a")] it: &str) -> usize {
            it.len()
        }

        async fn either(&self, it: Option<Cow<'_, str>>) -> Option<usize> {
            it.map(|it| it.len())
        }

        /// Text goes out as it is.
        async fn same<'a>(&self, it: &'a str) -> &'a str {
            it
        }

        async fn fixed(&self, it: i32) -> &'static str {
            ["zero", "one"][usize::from(it > 0)]
        }

        async fn fixed_or_not(&self, it: i32) -> Cow<'_, str> {
            Cow::Borrowed(["zero", "one"][usize::from(it > 0)])
        }
    }

    let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
        .document_cache(DocumentCacheOptions::default())
        .finish()
        .unwrap();
    let literal = |field: &str, value: &str, _: Value| {
        let fields: String = (0..100)
            .map(|at| format!("f{at}: {field}(it: {value}) "))
            .collect();
        Request::new(format!("{{ {fields} }}"))
    };
    let variable = |field: &str, value: &str, given: Value| {
        let ty = match value.starts_with('"') {
            true => "String!",
            false => "Int!",
        };
        let fields: String = (0..100)
            .map(|at| format!("f{at}: {field}(it: $it) "))
            .collect();
        Request::new(format!("query($it: {ty}) {{ {fields} }}"))
            .variables(Variables::from_value(value!({ "it": given })))
    };
    type Make<'a> = &'a dyn Fn(&str, &str, Value) -> Request;
    for make in [&literal as Make<'_>, &variable] {
        // Of a query that is new, and of one that the schema has seen.
        let run = |field: &str, value: &str, given: Value| {
            let requests = [0; 3].map(|_| make(field, value, given.clone()));
            requests.map(|request| {
                let (allocations, _, response) =
                    count(|| schema.execute(request).now_or_never().unwrap());
                assert!(response.is_ok(), "{:?}", response.errors);
                allocations
            })
        };
        let [.., seen] = run("number", "1", value!(1));
        let text = || value!("some text");
        for field in ["borrowed", "optional", "either", "same"] {
            let [.., borrowed] = run(field, "\"some text\"", text());
            println!("{field}: {borrowed} allocations, {seen} with a number");
            // What it returns may make the buffer of the response grow.
            assert!(borrowed <= seen + 2, "{field}: {borrowed}, {seen}");
        }
        for field in ["fixed", "fixedOrNot"] {
            let [.., fixed] = run(field, "1", value!(1));
            assert!(fixed <= seen + 2, "{field}: {fixed}, {seen}");
        }
        let [new_owned, _, owned] = run("owned", "\"some text\"", text());
        assert_eq!(owned, seen + 100);
        // As it is with a document that has to be read first.
        let [new, ..] = run("borrowed", "\"text\"", text());
        assert!(new + 95 <= new_owned, "{new}, {new_owned}");
    }
}

#[derive(Enum, Copy, Clone, Eq, PartialEq)]
enum Size {
    Small,
    Large,
}

#[derive(InputObject)]
struct Point {
    x: i32,
    y: i32,
    #[graphql(default = 7)]
    z: i32,
    size: Option<Size>,
}

#[derive(InputObject)]
struct Named {
    name: String,
    #[graphql(flatten)]
    at: Point,
}

#[derive(InputObject)]
struct Shape {
    center: Point,
    rest: Vec<Point>,
}

#[derive(OneofObject)]
enum Pick {
    Number(i32),
    Point(Point),
}

#[derive(NewType)]
struct Meters(i32);

/// What is left of the value of a variable.
struct Reader;

#[Object]
impl Reader {
    async fn number(&self, it: Option<i32>) -> i32 {
        it.unwrap_or(-1)
    }

    async fn meters(&self, it: Option<Meters>) -> i32 {
        it.map_or(-1, |it| it.0)
    }

    async fn text(&self, it: Option<String>) -> i32 {
        it.map_or(-1, |it| it.len() as i32)
    }

    async fn size(&self, it: Option<Size>) -> i32 {
        it.map_or(-1, |it| it as i32)
    }

    async fn numbers(&self, it: Option<Vec<i32>>) -> i32 {
        it.map_or(-1, |it| it.iter().sum())
    }

    async fn point(&self, it: Option<Point>) -> i32 {
        it.map_or(-1, |it| {
            it.x + it.y + it.z + it.size.map_or(0, |it| it as i32)
        })
    }

    async fn named(&self, it: Option<Named>) -> i32 {
        it.map_or(-1, |it| it.name.len() as i32 + it.at.z)
    }

    async fn shape(&self, it: Option<Shape>) -> i32 {
        it.map_or(-1, |it| {
            it.center.x + it.rest.iter().map(|it| it.y).sum::<i32>()
        })
    }

    async fn pick(&self, it: Option<Pick>) -> i32 {
        it.map_or(-1, |it| match it {
            Pick::Number(number) => number,
            Pick::Point(point) => point.x,
        })
    }

    async fn maybe(&self, it: MaybeUndefined<i32>) -> i32 {
        match it {
            MaybeUndefined::Undefined => -2,
            MaybeUndefined::Null => -1,
            MaybeUndefined::Value(it) => it,
        }
    }
}

struct Root;

#[Object]
impl Root {
    async fn reader(&self) -> Reader {
        Reader
    }
}

struct Changes;

#[Object]
impl Changes {
    async fn reader(&self) -> Reader {
        Reader
    }
}

struct Events;

#[Subscription]
impl Events {
    async fn reader(&self) -> impl Stream<Item = Reader> {
        futures_util::stream::iter([Reader])
    }
}

/// A variable is read where the request has it, once for each argument that it is
/// given for. All that is allocated is what the type of the argument keeps.
#[test]
fn a_variable_is_not_copied_to_be_read() {
    const TIMES: usize = 100;
    let schema = Schema::build(Root, Changes, Events)
        .document_cache(DocumentCacheOptions::default())
        .finish()
        .unwrap();
    let point = || value!({ "x": 1, "y": 2, "size": "LARGE" });
    let points = Value::List(vec![point(); 20]);
    // The field, the type of the variable, its value, what is allocated for each
    // argument, and the answer.
    let cases = [
        ("number", "Int", Some(value!(3)), 0, 3),
        ("number", "Int", Some(value!(null)), 0, -1),
        ("number", "Int", None, 0, -1),
        ("number", "Int = 5", None, 0, 5),
        ("meters", "Int", Some(value!(3)), 0, 3),
        ("maybe", "Int", Some(value!(3)), 0, 3),
        ("maybe", "Int", Some(value!(null)), 0, -1),
        ("maybe", "Int", None, 0, -2),
        ("size", "Size", Some(value!("LARGE")), 0, 1),
        ("size", "Size = LARGE", None, 0, 1),
        ("text", "String", Some(value!("four")), 1, 4),
        ("text", "String = \"four\"", None, 1, 4),
        ("numbers", "[Int!]", Some(value!([1, 2, 3, 4, 5, 6])), 1, 21),
        ("numbers", "[Int!]", Some(value!(3)), 1, 3),
        ("numbers", "[Int!] = [1, 2]", None, 1, 3),
        ("point", "Point", Some(point()), 0, 11),
        ("point", "Point = { x: 3, y: 4 }", None, 0, 14),
        (
            "named",
            "Named",
            Some(value!({ "name": "four", "x": 1, "y": 2, "z": 3 })),
            1,
            7,
        ),
        (
            "shape",
            "Shape",
            Some(value!({ "center": point(), "rest": points })),
            1,
            41,
        ),
        ("pick", "Pick", Some(value!({ "point": point() })), 0, 1),
        ("pick", "Pick", Some(value!({ "number": 9 })), 0, 9),
    ];
    for way in ["query", "mutation", "subscription", "batch"] {
        for (field, ty, value, each, answer) in &cases {
            let operation = if way == "batch" { "query" } else { way };
            let run = |times: usize, answer: &i32| {
                let fields: String = (0..times)
                    .map(|at| format!("f{at}: {field}(it: $it) "))
                    .collect();
                let request = || {
                    let mut variables = Variables::default();
                    if let Some(value) = value {
                        variables.insert(Name::new("it"), value.clone());
                    }
                    Request::new(format!(
                        "{operation}($it: {ty}) {{ reader {{ {fields} }} }}"
                    ))
                    .variables(variables)
                };
                let execute = |request: Request, other: Request| match way {
                    "subscription" => {
                        let mut stream = schema.execute_stream(request);
                        vec![stream.next().now_or_never().unwrap().unwrap()]
                    }
                    "batch" => {
                        let batch = BatchRequest::Batch(vec![request, other]);
                        match schema.execute_batch(batch).now_or_never().unwrap() {
                            BatchResponse::Batch(responses) => responses,
                            BatchResponse::Single(response) => vec![response],
                        }
                    }
                    _ => vec![schema.execute(request).now_or_never().unwrap()],
                };
                execute(request(), request());
                let (one, other) = (request(), request());
                let (allocations, _, responses) = count(|| execute(one, other));
                for response in responses {
                    assert!(response.is_ok(), "{way} {field}: {:?}", response.errors);
                    let Ok(Value::Object(data)) = response.data.into_tree() else {
                        panic!("no data")
                    };
                    let Some(Value::Object(fields)) = data.get("reader") else {
                        panic!("no reader")
                    };
                    assert_eq!(fields.len(), times);
                    assert!(
                        fields.values().all(|it| *it == Value::from(*answer)),
                        "{fields:?}"
                    );
                }
                allocations
            };
            let requests = if way == "batch" { 2 } else { 1 };
            let (few, many) = (run(TIMES, answer), run(2 * TIMES, answer));
            let expected = each * TIMES * requests;
            println!("{way} {field}({ty}): {few}, {many}");
            assert!(
                many <= few + expected + GROWTH * requests,
                "{way} {field}({ty}): {few} for {TIMES} arguments, {many} for twice as many"
            );
        }
    }
}

/// A list or an object that is written in the query is read there, and what a variable
/// in it stands for is read where the request has it.
#[test]
fn a_literal_is_not_copied_to_be_read() {
    const TIMES: usize = 100;
    let schema = Schema::build(Root, Changes, Events)
        .document_cache(DocumentCacheOptions::default())
        .finish()
        .unwrap();
    // The field, what is written, what is allocated for each argument, and the answer.
    let cases = [
        ("numbers", "[1, $one, 3]", 1, 5),
        ("numbers", "[]", 0, 0),
        ("point", "{ x: 3, y: $one }", 0, 11),
        ("point", "{ x: 3, y: $one, z: $none, size: LARGE }", 0, 12),
        ("named", "{ name: $text, x: 1, y: 2, z: 3 }", 1, 7),
        (
            "shape",
            "{ center: $point, rest: [$point, { x: 5, y: $one }] }",
            1,
            4,
        ),
        ("shape", "{ center: { x: 1, y: 1 }, rest: $points }", 1, 7),
        ("pick", "{ point: $point }", 0, 1),
        ("pick", "{ number: $one }", 0, 1),
    ];
    let point = || value!({ "x": 1, "y": 2 });
    let point_and_more = || value!([{ "x": 1, "y": 3 }, { "x": 1, "y": 3 }]);
    for (field, written, each, answer) in cases {
        let run = |times: usize| {
            let fields: String = (0..times)
                .map(|at| format!("f{at}: {field}(it: {written}) "))
                .collect();
            let types = [
                ("one", "Int! = 9", value!(1)),
                ("none", "Int", Value::Null),
                ("text", "String!", value!("four")),
                ("point", "Point!", point()),
                ("points", "[Point!]!", point_and_more()),
            ];
            let used = types.iter().filter(|(name, ..)| {
                let after = written.split_once(&format!("${name}")).map(|(_, it)| it);
                after.is_some_and(|it| !it.starts_with(|it: char| it.is_alphanumeric()))
            });
            let mut names = String::new();
            let mut variables = Variables::default();
            for (name, ty, value) in used {
                names += &format!("${name}: {ty} ");
                // This one is left out.
                if *name != "none" {
                    variables.insert(Name::new(*name), value.clone());
                }
            }
            let names = if names.is_empty() {
                names
            } else {
                format!("({names})")
            };
            let request = || {
                Request::new(format!("query {names} {{ reader {{ {fields} }} }}"))
                    .variables(variables.clone())
            };
            let execute = |request| schema.execute(request).now_or_never().unwrap();
            execute(request());
            let request = request();
            let (allocations, _, response) = count(|| execute(request));
            assert!(response.is_ok(), "{field} {written}: {:?}", response.errors);
            let Ok(Value::Object(data)) = response.data.into_tree() else {
                panic!("no data")
            };
            let Some(Value::Object(fields)) = data.get("reader") else {
                panic!("no reader")
            };
            assert_eq!(fields.len(), times);
            assert!(
                fields.values().all(|it| *it == Value::from(answer)),
                "{written}: {fields:?}"
            );
            allocations
        };
        let (few, many) = (run(TIMES), run(2 * TIMES));
        println!("{field}({written}): {few}, {many}");
        assert!(
            many <= few + each * TIMES + GROWTH,
            "{field}({written}): {few} for {TIMES} arguments, {many} for twice as many"
        );
    }
}

/// A long answer is not read to learn that it is no scalar.
#[test]
fn a_long_answer_is_compared_with_a_scalar_without_a_tree() {
    let json = format!("[{}1]", "{\"id\":1},".repeat(1000));
    let answer = Value::Rendered(Rendered::from_json(json).unwrap());
    for scalar in [
        Value::Null,
        Value::from(1),
        Value::from(true),
        Value::from("a"),
    ] {
        let (allocations, _, is_equal) = count(|| answer == scalar);
        assert_eq!((allocations, is_equal), (0, false), "{scalar:?}");
    }
    let (allocations, _, is_null) = count(|| answer.is_null());
    assert_eq!((allocations, is_null), (0, false));
}
