// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! `limit_input_reads` is for all input values that resolvers read, also those that they gave
//! back. What is refused is not decoded: a type here counts how often it is.

#![cfg(feature = "resolvers")]

use std::cell::Cell;

use futures_util::{FutureExt, Stream, StreamExt, stream};
use graphql_turbo::*;

#[path = "support/items.rs"]
mod items;
use items::items;

thread_local! {
    /// How many values were decoded. Each test runs on its own thread, and so does all that
    /// it executes.
    static DECODED: Cell<usize> = const { Cell::new(0) };
}

fn decode(number: i64) -> Counted {
    DECODED.with(|decoded| decoded.set(decoded.get() + 1));
    Counted(number)
}

#[derive(Clone)]
struct Counted(i64);

#[Scalar]
impl ScalarType for Counted {
    fn parse(value: Value) -> InputValueResult<Self> {
        match &value {
            Value::Number(number) => Ok(decode(number.as_i64().unwrap_or_default())),
            _ => Err(InputValueError::expected_type(value)),
        }
    }

    /// The variables are checked before anything is executed, and this is not about that.
    fn check(_value: &Value) -> Result<(), InputValueError<Self>> {
        Ok(())
    }

    fn to_value(&self) -> Value {
        self.0.into()
    }
}

/// Nothing has to be written of it.
#[derive(InputObject)]
struct Filter {
    #[graphql(default_with = "decode(1)")]
    by: Counted,
}

#[derive(InputObject)]
#[allow(dead_code)]
struct Empty {
    by: Option<i32>,
}

#[derive(SimpleObject)]
#[graphql(complex)]
struct Row {
    id: i64,
}

#[ComplexObject]
impl Row {
    async fn count(&self, numbers: Vec<Counted>) -> Option<usize> {
        Some(numbers.len())
    }
}

struct Query;

#[Object]
impl Query {
    async fn count(&self, numbers: Vec<Counted>) -> Option<usize> {
        Some(numbers.len())
    }

    async fn sum(&self, filters: Vec<Filter>) -> Option<i64> {
        Some(filters.iter().map(|filter| filter.by.0).sum())
    }

    async fn length(&self, list: Vec<Empty>) -> Option<usize> {
        Some(list.len())
    }

    async fn borrowed(&self, text: &str) -> Option<usize> {
        Some(text.len())
    }

    async fn owned(&self, text: String) -> Option<usize> {
        Some(text.len())
    }

    async fn rows(&self) -> Vec<Row> {
        (0..100).map(|id| Row { id }).collect()
    }

    #[graphql(entity)]
    async fn row(&self, id: Counted) -> Row {
        Row { id: id.0 }
    }
}

struct Subscription;

#[graphql_turbo::Subscription]
impl Subscription {
    async fn row(&self) -> impl Stream<Item = Row> {
        stream::iter((0..5).map(|id| Row { id }))
    }
}

type TestSchema = Schema<Query, EmptyMutation, Subscription>;

/// `None` is a schema without a limit of its own.
fn schema(limit: Option<usize>) -> TestSchema {
    let mut builder = Schema::build(Query, EmptyMutation, Subscription);
    if let Some(limit) = limit {
        builder = builder.limit_input_reads(limit);
    }
    builder.finish().unwrap()
}

fn request(query: &str, variables: Value) -> Request {
    Request::new(query).variables(Variables::from_value(variables))
}

/// The response, and how many values were decoded for it.
fn run(limit: Option<usize>, request: Request) -> (Response, usize) {
    let schema = schema(limit);
    DECODED.set(0);
    let response = schema.execute(request).now_or_never().unwrap();
    (response, DECODED.get())
}

/// All errors say that too much was read, and there are so many of them.
#[track_caller]
fn assert_refused(response: &Response, times: usize) {
    assert_eq!(response.errors.len(), times);
    for err in &response.errors {
        assert_eq!(err.code, Some(ErrorCode::TooManyInputReads));
        assert!(!err.locations().is_empty());
    }
}

fn aliases(count: usize, field: &str) -> String {
    (0..count).map(|n| format!("a{n}: {field} ")).collect()
}

/// A list of a thousand counts for 1,001, once for the request itself. With `limit` more, so
/// many fields can read it.
fn fields_within(limit: usize, query: &str) -> usize {
    (limit + items(query) + 1_001) / 1_001
}

#[test]
fn a_large_variable_of_many_aliases() {
    let query = format!(
        "query($n: [Counted!]!) {{ {}}}",
        aliases(100, "count(numbers: $n)")
    );
    let request = || request(&query, value!({ "n": (vec![1; 1_000]) }));

    let (response, decoded) = run(None, request());
    assert_eq!(response.errors, []);
    assert_eq!(decoded, 100_000);

    let within = fields_within(10_000, &query);
    assert!(within < 15, "{within}");
    let (response, decoded) = run(Some(10_000), request());
    assert_refused(&response, 100 - within);
    assert_eq!(decoded, within * 1_000);
    let extensions = response.errors[0].extensions();
    assert_eq!(extensions.get("limit"), Some(&value!(10_000)));

    // The safe maximum is far more.
    let (response, decoded) = run(Some(10_000), request().limit_mode(LimitMode::SafeMax));
    assert_eq!(response.errors, []);
    assert_eq!(decoded, 100_000);
}

#[test]
fn a_large_variable_of_many_rows() {
    let query = "query($n: [Counted!]!) { rows { count(numbers: $n) } }";
    let request = || request(query, value!({ "n": (vec![1; 1_000]) }));

    let (response, decoded) = run(None, request());
    assert_eq!(response.errors, []);
    assert_eq!(decoded, 100_000);

    let within = fields_within(10_000, query);
    assert!(within < 15, "{within}");
    let (response, decoded) = run(Some(10_000), request());
    assert_refused(&response, 100 - within);
    assert_eq!(decoded, within * 1_000);
}

/// Nothing is written in the objects, and each has a field that is made for it.
#[test]
fn a_large_variable_of_empty_objects() {
    let query = format!(
        "query($f: [Filter!]!) {{ {}}}",
        aliases(100, "sum(filters: $f)")
    );
    let request = || request(&query, value!({ "f": (vec![value!({}); 1_000]) }));

    let (response, decoded) = run(None, request());
    assert_eq!(response.errors, []);
    assert_eq!(decoded, 100_000);

    let within = fields_within(10_000, &query);
    let (response, decoded) = run(Some(10_000), request());
    assert_refused(&response, 100 - within);
    assert_eq!(decoded, within * 1_000);
}

/// Each alias reads 260,001 values, so 39 of them have less than the 10,000,000 of the default
/// and the one list that is on top.
#[test]
fn the_default_ends_a_large_variable_of_many_aliases() {
    const LENGTH: usize = 260_000;
    let query = format!(
        "query($l: [Empty!]!) {{ {}}}",
        aliases(100, "length(list: $l)")
    );
    let variables = value!({ "l": (vec![value!({}); LENGTH]) });
    let (response, _) = run(None, request(&query, variables));
    assert_refused(&response, 61);
    let extensions = response.errors[0].extensions();
    assert_eq!(extensions.get("limit"), Some(&value!(10_000_000)));
    let answer = |n| if n < 39 { value!(LENGTH) } else { Value::Null };
    let fields = (0..100).map(|n| (Name::new(format!("a{n}")), answer(n)));
    assert_eq!(response.data, Value::Object(fields.collect()));
}

/// With `SafeMax` it is 400,000,000, or what is set if that is more. A text counts by its
/// length, and is lent to the resolver, so that many are read without going through them.
#[test]
fn the_safe_maximum_is_a_limit_too() {
    const SAFE_MAX: usize = 400_000_000;
    const BYTES: usize = 16 * 1024 * 1024;
    const WEIGHT: usize = 1 + BYTES / 64;

    let text = value!({ "t": ("x".repeat(BYTES)) });
    let query = |count| {
        format!(
            "query($t: String!) {{ {}}}",
            aliases(count, "borrowed(text: $t)")
        )
    };
    let run = |limit, count| {
        let request = request(&query(count), text.clone()).limit_mode(LimitMode::SafeMax);
        run(limit, request).0
    };
    // The text of the request is on top, and its items are fewer than one more counts for.
    let within = SAFE_MAX / WEIGHT + 1;
    assert_eq!(within, 1_526);
    let read = |count| count * WEIGHT;
    let most = |count| SAFE_MAX + WEIGHT + items(&query(count));
    assert!(read(within) <= most(within) && read(within + 1) > most(within + 1));

    for limit in [None, Some(10)] {
        assert_eq!(run(limit, within).errors, []);
        let response = run(limit, within + 1);
        assert_refused(&response, 1);
        let extensions = response.errors[0].extensions();
        assert_eq!(extensions.get("limit"), Some(&value!(400_000_000)));
    }
    assert_eq!(run(Some(SAFE_MAX + WEIGHT), within + 1).errors, []);
}

/// What is beyond both limits has the error of the one for what is held.
#[test]
fn a_list_beyond_both_limits() {
    let list = vec!["1"; 1_000].join(",");
    let query = format!("{{ rows {{ count(numbers: [{list}]) }} }}");
    // The document has as many values as one of its fields holds, and all hundred read more.
    let schema = Schema::build(Query, EmptyMutation, Subscription)
        .limit_input_values(0)
        .limit_input_reads(0)
        .finish()
        .unwrap();
    let response = schema.execute(&query).now_or_never().unwrap();
    assert_refused(&response, 99);

    let query = "{ borrowed(text: $t) }".replace("$t", &format!("\"{}\"", "x".repeat(6_400)));
    let response = schema.execute(&query).now_or_never().unwrap();
    assert_eq!(response.errors.len(), 1);
    assert_eq!(response.errors[0].code, Some(ErrorCode::TooManyInputValues));
}

/// To read all once is never too much, and one more than the limit is.
#[test]
fn what_the_request_brings_is_on_top() {
    let query = "query($n: [Counted!]!) { a: count(numbers: $n) b: count(numbers: $n) }";
    let request = |numbers| request(query, value!({ "n": (vec![1; numbers]) }));
    let once = "query($n: [Counted!]!) { count(numbers: $n) }";
    let (response, _) = run(
        Some(0),
        Request::new(once).variables(request(1_000).variables),
    );
    assert_eq!(response.errors, []);

    // Both read 1,001 each, and one of them is the variable itself.
    let spare = 1_001 - items(query);
    assert_eq!(run(Some(spare), request(1_000)).0.errors, []);
    assert_refused(&run(Some(spare - 1), request(1_000)).0, 1);
}

/// Each reads its own copy of the representations.
#[test]
fn entities_of_many_aliases() {
    let query = format!(
        "query($r: [_Any!]!) {{ {}}}",
        aliases(50, "_entities(representations: $r) { __typename }")
    );
    let row = value!({ "__typename": "Row", "id": 1 });
    let request = || request(&query, value!({ "r": (vec![row.clone(); 100]) }));

    let (response, decoded) = run(None, request());
    assert_eq!(response.errors, []);
    assert_eq!(decoded, 5_000);

    // Each representation counts for five: itself, two names and two values.
    let within = (2_000 + items(&query) + 501) / 501;
    assert!(within < 10, "{within}");
    let (response, decoded) = run(Some(2_000), request());
    assert!(!response.errors.is_empty());
    assert_refused(&response, response.errors.len());
    assert!(decoded <= within * 100, "{decoded}");
}

#[test]
fn requests_of_a_batch_count_together() {
    let query = format!(
        "query($n: [Counted!]!) {{ {}}}",
        aliases(5, "count(numbers: $n)")
    );
    let batch = |count| {
        let requests = (0..count).map(|_| request(&query, value!({ "n": (vec![1; 1_000]) })));
        let requests = BatchRequest::Batch(requests.collect());
        let answer = schema(Some(5_000)).execute_batch(requests).now_or_never();
        let Some(BatchResponse::Batch(responses)) = answer else {
            panic!("a batch has a list of responses");
        };
        responses
            .iter()
            .flat_map(|response| &response.errors)
            .map(|err| err.code)
            .collect::<Vec<_>>()
    };
    assert_eq!(batch(1), []);
    // The first is done before the second begins, and that one goes beyond the limit, with what
    // the two bring themselves on top. So there is nothing left for the third.
    let within = (5_000 + 2 * (items(&query) + 1_001)) / 1_001;
    let refused = vec![Some(ErrorCode::TooManyInputReads); 15 - within];
    assert_eq!(batch(3), refused);
}

/// A long text counts for each 64 bytes, and one that is short takes no more than its field.
#[test]
fn texts() {
    for field in ["borrowed(text: $t)", "owned(text: $t)"] {
        let query = format!("query($t: String!) {{ {}}}", aliases(100, field));
        let request = |bytes: usize| request(&query, value!({ "t": ("x".repeat(bytes)) }));
        assert_eq!(run(Some(0), request(63)).0.errors, [], "{field}");
        assert_eq!(run(None, request(6_400)).0.errors, [], "{field}");

        // The text counts for 101.
        let within = (items(&query) + 101) / 101;
        assert_refused(&run(Some(0), request(6_400)).0, 100 - within);
    }
}

#[test]
fn a_list_in_the_query() {
    let list = vec!["1"; 1_000].join(",");
    let query = format!("{{ rows {{ count(numbers: [{list}]) }} }}");
    let (response, decoded) = run(None, Request::new(&query));
    assert_eq!(response.errors, []);
    assert_eq!(decoded, 100_000);

    let within = (10_000 + items(&query)) / 1_001;
    let (response, decoded) = run(Some(10_000), Request::new(&query));
    assert_refused(&response, 100 - within);
    assert_eq!(decoded, within * 1_000);
}

#[test]
fn each_event_counts_for_itself() {
    let errors = |fields: usize| {
        let query = format!(
            "subscription($n: [Counted!]!) {{ row {{ {}}} }}",
            aliases(fields, "count(numbers: $n)")
        );
        let request = request(&query, value!({ "n": (vec![1; 1_000]) }));
        let events = schema(Some(0)).execute_stream(request).collect::<Vec<_>>();
        let events = events.now_or_never().unwrap();
        events
            .iter()
            .map(|event| event.errors.len())
            .collect::<Vec<_>>()
    };
    assert_eq!(errors(1), [0; 5]);
    assert_eq!(errors(2), [1; 5]);
}
