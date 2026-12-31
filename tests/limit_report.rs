// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What the report of the limits says, and who has one.

#![cfg(feature = "dynamic-schema")]

use std::{
    cell::Cell,
    sync::{Arc, Mutex},
};

use futures_util::{Stream, StreamExt, stream};
use graphql_turbo::{
    BatchRequest, BatchResponse, Data, EmptyMutation, EmptySubscription, Executor, LimitKind,
    LimitMode, Object, Request, Response, Schema, ServerError, Subscription, ValidationResult,
    Value, Variables,
    dynamic::{self, FieldFuture, InputValue, TypeRef},
    extensions::{
        BoxFuture, Extension, ExtensionContext, ExtensionFactory, LimitReport, LimitUsage,
        NextValidation, ReportLimits,
    },
    value,
};
use serde_json::{Value as Json, json};

use LimitMode::{SafeMax, Strict};

#[path = "support/counting.rs"]
#[allow(dead_code)]
mod counting;

thread_local! {
    static START: Cell<Option<counting::Start>> = const { Cell::new(None) };
    static COST: Cell<Option<counting::Cost>> = const { Cell::new(None) };
}

struct Query;

#[Object]
impl Query {
    async fn value(&self) -> i32 {
        1
    }

    async fn count(&self, numbers: Vec<i32>) -> usize {
        // It holds its argument while the others are asked.
        tokio::task::yield_now().await;
        numbers.len()
    }

    async fn stop(&self) -> i32 {
        if let Some(start) = START.take() {
            COST.set(Some(start.cost()));
        }
        1
    }
}

struct Ticks;

#[Subscription]
impl Ticks {
    async fn ticks(&self) -> impl Stream<Item = String> {
        stream::iter(["a".to_owned(), "a".repeat(10)])
    }
}

/// A schema of each kind, on whose builder the same is called.
macro_rules! both {
    ($($setters:tt)*) => {{
        let int = || TypeRef::named_nn(TypeRef::INT);
        let query = dynamic::Object::new("Query")
            .field(dynamic::Field::new("value", int(), |_| {
                FieldFuture::from_value(Some(value!(1)))
            }))
            .field(
                dynamic::Field::new("count", int(), |ctx| {
                    FieldFuture::new(async move {
                        tokio::task::yield_now().await;
                        let numbers = ctx.args.try_get("numbers")?.list()?.len();
                        Ok(Some(Value::from(numbers)))
                    })
                })
                .argument(InputValue::new("numbers", TypeRef::named_nn_list_nn(TypeRef::INT))),
            );
        [
            Schema::build(Query, EmptyMutation, EmptySubscription)
                $($setters)*
                .finish()
                .unwrap()
                .into_any(),
            dynamic::Schema::build("Query", None, None)
                .register(query)
                $($setters)*
                .finish()
                .unwrap()
                .into_any(),
        ]
    }};
}

fn report(response: &Response) -> Option<Json> {
    let report = response.extensions.get("limits")?;
    Some(serde_json::to_value(report).unwrap())
}

fn used(response: &Response, kind: LimitKind) -> Json {
    report(response).expect("a report")["used"][kind.as_str()]["used"].clone()
}

/// Reads its variable twice.
fn request() -> Request {
    let query = "query($n: [Int!]!) { a: count(numbers: $n) b: count(numbers: $n) }";
    Request::new(query).variables(Variables::from_value(value!({ "n": (vec![1; 1_000]) })))
}

#[tokio::test]
async fn the_whole_report() {
    let numbers = |of: [Option<usize>; 16], limits: [Option<usize>; 16]| {
        let pair = |at: usize| json!({ "used": of[at], "limit": limits[at] });
        json!({
            "COMPLEXITY": pair(0),
            "DEPTH": pair(1),
            "ALIASES": pair(2),
            "RECURSIVE_DEPTH": pair(3),
            "NESTED_SELECTIONS": pair(4),
            "SELECTIONS": pair(5),
            "DOCUMENT_ITEMS": pair(6),
            "DIRECTIVES": pair(7),
            "NESTED_DIRECTIVES": pair(8),
            "INTROSPECTION_DEPTH": pair(9),
            "FIELD_COMPARISONS": pair(10),
            "VALIDATION_ERRORS": pair(11),
            "INPUT_VALUES": pair(12),
            "INPUT_READS": pair(13),
            "EXECUTION_ERRORS": pair(14),
            "RESPONSE_BYTES": pair(15),
        })
    };
    // The list has 1,001 values. It is read twice and sent once, with the 7 items of the document. The
    // response is `{"a":1000,"b":1000}`.
    let of = [2, 1, 2, 0, 0, 2, 7, 0, 0, 0, 0, 0, 994, 994, 0, 19].map(Some);
    for schema in both!(.limit_aliases(10).limit_depth(1).extension(LimitReport::always())) {
        let limits = [
            None,
            Some(1),
            Some(10),
            Some(32),
            Some(128),
            Some(50_000),
            Some(50_000),
            Some(32),
            Some(64),
            Some(2),
            Some(1_000_000),
            Some(100),
            Some(250_000),
            Some(10_000_000),
            Some(10_000),
            Some(67_108_864),
        ];
        let expected = json!({
            "mode": "STRICT",
            "shared": false,
            "used": numbers(of, limits),
            "wouldRefuse": [],
        });
        assert_eq!(report(&schema.execute(request()).await), Some(expected));
    }
    for schema in both!(
        .limit_aliases(1)
        .limit_input_values(993)
        .limit_input_reads(993)
        .limit_mode(SafeMax)
        .extension(LimitReport::always())
    ) {
        let limits = [
            None,
            None,
            None,
            Some(32),
            Some(128),
            Some(500_000),
            Some(1_000_000),
            None,
            Some(64),
            None,
            Some(10_000_000),
            Some(100_000),
            Some(10_000_000),
            Some(400_000_000),
            Some(500_000),
            Some(268_435_456),
        ];
        let would_refuse = json!([
            { "limit": "ALIASES", "code": "ALIAS_LIMIT_EXCEEDED", "configured": 1, "used": 2 },
            {
                "limit": "INPUT_VALUES",
                "code": "TOO_MANY_INPUT_VALUES",
                "configured": 993,
                "used": 994,
            },
            {
                "limit": "INPUT_READS",
                "code": "TOO_MANY_INPUT_READS",
                "configured": 993,
                "used": 994,
            },
        ]);
        let expected = json!({
            "mode": "SAFE_MAX",
            "shared": false,
            "used": numbers(of, limits),
            "wouldRefuse": would_refuse,
        });
        assert_eq!(report(&schema.execute(request()).await), Some(expected));
    }
}

/// The names of the report are those that the errors have.
#[tokio::test]
async fn the_report_has_each_kind_in_order() {
    for schema in both!(.extension(LimitReport::always())) {
        let response = schema.execute(Request::new("{ value }")).await;
        let Some(Value::Object(report)) = response.extensions.get("limits") else {
            panic!("no report");
        };
        let Value::Object(used) = &report["used"] else {
            panic!("no numbers");
        };
        let names: Vec<_> = used.keys().map(|name| name.as_str()).collect();
        let kinds: Vec<_> = LimitKind::ALL.iter().map(|kind| kind.as_str()).collect();
        assert_eq!(names, kinds);
    }
}

/// The data of the request goes before that of its session, and both before the schema.
#[tokio::test]
async fn who_has_a_report() {
    use ReportLimits::{Off, On};

    for (extension, by_default) in [
        (LimitReport::always(), true),
        (LimitReport::on_request(), false),
    ] {
        for schema in both!(.extension(extension)) {
            for (request, session, expected) in [
                (None, None, by_default),
                (Some(On), None, true),
                (Some(Off), None, false),
                (None, Some(On), true),
                (None, Some(Off), false),
                (Some(On), Some(Off), true),
                (Some(Off), Some(On), false),
            ] {
                let mut sent = Request::new("{ value }");
                if let Some(report) = request {
                    sent = sent.data(report);
                }
                let mut data = Data::default();
                if let Some(report) = session {
                    data.insert(report);
                }
                let mut events = schema.execute_stream(sent, Some(Arc::new(data)));
                let response = events.next().await.unwrap();
                assert_eq!(response.errors, []);
                assert_eq!(
                    report(&response).is_some(),
                    expected,
                    "{extension:?} {request:?} {session:?}"
                );
            }
        }
    }
}

/// Neither a variable nor an extension of the request asks for one.
#[tokio::test]
async fn a_client_cannot_ask_for_a_report() {
    for schema in both!(.extension(LimitReport::on_request())) {
        let sent = json!({
            "query": "{ value }",
            "variables": { "ReportLimits": "On", "limits": true },
            "extensions": { "ReportLimits": "On", "limits": true },
        });
        let request: Request = serde_json::from_value(sent).unwrap();
        let response = schema.execute(request).await;
        assert_eq!(
            serde_json::to_value(response).unwrap(),
            json!({ "data": { "value": 1 } })
        );
    }
}

/// It has the limit in its error.
#[tokio::test]
async fn a_request_that_does_not_run_has_no_report() {
    for schema in both!(.limit_aliases(1).extension(LimitReport::always())) {
        for query in ["{ a: value b: value }", "{ unknown }", "{"] {
            let response = schema.execute(Request::new(query)).await;
            assert_eq!(response.errors.len(), 1);
            assert_eq!(report(&response), None);
        }
    }
}

#[tokio::test]
async fn a_known_document_has_the_same_report() {
    for schema in both!(
        .limit_mode(SafeMax)
        .extension(LimitReport::always())
        .document_cache(Default::default())
    ) {
        let query = "query A { value value } query B { ...F ...F a: value } \
                     fragment F on Query { value value }";
        for (name, selections, comparisons) in [("A", 2, 11), ("B", 7, 11)] {
            for mode in [Strict, SafeMax] {
                let request = || {
                    let request = Request::new(query).operation_name(name);
                    request.limit_mode(mode)
                };
                let first = schema.execute(request()).await;
                assert_eq!(used(&first, LimitKind::Selections), selections);
                assert_eq!(used(&first, LimitKind::FieldComparisons), comparisons);
                assert_eq!(used(&first, LimitKind::DocumentItems), 10);
                let again = schema.execute(request()).await;
                assert_eq!(report(&again), report(&first));
            }
        }
    }
}

#[tokio::test]
async fn each_event_has_a_report_of_its_own() {
    let schema = Schema::build(Query, EmptyMutation, Ticks)
        .extension(LimitReport::always())
        .finish()
        .unwrap();
    let events = schema.execute_stream("subscription { ticks }");
    let events: Vec<_> = events.collect().await;
    let bytes = |event| used(event, LimitKind::ResponseBytes);
    // `{"ticks":"a"}`
    assert_eq!(events.iter().map(bytes).collect::<Vec<_>>(), [13, 22]);
    for event in &events {
        assert_eq!(used(event, LimitKind::Selections), 1);
        assert_eq!(report(event).unwrap()["shared"], false);
    }
}

#[tokio::test]
async fn the_requests_of_a_batch_share_their_numbers() {
    for schema in both!(
        .limit_selections(3)
        .limit_mode(SafeMax)
        .extension(LimitReport::always())
    ) {
        let batch = ["{ a: value b: value }", "{ value count(numbers: [1]) }"];
        let batch = BatchRequest::Batch(batch.map(Request::new).into());
        let BatchResponse::Batch(responses) = schema.execute_batch(batch).await else {
            panic!("one response");
        };
        for response in &responses {
            assert_eq!(report(response).unwrap()["shared"], true);
            // This is of one document.
            assert_eq!(used(response, LimitKind::Depth), 1);
        }
        let last = report(&responses[1]).unwrap();
        assert_eq!(last["used"]["SELECTIONS"]["used"], 4);
        assert_eq!(last["used"]["DOCUMENT_ITEMS"]["used"], 8);
        assert_eq!(
            last["wouldRefuse"],
            json!([{
                "limit": "SELECTIONS",
                "code": "TOO_MANY_SELECTIONS",
                "configured": 3,
                "used": 4,
            }])
        );
        // `{"a":1,"b":1}` and `{"value":1,"count":1}`
        assert_eq!(last["used"]["RESPONSE_BYTES"]["used"], 13 + 21);
    }
}

/// Answers in place of the validation, or is told of the limits, or neither.
#[derive(Clone, Default)]
struct Other {
    validates: bool,
    wants: bool,
    told: Arc<Mutex<Vec<(LimitMode, Option<usize>)>>>,
}

impl ExtensionFactory for Other {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(self.clone())
    }
}

impl Extension for Other {
    fn validation<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        next: NextValidation<'a>,
    ) -> BoxFuture<'a, Result<ValidationResult, Vec<ServerError>>> {
        if self.validates {
            return Box::pin(async { Ok(ValidationResult::default()) });
        }
        Box::pin(next.run(ctx))
    }

    fn wants_limits_used(&self, _: &ExtensionContext<'_>) -> bool {
        self.wants
    }

    fn limits_used(&self, _: &ExtensionContext<'_>, usage: &LimitUsage<'_>) {
        let bytes = usage.used(LimitKind::ResponseBytes);
        self.told.lock().unwrap().push((usage.mode(), bytes));
    }
}

#[tokio::test]
async fn only_who_wants_to_be_told_is() {
    for wants in [false, true] {
        let other = Other {
            wants,
            ..Other::default()
        };
        for schema in both!(.extension(other.clone()).extension(LimitReport::always())) {
            let response = schema.execute(Request::new("{ value }")).await;
            assert!(report(&response).is_some());
            let told = std::mem::take(&mut *other.told.lock().unwrap());
            // `{"value":1}`
            let expected: &[_] = if wants { &[(Strict, Some(11))] } else { &[] };
            assert_eq!(told, expected);
        }
    }
}

/// These are null, and not a zero that nobody counted.
#[tokio::test]
async fn what_is_not_known_is_not_said() {
    let other = Other {
        validates: true,
        ..Other::default()
    };
    for schema in both!(.extension(other.clone()).extension(LimitReport::always())) {
        let response = schema.execute(Request::new("{ value }")).await;
        assert_eq!(used(&response, LimitKind::RecursiveDepth), Json::Null);
        assert_eq!(used(&response, LimitKind::FieldComparisons), Json::Null);
        assert_eq!(used(&response, LimitKind::DocumentItems), 2);
        assert_eq!(used(&response, LimitKind::ResponseBytes), 11);
    }
    for schema in both!(.extension(LimitReport::always())) {
        let mut parsed = Request::new("{ value }");
        assert!(parsed.parsed_query().is_ok());
        let response = schema.execute(parsed).await;
        assert_eq!(used(&response, LimitKind::DocumentItems), Json::Null);
        assert_eq!(used(&response, LimitKind::RecursiveDepth), 0);
    }
}

/// A request without a report takes as much memory as with an extension that does nothing.
#[tokio::test]
async fn a_report_that_is_off_takes_no_memory() {
    async fn cost(extension: impl ExtensionFactory) -> (u64, u64) {
        let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
            .extension(extension)
            .finish()
            .unwrap();
        assert!(schema.execute("{ stop }").await.is_ok());
        let request = Request::new("{ stop }");
        START.set(Some(counting::Start::now()));
        assert!(schema.execute(request).await.is_ok());
        let cost = COST.take().unwrap();
        (cost.allocations as u64, cost.bytes as u64)
    }

    struct Silent;

    impl ExtensionFactory for Silent {
        fn create(&self) -> Arc<dyn Extension> {
            Arc::new(Nothing(LimitReport::on_request(), None))
        }
    }

    /// As large as the extension of the report.
    struct Nothing(
        #[allow(dead_code)] LimitReport,
        #[allow(dead_code)] Option<Value>,
    );

    impl Extension for Nothing {
        fn has_resolve(&self) -> bool {
            false
        }
    }

    let silent = cost(Silent).await;
    let off = cost(LimitReport::on_request()).await;
    assert_eq!(off.0, silent.0);
    // The mutex around the report.
    assert!(off.1 <= silent.1 + 16, "{off:?} {silent:?}");
}
