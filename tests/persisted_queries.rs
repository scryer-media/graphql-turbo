// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

#![cfg(all(feature = "resolvers", feature = "persisted-queries"))]

use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    io::{self, BufWriter, Write},
    sync::{Arc, Mutex, mpsc},
    time::Duration,
};

use futures_util::{Stream, StreamExt, stream};
use graphql_turbo::{
    extensions::{BoxFuture, Extension, ExtensionContext, ExtensionFactory},
    http::{
        RequestOptions, WebSocketOptions, WebSocketProtocols, WsMessage, parse_query_string,
        receive_body,
    },
    persisted_queries::*,
    *,
};
use serde_json::json;

#[path = "support/counting.rs"]
#[allow(dead_code)]
mod counting;

#[path = "support/socket.rs"]
#[allow(dead_code)]
mod socket;

use socket::Socket;

struct Query;

#[Object]
impl Query {
    async fn double(&self, #[graphql(default = 1)] n: i32) -> i32 {
        n * 2
    }

    async fn name(&self) -> &str {
        "query"
    }
}

struct Mutation;

#[Object]
impl Mutation {
    async fn add(&self) -> i32 {
        1
    }
}

type TestSchema = Schema<Query, Mutation, EmptySubscription>;

fn build(mode: PersistedQueries) -> SchemaBuilder<Query, Mutation, EmptySubscription> {
    Schema::build(Query, Mutation, EmptySubscription).persisted_queries(mode)
}

fn automatic() -> PersistedQueries {
    PersistedQueries::Automatic { store: None }
}

fn hash(query: &str) -> String {
    QueryHash::of(query).to_string()
}

/// The extensions with the hash of a query.
fn persisted(query: &str) -> serde_json::Value {
    json!({ "persistedQuery": { "version": 1, "sha256Hash": hash(query) } })
}

/// The operations are named `0`, `1` and so on.
fn manifest(queries: &[&str]) -> PersistedQueryManifest {
    PersistedQueryManifest {
        operations: queries
            .iter()
            .enumerate()
            .map(|(n, query)| PersistedOperation {
                id: hash(query),
                name: Some(n.to_string()),
                body: query.to_string(),
            })
            .collect(),
    }
}

#[derive(Clone, Copy, Debug)]
enum Transport {
    Post,
    Get,
    Stream,
    WebSocket(WebSocketProtocols),
}

const TRANSPORTS: [Transport; 5] = [
    Transport::Post,
    Transport::Get,
    Transport::Stream,
    Transport::WebSocket(WebSocketProtocols::GraphqlTransportWs),
    Transport::WebSocket(WebSocketProtocols::GraphqlWs),
];

fn percent_encoded(text: &str) -> String {
    text.bytes().map(|byte| format!("%{byte:02X}")).collect()
}

/// Sends a request as a client does. Returns what is under `data`, or the codes
/// of the errors.
async fn send<E: Executor>(
    schema: &E,
    transport: Transport,
    request: serde_json::Value,
) -> Result<serde_json::Value, Vec<String>> {
    let read = async || {
        receive_body(
            Some("application/json"),
            request.to_string().as_bytes(),
            RequestOptions::default(),
        )
        .await
        .unwrap()
    };
    let response = match transport {
        Transport::Post => schema.execute(read().await).await,
        Transport::Get => {
            let query: Vec<_> = request
                .as_object()
                .unwrap()
                .iter()
                .map(|(key, value)| {
                    let value = value.as_str().map_or_else(|| value.to_string(), Into::into);
                    format!("{key}={}", percent_encoded(&value))
                })
                .collect();
            schema
                .execute(parse_query_string(&query.join("&"), &RequestOptions::default()).unwrap())
                .await
        }
        Transport::Stream => schema
            .execute_stream(read().await, None)
            .next()
            .await
            .unwrap(),
        Transport::WebSocket(protocol) => {
            return outcome(socket(schema.clone(), protocol, request).await);
        }
    };
    let cache_control = response.cache_control_header();
    let outcome = outcome(serde_json::to_value(&response).unwrap());
    let code = outcome.as_ref().err().map(|codes| codes[0].as_str());
    let expected = match code {
        Some("PERSISTED_QUERY_NOT_FOUND" | "PERSISTED_QUERY_NOT_SUPPORTED") => {
            Some("private, no-cache, must-revalidate")
        }
        Some(_) => Some("no-store"),
        _ => None,
    };
    assert_eq!(cache_control.as_deref(), expected, "{outcome:?}");
    outcome
}

/// The first response to a request that is sent over a WebSocket.
async fn socket(
    executor: impl Executor,
    protocol: WebSocketProtocols,
    request: serde_json::Value,
) -> serde_json::Value {
    let start = match protocol {
        WebSocketProtocols::GraphqlTransportWs => "subscribe",
        WebSocketProtocols::GraphqlWs => "start",
    };
    let messages = [
        json!({ "type": "connection_init" }).to_string(),
        json!({ "type": start, "id": "1", "payload": request }).to_string(),
    ];
    let messages = stream::iter(messages).chain(stream::pending());
    let mut socket = Socket::new(executor, messages, protocol);
    loop {
        let Some(WsMessage::Text(text)) = socket.next().await else {
            panic!("the connection was closed");
        };
        let mut message: serde_json::Value = serde_json::from_str(&text).unwrap();
        let payload = message["payload"].take();
        match message["type"].as_str().unwrap() {
            "next" | "data" => return payload,
            // The older protocol has room for one error.
            "error" if payload.is_object() => return json!({ "errors": [payload] }),
            "error" => return json!({ "errors": payload }),
            _ => {}
        }
    }
}

fn outcome(mut response: serde_json::Value) -> Result<serde_json::Value, Vec<String>> {
    match response["errors"].as_array() {
        None => Ok(response["data"].take()),
        Some(errors) => Err(errors
            .iter()
            .map(|error| {
                error["extensions"]["code"]
                    .as_str()
                    .unwrap_or("none")
                    .to_string()
            })
            .collect()),
    }
}

fn refused<T>(code: &str) -> Result<T, Vec<String>> {
    Err(vec![code.to_string()])
}

/// Every mode, over every transport.
async fn modes<E: Executor>(
    schema: impl Fn(PersistedQueries) -> E,
    load: impl Fn(&E, PersistedQueryManifest) -> Result<(), LoadError>,
) {
    let query = "query($n: Int) { double(n: $n) }";
    let other = "{ name }";
    for transport in TRANSPORTS {
        let only_hash = |n: i32| json!({ "extensions": persisted(query), "variables": { "n": n } });
        let text = |query: &str| json!({ "query": query, "variables": { "n": 1 } });
        let both = |query: &str| {
            let mut request = text(query);
            request["extensions"] = persisted(query);
            request
        };

        let off = schema(PersistedQueries::Off);
        assert_eq!(
            send(&off, transport, only_hash(1)).await,
            refused("PERSISTED_QUERY_NOT_SUPPORTED"),
            "{transport:?}"
        );
        assert_eq!(
            send(&off, transport, both(query)).await,
            Ok(json!({ "double": 2 }))
        );

        let on = schema(automatic());
        assert_eq!(
            send(&on, transport, only_hash(1)).await,
            refused("PERSISTED_QUERY_NOT_FOUND"),
            "{transport:?}"
        );
        assert_eq!(
            send(&on, transport, both(query)).await,
            Ok(json!({ "double": 2 }))
        );
        for n in [3, 4] {
            assert_eq!(
                send(&on, transport, only_hash(n)).await,
                Ok(json!({ "double": n * 2 })),
                "{transport:?}"
            );
        }
        let wrong = json!({ "query": other, "extensions": persisted(query) });
        assert_eq!(
            send(&on, transport, wrong).await,
            refused("PERSISTED_QUERY_HASH_MISMATCH")
        );
        assert_eq!(
            send(&on, transport, text(other)).await,
            Ok(json!({ "name": "query" }))
        );

        for ad_hoc in [false, true] {
            let listed = schema(PersistedQueries::Allowlist { ad_hoc });
            let unknown = if ad_hoc {
                refused("PERSISTED_QUERY_NOT_FOUND")
            } else {
                refused("PERSISTED_QUERY_NOT_IN_LIST")
            };
            assert_eq!(send(&listed, transport, only_hash(1)).await, unknown);
            load(&listed, manifest(&[query])).unwrap();
            for request in [only_hash(1), both(query), text(query)] {
                assert_eq!(
                    send(&listed, transport, request).await,
                    Ok(json!({ "double": 2 })),
                    "{transport:?}"
                );
            }
            assert_eq!(
                send(
                    &listed,
                    transport,
                    json!({ "extensions": persisted(other) })
                )
                .await,
                unknown
            );
            // One that is shorter than the listed one, and one that is longer.
            for unlisted in [other, &format!("{other}{}", " ".repeat(100))] {
                for request in [text(unlisted), both(unlisted)] {
                    let expected = if ad_hoc {
                        Ok(json!({ "name": "query" }))
                    } else {
                        refused("PERSISTED_QUERY_NOT_IN_LIST")
                    };
                    assert_eq!(send(&listed, transport, request).await, expected);
                }
            }
        }
    }
}

#[tokio::test]
async fn every_mode_over_every_transport() {
    modes(
        |mode| build(mode).finish().unwrap(),
        |schema: &TestSchema, manifest| schema.load_persisted_queries(manifest),
    )
    .await;
}

#[cfg(feature = "dynamic-schema")]
#[tokio::test]
async fn every_mode_with_a_dynamic_schema() {
    use graphql_turbo::dynamic::{Field, FieldFuture, InputValue, Object, Schema, TypeRef};

    let query = || {
        let double = Field::new("double", TypeRef::named_nn(TypeRef::INT), |ctx| {
            FieldFuture::new(async move {
                let n = ctx.args.try_get("n").and_then(|n| n.i64());
                Ok(Some(Value::from(n.unwrap_or(1) * 2)))
            })
        });
        let name = Field::new("name", TypeRef::named_nn(TypeRef::STRING), |_| {
            FieldFuture::new(async { Ok(Some(Value::from("query"))) })
        });
        Object::new("Query")
            .field(double.argument(InputValue::new("n", TypeRef::named(TypeRef::INT))))
            .field(name)
    };
    modes(
        |mode| {
            Schema::build("Query", None, None)
                .register(query())
                .persisted_queries(mode)
                .finish()
                .unwrap()
        },
        |schema: &Schema, manifest| schema.load_persisted_queries(manifest),
    )
    .await;
}

#[tokio::test]
async fn a_batch_has_each_kind_of_request() {
    let schema = build(automatic()).finish().unwrap();
    let request = |query: &str, hashed: &str| {
        let mut request = Request::new(query);
        request.extensions.insert(
            "persistedQuery".to_string(),
            value!({ "version": 1, "sha256Hash": (hash(hashed)) }),
        );
        request
    };
    assert!(
        schema
            .execute(request("{ name }", "{ name }"))
            .await
            .is_ok()
    );
    let batch = BatchRequest::Batch(vec![
        request("", "{ name }"),
        request("", "{ double }"),
        request("{ name }", "{ double }"),
        Request::new("{ double }"),
    ]);
    let response = serde_json::to_value(schema.execute_batch(batch).await).unwrap();
    let outcomes: Vec<_> = response
        .as_array()
        .unwrap()
        .iter()
        .map(|response| outcome(response.clone()))
        .collect();
    assert_eq!(
        outcomes,
        [
            Ok(json!({ "name": "query" })),
            refused("PERSISTED_QUERY_NOT_FOUND"),
            refused("PERSISTED_QUERY_HASH_MISMATCH"),
            Ok(json!({ "double": 2 })),
        ]
    );
}

#[tokio::test]
async fn what_is_not_a_hash_is_refused() {
    let query = "{ name }";
    let good = hash(query);
    let with = |version, hash| json!({ "version": version, "sha256Hash": hash });
    let zeros = |length| json!("0".repeat(length));
    for mode in [automatic(), PersistedQueries::Allowlist { ad_hoc: true }] {
        let schema = build(mode).finish().unwrap();
        for (persisted, code) in [
            (json!(null), "INVALID"),
            (json!(good), "INVALID"),
            (json!({ "sha256Hash": good }), "INVALID"),
            (json!({ "version": 1 }), "INVALID"),
            (with(json!("1"), json!(good)), "INVALID"),
            (with(json!(1), json!(5)), "INVALID"),
            (with(json!(1), json!("")), "INVALID"),
            (with(json!(1), json!("hunter2")), "INVALID"),
            (with(json!(1), json!("z".repeat(64))), "INVALID"),
            (with(json!(1), zeros(100_000)), "INVALID"),
            (with(json!(2), json!(good)), "INVALID"),
            (with(json!(1), zeros(64)), "HASH_MISMATCH"),
        ] {
            let request = json!({ "query": query, "extensions": { "persistedQuery": persisted } });
            assert_eq!(
                send(&schema, Transport::Post, request).await,
                refused(&format!("PERSISTED_QUERY_{code}")),
                "{persisted}"
            );
        }
        // The digits may be in either case.
        let upper = with(json!(1), json!(good.to_uppercase()));
        let request = json!({ "query": query, "extensions": { "persistedQuery": upper } });
        assert!(send(&schema, Transport::Post, request).await.is_ok());
    }
}

#[test]
fn codes_are_stable() {
    use PersistedQueryError::*;
    assert_eq!(
        [NotFound, NotSupported, HashMismatch, NotInList, Invalid].map(|err| err.code().as_str()),
        [
            "PERSISTED_QUERY_NOT_FOUND",
            "PERSISTED_QUERY_NOT_SUPPORTED",
            "PERSISTED_QUERY_HASH_MISMATCH",
            "PERSISTED_QUERY_NOT_IN_LIST",
            "PERSISTED_QUERY_INVALID",
        ]
    );
    // Clients match on these two texts, some of them on nothing else.
    assert_eq!(NotFound.message(), "PersistedQueryNotFound");
    assert_eq!(NotSupported.message(), "PersistedQueryNotSupported");
}

#[tokio::test]
async fn only_a_valid_query_is_registered() {
    let schema = build(automatic()).limit_depth(1).finish().unwrap();
    for (query, valid) in [
        ("{ name }", true),
        ("{ other }", false),
        ("{ __schema { queryType { name } } }", false),
        ("{ name", false),
    ] {
        let both = json!({ "query": query, "extensions": persisted(query) });
        let first = send(&schema, Transport::Post, both).await;
        assert_eq!(first.is_ok(), valid, "{query}");
        let only_hash = json!({ "extensions": persisted(query) });
        let again = send(&schema, Transport::Post, only_hash).await;
        if valid {
            assert_eq!(again, first);
        } else {
            assert_eq!(again, refused("PERSISTED_QUERY_NOT_FOUND"), "{query}");
        }
    }
}

#[tokio::test]
async fn a_hash_does_not_get_around_the_checks_of_a_request() {
    let mutation = "mutation { add }";
    let query = "query($n: Int) { double(n: $n) }";
    let schema = build(PersistedQueries::Allowlist { ad_hoc: false })
        .finish()
        .unwrap();
    schema
        .load_persisted_queries(manifest(&[mutation, query]))
        .unwrap();

    let request = json!({ "extensions": persisted(mutation) });
    assert_eq!(
        send(&schema, Transport::Post, request.clone()).await,
        Ok(json!({ "add": 1 }))
    );
    assert!(send(&schema, Transport::Get, request).await.is_err());

    let request = json!({ "extensions": persisted(query), "variables": { "n": "x" } });
    assert!(send(&schema, Transport::Post, request).await.is_err());

    let schema = build(PersistedQueries::Allowlist { ad_hoc: false })
        .limit_complexity(1)
        .finish()
        .unwrap();
    let query = "{ name double }";
    schema.load_persisted_queries(manifest(&[query])).unwrap();
    let request = json!({ "extensions": persisted(query) });
    assert!(send(&schema, Transport::Post, request).await.is_err());
}

#[tokio::test]
async fn a_list_is_replaced_as_a_whole() {
    let schema = build(PersistedQueries::Allowlist { ad_hoc: false })
        .finish()
        .unwrap();
    let runs = async |query: &str| {
        let only_hash = json!({ "extensions": persisted(query) });
        send(&schema, Transport::Post, only_hash).await.is_ok()
    };
    assert!(!runs("{ name }").await);
    schema
        .load_persisted_queries(manifest(&["{ name }"]))
        .unwrap();
    assert!(runs("{ name }").await);

    // One that is wrong changes nothing.
    schema
        .load_persisted_queries(manifest(&["{ double }", "{ other }"]))
        .unwrap_err();
    assert!(runs("{ name }").await);
    assert!(!runs("{ double }").await);

    schema
        .load_persisted_queries(manifest(&["{ double }"]))
        .unwrap();
    assert!(!runs("{ name }").await);
    assert!(runs("{ double }").await);

    schema.load_persisted_queries(manifest(&[])).unwrap();
    assert!(!runs("{ double }").await);
}

#[test]
fn errors_of_a_list_name_the_operation() {
    let schema = build(PersistedQueries::Allowlist { ad_hoc: false })
        .limit_depth(1)
        .limit_aliases(1)
        .finish()
        .unwrap();
    let mut wrong = manifest(&[
        "{ name }",
        "{ name",
        "{ other another }",
        "{ __schema { queryType { name } } }",
        "{ a: name b: name }",
        "{ double }",
        "{ name }",
        "{ __typename }",
    ]);
    wrong.operations[5].id = hash("{ name }");
    wrong.operations[7].id = "7".to_string();
    wrong.operations[7].name = None;
    let Err(LoadError::Operations(errors)) = schema.load_persisted_queries(wrong) else {
        panic!("the list is wrong");
    };
    let causes: Vec<_> = errors
        .iter()
        .map(|error| {
            let cause = match &error.cause {
                ManifestErrorCause::InvalidId => "id".to_string(),
                ManifestErrorCause::HashMismatch => "hash".to_string(),
                ManifestErrorCause::Duplicate => "duplicate".to_string(),
                ManifestErrorCause::Syntax(_) => "syntax".to_string(),
                ManifestErrorCause::Invalid(errors) => format!("invalid {}", errors.len()),
            };
            (error.name.as_deref(), cause)
        })
        .collect();
    let expected = [
        (Some("1"), "syntax"),
        (Some("2"), "invalid 2"),
        (Some("3"), "invalid 1"),
        (Some("4"), "invalid 1"),
        (Some("5"), "hash"),
        (Some("6"), "duplicate"),
        (None, "id"),
    ];
    assert_eq!(
        causes,
        expected.map(|(name, cause)| (name, cause.to_string()))
    );
    assert_eq!(
        errors[4].to_string(),
        format!(
            "operation `5` ({}): the id is not the hash of the body",
            hash("{ name }")
        )
    );
    assert_eq!(
        errors[6].to_string(),
        "operation 7: the id is not 64 hexadecimal digits"
    );

    for mode in [PersistedQueries::Off, automatic()] {
        assert_eq!(
            build(mode)
                .finish()
                .unwrap()
                .load_persisted_queries(manifest(&[])),
            Err(LoadError::NotAnAllowlist)
        );
    }
}

#[test]
fn a_manifest_is_read_from_json() {
    let read = |manifest: serde_json::Value| {
        json::from_slice::<PersistedQueryManifest>(manifest.to_string().as_bytes())
    };
    let operations = json!([{ "id": "1", "name": "A", "body": "{ a }", "type": "query" }]);
    let manifest =
        read(json!({ "format": "x", "version": 1, "hash": "sha256", "operations": operations }))
            .unwrap();
    assert_eq!(manifest.operations.len(), 1);
    assert_eq!(manifest.operations[0].id, "1");
    assert_eq!(manifest.operations[0].name.as_deref(), Some("A"));
    assert_eq!(manifest.operations[0].body, "{ a }");

    assert!(read(json!({ "version": 1, "operations": [{ "id": "1", "body": "" }] })).is_ok());
    for wrong in [
        json!({ "version": 2, "operations": [] }),
        json!({ "operations": [] }),
        json!({ "version": 1 }),
        json!({ "version": 1, "hash": "md5", "operations": [] }),
        json!({ "version": 1, "operations": [{ "id": "1" }] }),
    ] {
        assert!(read(wrong.clone()).is_err(), "{wrong}");
    }
}

#[test]
fn a_manifest_is_written_as_it_is_read() {
    let bodies = [
        "{ name }",
        "{ double }",
        "query \"\\\n\u{1}\u{1f600} { name }",
        "",
    ];
    let manifest = |order: [usize; 4]| {
        let mut operations: Vec<_> = order
            .into_iter()
            .map(|at| PersistedOperation::new(format!("N\"{at}"), bodies[at]))
            .collect();
        for operation in &mut operations {
            if operation.body.is_empty() {
                operation.name = None;
            }
        }
        PersistedQueryManifest { operations }
    };
    let written = manifest([0, 1, 2, 3]);
    let bytes = written.to_json().unwrap();
    // The order in which they were found does not matter.
    assert_eq!(manifest([3, 1, 0, 2]).to_json().unwrap(), bytes);
    for manifest in [&written, &PersistedQueryManifest::default()] {
        let mut out = Vec::new();
        manifest.write_json(&mut out).unwrap();
        assert_eq!(out, manifest.to_json().unwrap());
        // As another library reads and writes it.
        let value: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(value["version"], 1);
        assert_eq!(value["hash"], "sha256");
        let read: PersistedQueryManifest = json::from_slice(&out).unwrap();
        let mut sorted = manifest.clone();
        sorted.operations.sort_by(|a, b| a.id.cmp(&b.id));
        assert_eq!(read, sorted);
    }
    assert_eq!(
        String::from_utf8(
            PersistedQueryManifest {
                operations: vec![PersistedOperation::new("Typename", "{__typename}")],
            }
            .to_json()
            .unwrap()
        )
        .unwrap(),
        concat!(
            r#"{"version":1,"hash":"sha256","operations":[{"id":"#,
            r#""ecf4edb46db40b5132295c0291d62fb65d6759a9eedfa4d5d612dd5ec54a6b38","#,
            r#""name":"Typename","body":"{__typename}"}]}"#
        )
    );
    // What cannot be written is an error.
    assert!(written.write_json(&mut [0; 60][..]).is_err());
}

/// A full disk is often noticed only when a buffer in front of the file is written.
#[test]
fn a_manifest_that_does_not_fit_in_a_file_is_an_error() {
    struct Full;

    impl Write for Full {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::ErrorKind::StorageFull.into())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    struct FullAtTheEnd;

    impl Write for FullAtTheEnd {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Err(io::ErrorKind::StorageFull.into())
        }
    }

    let manifest = manifest(&["{ name }"]);
    for written in [
        manifest.write_json(BufWriter::new(Full)),
        manifest.write_json(FullAtTheEnd),
    ] {
        assert_eq!(written.unwrap_err().kind(), io::ErrorKind::StorageFull);
    }
}

#[test]
fn an_operation_is_found_by_its_hash() {
    let queries: Vec<String> = (0..100).map(|n| format!("{{ double(n: {n}) }}")).collect();
    let texts: Vec<&str> = queries.iter().map(String::as_str).collect();
    let mut all = manifest(&texts);
    all.operations[7].id.make_ascii_uppercase();
    let list = all.into_list().unwrap();
    assert_eq!((list.len(), list.is_empty()), (100, false));
    for (n, query) in queries.iter().enumerate() {
        let found = list.get(&QueryHash::of(query)).unwrap();
        assert_eq!(found.body, *query);
        assert_eq!(found.name, Some(n.to_string()));
    }
    assert!(list.get(&QueryHash::of("{ name }")).is_none());
    let hashes: Vec<_> = list.iter().map(|(hash, _)| *hash.as_bytes()).collect();
    assert!(hashes.is_sorted());
    assert_eq!(hashes.len(), 100);
    assert!(
        PersistedQueryManifest::default()
            .into_list()
            .unwrap()
            .is_empty()
    );

    let mut wrong = manifest(&["{ name }", "{ double }", "{ name }", "{ a }"]);
    wrong.operations[1].id = "1".to_owned();
    wrong.operations[3].body.push(' ');
    let errors = wrong.into_list().unwrap_err();
    let errors: Vec<_> = errors
        .into_iter()
        .map(|error| (error.name.unwrap(), error.cause))
        .collect();
    assert_eq!(
        errors,
        [
            ("1".to_owned(), ManifestErrorCause::InvalidId),
            ("3".to_owned(), ManifestErrorCause::HashMismatch),
            ("2".to_owned(), ManifestErrorCause::Duplicate),
        ]
    );
}

/// A store that notes what it is asked.
#[derive(Default)]
struct Store {
    texts: Mutex<BTreeMap<String, String>>,
    calls: Mutex<Vec<&'static str>>,
}

impl Store {
    fn calls(&self) -> Vec<&'static str> {
        std::mem::take(&mut self.calls.lock().unwrap())
    }
}

impl QueryStore for Store {
    fn get<'a>(&'a self, hash: &'a QueryHash) -> BoxFuture<'a, Option<String>> {
        Box::pin(async move {
            self.calls.lock().unwrap().push("get");
            self.texts.lock().unwrap().get(&hash.to_string()).cloned()
        })
    }

    fn set(&self, hash: QueryHash, query: Arc<str>) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            self.calls.lock().unwrap().push("set");
            let mut texts = self.texts.lock().unwrap();
            texts.insert(hash.to_string(), query.to_string());
        })
    }
}

#[tokio::test]
async fn servers_share_a_store() {
    let store = Arc::new(Store::default());
    let server = || {
        let store = Some(store.clone() as Arc<dyn QueryStore>);
        build(PersistedQueries::Automatic { store })
            .finish()
            .unwrap()
    };
    let post = async |schema: &TestSchema, request| send(schema, Transport::Post, request).await;
    let query = "{ name }";
    let only_hash = |query: &str| json!({ "extensions": persisted(query) });
    let both = json!({ "query": query, "extensions": persisted(query) });
    let (first, second) = (server(), server());

    assert_eq!(
        post(&first, only_hash(query)).await,
        refused("PERSISTED_QUERY_NOT_FOUND")
    );
    assert_eq!(store.calls(), ["get"]);
    assert!(post(&first, both.clone()).await.is_ok());
    assert_eq!(store.calls(), ["set"]);
    // It has it itself now.
    assert!(post(&first, only_hash(query)).await.is_ok());
    assert!(post(&first, both).await.is_ok());
    assert_eq!(store.calls(), [""; 0]);

    for calls in [&["get"][..], &[]] {
        assert!(post(&second, only_hash(query)).await.is_ok());
        assert_eq!(store.calls(), calls);
    }

    // An invalid query does not get there.
    let invalid = json!({ "query": "{ other }", "extensions": persisted("{ other }") });
    assert!(post(&first, invalid).await.is_err());
    assert_eq!(store.calls(), [""; 0]);

    // Another text than the one of the hash is as good as none, and so is one
    // that is too long.
    let long = format!("{{ name }}{}", " ".repeat(200_000));
    store.texts.lock().unwrap().extend([
        (hash("{ double }"), query.to_string()),
        (hash(&long), long.clone()),
    ]);
    for query in ["{ double }", &long] {
        assert_eq!(
            post(&second, only_hash(query)).await,
            refused("PERSISTED_QUERY_NOT_FOUND")
        );
    }
}

#[derive(Clone, Default)]
struct Count(Arc<Mutex<Vec<PersistedQueryEvent>>>);

impl ExtensionFactory for Count {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(self.clone())
    }
}

impl Extension for Count {
    fn persisted_query(&self, _: &ExtensionContext<'_>, event: PersistedQueryEvent) {
        self.0.lock().unwrap().push(event);
    }
}

#[tokio::test]
async fn an_extension_can_count() {
    use PersistedQueryEvent::*;

    let query = "{ name }";
    let only_hash = json!({ "extensions": persisted(query) });
    let both = json!({ "query": query, "extensions": persisted(query) });
    let text = json!({ "query": query });
    let wrong = json!({ "query": "{ double }", "extensions": persisted(query) });
    let invalid = json!({ "query": "{ other }", "extensions": persisted("{ other }") });

    let events = async |mode, requests: &[&serde_json::Value]| {
        let count = Count::default();
        let schema = build(mode).extension(count.clone()).finish().unwrap();
        for request in requests {
            let _ = send(&schema, Transport::Post, (*request).clone()).await;
        }
        std::mem::take(&mut *count.0.lock().unwrap())
    };
    assert_eq!(
        events(PersistedQueries::Off, &[&only_hash, &both, &text]).await,
        [Refused(PersistedQueryError::NotSupported)]
    );
    assert_eq!(
        events(
            automatic(),
            &[
                &only_hash, &both, &only_hash, &both, &text, &wrong, &invalid
            ]
        )
        .await,
        [
            Miss,
            Registered,
            Hit,
            Hit,
            Refused(PersistedQueryError::HashMismatch)
        ]
    );
    assert_eq!(
        events(
            PersistedQueries::Allowlist { ad_hoc: false },
            &[&only_hash, &text]
        )
        .await,
        [Refused(PersistedQueryError::NotInList); 2]
    );
}

struct Numbers;

#[Subscription]
impl Numbers {
    async fn numbers(&self, from: i32) -> impl Stream<Item = i32> {
        stream::iter(from..)
    }
}

#[tokio::test]
async fn a_hash_subscribes() {
    let query = "subscription($from: Int!) { numbers(from: $from) }";
    let request = |from: i32, with_text: bool| {
        let mut request = json!({ "extensions": persisted(query), "variables": { "from": from } });
        if with_text {
            request["query"] = json!(query);
        }
        request
    };
    let build = |mode| {
        Schema::build(Query, EmptyMutation, Numbers)
            .persisted_queries(mode)
            .finish()
            .unwrap()
    };
    for protocol in [
        WebSocketProtocols::GraphqlTransportWs,
        WebSocketProtocols::GraphqlWs,
    ] {
        let schema = build(automatic());
        let send = async |request| outcome(socket(schema.clone(), protocol, request).await);
        assert_eq!(
            send(request(1, false)).await,
            refused("PERSISTED_QUERY_NOT_FOUND"),
            "{protocol:?}"
        );
        for (from, with_text) in [(2, true), (3, false), (4, false)] {
            assert_eq!(
                send(request(from, with_text)).await,
                Ok(json!({ "numbers": from })),
                "{protocol:?}"
            );
        }

        let schema = build(PersistedQueries::Allowlist { ad_hoc: false });
        schema.load_persisted_queries(manifest(&[query])).unwrap();
        let response = socket(schema.clone(), protocol, request(5, false)).await;
        assert_eq!(response, json!({ "data": { "numbers": 5 } }));
    }
}

struct Never;

#[Subscription]
impl Never {
    async fn never(&self) -> impl Stream<Item = i32> {
        stream::pending()
    }
}

/// A store that has these queries.
struct Known(Vec<&'static str>);

impl QueryStore for Known {
    fn get<'a>(&'a self, hash: &'a QueryHash) -> BoxFuture<'a, Option<String>> {
        let mut queries = self.0.iter();
        let found = queries.find(|query| *hash == QueryHash::of(query));
        let found = found.map(|query| query.to_string());
        Box::pin(async move { found })
    }

    fn set(&self, _: QueryHash, _: Arc<str>) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
}

/// Runs what another executor does.
#[derive(Clone)]
struct Around<E>(E);

impl<E: Executor> Executor for Around<E> {
    async fn execute(&self, request: Request) -> Response {
        self.0.execute(request).await
    }

    fn execute_stream(
        &self,
        request: Request,
        session_data: Option<Arc<Data>>,
    ) -> stream::BoxStream<'static, Response> {
        self.0.execute_stream(request, session_data)
    }
}

/// Subscribes with each of these, all of which stay open. Returns the ids of those that
/// are refused for their size, and then those that a second round is refused for, after
/// all others ended.
async fn refused_for_size(
    executor: impl Executor,
    protocol: WebSocketProtocols,
    max: usize,
    requests: &[serde_json::Value],
) -> [Vec<usize>; 2] {
    let (sender, messages) = futures_channel::mpsc::unbounded::<String>();
    let send = |message: serde_json::Value| sender.unbounded_send(message.to_string()).unwrap();
    let mut socket = Socket::new(executor, messages, protocol)
        .options(&WebSocketOptions::default().max_operations_size(max));
    let (start, stop) = match protocol {
        WebSocketProtocols::GraphqlTransportWs => ("subscribe", "complete"),
        WebSocketProtocols::GraphqlWs => ("start", "stop"),
    };
    let mut next = async || {
        let text = socket.next().await.unwrap().into_text().unwrap();
        serde_json::from_str::<serde_json::Value>(&text).unwrap()
    };
    send(json!({ "type": "connection_init" }));
    assert_eq!(next().await["type"], "connection_ack");
    let mut rounds = [Vec::new(), Vec::new()];
    for refused in &mut rounds {
        for (id, request) in requests.iter().enumerate() {
            send(json!({ "type": start, "id": id.to_string(), "payload": request }));
        }
        // Runs after the others, which were in the queue before it.
        send(json!({ "type": start, "id": "last", "payload": { "query": "{ name }" } }));
        loop {
            let message = next().await;
            let id = message["id"].as_str().unwrap();
            if id == "last" {
                match message["type"].as_str().unwrap() {
                    "complete" => break,
                    _ => continue,
                }
            }
            assert_eq!(message["type"], "error", "{message}");
            let payload = match protocol {
                WebSocketProtocols::GraphqlTransportWs => &message["payload"][0],
                WebSocketProtocols::GraphqlWs => &message["payload"],
            };
            assert_eq!(
                payload["extensions"],
                json!({ "code": "OPERATIONS_TOO_LARGE", "limit": max })
            );
            refused.push(id.parse().unwrap());
        }
        refused.sort_unstable();
        for id in (0..requests.len()).filter(|id| !refused.contains(id)) {
            send(json!({ "type": stop, "id": id.to_string() }));
            if protocol == WebSocketProtocols::GraphqlWs {
                assert_eq!(
                    next().await,
                    json!({ "type": "complete", "id": id.to_string() })
                );
            }
        }
    }
    rounds
}

/// It holds its document as if the text had come. That is known once it is prepared, so a
/// document needs room for itself also if others have it, and then counts for all of them
/// once.
#[tokio::test]
async fn an_operation_of_a_hash_counts_its_document() {
    let query = |i: usize| -> &'static str {
        let query = format!(
            "subscription A{i:02} {{ {} }}",
            "value: never ".repeat(1_000)
        );
        query.leak()
    };
    let queries = (0..21).map(query).collect::<Vec<_>>();
    let query = queries[0];
    let with_text = json!({ "query": query, "extensions": persisted(query) });
    let only_hash = |query: &&str| json!({ "extensions": persisted(query) });
    let room_for = |halves: usize| query.len() * 40 * halves / 2;
    let build = |mode| {
        Schema::build(Query, EmptyMutation, Never)
            .persisted_queries(mode)
            .finish()
            .unwrap()
    };
    let allowlist = || {
        let schema = build(PersistedQueries::Allowlist { ad_hoc: true });
        schema.load_persisted_queries(manifest(&queries)).unwrap();
        schema
    };
    let stored = || {
        let store = Some(Arc::new(Known(queries.clone())) as Arc<dyn QueryStore>);
        build(PersistedQueries::Automatic { store })
    };
    let different = queries.iter().map(only_hash).collect::<Vec<_>>();
    let mut same = vec![only_hash(&query); 21];
    for protocol in [
        WebSocketProtocols::GraphqlTransportWs,
        WebSocketProtocols::GraphqlWs,
    ] {
        // One and a half of them, and three and a half.
        for (halves, taken, taken_of_same) in [(3, 1, 1), (7, 3, 21)] {
            for (requests, taken) in [(&different, taken), (&same, taken_of_same)] {
                let expected = [(); 2].map(|()| (taken..21).collect::<Vec<_>>());
                let max = room_for(halves);
                let refused = refused_for_size(allowlist(), protocol, max, requests).await;
                assert_eq!(refused, expected, "{protocol:?}");
                let around = Around(allowlist());
                let refused = refused_for_size(around, protocol, max, requests).await;
                assert_eq!(refused, expected, "{protocol:?}");
                let refused = refused_for_size(stored(), protocol, max, requests).await;
                assert_eq!(refused, expected, "{protocol:?}");
            }
        }
        // The text registers it, and counts once.
        let hash = std::mem::replace(&mut same[0], with_text.clone());
        let refused = refused_for_size(build(automatic()), protocol, room_for(3), &same).await;
        assert_eq!(refused, [(); 2].map(|()| (1..21).collect::<Vec<_>>()));
        same[0] = hash;
    }
}

struct Held {
    started: mpsc::Sender<()>,
    /// Ends when its sender is gone.
    gate: Mutex<mpsc::Receiver<()>>,
}

#[Object]
impl Held {
    /// Runs until the gate opens.
    async fn held(&self) -> i32 {
        self.started.send(()).unwrap();
        let _ = self.gate.lock().unwrap().recv();
        1
    }

    async fn free(&self) -> i32 {
        2
    }
}

#[test]
fn a_list_is_replaced_while_requests_run() {
    const REQUESTS: usize = 4;
    const LONG: Duration = Duration::from_secs(60);

    let (started, starts) = mpsc::channel();
    let (gate, closed) = mpsc::channel::<()>();
    let query = Held {
        started,
        gate: Mutex::new(closed),
    };
    let schema = Schema::build(query, EmptyMutation, EmptySubscription)
        .persisted_queries(PersistedQueries::Allowlist { ad_hoc: false })
        .finish()
        .unwrap();
    schema
        .load_persisted_queries(manifest(&["{ held }"]))
        .unwrap();
    let run = |query: &str| {
        let request = json!({ "extensions": persisted(query) });
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        runtime.block_on(send(&schema, Transport::Post, request))
    };

    std::thread::scope(|scope| {
        // It opens as well if something in here fails.
        let gate = gate;
        let running: Vec<_> = (0..REQUESTS)
            .map(|_| scope.spawn(|| run("{ held }")))
            .collect();
        for _ in 0..REQUESTS {
            starts.recv_timeout(LONG).unwrap();
        }

        // All of them are in their resolver now.
        schema
            .load_persisted_queries(manifest(&["{ free }"]))
            .unwrap();
        assert_eq!(run("{ held }"), refused("PERSISTED_QUERY_NOT_IN_LIST"));
        assert_eq!(run("{ free }"), Ok(json!({ "free": 2 })));

        drop(gate);
        for request in running {
            assert_eq!(request.join().unwrap(), Ok(json!({ "held": 1 })));
        }
    });
}

thread_local! {
    static START: RefCell<Option<counting::Start>> = const { RefCell::new(None) };
    static COST: Cell<Option<counting::Cost>> = const { Cell::new(None) };
}

struct First;

#[Object]
impl First {
    /// Notes what the request took until here.
    async fn first(&self, n: Option<i32>) -> Option<i32> {
        if let Some(start) = START.take() {
            COST.set(Some(start.cost()));
        }
        n
    }
}

/// What a hit takes from the allocator before the first resolver runs. None of
/// it is for the query: there is the future of the request, the state that all
/// resolvers share, and three futures and lists of the execution.
#[tokio::test]
async fn a_hit_takes_no_memory_for_the_query() {
    let schema = Schema::build(First, EmptyMutation, EmptySubscription)
        .persisted_queries(automatic())
        .finish()
        .unwrap();
    // Where the parts of an answer are, if it can have some.
    let parts = cfg!(feature = "incremental-delivery");
    let most = 1048 + if parts { 16 } else { 0 };
    for query in ["{ first }", "query($n: Int) { first(n: $n) }"] {
        let request = |text: &str| {
            let mut request = Request::new(text).variables(Variables::from_value(value!({"n": 1})));
            request.extensions.insert(
                "persistedQuery".to_string(),
                value!({ "version": 1, "sha256Hash": (hash(query)) }),
            );
            request
        };
        for text in [query, ""] {
            assert!(schema.execute(request(text)).await.is_ok());
        }
        let request = request("");
        START.set(Some(counting::Start::now()));
        assert!(schema.execute(request).await.is_ok());
        let cost = COST.take().unwrap();
        assert!(cost.allocations == 4, "{query}: {cost:?}");
        assert!(cost.bytes <= most, "{query}: {cost:?}");
    }
}

/// A server has one of these for each request that it is answering. The future
/// that runs the operation is part of it, and not in a box of its own: with that
/// box, the two took 1,144 bytes and one more allocation, and this takes 664. The
/// limit was 512 for the outer one. It is not there to be raised for anything else.
#[tokio::test]
async fn the_future_of_a_request_is_small() {
    let schema = Schema::build(First, EmptyMutation, EmptySubscription)
        .persisted_queries(automatic())
        .finish()
        .unwrap();
    let size = size_of_val(&*schema.execute("{ first }"));
    assert!(size <= 704, "{size} bytes");
}

#[tokio::test]
async fn a_registered_query_is_forgotten_in_time() {
    let schema = build(automatic())
        .document_cache(DocumentCacheOptions {
            time_to_live: Some(Duration::ZERO),
            ..Default::default()
        })
        .finish()
        .unwrap();
    let query = "{ name }";
    let both = json!({ "query": query, "extensions": persisted(query) });
    assert!(send(&schema, Transport::Post, both).await.is_ok());
    let only_hash = json!({ "extensions": persisted(query) });
    assert_eq!(
        send(&schema, Transport::Post, only_hash).await,
        refused("PERSISTED_QUERY_NOT_FOUND")
    );
}

#[tokio::test]
async fn a_hit_costs_the_same_for_a_long_query() {
    let short = "{ name }".to_string();
    let long = format!("# {}\n{{ name }}", "x".repeat(100_000));
    let mut costs = Vec::new();
    for mode in [automatic(), PersistedQueries::Allowlist { ad_hoc: false }] {
        let list = matches!(mode, PersistedQueries::Allowlist { .. });
        let schema = build(mode).finish().unwrap();
        if list {
            schema
                .load_persisted_queries(manifest(&[&short, &long]))
                .unwrap();
        }
        for query in [&short, &long] {
            let request = |text: &str| {
                let mut request = Request::new(text);
                request.extensions.insert(
                    "persistedQuery".to_string(),
                    value!({ "version": 1, "sha256Hash": (hash(query)) }),
                );
                request
            };
            // The second one finds the plan that the first one made.
            for text in [query.as_str(), ""] {
                assert!(schema.execute(request(text)).await.is_ok());
            }
            let request = request("");
            let start = counting::Start::now();
            let response = schema.execute(request).await;
            let cost = start.cost();
            assert!(response.is_ok());
            costs.push((cost.allocations, cost.bytes));
        }
    }
    println!("{costs:?}");
    assert!(costs.iter().all(|cost| *cost == costs[0]), "{costs:?}");
    let (allocations, bytes) = costs[0];
    assert!(allocations <= 40, "{allocations} allocations");
    assert!(bytes <= 8192, "{bytes} bytes");
}
