//! How often the library allocates while it builds a schema and while it
//! answers a request. On its own, since it counts every allocation of a thread.

#![cfg(feature = "resolvers")]

use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
};

use futures_util::FutureExt;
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
    assert!(bytes <= 976, "{bytes} bytes");
}

/// Buffers double, so more objects take a few more allocations at most.
const GROWTH: usize = 12;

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
        "at": "1970-01-01T00:00:00.999999999+00:00",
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

        async fn jiff_at(&self) -> jiff::Timestamp {
            jiff::Timestamp::UNIX_EPOCH
        }

        async fn jiff_day(&self) -> civil::Date {
            civil::Date::ZERO
        }

        async fn jiff_time(&self) -> civil::Time {
            civil::Time::MAX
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
        let fields = "at day local jiffAt jiffDay jiffTime span noSpan";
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
        "at": "1970-01-01T00:00:01.25Z",
        "day": "1970-01-01",
        "local": "1970-01-01T00:00:00.0",
        "jiffAt": "1970-01-01T00:00:00Z",
        "jiffDay": "0000-01-01",
        "jiffTime": "23:59:59.999999999",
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
    assert!(
        many - few < text + text / 2,
        "{few} for 1, {many} for 400, which are {text} long"
    );
}

/// An object that waits takes its own future, and one piece of memory for all else:
/// what its fields borrow, where they are up to, and their futures. The future of a
/// single one that waits is alone.
#[test]
fn fields_that_wait_share_their_memory() {
    let schema = schema();
    for (each, fields) in [
        (3, "shown(first: $first) { late title }"),
        (2, "shown(first: $first) { late l2: late title l3: late }"),
    ] {
        let (few, _) = run(&schema, fields, 100);
        let (many, _) = run(&schema, fields, 400);
        assert!(
            many <= few + each * 300 + GROWTH,
            "{fields}: {few} for 100, {many} for 400"
        );
    }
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
