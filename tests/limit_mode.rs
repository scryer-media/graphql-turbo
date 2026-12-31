// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Which limits a request is held to: those of the schema, or the largest safe ones.

#![cfg(all(feature = "dynamic-schema", feature = "big-numbers"))]

use std::sync::Arc;

use futures_util::{Stream, StreamExt, future::BoxFuture};
use graphql_turbo::{
    AnyExecutor, BatchRequest, BatchResponse, BigDecimal, BigInt, Bytes, CustomDirective, Data,
    Directive, EmptyMutation, EmptySubscription, ErrorCode, Executor, IntWidth, LimitMode, Request,
    Response, Schema, SchemaBuilder, ServerResult, Subscription, Value, Variables,
    dynamic::{self, FieldFuture, FieldValue, TypeRef},
    extensions::{Extension, ExtensionContext, ExtensionFactory, NextPrepareRequest},
    http::{RequestOptions, parse_query_string, receive_batch_body, receive_json},
    value,
};
use serde_json::json;

use LimitMode::{SafeMax, Strict};

struct Query;

#[graphql_turbo::Object]
impl Query {
    async fn me(&self) -> Query {
        Query
    }

    async fn value(&self) -> i32 {
        1
    }

    async fn nobody(&self) -> Option<Query> {
        None
    }

    async fn text(&self) -> String {
        "a".repeat(1_000)
    }

    async fn fails(&self) -> Result<Option<i32>, &'static str> {
        Err("it fails")
    }

    async fn sum(&self, numbers: Vec<i32>) -> Option<i32> {
        // It holds its argument while the others are asked.
        tokio::task::yield_now().await;
        Some(numbers.into_iter().sum())
    }

    async fn digits(&self, value: BigInt) -> usize {
        value.as_str().len()
    }

    async fn decimal(&self, value: BigDecimal) -> usize {
        value.as_str().len()
    }

    async fn len(&self, value: Bytes) -> usize {
        value.0.len()
    }

    #[graphql(complexity = "numbers.len()")]
    async fn count(&self, numbers: Vec<i32>) -> usize {
        numbers.len()
    }
}

struct Plain;

impl CustomDirective for Plain {}

#[Directive(location = "Field")]
fn plain() -> impl CustomDirective {
    Plain
}

/// A field with an argument, which answers with the length that `length` finds.
fn length_of(name: &str, ty: &str, length: fn(&str) -> usize) -> dynamic::Field {
    dynamic::Field::new(name, TypeRef::named_nn(TypeRef::INT), move |ctx| {
        FieldFuture::new(async move {
            let value = ctx.args.try_get("value")?;
            Ok(Some(Value::from(length(value.string()?))))
        })
    })
    .argument(dynamic::InputValue::new("value", TypeRef::named_nn(ty)))
}

fn query() -> dynamic::Object {
    dynamic::Object::new("Query")
        .field(dynamic::Field::new(
            "me",
            TypeRef::named_nn("Query"),
            |_| FieldFuture::Value(Some(FieldValue::owned_any(()))),
        ))
        .field(dynamic::Field::new(
            "value",
            TypeRef::named_nn(TypeRef::INT),
            |_| FieldFuture::from_value(Some(value!(1))),
        ))
        .field(dynamic::Field::new(
            "text",
            TypeRef::named_nn(TypeRef::STRING),
            |_| FieldFuture::from_value(Some("a".repeat(1_000).into())),
        ))
        .field(dynamic::Field::new(
            "fails",
            TypeRef::named(TypeRef::INT),
            |_| FieldFuture::new(async { Err::<Option<Value>, _>("it fails".into()) }),
        ))
        .field(
            dynamic::Field::new("sum", TypeRef::named(TypeRef::INT), |ctx| {
                FieldFuture::new(async move {
                    tokio::task::yield_now().await;
                    let mut sum = 0;
                    for number in ctx.args.try_get("numbers")?.list()?.iter() {
                        sum += number.i64()?;
                    }
                    Ok(Some(Value::from(sum)))
                })
            })
            .argument(dynamic::InputValue::new(
                "numbers",
                TypeRef::named_nn_list_nn(TypeRef::INT),
            )),
        )
        .field(length_of("digits", "BigInt", str::len))
        .field(length_of("decimal", "BigDecimal", |text| {
            BigDecimal::parse_with_limit(text, u32::MAX).map_or(0, |value| value.as_str().len())
        }))
        .field(length_of("len", "Bytes", |text| {
            Bytes::parse_with_limit(text, u32::MAX).map_or(0, |value| value.0.len())
        }))
}

fn build() -> SchemaBuilder<Query, EmptyMutation, EmptySubscription> {
    Schema::build(Query, EmptyMutation, EmptySubscription)
}

/// A schema of each kind, on whose builder the same is called.
macro_rules! both {
    ($($setters:tt)*) => {
        [
            build()
                $($setters)*
                .finish()
                .unwrap()
                .into_any(),
            dynamic::Schema::build("Query", None, None)
                .register(query())
                $($setters)*
                .finish()
                .unwrap()
                .into_any(),
        ]
    };
}

/// One level more than a schema with `limit_depth(1)` allows.
const DEEP: &str = "{ me { value } }";

const DEEP_ANSWER: &str = r#"{"data":{"me":{"value":1}}}"#;

fn text(response: &Response) -> String {
    serde_json::to_string(response).unwrap()
}

/// The codes and the `limit` of the errors, or that there are none.
fn refusal(response: &Response) -> Result<(), Vec<(ErrorCode, Option<u64>)>> {
    if response.errors.is_empty() {
        return Ok(());
    }
    let errors = response.errors.iter().map(|err| {
        let sent = serde_json::to_value(err).unwrap();
        (err.code.unwrap(), sent["extensions"]["limit"].as_u64())
    });
    Err(errors.collect())
}

fn too_deep() -> Result<(), Vec<(ErrorCode, Option<u64>)>> {
    Err(vec![(ErrorCode::QueryTooDeep, Some(1))])
}

/// A request is refused with the limit of the schema, and answered with the safe maximum as
/// it is by a schema whose setter says more.
#[tokio::test]
async fn each_limit_of_a_document_follows_the_mode() {
    use ErrorCode::*;

    const TWO: &str = r#"{"data":{"a":1,"b":1}}"#;
    const ONE: &str = r#"{"data":{"value":1}}"#;
    let cases = [
        (
            both!(.limit_complexity(1)),
            both!(.limit_complexity(100)),
            "{ a: value b: value }",
            QueryTooComplex,
            1,
            TWO,
        ),
        (
            both!(.limit_aliases(1)),
            both!(.limit_aliases(100)),
            "{ a: value b: value }",
            AliasLimitExceeded,
            1,
            TWO,
        ),
        (
            both!(.limit_depth(1)),
            both!(.limit_depth(100)),
            DEEP,
            QueryTooDeep,
            1,
            DEEP_ANSWER,
        ),
        (
            both!(.limit_directives(1)),
            both!(.limit_directives(100)),
            "{ value @skip(if: false) @include(if: true) }",
            DirectiveLimitExceeded,
            1,
            ONE,
        ),
        // The three whose safe maximum is their default follow it if the schema says less.
        (
            both!(.limit_recursive_depth(1)),
            both!(.limit_recursive_depth(32)),
            "{ me { me { value } } }",
            RecursionLimitExceeded,
            1,
            r#"{"data":{"me":{"me":{"value":1}}}}"#,
        ),
        (
            both!(.limit_nested_selections(1)),
            both!(.limit_nested_selections(128)),
            "{ me { ... { value } } }",
            TooManyNestedSelections,
            1,
            DEEP_ANSWER,
        ),
        (
            both!(.directive(plain).limit_nested_directives(1)),
            both!(.directive(plain).limit_nested_directives(64)),
            "{ me @plain { value @plain } }",
            TooManyNestedDirectives,
            1,
            DEEP_ANSWER,
        ),
        (
            both!(.limit_selections(1)),
            both!(.limit_selections(100)),
            "{ ...F } fragment F on Query { a: value b: value }",
            TooManySelections,
            1,
            TWO,
        ),
        (
            both!(.limit_document_items(2)),
            both!(.limit_document_items(100)),
            "{ a: value b: value }",
            TooManyDocumentItems,
            2,
            TWO,
        ),
        (
            both!(.limit_introspection_depth(1)),
            both!(.limit_introspection_depth(100)),
            r#"{ __type(name: "__EnumValue") { fields { name type { fields { name } } } } }"#,
            IntrospectionTooDeep,
            1,
            r#"{"data":{"__type":{"fields":[{"name":"name","type":{"fields":null}},{"name":"description","type":{"fields":null}},{"name":"isDeprecated","type":{"fields":null}},{"name":"deprecationReason","type":{"fields":null}}]}}}"#,
        ),
        (
            both!(.limit_field_comparisons(1)),
            both!(.limit_field_comparisons(1_000)),
            "{ me { a: value } me { b: value } }",
            TooManyFieldComparisons,
            1,
            r#"{"data":{"me":{"a":1,"b":1}}}"#,
        ),
    ];
    for (tight, raised, query, code, limit, answer) in cases {
        for (tight, raised) in tight.iter().zip(&raised) {
            let refused = Err(vec![(code, Some(limit))]);
            for request in [
                Request::new(query),
                Request::new(query).limit_mode(LimitMode::Strict),
            ] {
                assert_eq!(refusal(&tight.execute(request).await), refused, "{query}");
            }

            let free = tight.execute(Request::new(query).limit_mode(SafeMax)).await;
            assert_eq!(text(&free), answer);
            let raised = raised.execute(Request::new(query)).await;
            assert_eq!(text(&free), text(&raised));
        }
    }
}

#[tokio::test]
async fn the_number_of_errors_follows_the_mode() {
    for schema in both!(.limit_validation_errors(1)) {
        let strict = schema.execute(Request::new("{ a b c }")).await;
        assert_eq!(
            refusal(&strict).unwrap_err().last(),
            Some(&(ErrorCode::TooManyValidationErrors, Some(1)))
        );
        let free = Request::new("{ a b c }").limit_mode(SafeMax);
        assert_eq!(
            refusal(&schema.execute(free).await),
            Err(vec![(ErrorCode::ValidationFailed, None); 3])
        );
    }
}

/// What is counted while the fields run goes by the mode of the request, not by the setters.
#[tokio::test]
async fn each_limit_of_the_execution_follows_the_mode() {
    use ErrorCode::*;

    let numbers = Variables::from_value(value!({ "n": (vec![1; 1_000]) }));
    let sums = "query($n: [Int!]!) { a: sum(numbers: $n) b: sum(numbers: $n) c: sum(numbers: $n) }";
    let failed = |name: &str, column: usize| {
        let locations = json!([{ "line": 1, "column": column }]);
        json!({ "message": "it fails", "locations": locations, "path": [name] })
    };
    let cases = [
        (
            both!(.limit_response_bytes(500)),
            Request::new("{ text }"),
            (ResponseTooLarge, 500),
            json!({ "data": { "text": "a".repeat(1_000) } }),
        ),
        (
            both!(.limit_execution_errors(1)),
            Request::new("{ a: fails b: fails }"),
            (TooManyExecutionErrors, 1),
            json!({
                "data": { "a": null, "b": null },
                "errors": [failed("a", 3), failed("b", 12)],
            }),
        ),
        (
            both!(.limit_input_values(500)),
            Request::new(sums).variables(numbers.clone()),
            (TooManyInputValues, 500),
            json!({ "data": { "a": 1_000, "b": 1_000, "c": 1_000 } }),
        ),
        (
            both!(.limit_input_reads(500)),
            Request::new(sums).variables(numbers),
            (TooManyInputReads, 500),
            json!({ "data": { "a": 1_000, "b": 1_000, "c": 1_000 } }),
        ),
    ];
    for (schemas, request, (code, limit), answer) in cases {
        for schema in schemas {
            let again = || {
                let request = &request;
                Request::new(&request.query).variables(request.variables.clone())
            };
            for strict in [again(), again().limit_mode(Strict)] {
                let response = schema.execute(strict).await;
                let refused = response.errors.iter().find(|err| err.code == Some(code));
                let refused = serde_json::to_value(refused).unwrap();
                assert_eq!(refused["extensions"]["limit"], json!(limit));
            }
            let free = schema.execute(again().limit_mode(SafeMax)).await;
            assert_eq!(serde_json::to_value(&free).unwrap(), answer);
        }
    }
}

/// A scalar has no error of its own for a limit. The rules are the same for a value in the
/// query and for one of a variable, and those of the schema again for the next request.
#[tokio::test]
async fn the_limits_of_one_value_follow_the_mode() {
    let digits = "1".repeat(4_097);
    let zeros = format!("1{}", "0".repeat(4_096));
    // 16 MiB and 2 bytes, as text.
    let bytes = "AAAA".repeat(5_592_406);
    let cases = [
        (both!(), "BigInt", "digits", digits.as_str(), json!(4_097)),
        (
            both!(),
            "BigDecimal",
            "decimal",
            "1e4096",
            json!(zeros.len()),
        ),
        // Such a text counts for 350,000 values, which are of the limit in a literal.
        (
            both!(.limit_input_values(400_000)),
            "Bytes",
            "len",
            bytes.as_str(),
            json!(16_777_218),
        ),
        (
            both!(.limit_big_number_digits(4)),
            "BigInt",
            "digits",
            "12345",
            json!(5),
        ),
        (
            both!(.limit_decoded_bytes(3)),
            "Bytes",
            "len",
            "Zm9vYg==",
            json!(4),
        ),
    ];
    for (schemas, ty, field, sent, length) in cases {
        for schema in schemas {
            let variable = || {
                let variables = Variables::from_value(value!({ "v": sent }));
                Request::new(format!("query($v: {ty}!) {{ {field}(value: $v) }}"))
                    .variables(variables)
            };
            let literal = || Request::new(format!("{{ {field}(value: \"{sent}\") }}"));
            for request in [&variable as &dyn Fn() -> Request, &literal] {
                for mode in [Strict, SafeMax, Strict] {
                    let response = schema.execute(request().limit_mode(mode)).await;
                    match mode {
                        Strict => {
                            assert_eq!(response.errors[0].code, Some(ErrorCode::BadUserInput))
                        }
                        SafeMax => {
                            let sent = serde_json::to_value(&response).unwrap();
                            assert_eq!(sent, json!({ "data": { field: length } }));
                        }
                    }
                }
            }
        }
    }
}

/// What the setter says is more than the safe maximum, or the safe maximum is.
#[tokio::test]
async fn the_larger_number_of_digits_is_in_force() {
    for (schemas, limits) in [
        (both!(), [(Strict, 4_096), (SafeMax, 1_000_000)]),
        (
            both!(.limit_big_number_digits(1_000_010)),
            [(Strict, 1_000_010), (SafeMax, 1_000_010)],
        ),
    ] {
        for schema in schemas {
            for (mode, limit) in limits {
                for (digits, is_ok) in [(limit, true), (limit + 1, false)] {
                    // The number 1 with zeros after it.
                    let query = format!("{{ decimal(value: \"1e{}\") }}", digits - 1);
                    let request = Request::new(query).limit_mode(mode);
                    let response = schema.execute(request).await;
                    assert_eq!(response.is_ok(), is_ok, "{mode:?} {digits}");
                }
            }
        }
    }
}

/// How wide an `Int` is, is no limit.
#[tokio::test]
async fn the_width_of_an_int_is_the_same_in_each_mode() {
    let query = "{ sum(numbers: [2147483648]) }";
    for (schemas, is_ok) in [
        (both!(), false),
        (both!(.int_width(IntWidth::Bits64)), true),
    ] {
        // The one of Rust types has numbers of 32 bits behind it.
        let [_, dynamic] = schemas;
        for mode in [Strict, SafeMax] {
            let response = dynamic.execute(Request::new(query).limit_mode(mode)).await;
            assert_eq!(response.is_ok(), is_ok, "{mode:?}");
        }
    }
}

/// The arguments are read for the complexity, and not again, as there is no object.
#[tokio::test]
async fn the_input_values_of_the_validation_follow_the_mode() {
    let request = || {
        let count = "nobody { count(numbers: $n) }";
        let query = format!("query($n: [Int!]!) {{ a: {count} b: {count} c: {count} }}");
        let variables = value!({ "n": (vec![1; 1_000]) });
        Request::new(query).variables(Variables::from_value(variables))
    };
    let schema = build().limit_input_values(500).finish().unwrap();
    assert_eq!(
        refusal(&schema.execute(request()).await),
        Err(vec![(ErrorCode::TooManyInputValues, Some(500))])
    );
    let answer = r#"{"data":{"a":null,"b":null,"c":null}}"#;
    let free = schema.execute(request().limit_mode(SafeMax)).await;
    assert_eq!(text(&free), answer);
    let raised = build().limit_input_values(10_000).finish().unwrap();
    assert_eq!(text(&raised.execute(request()).await), answer);
}

/// The error of a request has the number that it was held to: the safe maximum, or what the
/// setter says if that is more.
#[tokio::test]
async fn the_larger_of_a_setter_and_the_safe_maximum_is_in_force() {
    // Twice as many selections with each fragment.
    let mut query = "{ ...F0 }".to_owned();
    for at in 0..20 {
        let next = at + 1;
        query += &format!(" fragment F{at} on Query {{ ...F{next} ...F{next} }}");
    }
    query += " fragment F20 on Query { value }";
    for (schemas, strict, safe_max) in [
        (both!(), 50_000, 500_000),
        (both!(.limit_selections(10)), 10, 500_000),
        (both!(.limit_selections(600_000)), 600_000, 600_000),
    ] {
        for schema in schemas {
            for (mode, limit) in [(Strict, strict), (SafeMax, safe_max)] {
                let response = schema.execute(Request::new(&query).limit_mode(mode)).await;
                assert_eq!(
                    refusal(&response),
                    Err(vec![(ErrorCode::TooManySelections, Some(limit))])
                );
            }
        }
    }
}

/// What the setters say is there for a strict request, in whatever order they are called.
#[tokio::test]
async fn setters_are_remembered_whichever_mode_is_set() {
    for (schemas, by_default) in [
        (both!(.limit_depth(1)), Strict),
        (both!(.limit_mode(Strict).limit_depth(1)), Strict),
        (both!(.limit_mode(SafeMax).limit_depth(1)), SafeMax),
        (both!(.limit_depth(1).limit_mode(SafeMax)), SafeMax),
        // The last one counts, as with every setter.
        (
            both!(.limit_mode(SafeMax).limit_depth(1).limit_mode(Strict)),
            Strict,
        ),
    ] {
        for schema in schemas {
            for mark in [None, Some(Strict), Some(SafeMax)] {
                let mut request = Request::new(DEEP);
                if let Some(mode) = mark {
                    request = request.limit_mode(mode);
                }
                let expected = match mark.unwrap_or(by_default) {
                    Strict => too_deep(),
                    SafeMax => Ok(()),
                };
                let response = schema.execute(request).await;
                assert_eq!(refusal(&response), expected, "{by_default:?} {mark:?}");
            }
        }
    }
}

/// The request itself goes first, then its data, then its session. The data of the schema is
/// not asked.
#[tokio::test]
async fn data_marks_a_request() {
    for schema in both!(.limit_depth(1).data(SafeMax)) {
        assert_eq!(
            refusal(&schema.execute(Request::new(DEEP)).await),
            too_deep()
        );
        let marked = |request: Option<LimitMode>, data: Option<LimitMode>| {
            let mut marked = Request::new(DEEP);
            if let Some(mode) = request {
                marked = marked.limit_mode(mode);
            }
            if let Some(mode) = data {
                marked = marked.data(mode);
            }
            marked
        };
        for (request, data, session, expected) in [
            (None, Some(SafeMax), None, Ok(())),
            (None, None, Some(SafeMax), Ok(())),
            (None, Some(Strict), Some(SafeMax), too_deep()),
            (None, Some(SafeMax), Some(Strict), Ok(())),
            (Some(Strict), None, Some(SafeMax), too_deep()),
            // They are the same mark, and this sets the data last.
            (Some(SafeMax), Some(Strict), Some(SafeMax), too_deep()),
            (Some(Strict), Some(SafeMax), Some(Strict), Ok(())),
        ] {
            let session = session.map(|mode| {
                let mut data = Data::default();
                data.insert(mode);
                Arc::new(data)
            });
            let mut responses = schema.execute_stream(marked(request, data), session);
            let response = responses.next().await.unwrap();
            assert_eq!(refusal(&response), expected, "{request:?} {data:?}");
        }
    }
}

/// Whatever a client sends, it is held to the limits of the schema.
#[tokio::test]
async fn nothing_that_a_client_sends_marks_a_request() {
    let mut requests = Vec::new();
    for value in ["SafeMax", "SAFE_MAX", "safeMax", "safe_max"] {
        let extensions = json!({ "limitMode": value, "limit_mode": value });
        let body = json!({
            "query": DEEP,
            "limitMode": value,
            "limit_mode": value,
            "data": { "limitMode": value },
            "extensions": extensions,
        })
        .to_string();
        requests.push(receive_json(body.as_bytes()).await.unwrap());

        let parameters = format!(
            "query=%7Bme%7Bvalue%7D%7D&limitMode={value}&limit_mode={value}\
             &extensions=%7B%22limitMode%22%3A%22{value}%22%7D"
        );
        requests.push(parse_query_string(&parameters, &RequestOptions::default()).unwrap());

        let part = |name: &str, value: &str| {
            format!("--X\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n")
        };
        let form = [
            part("operations", &body),
            part("map", "{}"),
            part("limitMode", value),
            "--X--\r\n".to_owned(),
        ]
        .concat();
        let form = receive_batch_body(
            Some("multipart/form-data; boundary=X"),
            form.as_bytes(),
            RequestOptions::default(),
        );
        requests.push(form.await.unwrap().into_single().unwrap());
    }
    let [schema, _] = both!(.limit_depth(1));
    assert_eq!(requests.len(), 12);
    for request in requests {
        assert_eq!(refusal(&schema.execute(request).await), too_deep());
    }
}

/// It is for the server that has the request, and not for one that it is sent on to.
#[test]
fn a_mark_is_not_sent() {
    let request = Request::new(DEEP).limit_mode(SafeMax);
    let sent = serde_json::to_value(&request).unwrap();
    assert_eq!(sent, serde_json::to_value(Request::new(DEEP)).unwrap());
}

/// Marks the requests whose operation has the name `Marked`, or in their data those with
/// the name `MarkedInData`.
struct Marks(LimitMode);

impl ExtensionFactory for Marks {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(Marks(self.0))
    }
}

impl Extension for Marks {
    fn prepare_request<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        request: Request,
        next: NextPrepareRequest<'a>,
    ) -> BoxFuture<'a, ServerResult<Request>> {
        let request = match request.operation_name.as_deref() {
            Some("Marked") => request.limit_mode(self.0),
            Some("MarkedInData") => request.data(self.0),
            _ => request,
        };
        Box::pin(next.run(ctx, request))
    }
}

async fn send_batch(
    schema: &AnyExecutor,
    requests: Vec<Request>,
) -> Vec<Result<(), Vec<(ErrorCode, Option<u64>)>>> {
    match schema.execute_batch(BatchRequest::Batch(requests)).await {
        BatchResponse::Batch(responses) => responses.iter().map(refusal).collect(),
        BatchResponse::Single(response) => panic!("one response: {response:?}"),
    }
}

#[tokio::test]
async fn a_batch_has_one_mode() {
    let free = || vec![Ok(()), Ok(())];
    let held = || vec![too_deep(), too_deep()];
    for (marks, of_strict, of_safe_max) in [
        ([None, None], held(), free()),
        ([Some(SafeMax), Some(SafeMax)], free(), free()),
        ([Some(Strict), Some(Strict)], held(), held()),
        ([Some(Strict), Some(SafeMax)], held(), held()),
        ([Some(SafeMax), Some(Strict)], held(), held()),
        ([Some(Strict), None], held(), held()),
        // One without a mark is held to the limits of the schema, and so is the other.
        ([Some(SafeMax), None], held(), free()),
        ([None, Some(SafeMax)], held(), free()),
    ] {
        for (mode, expected) in [(Strict, of_strict), (SafeMax, of_safe_max)] {
            for schema in both!(.limit_depth(1).limit_mode(mode)) {
                let by_field = marks.map(|mark| match mark {
                    Some(mode) => Request::new(DEEP).limit_mode(mode),
                    None => Request::new(DEEP),
                });
                // As the services of the integrations do it.
                let by_data = marks.map(|mark| match mark {
                    Some(mode) => Request::new(DEEP).data(mode),
                    None => Request::new(DEEP),
                });
                for requests in [by_field, by_data] {
                    let sent = send_batch(&schema, requests.into()).await;
                    assert_eq!(sent, expected, "{mode:?} {marks:?}");
                }
            }
        }
    }
}

#[tokio::test]
async fn all_requests_of_a_batch_are_marked_at_once() {
    let requests = || BatchRequest::Batch(vec![Request::new(DEEP), Request::new(DEEP)]);
    for schema in both!(.limit_depth(1)) {
        for (mode, is_ok) in [(Strict, false), (SafeMax, true)] {
            let response = schema.execute_batch(requests().limit_mode(mode)).await;
            assert_eq!(response.is_ok(), is_ok, "{mode:?}");
        }
    }
}

/// The selections that the requests have together are held to the limit of the mode.
#[tokio::test]
async fn what_a_batch_uses_up_together_follows_its_mode() {
    let batch = |mode| {
        let request = || Request::new("{ a: value b: value }").limit_mode(mode);
        vec![request(), request()]
    };
    for (schemas, code) in [
        (both!(.limit_selections(3)), ErrorCode::TooManySelections),
        (
            both!(.limit_document_items(4)),
            ErrorCode::TooManyDocumentItems,
        ),
    ] {
        for schema in schemas {
            let strict = send_batch(&schema, batch(Strict)).await;
            assert_eq!(strict[0], Ok(()));
            assert_eq!(strict[1].as_ref().unwrap_err()[0].0, code);
            let free = send_batch(&schema, batch(SafeMax)).await;
            assert_eq!(free, [Ok(()), Ok(())]);
        }
    }
}

/// An extension marks a request like its server does, but it frees none of a batch.
#[tokio::test]
async fn an_extension_can_only_hold_a_request_of_a_batch_to_less() {
    let deep = |name: &str| {
        Request::new(format!("query {name} {{ me {{ value }} }}")).operation_name(name)
    };
    let batch = || vec![deep("Marked"), deep("Other")];

    for schema in both!(.limit_depth(1).extension(Marks(SafeMax))) {
        assert_eq!(refusal(&schema.execute(deep("Marked")).await), Ok(()));
        assert_eq!(refusal(&schema.execute(deep("Other")).await), too_deep());
        let sent = send_batch(&schema, batch()).await;
        assert_eq!(sent, [too_deep(), too_deep()]);
    }
    for schema in both!(.limit_depth(1).limit_mode(SafeMax).extension(Marks(Strict))) {
        assert_eq!(refusal(&schema.execute(deep("Marked")).await), too_deep());
        assert_eq!(refusal(&schema.execute(deep("Other")).await), Ok(()));
        let sent = send_batch(&schema, batch()).await;
        assert_eq!(sent, [too_deep(), Ok(())]);
    }

    // Also where all of the batch has the mark, whichever way each of the two is given.
    let batch = || vec![deep("Marked"), deep("MarkedInData"), deep("Other")];
    for schema in both!(.limit_depth(1).extension(Marks(Strict))) {
        let by_field = batch()
            .into_iter()
            .map(|request| request.limit_mode(SafeMax));
        let by_data = batch().into_iter().map(|request| request.data(SafeMax));
        for requests in [by_field.collect(), by_data.collect::<Vec<_>>()] {
            let sent = send_batch(&schema, requests).await;
            assert_eq!(sent, [too_deep(), too_deep(), Ok(())]);
        }
    }
}

/// `Request::limit_mode` is the mark in the data, so of the two the last one counts.
#[tokio::test]
async fn the_last_mark_counts() {
    let batch = |requests: Vec<Request>| BatchRequest::Batch(requests);
    for schema in both!(.limit_depth(1)) {
        for (first, last, expected) in [(Strict, SafeMax, Ok(())), (SafeMax, Strict, too_deep())] {
            for request in [
                Request::new(DEEP).limit_mode(first).data(last),
                Request::new(DEEP).data(first).limit_mode(last),
            ] {
                assert_eq!(refusal(&schema.execute(request).await), expected);
            }
            let requests = batch(vec![Request::new(DEEP).data(first), Request::new(DEEP)]);
            let BatchRequest::Batch(requests) = requests.limit_mode(last) else {
                panic!("one request");
            };
            let sent = send_batch(&schema, requests).await;
            assert_eq!(sent, [expected.clone(), expected]);
        }
    }
}

struct Ticks;

#[Subscription]
impl Ticks {
    async fn ticks(&self) -> impl Stream<Item = Query> {
        futures_util::stream::iter([Query, Query])
    }
}

#[tokio::test]
async fn all_events_of_a_subscription_have_the_mode_it_began_with() {
    let schema = Schema::build(Query, EmptyMutation, Ticks)
        .limit_depth(1)
        .finish()
        .unwrap();
    let query = "subscription { ticks { value } }";
    let refused: Vec<_> = schema.execute_stream(query).collect().await;
    let refused: Vec<_> = refused.iter().map(refusal).collect();
    assert_eq!(refused, [too_deep()]);

    let mut session = Data::default();
    session.insert(SafeMax);
    for (request, session) in [
        (Request::new(query).limit_mode(SafeMax), Data::default()),
        (Request::new(query), session),
    ] {
        let events = schema.execute_stream_with_session_data(request, Arc::new(session));
        let events: Vec<_> = events.collect().await;
        let events: Vec<_> = events.into_iter().map(|event| event.data).collect();
        let event: Value = value!({ "ticks": { "value": 1 } });
        assert_eq!(events, [event.clone(), event]);
    }
}

/// A document that is there from a request with more room is refused at the place where one
/// that is parsed is.
#[tokio::test]
async fn a_known_document_with_too_many_items_has_the_same_error() {
    let query = "{\n  a: value\n  b: value\n}";
    for schema in both!(.limit_document_items(2).document_cache(Default::default())) {
        let parsed = schema.execute(Request::new(query)).await;
        let free = Request::new(query).limit_mode(SafeMax);
        assert_eq!(refusal(&schema.execute(free).await), Ok(()));
        let known = schema.execute(Request::new(query)).await;
        assert_eq!(known.errors[0].locations().len(), 1);
        assert_eq!(text(&known), text(&parsed));
    }
}

/// A request that is parsed ahead of a schema has as much room as one of its mark.
#[test]
fn parsing_ahead_follows_the_mark() {
    let query = format!("{{ {} }}", "a ".repeat(50_001));
    let err = Request::new(&query).parsed_query().map(drop).unwrap_err();
    assert_eq!(err.code, Some(ErrorCode::TooManyDocumentItems));
    let mut marked = Request::new(&query).limit_mode(SafeMax);
    assert!(marked.parsed_query().is_ok());
}

/// It knows no schema, so one that allows less looks again at what was counted.
#[tokio::test]
async fn a_document_that_was_parsed_ahead_has_the_limit_of_the_schema() {
    let ahead = |query: &str| {
        let mut request = Request::new(query);
        assert!(request.parsed_query().is_ok());
        request
    };
    for schema in both!(.limit_document_items(3)) {
        let fits = schema.execute(ahead("{ a: value b: value }")).await;
        assert_eq!(refusal(&fits), Ok(()));
        let too_long = "{ a: value b: value c: value }";
        let refused = Err(vec![(ErrorCode::TooManyDocumentItems, Some(3))]);
        assert_eq!(
            refusal(&schema.execute(Request::new(too_long)).await),
            refused
        );
        assert_eq!(refusal(&schema.execute(ahead(too_long)).await), refused);
    }
}
