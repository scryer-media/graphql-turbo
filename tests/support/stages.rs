// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! One request, from the bytes of the body to those of the answer, and what each
//! stage of it takes.
//!
//! The schema is the one that `cargo xtask compile-bench` builds, with one field
//! more that has something to answer: 100 objects with lists of objects in them.
//!
//! The generated files refer to each other from the root of the crate, so the root
//! has to say `use support::stages::*;`. They stay as their generator writes them, and
//! this is the only way that `cargo fmt` gets to them.

#![allow(dead_code, unused_imports)]

#[rustfmt::skip]
#[path = "../../benches/compile-schema/src/common.rs"]
pub mod common;
#[rustfmt::skip]
#[path = "../../benches/compile-schema/src/merged.rs"]
pub mod merged;
#[rustfmt::skip]
#[path = "../../benches/compile-schema/src/mutation.rs"]
pub mod mutation;
#[rustfmt::skip]
#[path = "../../benches/compile-schema/src/part0.rs"]
pub mod part0;
#[rustfmt::skip]
#[path = "../../benches/compile-schema/src/part1.rs"]
pub mod part1;
#[rustfmt::skip]
#[path = "../../benches/compile-schema/src/part2.rs"]
pub mod part2;
#[rustfmt::skip]
#[path = "../../benches/compile-schema/src/part3.rs"]
pub mod part3;
#[rustfmt::skip]
#[path = "../../benches/compile-schema/src/part4.rs"]
pub mod part4;
#[rustfmt::skip]
#[path = "../../benches/compile-schema/src/part5.rs"]
pub mod part5;
#[rustfmt::skip]
#[path = "../../benches/compile-schema/src/part6.rs"]
pub mod part6;
#[rustfmt::skip]
#[path = "../../benches/compile-schema/src/part7.rs"]
pub mod part7;
#[rustfmt::skip]
#[path = "../../benches/compile-schema/src/part8.rs"]
pub mod part8;
#[rustfmt::skip]
#[path = "../../benches/compile-schema/src/part9.rs"]
pub mod part9;
#[rustfmt::skip]
#[path = "../../benches/compile-schema/src/query.rs"]
pub mod query;

use std::{cell::RefCell, hint::black_box, num::NonZeroUsize, sync::Arc};

use graphql_turbo::{
    extensions::{
        Extension, ExtensionContext, ExtensionFactory, NextExecute, NextParseQuery, NextValidation,
    },
    parser::types::ExecutableDocument,
    *,
};
use part0::{Kind0, Record0x0, Record0x1, Record0x2};

use super::counting::{Cost, Start};

thread_local! {
    /// Of the request that runs now.
    static STAGES: RefCell<Vec<(&'static str, Cost)>> = const { RefCell::new(Vec::new()) };
    /// When the schema was given the request.
    static GIVEN: RefCell<Option<Start>> = const { RefCell::new(None) };
}

fn note(stage: &'static str, start: Start) {
    let cost = start.cost();
    STAGES.with_borrow_mut(|stages| stages.push((stage, cost)));
}

/// Notes what the stages in the middle of `Schema::execute` cost.
struct Stages;

impl ExtensionFactory for Stages {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(Stages)
    }
}

impl Extension for Stages {
    fn parse_query<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        query: &'a str,
        variables: &'a Variables,
        next: NextParseQuery<'a>,
    ) -> BoxFuture<'a, ServerResult<Arc<ExecutableDocument>>> {
        Box::pin(async move {
            let start = Start::now();
            let document = next.run(ctx, query, variables).await;
            note("parse", start);
            document
        })
    }

    fn validation<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        next: NextValidation<'a>,
    ) -> BoxFuture<'a, Result<ValidationResult, Vec<ServerError>>> {
        Box::pin(async move {
            let start = Start::now();
            let result = next.run(ctx).await;
            note("validation", start);
            result
        })
    }

    fn execute<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        operation_name: Option<&'a str>,
        next: NextExecute<'a>,
    ) -> BoxFuture<'a, Response> {
        if let Some(start) = GIVEN.take() {
            note("until execution", start);
        }
        Box::pin(async move {
            let start = Start::now();
            let response = next.run(ctx, operation_name).await;
            note("execution", start);
            response
        })
    }
}

pub struct Feed(Vec<Record0x2>);

/// Objects of three levels, all fields of which have a value. They are there
/// already, so only what the library does is measured.
#[Object]
impl Feed {
    async fn feed(&self, count: usize, filter: Option<part0::Filter0>) -> &[Record0x2] {
        let from = filter.map_or(0, |filter| filter.value_3 as usize);
        self.0.get(from..from + count).unwrap_or_default()
    }
}

fn inner(id: i32) -> Record0x0 {
    Record0x0 {
        value_0: ID::from(id),
        value_1: format!("Inner record number {id}"),
        value_2: Some("A longer text, with a \"quote\" in it and\na second line.".to_owned()),
        value_3: id * 1000,
        value_4: id % 2 == 0,
        value_5: vec!["first".to_owned(), "second".to_owned()],
        value_6: Some(i64::from(id) << 32),
        value_7: f64::from(id) / 7.0,
        value_8: Default::default(),
        kind: Some(Kind0::Waiting),
    }
}

fn middle(id: i32) -> Record0x1 {
    let inner_record = inner(id);
    Record0x1 {
        value_0: inner_record.value_0,
        value_1: inner_record.value_1,
        value_2: None,
        value_3: id,
        value_4: true,
        value_5: Vec::new(),
        value_6: None,
        value_7: 0.5,
        value_8: Default::default(),
        children: vec![inner(id + 1), inner(id + 2)],
    }
}

fn outer(id: i32) -> Record0x2 {
    Record0x2 {
        value_0: ID::from(id),
        value_1: format!("A title of the record {id}"),
        value_2: Some(format!("Outer record number {id}")),
        value_3: id,
        value_4: false,
        value_5: inner(id).value_5,
        value_6: Some(-1),
        value_7: f64::from(id) * 1.5,
        value_8: Default::default(),
        children: vec![middle(id), middle(id + 10)],
    }
}

#[derive(MergedObject)]
pub struct Queries(
    query::Query,
    merged::List0,
    merged::List1,
    merged::List2,
    merged::List3,
    Feed,
);

pub const QUERY: &str = r#"
query Feed($count: Int!, $filter: Filter0, $nodes: Boolean = false, $long: Boolean!) {
  feed(count: $count, filter: $filter) {
    __typename
    id: value0
    title: value1
    subtitle: value2
    position: value3
    archived: value4
    tags: value5
    size: value6
    ratio: value7
    changedAt: value8
    children {
      __typename
      id: value0
      title: value1
      subtitle: value2
      position: value3
      archived: value4
      size: value6
      changedAt: value8
      children {
        ...RecordParts
        ...RecordNumbers
        tags: value5 @include(if: $long)
        kind
      }
    }
  }
  first: node00(id: 1) {
    ...NodeParts
    records(filter: {value0: "1", value1: "all", value3: 5, value5: ["a", "b"], value7: 0.5, value8: "2024-01-01T00:00:00Z", kind: OPEN}) {
      ...RecordParts
      ...RecordNumbers
    }
  }
  second: node01(id: 2) @skip(if: $nodes) {
    id
    name
    note
    sum(first: 1, second: 2)
    names(limit: 10, offset: 5)
    kind(kinds: [NEW, OPEN, WAITING])
  }
  third: node02(id: 3) @include(if: $nodes) {
    id
    name
    note
    sum(first: 4)
    count(name: "a name that is counted")
    last {
      id: value0
      title: value1
      changedAt: value8
    }
  }
  page0(first: 5) {
    pageInfo {
      hasNextPage
      hasPreviousPage
      startCursor
      endCursor
    }
    edges {
      cursor
      node {
        id: value0
        title: value1
        subtitle: value2
        children {
          ...RecordParts
        }
      }
    }
  }
}

fragment NodeParts on Node0x0 {
  id
  name
  note
  sum(first: 1)
  count(name: null)
  names(limit: 3)
}

fragment RecordParts on Record0x0 {
  __typename
  id: value0
  title: value1
  subtitle: value2
  archived: value4
  changedAt: value8
}

fragment RecordNumbers on Record0x0 {
  position: value3
  size: value6
  ratio: value7
}
"#;

/// How a client names the query.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Sent {
    Text,
    #[cfg(feature = "persisted-queries")]
    TextAndHash,
    #[cfg(feature = "persisted-queries")]
    Hash,
}

/// The body of the request.
pub fn body(sent: Sent) -> Vec<u8> {
    let variables = value!({
        "count": 100,
        "filter": {
            "value0": "f-1",
            "value1": "A title that is searched for",
            "value2": null,
            "value3": 100,
            "value4": true,
            "value5": ["one", "two", "three"],
            "value6": 1234567890,
            "value7": 0.25,
            "value8": "2024-01-01T00:00:00Z",
            "kind": "RUNNING",
        },
        "long": true,
    });
    let request = value!({
        "operationName": "Feed",
        "query": QUERY,
        "variables": variables,
    });
    let request = match sent {
        Sent::Text => request,
        #[cfg(feature = "persisted-queries")]
        Sent::TextAndHash | Sent::Hash => with_hash(request, sent),
    };
    graphql_turbo_value::json::to_vec(&request).unwrap()
}

#[cfg(feature = "persisted-queries")]
fn with_hash(mut request: Value, sent: Sent) -> Value {
    if let Value::Object(request) = &mut request {
        let hash = persisted_queries::QueryHash::of(QUERY).to_string();
        let extensions = value!({ "persistedQuery": { "version": 1, "sha256Hash": hash } });
        request.insert(Name::new("extensions"), extensions);
        if sent == Sent::Hash {
            request.shift_remove("query");
        }
    }
    request
}

pub type BenchSchema = Schema<Queries, mutation::Mutation, EmptySubscription>;

/// What the resolver of the list answers with.
pub struct Records(Vec<Record0x2>);

pub fn records() -> Records {
    Records((0..200).map(outer).collect())
}

/// Builds the schema, with a cache of `documents` if there is a number.
pub fn schema(records: Records, documents: Option<NonZeroUsize>) -> BenchSchema {
    let schema = Schema::build(
        Queries(
            query::Query,
            merged::List0,
            merged::List1,
            merged::List2,
            merged::List3,
            Feed(records.0),
        ),
        mutation::Mutation,
        EmptySubscription,
    )
    .data(common::Store)
    // The sizes in the answer are those of files.
    .int_width(IntWidth::Bits64)
    .extension(Stages);
    #[cfg(feature = "persisted-queries")]
    let schema = if documents.is_some() {
        schema.persisted_queries(persisted_queries::PersistedQueries::Automatic { store: None })
    } else {
        schema
    };
    match documents {
        Some(entries) => schema.document_cache(DocumentCacheOptions {
            entries: entries.get(),
            ..Default::default()
        }),
        None => schema,
    }
    .finish()
    .unwrap()
}

/// Runs the request once. The whole of it comes last among the stages, and the
/// answer after them.
///
/// The plan of a query is made in the execution, the first time that a schema
/// with a cache runs it, and every time without one.
pub async fn run(schema: &BenchSchema, body: &[u8]) -> (Vec<(&'static str, Cost)>, Vec<u8>) {
    // No growth of it in the middle of what is measured.
    STAGES.set(Vec::with_capacity(8));
    let whole = Start::now();

    let start = Start::now();
    let request = http::receive_json(black_box(body)).await.unwrap();
    note("JSON decoding", start);

    let start = Start::now();
    GIVEN.set(Some(Start::now()));
    let response = schema.execute(request).await;
    note("all of execute", start);
    assert!(response.is_ok(), "{:?}", response.errors);

    let start = Start::now();
    let json = response.into_json_text();
    note("response", start);

    note("whole request", whole);
    (STAGES.take(), json)
}
