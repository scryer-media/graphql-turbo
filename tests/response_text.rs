//! The ways to get a response as JSON all give the same text.

use std::io;

use graphql_turbo::*;

#[derive(SimpleObject, Clone)]
struct Item {
    id: ID,
    text: String,
    parts: Vec<String>,
}

struct Query;

fn items(count: usize, size: usize) -> Vec<Item> {
    (0..count)
        .map(|id| Item {
            id: id.into(),
            text: "\"long\" 🇵🇹 ".repeat(size),
            parts: vec!["part".into(); id % 4],
        })
        .collect()
}

#[Object]
impl Query {
    async fn items(&self, count: usize, size: usize) -> Vec<Item> {
        items(count, size)
    }

    /// Has to wait, so its text is kept beside what is around it.
    async fn later(&self, count: usize, size: usize) -> Vec<Item> {
        tokio::task::yield_now().await;
        items(count, size)
    }

    async fn nested(&self) -> Query {
        tokio::task::yield_now().await;
        Query
    }

    async fn fails(&self) -> Option<Result<i32>> {
        Some(Err("no \"such\" thing".into()))
    }

    async fn number(&self) -> i32 {
        7
    }
}

/// Takes a few bytes at a time.
struct Slow(Vec<u8>);

impl io::Write for Slow {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let len = bytes.len().min(1000);
        self.0.extend_from_slice(&bytes[..len]);
        Ok(len)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Is full after some bytes.
struct Full(usize);

impl io::Write for Full {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.0 == 0 {
            return Err(io::Error::other("full"));
        }
        let len = bytes.len().min(self.0);
        self.0 -= len;
        Ok(len)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

const QUERIES: &[&str] = &[
    "{ number }",
    "{ items(count: 0, size: 0) { id } }",
    "{ items(count: 3, size: 2) { id text parts } }",
    "{ items(count: 3000, size: 4) { id text parts } }",
    "{ number later(count: 3000, size: 4) { id text parts } after: number }",
    "{ nested { number later(count: 2000, size: 4) { id text } after: number } last: number }",
    // Two that are about as long, and one that is much longer than the other.
    "{ later(count: 900, size: 9) { text } b: later(count: 900, size: 9) { text } }",
    "{ later(count: 50, size: 9) { text } b: later(count: 900, size: 90) { text } c: number }",
    "{ fails later(count: 2000, size: 4) { id text } }",
    "{ nested { fails nested { nested { items(count: 9, size: 3000) { text } } } } }",
    "{ unknown }",
];

fn schema() -> Schema<Query, EmptyMutation, EmptySubscription> {
    Schema::new(Query, EmptyMutation, EmptySubscription)
}

/// The response with extensions, and with each object written once.
fn changed(mut response: Response, extensions: bool, once: bool) -> Response {
    if let Value::Rendered(rendered) = &mut response.data
        && once
    {
        rendered.deduplicate();
    }
    if extensions {
        response
            .extensions
            .insert("trace".to_string(), value!({ "ms": 3, "of": ["a", "b"] }));
    }
    response
}

#[tokio::test]
pub async fn test_every_way_gives_the_same_text() {
    let schema = schema();
    for query in QUERIES {
        for (extensions, once) in [(false, false), (true, false), (false, true), (true, true)] {
            let response = changed(schema.execute(*query).await, extensions, once);
            let text = response.to_json();
            assert_eq!(text, serde_json::to_vec(&response).unwrap(), "{query}");
            let mut slow = Slow(Vec::new());
            response.write_json(&mut slow).unwrap();
            assert!(slow.0 == text, "{query}");
            assert!(response.into_json_text() == text, "{query}");
        }
    }
}

#[tokio::test]
pub async fn test_values_that_are_not_text() {
    for data in [value!({ "a": [1, 2, { "b": null }] }), Value::Null] {
        let response = Response::new(data);
        let text = response.to_json();
        let mut slow = Slow(Vec::new());
        response.write_json(&mut slow).unwrap();
        assert_eq!(slow.0, text);
        assert_eq!(response.into_json_text(), text);
    }
}

#[tokio::test]
pub async fn test_batch() {
    let schema = schema();
    for queries in [&QUERIES[..1], QUERIES, &[]] {
        let requests: Vec<Request> = queries.iter().map(|query| Request::new(*query)).collect();
        let response = schema.execute_batch(BatchRequest::Batch(requests)).await;
        let text = response.to_json();
        let mut slow = Slow(Vec::new());
        response.write_json(&mut slow).unwrap();
        assert!(slow.0 == text);
        assert!(response.into_json_text() == text);
    }
    let single = || async { BatchResponse::from(schema.execute(QUERIES[4]).await) };
    let text = single().await.to_json();
    let mut slow = Slow(Vec::new());
    single().await.write_json(&mut slow).unwrap();
    assert!(slow.0 == text);
    assert!(single().await.into_json_text() == text);
}

#[tokio::test]
pub async fn test_write_error() {
    let response = schema().execute(QUERIES[4]).await;
    let len = response.to_json().len();
    for room in [0, 1, 40_000, len - 1] {
        let err = response.write_json(&mut Full(room)).unwrap_err();
        assert_eq!(err.to_string(), "full");
    }
    response.write_json(&mut Full(len)).unwrap();
}
