// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

#![cfg(feature = "resolvers")]

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use futures_util::{
    FutureExt,
    stream::{self, Stream, StreamExt},
};
use graphql_turbo::{http::ResponseFormat, *};
use serde_json::json;

struct Query;

#[Object]
impl Query {
    async fn value(&self, #[graphql(validator(maximum = 5))] n: Option<i32>) -> i32 {
        n.unwrap_or_default()
    }

    async fn nested(&self) -> Query {
        Query
    }

    async fn fails(&self) -> Option<Result<i32>> {
        Some(Err(Error::new("mine")))
    }

    async fn fails_with_a_code(&self) -> Result<i32> {
        Err(Error::new("mine").extend_with(|_, e| e.set("code", "MINE")))
    }

    async fn missing_data(&self, ctx: &Context<'_>) -> Result<i32> {
        ctx.data::<i32>().copied()
    }
}

struct Subscription;

#[Subscription]
impl Subscription {
    async fn numbers(&self) -> impl Stream<Item = Result<i32>> {
        stream::iter([Ok(1), Err(Error::new("two")), Ok(3)])
    }
}

type TestSchema = Schema<Query, EmptyMutation, Subscription>;

fn build() -> SchemaBuilder<Query, EmptyMutation, Subscription> {
    Schema::build(Query, EmptyMutation, Subscription)
}

/// The `extensions` of the only error.
async fn extensions(schema: &TestSchema, request: impl Into<Request>) -> serde_json::Value {
    let response = schema.execute(request).await;
    assert_eq!(response.errors.len(), 1, "{:?}", response.errors);
    let json: serde_json::Value = serde_json::from_slice(&response.to_json()).unwrap();
    assert_eq!(json, serde_json::to_value(&response).unwrap());
    json["errors"][0]
        .get("extensions")
        .cloned()
        .unwrap_or_default()
}

#[tokio::test]
async fn errors_of_the_library_have_a_code() {
    let schema = build().finish().unwrap();
    for (request, code) in [
        (Request::new("{"), "GRAPHQL_PARSE_FAILED"),
        (Request::new("{ missing }"), "GRAPHQL_VALIDATION_FAILED"),
        (Request::new("{ value(n: \"a\") }"), "BAD_USER_INPUT"),
        (Request::new("{ value(n: 6) }"), "VALUE_TOO_LARGE"),
        (
            Request::new("query($n: Int!) { value(n: $n) }"),
            "BAD_USER_INPUT",
        ),
        (
            Request::new("query($n: Int!) { value(n: $n) }")
                .variables(Variables::from_value(value!({"n": null}))),
            "BAD_USER_INPUT",
        ),
        (
            Request::new("query($n: Int) { value(n: $n) }")
                .variables(Variables::from_value(value!({"n": "a"}))),
            "BAD_USER_INPUT",
        ),
        (
            Request::new("query A { value } query B { value }"),
            "OPERATION_RESOLUTION_FAILURE",
        ),
        (
            Request::new("query A { value }").operation_name("C"),
            "OPERATION_RESOLUTION_FAILURE",
        ),
        (
            Request::new("subscription { numbers }"),
            "OPERATION_NOT_SUPPORTED",
        ),
        (Request::new("{ missingData }"), "INTERNAL_SERVER_ERROR"),
        (
            Request::new("{ __schema { queryType { name } } }").disable_introspection(),
            "INTROSPECTION_DISABLED",
        ),
    ] {
        let query = request.query.clone();
        assert_eq!(
            extensions(&schema, request).await["code"],
            json!(code),
            "{query}"
        );
    }
}

#[tokio::test]
async fn a_refused_request_tells_whose_fault_it_is() {
    let status = |errors| Response::from_request_errors(errors).http_status();
    let coded = |code| vec![ServerError::coded(code, "", None)];
    for (code, expected) in [
        (ErrorCode::ParseFailed, 400),
        (ErrorCode::QueryTooDeep, 422),
        (ErrorCode::InternalServerError, 500),
    ] {
        assert_eq!(status(coded(code)), expected, "{code}");
    }
    // It is one of an extension.
    assert_eq!(status(vec![ServerError::new("", None)]), 400);

    // The query is one that no extension knows.
    let request = serde_json::from_value::<Request>(json!({"extensions": {"id": 1}}));
    let response = build().finish().unwrap().execute(request.unwrap()).await;
    assert_eq!(response.errors[0].code, Some(ErrorCode::BadRequest));
    assert_eq!(response.http_status(), 422);
}

/// The first two are answers of the protocol, which clients act on: a status that
/// is not 200 makes some of them drop the body.
#[test]
fn persisted_queries_have_these_statuses() {
    const ASK: &str = "private, no-cache, must-revalidate";
    for (code, wire, expected, cache_control) in [
        (
            ErrorCode::PersistedQueryNotFound,
            "PERSISTED_QUERY_NOT_FOUND",
            200,
            ASK,
        ),
        (
            ErrorCode::PersistedQueryNotSupported,
            "PERSISTED_QUERY_NOT_SUPPORTED",
            200,
            ASK,
        ),
        (
            ErrorCode::PersistedQueryHashMismatch,
            "PERSISTED_QUERY_HASH_MISMATCH",
            400,
            "no-store",
        ),
        (
            ErrorCode::PersistedQueryInvalid,
            "PERSISTED_QUERY_INVALID",
            400,
            "no-store",
        ),
        (
            ErrorCode::PersistedQueryNotInList,
            "PERSISTED_QUERY_NOT_IN_LIST",
            422,
            "no-store",
        ),
    ] {
        assert_eq!(code.as_str(), wire);
        for format in [
            ResponseFormat::GraphqlResponse,
            ResponseFormat::Json,
            ResponseFormat::JsonOnly,
        ] {
            let errors = vec![ServerError::coded(code, "", None)];
            let response = Response::from_request_errors(errors).format(format);
            assert_eq!(response.http_status(), expected, "{wire}");
            let batch = BatchResponse::from(response);
            assert_eq!(batch.http_status(), expected, "{wire}");
            assert_eq!(batch.cache_control_header().unwrap(), cache_control);
        }
    }
}

/// Clients compare the message, and not the code, to find out that they have to
/// send the query. So neither may change.
#[tokio::test]
async fn persisted_queries_have_these_messages() {
    let request = || {
        let request = json!({"extensions": {
            "persistedQuery": {"version": 1, "sha256Hash": "0".repeat(64)}
        }});
        serde_json::from_value::<Request>(request).unwrap()
    };
    let check = |response: Response, message, code| {
        assert_eq!(response.http_status(), 200);
        let json: serde_json::Value = serde_json::from_slice(&response.to_json()).unwrap();
        assert_eq!(
            json,
            json!({"errors": [{"message": message, "extensions": {"code": code}}]})
        );
    };
    check(
        build().finish().unwrap().execute(request()).await,
        "PersistedQueryNotSupported",
        "PERSISTED_QUERY_NOT_SUPPORTED",
    );
    #[cfg(feature = "persisted-queries")]
    {
        let schema = build()
            .persisted_queries(persisted_queries::PersistedQueries::Automatic { store: None });
        check(
            schema.finish().unwrap().execute(request()).await,
            "PersistedQueryNotFound",
            "PERSISTED_QUERY_NOT_FOUND",
        );
    }
}

/// The client chose these names, and a message goes to logs and back to it.
#[tokio::test]
async fn messages_have_only_the_start_of_a_name() {
    let schema = build().finish().unwrap();
    let long = "n".repeat(100_000);
    for (query, variables) in [
        (format!("{{ {long} }}"), value!({})),
        (format!("{{ value({long}: 1) }}"), value!({})),
        (format!("{{ value(n: {long}) }}"), value!({})),
        (format!("{{ value(n: ${long}) }}"), value!({})),
        (format!("{{ value @{long} }}"), value!({})),
        (format!("{{ ...{long} }}"), value!({})),
        (format!("{{ ... on {long} {{ value }} }}"), value!({})),
        (format!("query(${long}: Int) {{ value }}"), value!({})),
        (format!("query($n: {long}) {{ value(n: $n) }}"), value!({})),
        (
            format!("query(${long}: Int) {{ value(n: ${long}) }}"),
            value!({ (long.clone()): "a" }),
        ),
        (
            "query($n: Int) { value(n: $n) }".to_string(),
            value!({ "n": long }),
        ),
    ] {
        let request = Request::new(query.clone()).variables(Variables::from_value(variables));
        let response = schema.execute(request).await;
        assert!(!response.errors.is_empty(), "{:.40}", query);
        for err in &response.errors {
            assert!(err.message.len() < 1000, "{:.40}", query);
        }
    }

    // It cannot end the line of a log.
    let request = Request::new("{ value }").operation_name("a\nb\u{1b}[2J");
    let message = &schema.execute(request).await.errors[0].message;
    assert!(message.contains("a\\u{a}b\\u{1b}[2J"), "{message}");
}

#[tokio::test]
async fn errors_of_a_resolver_keep_what_they_have() {
    let schema = build().finish().unwrap();
    assert_eq!(extensions(&schema, "{ fails }").await, json!(null));
    assert_eq!(
        extensions(&schema, "{ failsWithACode }").await,
        json!({"code": "MINE"})
    );
}

#[tokio::test]
async fn limits_tell_what_they_are() {
    for (schema, query, extension) in [
        (
            build().limit_depth(2),
            "{ nested { nested { value } } }",
            json!({"code": "QUERY_TOO_DEEP", "limit": 2, "actual": 3}),
        ),
        (
            build().limit_complexity(1),
            "{ nested { value } }",
            json!({"code": "QUERY_TOO_COMPLEX", "limit": 1, "actual": 2}),
        ),
        (
            build().limit_recursive_depth(1),
            "{ nested { nested { value } } }",
            json!({"code": "RECURSION_LIMIT_EXCEEDED", "limit": 1}),
        ),
        (
            build().limit_nested_selections(1),
            "{ nested { ... { value } } }",
            json!({"code": "TOO_MANY_NESTED_SELECTIONS", "limit": 1}),
        ),
        (
            build().limit_aliases(1),
            "{ a: value b: value }",
            json!({"code": "ALIAS_LIMIT_EXCEEDED", "limit": 1, "actual": 2}),
        ),
        (
            build().limit_directives(1),
            "{ value @include(if: true) @skip(if: false) }",
            json!({"code": "DIRECTIVE_LIMIT_EXCEEDED", "limit": 1, "actual": 2}),
        ),
        (
            build().directive(around).limit_nested_directives(1),
            "{ nested @around { value @around } }",
            json!({"code": "TOO_MANY_NESTED_DIRECTIVES", "limit": 1, "actual": 2}),
        ),
    ] {
        assert_eq!(
            extensions(&schema.finish().unwrap(), query).await,
            extension
        );
    }
}

#[tokio::test]
async fn validation_stops_at_a_number_of_errors() {
    let query = |errors: usize| {
        let fields: Vec<_> = (0..errors).map(|n| format!("missing{n}")).collect();
        format!("{{ {} }}", fields.join(" "))
    };
    let check = |response: Response, limit: usize| {
        assert_eq!(response.http_status(), 422);
        assert_eq!(response.errors.len(), limit + 1);
        let (last, others) = response.errors.split_last().unwrap();
        for err in others {
            assert_eq!(err.code, Some(ErrorCode::ValidationFailed));
        }
        assert_eq!(last.code, Some(ErrorCode::TooManyValidationErrors));
        assert_eq!(
            serde_json::to_value(last).unwrap()["extensions"],
            json!({"code": "TOO_MANY_VALIDATION_ERRORS", "limit": limit})
        );
    };

    let schema = build().finish().unwrap();
    let response = schema.execute(query(100)).await;
    assert_eq!(response.errors.len(), 100);
    for err in &response.errors {
        assert_eq!(err.code, Some(ErrorCode::ValidationFailed));
    }
    check(schema.execute(query(101)).await, 100);
    check(schema.execute(query(5000)).await, 100);
    let schema = build().limit_validation_errors(3);
    check(schema.finish().unwrap().execute(query(5000)).await, 3);
    let schema = build()
        .limit_validation_errors(usize::MAX)
        .finish()
        .unwrap();
    assert_eq!(schema.execute(query(5000)).await.errors.len(), 5000);
}

/// What is refused by a limit is not looked at by the rules, or for its variables.
#[tokio::test]
async fn limits_come_before_the_rules() {
    let query = "query($n: Int!) { a: value(n: $n) b: missing c: missing }";
    for (schema, code) in [
        (build().limit_aliases(2), ErrorCode::AliasLimitExceeded),
        (build().limit_complexity(2), ErrorCode::QueryTooComplex),
        (build().limit_depth(0), ErrorCode::QueryTooDeep),
        (
            build().limit_recursive_depth(0),
            ErrorCode::ValidationFailed,
        ),
    ] {
        let errors = schema.finish().unwrap().execute(query).await.errors;
        assert!(
            errors.iter().all(|err| err.code == Some(code)),
            "{errors:?}"
        );
        let count = if code == ErrorCode::ValidationFailed {
            2
        } else {
            1
        };
        assert_eq!(errors.len(), count, "{errors:?}");
    }
}

#[cfg(feature = "dynamic-schema")]
#[tokio::test]
async fn validation_of_a_dynamic_schema_stops_as_well() {
    use graphql_turbo::dynamic;

    let build = || {
        let field = dynamic::Field::new("value", dynamic::TypeRef::named("Int"), |_| {
            dynamic::FieldFuture::new(async { Ok(Some(Value::from(1))) })
        });
        dynamic::Schema::build("Query", None, None)
            .register(dynamic::Object::new("Query").field(field))
    };
    let query = format!("{{ {} }}", "missing ".repeat(200));
    for (schema, limit) in [(build(), 100), (build().limit_validation_errors(2), 2)] {
        let errors = schema.finish().unwrap().execute(&*query).await.errors;
        assert_eq!(errors.len(), limit + 1);
        assert_eq!(errors[limit].code, Some(ErrorCode::TooManyValidationErrors));
    }
}

#[tokio::test]
async fn code_can_be_read_back() {
    let schema = build().finish().unwrap();
    let response = schema.execute("{ missing }").await;
    assert_eq!(response.errors[0].code, Some(ErrorCode::ValidationFailed));
    let read: Response = serde_json::from_slice(&response.to_json()).unwrap();
    assert_eq!(read.errors[0].code, Some(ErrorCode::ValidationFailed));
    assert_eq!(read.to_json(), response.to_json());

    let response = schema.execute("{ failsWithACode }").await;
    let read: Response = serde_json::from_slice(&response.to_json()).unwrap();
    assert_eq!(read.errors[0].code, None);
    assert_eq!(read.to_json(), response.to_json());
}

/// An application that wrote these two by itself, before the library had them, sends the
/// same bytes. What it wrote is sent, also if the error has another code.
#[test]
fn the_codes_of_a_guard_are_sent_as_an_application_writes_them() {
    use ErrorCode::{Forbidden, Unauthenticated};

    let by_hand = |code: Option<ErrorCode>, wire: &str| {
        let mut err = Error::new("no").extend_with(|_, e| {
            e.set("actual", 1);
            e.set("code", wire);
            e.set("limit", 2);
        });
        err.code = code;
        err
    };
    let typed = |code| {
        Error::coded(code, "no")
            .with_extension("actual", 1)
            .with_extension("limit", 2)
    };
    for (err, code, sent, expected) in [
        (
            by_hand(None, "FORBIDDEN"),
            None,
            "FORBIDDEN",
            r#"{"message":"no","extensions":{"actual":1,"code":"FORBIDDEN","limit":2}}"#,
        ),
        (
            by_hand(None, "UNAUTHENTICATED"),
            None,
            "UNAUTHENTICATED",
            r#"{"message":"no","extensions":{"actual":1,"code":"UNAUTHENTICATED","limit":2}}"#,
        ),
        (
            typed(Forbidden),
            Some(Forbidden),
            "FORBIDDEN",
            r#"{"message":"no","extensions":{"code":"FORBIDDEN","actual":1,"limit":2}}"#,
        ),
        (
            typed(Unauthenticated),
            Some(Unauthenticated),
            "UNAUTHENTICATED",
            r#"{"message":"no","extensions":{"code":"UNAUTHENTICATED","actual":1,"limit":2}}"#,
        ),
        (
            by_hand(Some(Forbidden), "FORBIDDEN"),
            Some(Forbidden),
            "FORBIDDEN",
            r#"{"message":"no","extensions":{"actual":1,"code":"FORBIDDEN","limit":2}}"#,
        ),
        (
            by_hand(Some(Unauthenticated), "FORBIDDEN"),
            Some(Unauthenticated),
            "FORBIDDEN",
            r#"{"message":"no","extensions":{"actual":1,"code":"FORBIDDEN","limit":2}}"#,
        ),
        (
            by_hand(Some(Forbidden), "MINE"),
            Some(Forbidden),
            "MINE",
            r#"{"message":"no","extensions":{"actual":1,"code":"MINE","limit":2}}"#,
        ),
    ] {
        assert_eq!(err.code, code);
        assert_eq!(err.sent_code(), Some(sent));
        assert_eq!(err.sent_extensions().get("code"), Some(&Value::from(sent)));
        assert_eq!(serde_json::to_string(&err).unwrap(), expected);
        let err = err.into_server_error_without_position();
        assert_eq!(err.code, code);
        assert_eq!(err.sent_code(), Some(sent));
        assert_eq!(serde_json::to_string(&err).unwrap(), expected);
        let response = Response::from_errors(vec![err]);
        assert_eq!(
            String::from_utf8(response.to_json()).unwrap(),
            format!(r#"{{"errors":[{expected}],"data":null}}"#)
        );
    }
}

/// They are read as every other code of the library: out of the extensions, into the typed
/// one, which is written first.
#[test]
fn the_codes_of_a_guard_are_read_as_every_other_code() {
    for (code, read, written) in [
        (
            ErrorCode::Unauthenticated,
            r#"{"message":"no","extensions":{"actual":1,"code":"UNAUTHENTICATED","limit":2}}"#,
            r#"{"message":"no","extensions":{"code":"UNAUTHENTICATED","actual":1,"limit":2}}"#,
        ),
        (
            ErrorCode::Forbidden,
            r#"{"message":"no","extensions":{"actual":1,"code":"FORBIDDEN","limit":2}}"#,
            r#"{"message":"no","extensions":{"code":"FORBIDDEN","actual":1,"limit":2}}"#,
        ),
        (
            ErrorCode::QueryTooDeep,
            r#"{"message":"no","extensions":{"actual":1,"code":"QUERY_TOO_DEEP","limit":2}}"#,
            r#"{"message":"no","extensions":{"code":"QUERY_TOO_DEEP","actual":1,"limit":2}}"#,
        ),
    ] {
        let err: ServerError = serde_json::from_str(read).unwrap();
        assert_eq!(err.code, Some(code));
        assert_eq!(err.sent_code(), Some(code.as_str()));
        assert_eq!(err.extensions().get("code"), None);
        assert_eq!(err.extensions().get("actual"), Some(&Value::from(1)));
        assert_eq!(err.extensions().get("limit"), Some(&Value::from(2)));
        assert_eq!(serde_json::to_string(&err).unwrap(), written);

        // One with the typed code is the same after it was sent and read. One that has the
        // string in its extensions is not, as the code is at another place then.
        let numbers = Error::new("no")
            .with_extension("actual", 1)
            .with_extension("limit", 2);
        let typed = numbers.clone().with_code(code);
        assert_eq!(typed.into_server_error_without_position(), err);
        let by_hand = numbers.with_extension("code", code.as_str());
        assert_ne!(by_hand.into_server_error_without_position(), err);
    }
}

/// An extension that refuses a request with one of these has the status and the headers of
/// one that refuses it without a code.
#[test]
fn the_codes_of_a_guard_do_not_change_the_status_of_a_refusal() {
    for err in [
        ServerError::new("no", None),
        ServerError::coded(ErrorCode::Unauthenticated, "no", None),
        ServerError::coded(ErrorCode::Forbidden, "no", None),
    ] {
        for (format, status) in [
            (ResponseFormat::GraphqlResponse, 400),
            (ResponseFormat::Json, 400),
            (ResponseFormat::JsonOnly, 400),
            (ResponseFormat::LegacyJson, 200),
        ] {
            let response = Response::from_request_errors(vec![err.clone()]).format(format);
            assert_eq!(response.http_status(), status, "{err:?}");
            let batch = BatchResponse::from(response);
            assert_eq!(batch.http_status(), status, "{err:?}");
            assert_eq!(batch.cache_control_header().unwrap(), "no-store");
        }
    }
}

#[tokio::test]
async fn status_and_type_come_from_the_format() {
    let schema = build().finish().unwrap();
    for (query, status) in [
        ("{ value }", 200),
        ("{ fails }", 200),
        ("{ missing }", 422),
        ("{", 400),
        ("query($n: Int!) { value(n: $n) }", 422),
        ("query A { value } query B { value }", 422),
        ("subscription { numbers }", 422),
    ] {
        const NEW: &str = "application/graphql-response+json; charset=utf-8";
        const OLD: &str = "application/json; charset=utf-8";
        for (format, content_type, status) in [
            (ResponseFormat::GraphqlResponse, NEW, status),
            (
                ResponseFormat::Json,
                if status == 200 { OLD } else { NEW },
                status,
            ),
            (ResponseFormat::JsonOnly, OLD, status),
            (ResponseFormat::LegacyJson, OLD, 200),
        ] {
            let request = || Request::new(query).response_format(format);
            let response = schema.execute(request()).await;
            assert_eq!(response.content_type(), content_type);
            assert_eq!(response.http_status(), status, "{query}");
            assert_eq!(response.is_request_error(), {
                let json: serde_json::Value = serde_json::from_slice(&response.to_json()).unwrap();
                json.get("data").is_none()
            });
            if query != "subscription { numbers }" {
                let streamed = schema.execute_stream(request()).next().await.unwrap();
                assert_eq!(streamed.content_type(), content_type);
                assert_eq!(streamed.http_status(), status, "{query}");
            }
        }
    }
}

#[tokio::test]
async fn errors_are_mapped_once() {
    let calls = Arc::new(AtomicUsize::new(0));
    let counted = calls.clone();
    let schema = build()
        .map_errors(move |mut err| {
            counted.fetch_add(1, Ordering::Relaxed);
            err.message = format!("mapped {}", err.message);
            err
        })
        .finish()
        .unwrap();
    let called = || calls.swap(0, Ordering::Relaxed);

    let response = schema.execute("{ a: fails b: fails value }").await;
    assert_eq!(response.errors.len(), 2);
    assert!(
        response
            .errors
            .iter()
            .all(|err| err.message == "mapped mine")
    );
    assert_eq!(called(), 2);

    let response = schema.execute("{").await;
    assert!(response.errors[0].message.starts_with("mapped "));
    assert_eq!(called(), 1);

    let response = schema.execute_stream("{ fails }").next().await.unwrap();
    assert_eq!(response.errors[0].message, "mapped mine");
    assert_eq!(called(), 1);

    let responses: Vec<_> = schema
        .execute_stream("subscription { numbers }")
        .collect()
        .await;
    let messages: Vec<_> = responses
        .iter()
        .flat_map(|response| &response.errors)
        .map(|err| err.message.as_str())
        .collect();
    assert_eq!(messages, ["mapped two"]);
    assert_eq!(called(), 1);
}

#[cfg(feature = "dynamic-schema")]
#[tokio::test]
async fn dynamic_schemas_do_the_same() {
    use graphql_turbo::dynamic::{Field, FieldFuture, FieldValue, Object, Schema, TypeRef};

    let calls = Arc::new(AtomicUsize::new(0));
    let counted = calls.clone();
    let query =
        Object::new("Query").field(Field::new("fails", TypeRef::named(TypeRef::INT), |_| {
            FieldFuture::new(async { Err::<Option<FieldValue>, _>(Error::new("mine")) })
        }));
    let schema = Schema::build("Query", None, None)
        .register(query)
        .map_errors(move |mut err| {
            counted.fetch_add(1, Ordering::Relaxed);
            err.message.push('!');
            err
        })
        .finish()
        .unwrap();
    let request =
        |query: &str| Request::new(query).response_format(ResponseFormat::GraphqlResponse);

    let response = schema.execute(request("{ fails }")).await;
    assert_eq!(response.errors[0].message, "mine!");
    assert_eq!(response.errors[0].sent_code(), None);
    assert_eq!(response.http_status(), 200);
    assert_eq!(calls.swap(0, Ordering::Relaxed), 1);

    let response = schema.execute(request("{ missing }")).await;
    assert_eq!(response.errors[0].code, Some(ErrorCode::ValidationFailed));
    assert_eq!(response.http_status(), 422);
    assert_eq!(calls.swap(0, Ordering::Relaxed), 1);

    let response = schema.execute_stream(request("{ missing }")).next().await;
    let response = response.unwrap();
    assert_eq!(response.http_status(), 422);
    assert_eq!(calls.swap(0, Ordering::Relaxed), 1);

    let response = schema
        .execute(request("{ __type(name: \"Query\") { name } }").disable_introspection())
        .await;
    assert_eq!(
        response.errors[0].code,
        Some(ErrorCode::IntrospectionDisabled)
    );
    assert_eq!(response.data, value!({"__type": null}));
}

/// The limit on directives is for every place that has them, and answers before the
/// rules do.
#[tokio::test]
async fn too_many_directives_are_refused_by_the_limit() {
    let schema = build().limit_directives(2).finish().unwrap();
    for count in [3, 20_000] {
        let many = "@skip(if: false) ".repeat(count);
        for (query, place) in [
            (format!("{{ value {many} }}"), "the field `value`"),
            (format!("query {many} {{ value }}"), "the operation"),
            (
                format!("query($v: Int {many}) {{ value }}"),
                "the variable `$v`",
            ),
            (
                format!("{{ ... {many} {{ value }} }}"),
                "an inline fragment",
            ),
            (
                format!("{{ ...F {many} }} fragment F on Query {{ value }}"),
                "a spread of the fragment `F`",
            ),
            (
                format!("{{ ...F }} fragment F on Query {many} {{ value }}"),
                "the fragment `F`",
            ),
        ] {
            let response = schema.execute(query).await;
            assert_eq!(response.errors.len(), 1, "{place}");
            assert_eq!(
                response.errors[0].message,
                format!("The number of directives on {place} cannot be greater than `2`")
            );
            assert_eq!(
                serde_json::to_value(&response.errors[0]).unwrap()["extensions"],
                json!({"code": "DIRECTIVE_LIMIT_EXCEEDED", "limit": 2, "actual": count})
            );
        }
    }
    // As many as are allowed are for the rules.
    let repeated = "{ value @skip(if: false) @skip(if: false) }";
    let response = schema.execute(repeated).await;
    assert_eq!(
        response.errors[0].code,
        Some(ErrorCode::ValidationFailed),
        "{:?}",
        response.errors
    );
}

struct Around;

impl CustomDirective for Around {
    fn resolve_field<'a>(
        &'a self,
        _ctx: &'a Context<'_>,
        resolve: ResolveFut<'a>,
    ) -> BoxFuture<'a, ServerResult<Option<Value>>> {
        Box::pin(async move { resolve.await })
    }
}

#[Directive(location = "Field", repeatable)]
fn around() -> impl CustomDirective {
    Around
}

/// 32 objects in each other, and a number, with as many directives on each as `count`
/// says for how many it is inside.
fn deepest(count: impl Fn(usize) -> usize) -> String {
    let many = |level| "@around ".repeat(count(level));
    let mut query = format!("{{ value {} }}", many(32));
    for level in (0..32).rev() {
        query = format!("{{ nested {} {query} }}", many(level));
    }
    query
}

/// The deepest query with as many directives as are allowed runs in the stack that a
/// thread has, also without optimizations.
#[test]
fn as_many_directives_as_are_allowed_fit_into_the_stack() {
    let run = || {
        let schema = build().directive(around).finish().unwrap();
        for query in [
            deepest(|level| if level == 0 { 0 } else { 2 }),
            deepest(|level| if level < 31 { 0 } else { 32 }),
            deepest(|level| if level < 2 { 32 } else { 0 }),
        ] {
            assert_eq!(query.matches('@').count(), 64);
            let response = schema.execute(query).now_or_never().unwrap();
            assert!(response.is_ok(), "{:?}", response.errors);
        }
    };
    std::thread::Builder::new()
        .stack_size(2 << 20)
        .spawn(run)
        .unwrap()
        .join()
        .unwrap();
}

#[tokio::test]
async fn directives_have_a_limit_by_default() {
    let schema = build().directive(around).finish().unwrap();
    let through_fragments = format!(
        "{{ ...F nested {many} {{ ...F }} }} fragment F on Query {{ nested {many} {{ value @around }} }}",
        many = "@around ".repeat(32)
    );
    for (query, actual) in [
        // 33 fields that are in each other.
        (deepest(|_| 32), 33 * 32),
        (deepest(|_| 2), 33 * 2),
        // They are counted through fragments, wherever these are spread.
        (through_fragments, 32 + 32 + 1),
    ] {
        let too_many = json!({"code": "TOO_MANY_NESTED_DIRECTIVES", "limit": 64, "actual": actual});
        assert_eq!(extensions(&schema, &query).await, too_many, "{query}");
    }
    // Beside each other there can be any number, and these two are never run.
    let many = "@around ".repeat(32);
    for query in [
        format!("{{ a: value {many} b: value {many} c: value {many} }}"),
        deepest(|_| 1).replace("@around", "@around @include(if: true) @skip(if: false)"),
    ] {
        let response = schema.execute(query).await;
        assert!(response.is_ok(), "{:?}", response.errors);
    }

    let query = format!("{{ value {} }}", "@around ".repeat(40_000));
    assert_eq!(
        extensions(&schema, &query).await,
        json!({"code": "DIRECTIVE_LIMIT_EXCEEDED", "limit": 32, "actual": 40_000})
    );
}

/// Whoever refuses it, a code has one status.
#[test]
fn a_request_that_is_not_read_has_the_status_of_its_code() {
    use graphql_turbo::ParseRequestError as Refused;

    let io = || std::io::Error::other("broken");
    #[allow(unused_mut, reason = "there are more with some features")]
    let mut all = vec![
        (Refused::Io(io()), "BODY_NOT_RECEIVED", 400),
        (Refused::InvalidRequest("no".into()), "INVALID_JSON", 400),
        (Refused::NotARequest("no".into()), "BAD_REQUEST", 422),
        (
            Refused::InvalidFilesMap("no".into()),
            "UPLOAD_MALFORMED",
            400,
        ),
        (Refused::MissingOperatorsPart, "UPLOAD_MALFORMED", 400),
        (Refused::MissingMapPart, "UPLOAD_MALFORMED", 400),
        (Refused::NotUpload, "UPLOAD_MALFORMED", 400),
        (Refused::MissingFile("0".into()), "UPLOAD_MISSING_FILE", 400),
        (Refused::PayloadTooLarge(1), "PAYLOAD_TOO_LARGE", 413),
        (Refused::BodyTooLarge, "PAYLOAD_TOO_LARGE", 413),
        (Refused::TooManyValues(1), "TOO_MANY_JSON_VALUES", 413),
        (Refused::TooManyFiles(1), "UPLOAD_LIMIT_EXCEEDED", 413),
        (Refused::InvalidBodyEncoding, "INVALID_BODY_ENCODING", 400),
        (Refused::UnsupportedBatch, "BATCH_NOT_SUPPORTED", 422),
        (Refused::BatchTooLarge(1), "BATCH_TOO_LARGE", 422),
        (Refused::UnsupportedMultipart, "UNSUPPORTED_MEDIA_TYPE", 415),
        (
            Refused::UnsupportedContentType,
            "UNSUPPORTED_MEDIA_TYPE",
            415,
        ),
        (
            Refused::UnsupportedContentEncoding,
            "UNSUPPORTED_CONTENT_ENCODING",
            415,
        ),
        (Refused::UnsupportedMethod, "METHOD_NOT_ALLOWED", 405),
        (
            Refused::UnsupportedMethodBesidesHead,
            "METHOD_NOT_ALLOWED",
            405,
        ),
        (Refused::MissingPreflightHeader, "PREFLIGHT_REQUIRED", 400),
        (Refused::NotAcceptable, "NOT_ACCEPTABLE", 406),
    ];
    #[cfg(feature = "multipart")]
    all.extend([
        (
            MultipartError::TooManyParts(1).into(),
            "UPLOAD_LIMIT_EXCEEDED",
            413,
        ),
        (
            MultipartError::HeadersTooLarge(1).into(),
            "UPLOAD_LIMIT_EXCEEDED",
            413,
        ),
        (
            MultipartError::TooManyMapPaths(1).into(),
            "UPLOAD_LIMIT_EXCEEDED",
            413,
        ),
        (MultipartError::Incomplete.into(), "UPLOAD_MALFORMED", 400),
    ]);
    #[cfg(feature = "tempfile")]
    all.push((Refused::UploadStorage(io()), "UPLOAD_STORAGE_FAILED", 500));
    for (error, code, status) in all {
        assert_eq!(error.code().as_str(), code, "{error:?}");
        assert_eq!(error.http_status(), status, "{error:?}");
        let response = error.to_response(ResponseFormat::JsonOnly);
        assert_eq!(response.http_status(), status, "{error:?}");
        let coded = vec![ServerError::coded(error.code(), "", None)];
        let coded = Response::from_request_errors(coded);
        assert_eq!(coded.http_status(), status, "{error:?}");
    }
}
