// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What the input values that a request reads take of memory. As many of them as
//! `LimitMode::SafeMax` lets it read have to fit in 2 GiB, whatever they are.

#![cfg(feature = "resolvers")]

use graphql_turbo::{
    EmptyMutation, EmptySubscription, Json, Object, Request, Schema, Value, Variables, value,
};

#[allow(dead_code)]
#[path = "support/counting.rs"]
mod counting;
#[path = "support/items.rs"]
mod items;

/// How many values are read here, and how often that is in the safe maximum.
const VALUES: usize = 200_000;
const TIMES: usize = 10_000_000 / VALUES;
const GIB: usize = 1 << 30;

/// Each of these fields reads the variable, and has the value until all of them do.
const FIELDS: usize = 100;

struct Query;

#[Object]
impl Query {
    async fn keep(&self, of: Json<Value>) -> bool {
        tokio::task::yield_now().await;
        of.0 != Value::Null
    }
}

/// `count` items, each in this many lists.
fn lists(count: usize, levels: usize) -> Value {
    let item = (0..levels).fold(value!(1), |item, _| Value::List(vec![item]));
    Value::List(vec![item; count])
}

/// Lists of values with what each of them counts.
fn shapes() -> Vec<(&'static str, Value)> {
    let all = |weight: usize, item: Value| Value::List(vec![item; VALUES / FIELDS / weight]);
    vec![
        ("numbers", all(1, value!(1))),
        ("empty lists", all(1, value!([]))),
        ("lists of one", all(2, value!([1]))),
        ("lists of five", all(6, value!([1, 1, 1, 1, 1]))),
        ("100 lists in each other", lists(VALUES / FIELDS / 101, 100)),
        ("empty objects", all(1, value!({}))),
        ("objects of one", all(3, value!({ "a": 1 }))),
        (
            "objects of five",
            all(11, value!({ "a": 1, "b": 1, "c": 1, "d": 1, "e": 1 })),
        ),
        ("texts", all(1, Value::from("a".repeat(63)))),
    ]
}

/// A query with all fields, of a variable of this type.
fn query(ty: &str) -> String {
    let fields: String = (0..FIELDS)
        .map(|at| format!("a{at}: keep(of: $v) "))
        .collect();
    format!("query($v: {ty}) {{ {fields} }}")
}

#[track_caller]
fn assert_fits(shape: &str, peak: i64) {
    let peak = usize::try_from(peak).unwrap();
    assert!(
        peak * TIMES < 2 * GIB,
        "{shape}: {} bytes for each value",
        peak / VALUES
    );
}

#[tokio::test]
async fn values_that_are_kept() {
    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let query = query("JSON!");
    for (shape, value) in shapes() {
        let variables = Variables::from_value(value!({ "v": value }));
        let request = Request::new(query.clone()).variables(variables);
        let start = counting::Start::now();
        let response = schema.execute(request).await;
        let peak = start.cost().peak;
        assert_eq!(response.errors, [], "{shape}");
        assert_fits(shape, peak);
    }
}

/// The values that a request has itself, which its size limits.
#[cfg(any(feature = "serde_json", feature = "sonic-rs"))]
#[test]
fn values_that_are_read_from_json() {
    use graphql_turbo::json;

    for (shape, value) in shapes() {
        let all = Value::List(vec![value; FIELDS]);
        let request = value!({ "query": "{ a }", "variables": { "v": all } });
        let text = json::to_string(&request).unwrap();
        let start = counting::Start::now();
        let request: Request = json::from_str(&text).unwrap();
        let peak = start.cost().peak;
        assert_eq!(request.variables.len(), 1);
        assert_fits(shape, peak);
    }
}

#[cfg(feature = "dynamic-schema")]
#[tokio::test]
async fn defaults_of_a_dynamic_schema() {
    use graphql_turbo::dynamic::{
        self, Field, FieldFuture, InputObject, InputValue, Object, TypeRef,
    };

    // Each has an object in it, and counts three with that and its number.
    let outer = InputObject::new("Outer")
        .field(InputValue::new("inner", TypeRef::named("Inner")).default_value(value!({})));
    let inner = InputObject::new("Inner")
        .field(InputValue::new("size", TypeRef::named(TypeRef::INT)).default_value(1));
    let keep = Field::new("keep", TypeRef::named(TypeRef::BOOLEAN), |ctx| {
        FieldFuture::new(async move {
            tokio::task::yield_now().await;
            Ok(Some(Value::from(ctx.args.get("of").is_some())))
        })
    });
    let of = InputValue::new("of", TypeRef::named_nn_list("Outer"));
    let schema = dynamic::Schema::build("Query", None, None)
        .register(Object::new("Query").field(keep.argument(of)))
        .register(outer)
        .register(inner)
        .finish()
        .unwrap();
    let objects = Value::List(vec![value!({}); VALUES / FIELDS / 3]);
    let variables = Variables::from_value(value!({ "v": objects }));
    let request = Request::new(query("[Outer!]")).variables(variables);
    let start = counting::Start::now();
    let response = schema.execute(request).await;
    let peak = start.cost().peak;
    assert_eq!(response.errors, []);
    assert_fits("objects of defaults", peak);
}

/// Input objects whose Rust type takes a lot more than the value that they are read from.
mod large {
    use std::{
        cell::Cell,
        collections::{HashSet, LinkedList, VecDeque},
        sync::Arc,
    };

    use graphql_turbo::*;

    use super::{counting, items::items};

    /// What a value stands for in memory.
    const BYTES: usize = 64;
    const MIB: usize = 1024 * 1024;

    #[derive(InputObject, Clone, Default, PartialEq, Eq, Hash)]
    struct Texts {
        a: Option<String>,
        b: Option<String>,
        c: Option<String>,
        d: Option<String>,
        e: Option<String>,
        f: Option<String>,
        g: Option<String>,
        h: Option<String>,
        i: Option<String>,
        j: Option<String>,
    }

    #[derive(InputObject, Clone, Default, PartialEq, Eq, Hash)]
    struct Filter {
        a: Option<Texts>,
        b: Option<Texts>,
        c: Option<Texts>,
        d: Option<Texts>,
        e: Option<Texts>,
        f: Option<Texts>,
        g: Option<Texts>,
        h: Option<Texts>,
        i: Option<Texts>,
        j: Option<Texts>,
    }

    /// How much a filter counts beyond the value that it is read from.
    const BEYOND: usize = (size_of::<Filter>() - 1) / BYTES;

    #[derive(OneofObject)]
    enum By {
        Id(i32),
        Filter(Filter),
    }

    #[derive(InputObject)]
    struct Flat {
        id: Option<i32>,
        #[graphql(flatten)]
        filter: Filter,
    }

    #[derive(InputObject)]
    #[graphql(concrete(name = "FilterPair", params(Filter)))]
    struct Pair<T: InputType> {
        first: Option<T>,
        second: Option<T>,
    }

    #[derive(InputObject)]
    struct Behind {
        boxed: Option<Box<Filter>>,
        shared: Option<Arc<Filter>>,
    }

    #[derive(Clone)]
    struct Room(#[allow(dead_code)] [u8; 4096]);

    impl Default for Room {
        fn default() -> Self {
            Self([0; 4096])
        }
    }

    /// It has one field in the schema, and takes 4 KiB.
    #[derive(InputObject, Clone)]
    struct Hidden {
        id: Option<i32>,
        #[graphql(skip)]
        room: Room,
    }

    #[derive(InputObject)]
    struct Defaults {
        #[graphql(default_with = "vec![Hidden { id: None, room: Room::default() }; 10]")]
        many: Vec<Hidden>,
    }

    #[derive(InputObject)]
    struct Small {
        a: i32,
        b: Option<i32>,
        c: Option<String>,
    }

    /// The fields of a usual mutation.
    #[derive(InputObject)]
    struct Usual {
        a: Option<String>,
        b: Option<String>,
        c: Option<String>,
        d: Option<String>,
        e: Option<String>,
        f: Option<String>,
        g: Option<String>,
        h: Option<String>,
        i: Option<String>,
        j: Option<String>,
        k: Option<String>,
        l: Option<String>,
        m: Option<String>,
        n: Option<String>,
        o: Option<String>,
        p: Option<String>,
        q: Option<String>,
        r: Option<String>,
        s: Option<String>,
        t: Option<String>,
    }

    thread_local! {
        /// How many resolvers were called.
        static CALLED: Cell<usize> = const { Cell::new(0) };
    }

    /// Has the value until all fields have theirs.
    async fn keep<T>(value: T) -> Option<bool> {
        CALLED.with(|called| called.set(called.get() + 1));
        tokio::task::yield_now().await;
        drop(value);
        Some(true)
    }

    struct Query;

    #[Object]
    impl Query {
        async fn one(&self, of: Filter) -> Option<bool> {
            keep(of).await
        }

        async fn maybe(&self, of: Option<Filter>) -> Option<bool> {
            keep(of).await
        }

        async fn list(&self, of: Vec<Filter>) -> Option<bool> {
            keep(of).await
        }

        async fn nullable(&self, of: Vec<Option<Filter>>) -> Option<bool> {
            keep(of).await
        }

        async fn lists(&self, of: Vec<Vec<Filter>>) -> Option<bool> {
            keep(of).await
        }

        async fn oneofs(&self, of: Vec<By>) -> Option<bool> {
            keep(of).await
        }

        async fn flat(&self, of: Vec<Flat>) -> Option<bool> {
            keep(of).await
        }

        async fn pairs(&self, of: Vec<Pair<Filter>>) -> Option<bool> {
            keep(of).await
        }

        async fn behind(&self, of: Vec<Behind>) -> Option<bool> {
            keep(of).await
        }

        async fn deque(&self, of: VecDeque<Filter>) -> Option<bool> {
            keep(of).await
        }

        async fn linked(&self, of: LinkedList<Filter>) -> Option<bool> {
            keep(of).await
        }

        async fn slice(&self, of: Box<[Filter]>) -> Option<bool> {
            keep(of).await
        }

        async fn set(&self, of: HashSet<Filter>) -> Option<bool> {
            keep(of).await
        }

        async fn defaults(&self, of: Vec<Defaults>) -> Option<bool> {
            keep(of).await
        }

        async fn small(&self, of: Vec<Small>) -> Option<bool> {
            keep(of).await
        }

        async fn usual(&self, of: Usual) -> Option<bool> {
            keep(of).await
        }
    }

    /// The answer, how many resolvers were called for it, and the most memory it took. With
    /// `None` the limit is the default.
    async fn run(limit: Option<usize>, query: &str, of: Option<Value>) -> (Response, usize, usize) {
        let mut schema = Schema::build(Query, EmptyMutation, EmptySubscription);
        if let Some(limit) = limit {
            schema = schema.limit_input_values(limit);
        }
        let schema = schema.finish().unwrap();
        // What is kept for each type is there after the first time.
        let _ = schema.execute("{ __typename }").await;
        let variables = of.map_or(value!({}), |of| value!({ "v": of }));
        let request = Request::new(query).variables(Variables::from_value(variables));
        CALLED.with(|called| called.set(0));
        let start = counting::Start::now();
        let response = schema.execute(request).await;
        let peak = usize::try_from(start.cost().peak).unwrap();
        (response, CALLED.with(Cell::get), peak)
    }

    #[track_caller]
    fn assert_refused(of: &str, (response, called, peak): &(Response, usize, usize), most: usize) {
        let codes: Vec<_> = response.errors.iter().map(|error| error.code).collect();
        assert_eq!(codes, [Some(ErrorCode::TooManyInputValues)], "{of}");
        assert_eq!(*called, 0, "{of}");
        assert!(*peak < most, "{of}: {peak} bytes");
    }

    /// The fields with a list of these objects, the type of an item, and an item that has as
    /// little in it as there can be.
    fn lists() -> Vec<(&'static str, &'static str, Value)> {
        vec![
            ("list", "Filter!", value!({})),
            ("nullable", "Filter", value!(null)),
            ("nullable", "Filter", value!({})),
            ("lists", "[Filter!]!", value!([{}])),
            ("oneofs", "By!", value!({ "id": 1 })),
            ("flat", "Flat!", value!({})),
            ("pairs", "FilterPair!", value!({})),
            ("behind", "Behind!", value!({ "boxed": {} })),
            ("behind", "Behind!", value!({ "shared": {} })),
            ("deque", "Filter!", value!({})),
            ("linked", "Filter!", value!({})),
            ("slice", "Filter!", value!({})),
            ("set", "Filter!", value!({})),
        ]
    }

    fn query(field: &str, item: &str) -> String {
        format!("query($v: [{item}]!) {{ {field}(of: $v) }}")
    }

    /// Those of a request with the default limits.
    #[tokio::test]
    async fn too_many_are_refused_before_there_is_room_for_them() {
        for (field, item, value) in lists() {
            // What is not in the list itself is made one after the other.
            let (limit, most) = match field {
                "lists" | "behind" => (Some(100_000), 16 * MIB),
                _ => (None, MIB),
            };
            let of = Value::List(vec![value.clone(); 300_000]);
            let refused = run(limit, &query(field, item), Some(of)).await;
            assert_refused(&format!("{field} {value}"), &refused, most);
        }
    }

    /// What is read takes no more than twice of what it counts for, whatever has it.
    #[tokio::test]
    async fn as_many_as_are_read_take_no_more_than_they_count() {
        const LIMIT: usize = 100_000;
        for (field, item, value) in lists() {
            let of = Value::List(vec![value.clone(); 200]);
            let fields: String = (0..100)
                .map(|at| format!("a{at}: {field}(of: $v) "))
                .collect();
            let query = format!("query($v: [{item}]!) {{ {fields} }}");
            let (response, called, peak) = run(Some(LIMIT), &query, Some(of)).await;
            let name = format!("{field} {value}");
            assert!((1..100).contains(&called), "{name}: {called}");
            assert_eq!(response.errors.len(), 100 - called, "{name}");
            let code = Some(ErrorCode::TooManyInputValues);
            assert!(response.errors.iter().all(|error| error.code == code));
            assert!(peak < 2 * BYTES * LIMIT, "{name}: {peak} bytes");
        }
    }

    /// `spare` is what the request reads beyond what it has: that much is enough, and one
    /// less is not.
    async fn assert_takes(query: &str, of: Option<Value>, spare: usize) {
        let (response, called, _) = run(Some(spare), query, of.clone()).await;
        assert_eq!(response.errors, [], "{query:.80}");
        assert_eq!(called, 1);
        let refused = run(Some(spare - 1), query, of).await;
        assert_refused(query, &refused, MIB);
    }

    #[tokio::test]
    async fn an_object_counts_for_its_type() {
        assert_eq!(size_of::<Filter>(), 2400);
        assert_eq!(BEYOND, 37);
        // The items of the query are beyond the limit, and so are the variables once.
        let query = "query($v: [Filter!]!) { list(of: $v) }";
        let list = |count: usize| Some(Value::List(vec![value!({}); count]));
        assert_takes(query, list(100), 100 * BEYOND - items(query)).await;
        let twice = "query($v: Filter!) { one(of: $v) b: one(of: $v) }";
        let spare = 2 * (1 + BEYOND) - items(twice) - 1;
        let (response, called, _) = run(Some(spare), twice, Some(value!({}))).await;
        assert_eq!((response.errors.len(), called), (0, 2));
        let (response, called, _) = run(Some(spare - 1), twice, Some(value!({}))).await;
        assert_eq!((response.errors.len(), called), (1, 1));
    }

    /// Nothing was read for it.
    #[tokio::test]
    async fn an_argument_that_is_left_out_counts_nothing() {
        let (response, called, _) = run(Some(0), "{ maybe a: maybe }", None).await;
        assert_eq!((response.errors.len(), called), (0, 2));
    }

    #[tokio::test]
    async fn an_object_in_the_query_counts_for_its_type() {
        let objects = "{},".repeat(100);
        for query in [
            format!("{{ list(of: [{objects}]) }}"),
            format!("query($v: [Filter!]! = [{objects}]) {{ list(of: $v) }}"),
        ] {
            let spare = 1 + 100 * (1 + BEYOND) - items(&query);
            assert_takes(&query, None, spare).await;
        }
        let query = "{ one(of: {}) b: one(of: {}) }";
        let spare = 2 * (1 + BEYOND) - items(query);
        assert_eq!(run(Some(spare), query, None).await.1, 2);
        let (response, called, _) = run(Some(spare - 1), query, None).await;
        assert_eq!((response.errors.len(), called), (1, 1));
    }

    /// The default of a field, which has a list of objects that take 4 KiB each.
    #[tokio::test]
    async fn a_default_counts_for_its_type() {
        let hidden = size_of::<Hidden>().div_ceil(BYTES);
        let query = "query($v: [Defaults!]!) { defaults(of: $v) }";
        let of = Some(Value::List(vec![value!({}); 10]));
        let spare = 10 * (1 + 10 * hidden) - items(query);
        assert_takes(query, of, spare).await;
    }

    /// What is usual counts as much as before, or little more.
    #[tokio::test]
    async fn small_objects_count_as_their_values() {
        assert!(size_of::<Small>() <= BYTES);
        let query = "query($v: [Small!]!) { a: small(of: $v) small(of: $v) }";
        let of = Value::List(vec![value!({ "a": 1, "b": 2, "c": "c" }); 1000]);
        // The second time that it is read. A list, and 7 for each object.
        let spare = 1 + 7 * 1000 - items(query);
        let (response, ..) = run(Some(spare), query, Some(of.clone())).await;
        assert_eq!(response.errors, []);
        let (response, ..) = run(Some(spare - 1), query, Some(of)).await;
        assert_eq!(response.errors.len(), 1);

        // 480 bytes: 7 beside the 41 of its values.
        let names = "abcdefghijklmnopqrst";
        let fields: String = names.chars().map(|name| format!("{name}: \"\" ")).collect();
        let query = format!("{{ a: usual(of: {{ {fields} }}) }}");
        let of = Value::Object(
            names
                .chars()
                .map(|name| (Name::new(name.to_string()), value!("")))
                .collect(),
        );
        let spare = 41 + 7 - items(&query);
        assert_takes(&query, None, spare).await;
        let query = "query($v: Usual!) { a: usual(of: $v) usual(of: $v) }";
        let spare = 2 * (41 + 7) - 41 - items(query);
        assert_eq!(run(Some(spare), query, Some(of.clone())).await.0.errors, []);
        let (response, ..) = run(Some(spare - 1), query, Some(of)).await;
        assert_eq!(response.errors.len(), 1);
    }
}
