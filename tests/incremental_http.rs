// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

#![cfg(feature = "incremental-delivery")]

//! What `@defer` and `@stream` leave for later as the parts of an HTTP response, on a server
//! that is only in memory. Nothing here waits: what a resolver waits for is opened by the
//! test.

use std::{
    collections::BTreeMap,
    future,
    sync::{Arc, Mutex},
    time::Duration,
};

use futures_util::{
    FutureExt, Stream, StreamExt,
    future::BoxFuture,
    stream::{self, BoxStream},
};
use graphql_turbo::{
    AnyExecutor, Context, Data, EmptyMutation, EmptySubscription, Executor, Object, Request,
    Response, Schema, Subscription,
    http::{HttpResponse, IncomingRequest, RequestHead, RequestOptions, ResponseBody},
    runtime::{FutureObj, Runtime, Spawn, SpawnError, Timer},
};
use serde_json::{Value as Json, json};
use tokio::sync::Semaphore;

const ACCEPT: &str = "multipart/mixed;incrementalSpec=v0.2, \
                      application/graphql-response+json, application/json;q=0.9";
const NEW: &str = "application/graphql-response+json; charset=utf-8";
const PARTS: &str = "multipart/mixed; boundary=\"-\"";
const EVENTS: &str = "multipart/mixed; boundary=graphql";
/// What a client accepts that wants the events of a subscription.
const ACCEPT_EVENTS: &str = "multipart/mixed;boundary=graphql;subscriptionSpec=1.0";

/// What the resolvers wait for, and how many of each were called and are still there.
#[derive(Clone)]
struct Work {
    gate: Arc<Semaphore>,
    calls: Arc<Mutex<BTreeMap<&'static str, usize>>>,
    alive: Arc<()>,
}

impl Work {
    fn new() -> Self {
        Self {
            gate: Arc::new(Semaphore::new(0)),
            calls: Arc::default(),
            alive: Arc::default(),
        }
    }

    fn call(&self, name: &'static str) {
        *self.calls.lock().unwrap().entry(name).or_default() += 1;
    }

    fn calls(&self, name: &str) -> usize {
        self.calls.lock().unwrap().get(name).copied().unwrap_or(0)
    }
}

struct Query(Work);

#[Object]
impl Query {
    async fn id(&self) -> i32 {
        self.0.call("id");
        1
    }

    async fn node(&self) -> Query {
        Query(self.0.clone())
    }

    async fn nodes(&self) -> Vec<Query> {
        (0..3).map(|_| Query(self.0.clone())).collect()
    }

    /// Goes on once the test lets one of these do so.
    async fn slow(&self) -> &str {
        let alive = self.0.alive.clone();
        self.0.call("slow");
        self.0.gate.acquire().await.unwrap().forget();
        drop(alive);
        "slow"
    }

    async fn fails(&self) -> graphql_turbo::Result<Option<i32>> {
        Err("no".into())
    }

    async fn required(&self) -> graphql_turbo::Result<i32> {
        Err("required".into())
    }

    async fn long(&self) -> String {
        "x".repeat(10_000)
    }

    #[graphql(cache_control(max_age = 60))]
    async fn cached(&self) -> i32 {
        1
    }

    async fn sets(&self, ctx: &Context<'_>, name: String) -> i32 {
        ctx.append_http_header("set-cookie", format!("{name}=1"));
        ctx.insert_http_header("cache-control", "public, max-age=60");
        1
    }

    async fn who(&self, ctx: &Context<'_>) -> String {
        ctx.data_opt::<String>().cloned().unwrap_or_default()
    }
}

struct Mutation;

#[Object]
impl Mutation {
    async fn change(&self) -> Query {
        Query(Work::new())
    }
}

struct Events;

#[Subscription]
impl Events {
    async fn numbers(&self) -> impl Stream<Item = i32> {
        stream::iter(0..2)
    }

    async fn never(&self) -> impl Stream<Item = i32> {
        stream::pending()
    }
}

/// The time does not go on here.
struct Never;

impl Spawn for Never {
    fn spawn_obj(&self, _: FutureObj<'static, ()>) -> Result<(), SpawnError> {
        Ok(())
    }
}

impl Timer for Never {
    fn delay(&self, _duration: Duration) -> BoxFuture<'static, ()> {
        Box::pin(future::pending())
    }
}

fn schema(work: &Work) -> AnyExecutor {
    let schema = Schema::new(Query(work.clone()), Mutation, Events);
    schema.unwrap().into_any()
}

/// The response to a request, as soon as its head is there.
async fn ask(
    executor: AnyExecutor,
    (method, query): (&str, &str),
    accept: &str,
    etag: Option<&str>,
    body: String,
) -> HttpResponse<ResponseBody> {
    let options = RequestOptions::default().conditional_get(true);
    ask_with(options, executor, (method, query), accept, etag, body).await
}

async fn ask_with(
    options: RequestOptions,
    executor: AnyExecutor,
    (method, query): (&str, &str),
    accept: &str,
    etag: Option<&str>,
    body: String,
) -> HttpResponse<ResponseBody> {
    let headers = [
        ("accept", accept),
        ("content-type", "application/json"),
        ("if-none-match", etag.unwrap_or("\"none\"")),
    ];
    let head = RequestHead::new(method, query, headers);
    let body = || stream::iter([Ok(body.into())]).boxed();
    let runtime = Runtime::new(Never, Never);
    let response = match IncomingRequest::new(&head, options, &runtime, body) {
        Ok(request) => {
            let set_data = |data: &mut Data| {
                data.insert("me".to_owned());
            };
            request.respond(executor, set_data).await
        }
        Err(refusal) => Err(refusal),
    };
    response.unwrap_or_else(|refusal| refusal.to_http())
}

/// [`ask`], if the head does not wait.
#[track_caller]
fn head_of(
    executor: AnyExecutor,
    head: (&str, &str),
    accept: &str,
    body: String,
) -> HttpResponse<ResponseBody> {
    let response = ask(executor, head, accept, None, body).now_or_never();
    response.expect("the head of the response waits")
}

#[track_caller]
fn post(executor: AnyExecutor, accept: &str, query: &str) -> HttpResponse<ResponseBody> {
    let body = json!({ "query": query }).to_string();
    head_of(executor, ("POST", ""), accept, body)
}

fn header<'a>(response: &'a HttpResponse<ResponseBody>, name: &str) -> Vec<&'a str> {
    let values = response.headers().get_all(name).iter();
    values.map(|value| value.to_str().unwrap()).collect()
}

/// The one response in a body that is no stream.
#[track_caller]
fn whole(response: HttpResponse<ResponseBody>) -> Json {
    match response.into_body() {
        ResponseBody::Full(body) => serde_json::from_slice(&body).unwrap(),
        ResponseBody::Stream(_) => panic!("the response has parts"),
    }
}

/// The body of a response in parts.
struct Body(BoxStream<'static, bytes::Bytes>);

impl Body {
    #[track_caller]
    fn of(response: HttpResponse<ResponseBody>) -> Self {
        assert_eq!(response.status(), 200);
        assert_eq!(header(&response, "content-type"), [PARTS]);
        assert_eq!(header(&response, "content-length"), [""; 0]);
        match response.into_body() {
            ResponseBody::Stream(body) => Self(body),
            ResponseBody::Full(_) => panic!("the response has no parts"),
        }
    }

    /// The next piece, if it does not wait. `Some(None)` is the end.
    fn piece(&mut self) -> Option<Option<bytes::Bytes>> {
        self.0.next().now_or_never()
    }

    /// All that is there without waiting, and whether that is the end of the body.
    fn sent(&mut self) -> (String, bool) {
        let mut sent = Vec::new();
        let is_over = loop {
            match self.piece() {
                Some(Some(piece)) => sent.extend_from_slice(&piece),
                Some(None) => break true,
                None => break false,
            }
        };
        (String::from_utf8(sent).unwrap(), is_over)
    }

    /// Reads one part, up to the boundary after it, and does not ask for more.
    #[track_caller]
    fn part(&mut self) -> Json {
        let mut text = String::new();
        while !text.ends_with("}\r\n---") {
            let piece = self.piece().expect("the part waits").expect("it is over");
            text.push_str(std::str::from_utf8(&piece).unwrap());
        }
        let text = text.strip_suffix("\r\n---").unwrap();
        let text = text.strip_prefix("\r\n---").unwrap_or(text);
        payload(text.strip_prefix("\r\n").unwrap())
    }

    /// All payloads of a body of which nothing waits.
    #[track_caller]
    fn payloads(mut self) -> Vec<Json> {
        let (text, is_over) = self.sent();
        assert!(is_over, "{text}");
        let text = text.strip_suffix("\r\n-----\r\n").unwrap();
        let mut parts = text.split("\r\n---\r\n");
        assert_eq!(parts.next(), Some(""));
        parts.map(payload).collect()
    }
}

/// All events of a body in the protocol for subscriptions, of which nothing waits.
#[track_caller]
fn events(response: HttpResponse<ResponseBody>) -> Vec<Json> {
    assert_eq!(response.status(), 200);
    assert_eq!(header(&response, "content-type"), [EVENTS]);
    let ResponseBody::Stream(body) = response.into_body() else {
        panic!("the response has no parts");
    };
    let (text, is_over) = Body(body).sent();
    assert!(is_over, "{text}");
    let text = text.strip_suffix("--graphql--\r\n").unwrap();
    let mut parts = text.split("--graphql\r\nContent-Type: application/json\r\n\r\n");
    assert_eq!(parts.next(), Some(""));
    let event = |part: &str| serde_json::from_str(part).unwrap();
    parts.map(event).collect()
}

/// The JSON of a part, after the header that each part has.
#[track_caller]
fn payload(part: &str) -> Json {
    let json = part.strip_prefix("Content-Type: application/json; charset=utf-8\r\n\r\n");
    serde_json::from_str(json.expect(part)).unwrap()
}

/// The entries of one list of all payloads.
fn all(payloads: &[Json], name: &str) -> Vec<Json> {
    let lists = payloads.iter().filter_map(|it| it[name].as_array());
    lists.flatten().cloned().collect()
}

#[test]
fn each_response_is_a_part() {
    let work = Work::new();
    let query = r#"{ id node { id ... @defer(label: "a") { slow } } }"#;
    let response = post(schema(&work), ACCEPT, query);
    assert_eq!(header(&response, "cache-control"), ["no-store"]);
    assert_eq!(header(&response, "vary"), ["accept"]);
    let mut body = Body::of(response);

    // With the boundary after it, or a client would not take it as whole.
    let head = "\r\nContent-Type: application/json; charset=utf-8\r\n\r\n";
    let (sent, is_over) = body.sent();
    assert!(!is_over);
    let first = sent.strip_prefix("\r\n---").unwrap();
    let first = first.strip_prefix(head).unwrap();
    let first: Json = serde_json::from_str(first.strip_suffix("\r\n---").unwrap()).unwrap();
    assert_eq!(
        first,
        json!({
            "data": { "id": 1, "node": { "id": 1 } },
            "pending": [{ "id": "0", "path": ["node"], "label": "a" }],
            "hasNext": true,
        })
    );

    work.gate.add_permits(1);
    let (sent, is_over) = body.sent();
    assert!(is_over);
    let last = sent.strip_prefix(head).unwrap();
    let last: Json = serde_json::from_str(last.strip_suffix("\r\n-----\r\n").unwrap()).unwrap();
    assert_eq!(
        last,
        json!({
            "incremental": [{ "id": "0", "data": { "slow": "slow" } }],
            "completed": [{ "id": "0" }],
            "hasNext": false,
        })
    );
}

#[test]
fn a_list_and_parts_in_parts() {
    let work = Work::new();
    work.gate.add_permits(4);
    let query = "{ nodes @stream(initialCount: 1) { id ... @defer { slow } } \
                 ... @defer { node { id ... @defer { slow } } } }";
    let payloads = Body::of(post(schema(&work), ACCEPT, query)).payloads();

    assert_eq!(payloads[0]["data"], json!({ "nodes": [{ "id": 1 }] }));
    let (last, others) = payloads.split_last().unwrap();
    assert_eq!(last["hasNext"], false);
    assert!(others.iter().all(|payload| payload["hasNext"] == true));
    // Each part is told of before anything comes of it, and is over once.
    let mut open = Vec::new();
    let mut items = 0;
    for payload in payloads.chunks(1) {
        open.extend(all(payload, "pending").iter().map(|it| it["id"].clone()));
        for part in all(payload, "incremental") {
            assert!(open.contains(&part["id"]), "{payload:?}");
            items += part["items"].as_array().map_or(0, Vec::len);
        }
        for part in all(payload, "completed") {
            let at = open.iter().position(|id| *id == part["id"]).unwrap();
            open.remove(at);
        }
    }
    assert_eq!((open.len(), items), (0, 2));
    assert_eq!(work.calls("slow"), 4);
}

/// An item is there before anything of a list in it. The client is told of that list with the
/// item at the latest.
#[test]
fn items_of_a_list_in_an_item_come_after_it() {
    // The items of the outer list wait.
    let work = Work::new();
    let query = "{ nodes @stream { slow nodes @stream(initialCount: 2) { id } } }";
    let mut body = Body::of(post(schema(&work), ACCEPT, query));
    assert_eq!(
        body.part(),
        json!({
            "data": { "nodes": [] },
            "pending": [{ "id": "0", "path": ["nodes"] }],
            "hasNext": true,
        })
    );
    for (at, id) in ["1", "2", "3"].into_iter().enumerate() {
        assert_eq!(body.piece(), None);
        work.gate.add_permits(1);
        let is_last = at == 2;
        let completed = if is_last { vec!["0", id] } else { vec![id] };
        let completed = completed.iter().map(|id| json!({ "id": id }));
        assert_eq!(
            body.part(),
            json!({
                "pending": [{ "id": id, "path": ["nodes", at, "nodes"] }],
                "incremental": [
                    { "id": "0", "items": [{ "slow": "slow", "nodes": [{ "id": 1 }, { "id": 1 }] }] },
                    { "id": id, "items": [{ "id": 1 }] },
                ],
                "completed": completed.collect::<Vec<_>>(),
                "hasNext": !is_last,
            })
        );
    }
    let (rest, is_over) = body.sent();
    assert_eq!((rest.as_str(), is_over), ("--\r\n", true));

    // The items of the inner lists wait.
    let work = Work::new();
    let query = "{ nodes @stream { id nodes @stream { slow } } }";
    let mut body = Body::of(post(schema(&work), ACCEPT, query));
    assert_eq!(body.part()["data"], json!({ "nodes": [] }));
    let item = json!({ "id": 1, "nodes": [] });
    assert_eq!(
        body.part(),
        json!({
            "pending": [
                { "id": "1", "path": ["nodes", 0, "nodes"] },
                { "id": "2", "path": ["nodes", 1, "nodes"] },
                { "id": "3", "path": ["nodes", 2, "nodes"] },
            ],
            "incremental": [{ "id": "0", "items": [&item, &item, &item] }],
            "completed": [{ "id": "0" }],
            "hasNext": true,
        })
    );
    assert_eq!(body.piece(), None);
    work.gate.add_permits(9);
    let (rest, is_over) = body.sent();
    assert!(is_over);
    assert_eq!(rest.matches(r#"{"slow":"slow"}"#).count(), 9, "{rest}");
    assert!(!rest.contains("pending"), "{rest}");
}

/// Everything else has all of the answer in one response.
#[test]
fn who_asks_for_no_parts_gets_none() {
    let query = "{ id ... @defer { node { id } } }";
    let answer = json!({ "data": { "id": 1, "node": { "id": 1 } } });
    let executor = || schema(&Work::new());
    for accept in [
        "application/json",
        "*/*",
        "multipart/mixed;deferSpec=20220824, application/json",
        "multipart/mixed;incrementalSpec=v0.3, application/json",
        "multipart/mixed;incrementalSpec=v0.2;q=0.5, application/json",
        "application/json, multipart/mixed;incrementalSpec=v0.2",
    ] {
        let response = post(executor(), accept, query);
        assert_eq!(response.status(), 200, "{accept}");
        assert_eq!(whole(response), answer, "{accept}");
    }

    // A list has one response for each of its requests, also if there is only one.
    let one = json!({ "query": query });
    for count in [1, 2] {
        let list = Json::from(vec![one.clone(); count]).to_string();
        let response = head_of(executor(), ("POST", ""), ACCEPT, list);
        assert_eq!(header(&response, "content-type"), [NEW]);
        assert_eq!(whole(response), Json::from(vec![answer.clone(); count]));
    }

    // In the protocol for subscriptions as well.
    let response = post(executor(), ACCEPT_EVENTS, query);
    assert_eq!(events(response), [json!({ "payload": answer })]);
}

/// A client that takes parts gets a usual response where there is only one.
#[test]
fn one_response_is_no_part() {
    let failed = json!({
        "errors": [{
            "message": "required",
            "locations": [{ "line": 1, "column": 3 }],
            "path": ["required"],
        }],
        "data": null,
    });
    for (query, expected) in [
        ("{ id }", json!({ "data": { "id": 1 } })),
        (
            "{ id ... @defer(if: false) { node { id } } }",
            json!({ "data": { "id": 1, "node": { "id": 1 } } }),
        ),
        // Without data there is nothing for a part to be in.
        ("{ required ... @defer { id } }", failed),
    ] {
        let response = post(schema(&Work::new()), ACCEPT, query);
        assert_eq!(response.status(), 200, "{query}");
        assert_eq!(header(&response, "content-type"), [NEW]);
        assert_eq!(whole(response), expected, "{query}");
    }

    // What is told of caches holds for it, and the client may have it already.
    let get = |etag: Option<&str>| {
        let head = ("GET", "query=%7Bcached%7D");
        let response = ask(schema(&Work::new()), head, ACCEPT, etag, String::new());
        response.now_or_never().unwrap()
    };
    let response = get(None);
    assert_eq!(header(&response, "cache-control"), ["max-age=60"]);
    let etag = header(&response, "etag")[0].to_owned();
    assert_eq!(whole(response), json!({ "data": { "cached": 1 } }));
    assert_eq!(get(Some(&etag)).status(), 304);
}

/// Its status says so, which a client looks at before it reads any part.
#[test]
fn a_refusal_is_no_part() {
    let query = |query: &str| json!({ "query": query }).to_string();
    let post = ("POST", "");
    let get = ("GET", "query=mutation%7Bchange%7Bid%7D%7D");
    for (head, body, status, code) in [
        (post, "{".to_owned(), 400, "INVALID_JSON"),
        (post, query("{ id"), 400, "GRAPHQL_PARSE_FAILED"),
        (
            post,
            query("{ nothing ... @defer { id } }"),
            422,
            "GRAPHQL_VALIDATION_FAILED",
        ),
        (get, String::new(), 405, "METHOD_NOT_ALLOWED"),
    ] {
        let response = head_of(schema(&Work::new()), head, ACCEPT, body);
        assert_eq!(response.status(), status, "{code}");
        assert_eq!(header(&response, "content-type"), [NEW]);
        let body = whole(response);
        assert_eq!(body.get("data"), None);
        assert_eq!(body["errors"][0]["extensions"]["code"], code);
    }
}

/// These parts have no place for events, so it is refused as for a client that takes JSON.
#[test]
fn a_subscription_needs_the_protocol_for_events() {
    let query = "subscription { numbers }";
    let refused = |accept| {
        let response = post(schema(&Work::new()), accept, query);
        (response.status(), whole(response))
    };
    let expected = refused("application/graphql-response+json");
    let code = &expected.1["errors"][0]["extensions"]["code"];
    assert_eq!(code, "OPERATION_NOT_SUPPORTED");
    assert_eq!(refused(ACCEPT), expected);

    // What only sounds like one has its parts, also beside one.
    let query = "query subscription { id ... @defer { node { id } } } \
                 subscription other { numbers }";
    let body = json!({ "query": query, "operationName": "subscription" }).to_string();
    let response = head_of(schema(&Work::new()), ("POST", ""), ACCEPT, body);
    assert_eq!(Body::of(response).payloads().len(), 2);
}

/// A client can say the same for all its operations. Which one it is decides on the form.
#[test]
fn a_client_accepts_events_and_parts() {
    let numbers = [0, 1].map(|n| json!({ "payload": { "data": { "numbers": n } } }));
    let deferred = "{ id ... @defer { node { id } } }";
    for accept in [
        format!("{ACCEPT}, {ACCEPT_EVENTS}"),
        format!("{ACCEPT_EVENTS}, {ACCEPT}"),
        format!("{ACCEPT_EVENTS};q=0.1, {ACCEPT}"),
    ] {
        let post = |query| post(schema(&Work::new()), &accept, query);
        let response = post("subscription { numbers }");
        assert_eq!(header(&response, "cache-control"), ["no-store"]);
        assert_eq!(header(&response, "vary"), ["accept"]);
        assert_eq!(events(response), numbers, "{accept}");
        assert_eq!(Body::of(post(deferred)).payloads().len(), 2, "{accept}");
        let mutation = "mutation { change { id ... @defer { node { id } } } }";
        assert_eq!(Body::of(post(mutation)).payloads().len(), 2, "{accept}");

        // The head does not wait for an event.
        let response = post("subscription { never }");
        assert_eq!(header(&response, "content-type"), [EVENTS]);

        // A refusal has its status, and is no event.
        let response = post("subscription { nothing }");
        assert_eq!(response.status(), 422);
        whole(response);
        let get = ("GET", "query=subscription%7Bnumbers%7D");
        let response = head_of(schema(&Work::new()), get, &accept, String::new());
        assert_eq!(response.status(), 405);
        whole(response);
    }

    // One that wants events more gets them for a query as well.
    let accept = format!("{ACCEPT_EVENTS}, multipart/mixed;incrementalSpec=v0.2;q=0.9");
    let answer = json!({ "data": { "id": 1, "node": { "id": 1 } } });
    let response = post(schema(&Work::new()), &accept, deferred);
    assert_eq!(events(response), [json!({ "payload": answer })]);
}

/// The hash says nothing of what it stands for, so the operation that it finds decides.
#[cfg(feature = "persisted-queries")]
#[test]
fn a_subscription_that_is_only_a_hash_is_refused() {
    use graphql_turbo::persisted_queries::PersistedQueries;
    use sha2::{Digest, Sha256};

    let schema = Schema::build(Query(Work::new()), EmptyMutation, Events)
        .persisted_queries(PersistedQueries::Automatic { store: None })
        .finish()
        .unwrap()
        .into_any();
    let query = "subscription { numbers }";
    let hash = Sha256::digest(query);
    let hash: String = hash.iter().map(|byte| format!("{byte:02x}")).collect();
    let extensions = json!({ "persistedQuery": { "version": 1, "sha256Hash": hash } });
    let parts = "multipart/mixed;incrementalSpec=v0.2";
    let send =
        |accept: &str, body: Json| head_of(schema.clone(), ("POST", ""), accept, body.to_string());
    let ask = |body: Json| {
        let body = whole(send(parts, body));
        assert_eq!(body.get("data"), None);
        body["errors"][0]["extensions"]["code"].clone()
    };
    let only_hash = || ask(json!({ "extensions": extensions }));
    assert_eq!(only_hash(), "PERSISTED_QUERY_NOT_FOUND");
    let both = json!({ "query": query, "extensions": extensions });
    assert_eq!(ask(both), "OPERATION_NOT_SUPPORTED");
    assert_eq!(only_hash(), "OPERATION_NOT_SUPPORTED");

    // Unless the client accepts events as well.
    let accept = format!("{parts}, {ACCEPT_EVENTS}");
    let response = send(&accept, json!({ "extensions": extensions }));
    assert_eq!(events(response).len(), 2);
}

#[test]
fn queries_with_get_and_mutations_have_parts() {
    let get = ("GET", "query=%7Bid...%40defer%7Bwho%7D%7D");
    let response = head_of(schema(&Work::new()), get, ACCEPT, String::new());
    // There is no tag for what is not known yet.
    assert_eq!(header(&response, "etag"), [""; 0]);
    let payloads = Body::of(response).payloads();
    assert_eq!(payloads[0]["data"], json!({ "id": 1 }));
    // The data that the server put into the request is there.
    let late = &payloads[1]["incremental"][0]["data"];
    assert_eq!(*late, json!({ "who": "me" }));

    let query = "mutation { change { id ... @defer { node { id } } } }";
    let payloads = Body::of(post(schema(&Work::new()), ACCEPT, query)).payloads();
    assert_eq!(payloads[0]["data"], json!({ "change": { "id": 1 } }));
    assert_eq!(payloads.len(), 2);
}

/// The headers are sent with the first part.
#[test]
fn headers_of_later_parts_are_not_sent() {
    let query = r#"{ cached sets(name: "a") ... @defer { late: sets(name: "b") } }"#;
    let response = post(schema(&Work::new()), ACCEPT, query);
    assert_eq!(header(&response, "set-cookie"), ["a=1"]);
    // Whatever a resolver says: the parts may have errors yet.
    assert_eq!(header(&response, "cache-control"), ["no-store"]);
    let payloads = Body::of(response).payloads();
    let late = &payloads[1]["incremental"][0]["data"];
    assert_eq!(*late, json!({ "late": 1 }));

    let response = post(schema(&Work::new()), "application/json", query);
    assert_eq!(header(&response, "set-cookie"), ["a=1", "b=1"]);
}

#[test]
fn errors_are_in_their_part() {
    let query = r#"{ id ... @defer(label: "a") { fails } ... @defer(label: "b") { required } }"#;
    let payloads = Body::of(post(schema(&Work::new()), ACCEPT, query)).payloads();
    assert_eq!(payloads[0].get("errors"), None);
    let id = |label: &str| {
        let pending = all(&payloads, "pending");
        let part = pending.iter().find(|part| part["label"] == label);
        part.unwrap()["id"].clone()
    };
    // A field that can be null is, and one that cannot takes its part with it.
    let incremental = all(&payloads, "incremental");
    assert_eq!(incremental.len(), 1);
    assert_eq!(incremental[0]["id"], id("a"));
    assert_eq!(incremental[0]["data"], json!({ "fails": null }));
    assert_eq!(incremental[0]["errors"][0]["message"], "no");
    let completed = all(&payloads, "completed");
    let failed = completed.iter().find(|it| it["id"] == id("b")).unwrap();
    assert_eq!(failed["errors"][0]["message"], "required");
}

/// Reading a part is what makes the next one begin.
#[test]
fn nothing_is_resolved_that_is_not_asked_for() {
    let work = Work::new();
    work.gate.add_permits(2);
    let calls = || (work.calls("id"), work.calls("slow"));
    let query = "{ id ... @defer { slow node { id ... @defer { slow } } } }";
    let mut body = Body::of(post(schema(&work), ACCEPT, query));
    assert_eq!(calls(), (1, 0));
    assert_eq!(body.part()["data"], json!({ "id": 1 }));
    assert_eq!(calls(), (1, 0));

    assert_eq!(body.part()["hasNext"], true);
    assert_eq!(calls(), (2, 1));

    let (last, is_over) = body.sent();
    let last = last.strip_prefix("\r\n").unwrap();
    let last = payload(last.strip_suffix("\r\n-----\r\n").unwrap());
    assert_eq!((&last["hasNext"], is_over), (&json!(false), true));
    assert_eq!(calls(), (2, 2));
}

/// A client that goes away takes with it what still runs for it.
#[test]
fn dropping_the_body_drops_the_work() {
    let work = Work::new();
    let alive = || Arc::strong_count(&work.alive) - 1;
    let query = "{ id ... @defer { slow } }";
    let mut body = Body::of(post(schema(&work), ACCEPT, query));
    // The schema is there as long as the body.
    let idle = alive();
    body.part();
    assert_eq!(body.piece(), None);
    assert_eq!((work.calls("slow"), alive()), (1, idle + 1));
    drop(body);
    assert_eq!(alive(), 0);

    // Also before the first part is there.
    let body = json!({ "query": "{ slow ... @defer { id } }" }).to_string();
    let mut response = Box::pin(ask(schema(&work), ("POST", ""), ACCEPT, None, body));
    assert!(response.as_mut().now_or_never().is_none());
    assert_eq!(work.calls("slow"), 2);
    drop(response);
    assert_eq!(alive(), 0);
}

/// The response has begun by then, so the error is in the part.
#[test]
fn a_part_that_is_too_long_is_refused() {
    let schema = Schema::build(Query(Work::new()), EmptyMutation, EmptySubscription)
        .limit_response_bytes(5_000)
        .finish()
        .unwrap();
    let query = "{ id ... @defer { long } }";
    let payloads = Body::of(post(schema.into_any(), ACCEPT, query)).payloads();
    assert_eq!(payloads[0]["data"], json!({ "id": 1 }));
    let last = payloads.last().unwrap();
    assert_eq!(last["hasNext"], false);
    assert_eq!(all(&payloads, "incremental"), [Json::Null; 0]);
    let code = &all(&payloads, "completed")[0]["errors"][0]["extensions"]["code"];
    assert_eq!(code, "RESPONSE_TOO_LARGE");
}

/// Each part is within the limit, and the two together are not.
#[test]
fn the_parts_share_the_limit_for_a_response() {
    let schema = Schema::build(Query(Work::new()), EmptyMutation, EmptySubscription)
        .limit_response_bytes(15_000)
        .finish()
        .unwrap();
    let query = "{ id ... @defer { long } ... @defer { other: long } }";
    let payloads = Body::of(post(schema.into_any(), ACCEPT, query)).payloads();
    assert_eq!(payloads.last().unwrap()["hasNext"], false);
    assert_eq!(all(&payloads, "incremental").len(), 1);
    let completed = all(&payloads, "completed");
    assert_eq!(completed.len(), 2);
    assert_eq!(completed[0].get("errors"), None);
    let code = &completed[1]["errors"][0]["extensions"]["code"];
    assert_eq!(code, "RESPONSE_TOO_LARGE");
}

/// An executor that has nothing to say.
#[derive(Clone)]
struct Silent;

impl Executor for Silent {
    async fn execute(&self, _request: Request) -> Response {
        Response::default()
    }

    fn execute_stream(
        &self,
        _request: Request,
        _session_data: Option<Arc<Data>>,
    ) -> BoxStream<'static, Response> {
        stream::empty().boxed()
    }
}

#[test]
fn an_executor_without_a_response_is_a_failure_of_the_server() {
    let response = post(Silent.into_any(), ACCEPT, "{ id }");
    assert_eq!(response.status(), 500);
    let code = &whole(response)["errors"][0]["extensions"]["code"];
    assert_eq!(code, "INTERNAL_SERVER_ERROR");
}

/// The timers of a body in parts hold here as they do for a subscription.
#[cfg(feature = "tokio")]
mod timers {
    use std::time::Duration;

    use bytes::Bytes;
    use graphql_turbo::http::{
        DEFAULT_KEEPALIVE_INTERVAL, DEFAULT_WRITE_TIMEOUT, MultipartResponseOptions, Shutdown,
    };

    use super::*;

    const HEADER: &str = "\r\nContent-Type: application/json; charset=utf-8\r\n\r\n";

    async fn respond(
        work: &Work,
        options: RequestOptions,
        accept: &str,
        query: &str,
    ) -> HttpResponse<ResponseBody> {
        let headers = [("accept", accept), ("content-type", "application/json")];
        let head = RequestHead::new("POST", "", headers);
        let query = json!({ "query": query }).to_string();
        let body = || stream::iter([Ok(query.into())]).boxed();
        let request = IncomingRequest::new(&head, options, &Runtime::tokio(), body);
        let response = request.ok().unwrap().respond(schema(work), |_| {}).await;
        response.ok().unwrap()
    }

    async fn body(work: &Work, options: MultipartResponseOptions) -> BoxStream<'static, Bytes> {
        let options = RequestOptions::default().multipart_response(options);
        let response = respond(work, options, ACCEPT, "{ id ... @defer { slow } }").await;
        match response.into_body() {
            ResponseBody::Stream(pieces) => pieces,
            ResponseBody::Full(body) => panic!("{}", String::from_utf8_lossy(&body)),
        }
    }

    /// The pieces up to the boundary after the next part.
    async fn part(pieces: &mut BoxStream<'static, Bytes>) -> String {
        let mut read = Vec::new();
        while !read.ends_with(b"\r\n---") || read.len() < HEADER.len() {
            let piece = tokio::time::timeout(DEFAULT_KEEPALIVE_INTERVAL * 2, pieces.next());
            read.extend(piece.await.expect("nothing comes").expect("the body ended"));
        }
        String::from_utf8(read).unwrap()
    }

    #[tokio::test(start_paused = true)]
    async fn a_part_comes_while_there_is_nothing_else() {
        let work = Work::new();
        let mut pieces = body(&work, MultipartResponseOptions::default()).await;
        assert!(part(&mut pieces).await.contains(r#""hasNext":true"#));
        let start = tokio::time::Instant::now();
        for beats in 1..=3 {
            assert_eq!(part(&mut pieces).await, format!("{HEADER}{{}}\r\n---"));
            assert_eq!(start.elapsed(), DEFAULT_KEEPALIVE_INTERVAL * beats);
        }
        work.gate.add_permits(1);
        let last = part(&mut pieces).await;
        assert!(last.contains(r#""hasNext":false"#), "{last}");
        assert_eq!(pieces.next().await.unwrap(), "--\r\n");
        assert_eq!(pieces.next().await, None);
    }

    #[tokio::test(start_paused = true)]
    async fn a_client_that_takes_nothing_ends_the_operation() {
        let work = Work::new();
        let mut pieces = body(&work, MultipartResponseOptions::default()).await;
        part(&mut pieces).await;
        // This asks for the deferred field, and gets a keep-alive that is not taken further.
        pieces.next().await.unwrap();
        assert_eq!(work.calls("slow"), 1);
        assert!(Arc::strong_count(&work.alive) > 1);
        tokio::time::sleep(DEFAULT_WRITE_TIMEOUT * 2 + Duration::from_millis(1)).await;
        assert_eq!(Arc::strong_count(&work.alive), 1);
        assert_eq!(pieces.next().await, None);
    }

    const TIMEOUT: Duration = Duration::from_secs(10);

    /// Like a subscription, as the server would wait for the end of the body.
    #[tokio::test(start_paused = true)]
    async fn a_server_that_stops_ends_what_is_left() {
        let query = r#"{
            id
            done: node { ... @defer(label: "done") { id } }
            node { ... @defer(label: "a") { slow } ... @defer(label: "b") { other: slow } }
        }"#;
        for write_timeout in [None, Some(DEFAULT_WRITE_TIMEOUT)] {
            let (work, shutdown) = (Work::new(), Shutdown::default());
            let parts = MultipartResponseOptions::default()
                .keepalive_interval(None)
                .write_timeout(write_timeout);
            let options = RequestOptions::default()
                .multipart_response(parts)
                .shutdown(&shutdown);
            let mut body = Body::of(respond(&work, options, ACCEPT, query).await);
            let first = body.part();
            let labels: Vec<_> = all(&[first], "pending");
            let labels: Vec<_> = labels.iter().map(|part| part["label"].clone()).collect();
            assert_eq!(labels, ["done", "a", "b"]);
            assert_eq!(all(&[body.part()], "completed"), [json!({ "id": "0" })]);
            assert!(body.piece().is_none());
            assert!(Arc::strong_count(&work.alive) > 1);

            let start = tokio::time::Instant::now();
            let (piece, ()) = tokio::join!(body.0.next(), shutdown.close(TIMEOUT));
            assert_eq!(start.elapsed(), TIMEOUT);
            assert_eq!(Arc::strong_count(&work.alive), 1);
            let (rest, is_over) = body.sent();
            assert!(is_over);
            let last = String::from_utf8(piece.unwrap().to_vec()).unwrap() + &rest;
            let last = last.strip_suffix("\r\n-----\r\n").unwrap();
            let error = json!({
                "message": "The server is shutting down",
                "extensions": { "code": "SERVER_SHUTTING_DOWN" },
            });
            assert_eq!(
                payload(last.strip_prefix("\r\n").unwrap()),
                json!({
                    "completed": [
                        { "id": "1", "errors": [error] },
                        { "id": "2", "errors": [error] },
                    ],
                    "hasNext": false,
                })
            );
        }
    }

    /// The server waits for the head of a response itself. What comes after it is cut.
    #[tokio::test(start_paused = true)]
    async fn a_server_that_stops_before_the_first_part() {
        for (query, deferred) in [
            ("{ slow }", false),
            ("{ slow ... @defer { later: slow } }", true),
        ] {
            let (work, shutdown) = (Work::new(), Shutdown::default());
            let options = RequestOptions::default().shutdown(&shutdown);
            let stop = async {
                shutdown.close(TIMEOUT).await;
                // Nothing waits for the operation, and its resolver goes on.
                work.gate.add_permits(1);
            };
            let response = respond(&work, options, ACCEPT, query);
            let (response, ()) = tokio::join!(response, stop);
            if deferred {
                let payloads = Body::of(response).payloads();
                assert_eq!(payloads.len(), 2);
                assert_eq!(payloads[0]["data"], json!({ "slow": "slow" }));
                let code = &payloads[1]["completed"][0]["errors"][0]["extensions"]["code"];
                assert_eq!(code, "SERVER_SHUTTING_DOWN");
                assert_eq!(payloads[1]["hasNext"], false);
                assert_eq!(work.calls("slow"), 1);
            } else {
                assert_eq!(whole(response), json!({ "data": { "slow": "slow" } }));
            }
        }
    }

    /// There is one response, which the server waits for itself.
    #[tokio::test(start_paused = true)]
    async fn a_server_that_stops_leaves_nothing_for_later() {
        let (work, shutdown) = (Work::new(), Shutdown::default());
        let options = RequestOptions::default().shutdown(&shutdown);
        shutdown.close(TIMEOUT).await;
        let both = format!("{ACCEPT_EVENTS}, {ACCEPT}");
        for accept in [ACCEPT, &both] {
            let query = "{ id ... @defer { other: id } }";
            let response = respond(&work, options.clone(), accept, query).await;
            assert_eq!(response.status(), 200);
            assert_eq!(whole(response), json!({ "data": { "id": 1, "other": 1 } }));

            let query = "subscription { numbers }";
            let response = respond(&work, options.clone(), accept, query).await;
            assert_eq!(response.status(), 503, "{accept}");
            let code = &whole(response)["errors"][0]["extensions"]["code"];
            assert_eq!(code, "SERVER_SHUTTING_DOWN");
        }
    }

    /// Its events have the last part of any subscription.
    #[tokio::test(start_paused = true)]
    async fn a_server_that_stops_ends_the_events_of_a_client_with_both_forms() {
        let (work, shutdown) = (Work::new(), Shutdown::default());
        let options = RequestOptions::default().shutdown(&shutdown);
        let accept = format!("{ACCEPT}, {ACCEPT_EVENTS}");
        let response = respond(&work, options, &accept, "subscription { never }").await;
        shutdown.close(TIMEOUT).await;
        // The task ends the operation, and the body has what is left.
        let events = events(response);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0]["payload"], Json::Null);
        let code = &events[0]["errors"][0]["extensions"]["code"];
        assert_eq!(code, "SERVER_SHUTTING_DOWN");
    }
}
