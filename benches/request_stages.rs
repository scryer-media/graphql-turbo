//! Where the time of one request goes, from the bytes of the body to those of
//! the answer, and how many allocations each stage makes.
//!
//! The schema is the one that `cargo xtask compile-bench` builds, with one field
//! more that has something to answer.
//!
//! ```sh
//! cargo bench --bench request_stages --features chrono,dataloader,tokio
//! ```
//!
//! With `sonic-rs` among the features, JSON is read with that.

#![allow(dead_code, unused_imports)]

#[path = "compile-schema/src/common.rs"]
mod common;
#[path = "compile-schema/src/merged.rs"]
mod merged;
#[path = "compile-schema/src/mutation.rs"]
mod mutation;
#[path = "compile-schema/src/part0.rs"]
mod part0;
#[path = "compile-schema/src/part1.rs"]
mod part1;
#[path = "compile-schema/src/part2.rs"]
mod part2;
#[path = "compile-schema/src/part3.rs"]
mod part3;
#[path = "compile-schema/src/part4.rs"]
mod part4;
#[path = "compile-schema/src/part5.rs"]
mod part5;
#[path = "compile-schema/src/part6.rs"]
mod part6;
#[path = "compile-schema/src/part7.rs"]
mod part7;
#[path = "compile-schema/src/part8.rs"]
mod part8;
#[path = "compile-schema/src/part9.rs"]
mod part9;
#[path = "compile-schema/src/query.rs"]
mod query;

use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::{Cell, RefCell},
    hint::black_box,
    num::NonZeroUsize,
    sync::Arc,
    time::{Duration, Instant},
};

use graphql_turbo::{
    extensions::{
        Extension, ExtensionContext, ExtensionFactory, NextExecute, NextParseQuery, NextValidation,
    },
    parser::types::ExecutableDocument,
    *,
};
use part0::{Kind0, Record0x0, Record0x1, Record0x2};

struct Counting;

thread_local! {
    static ALLOCATIONS: Cell<(u64, u64)> = const { Cell::new((0, 0)) };
}

fn count(size: usize) {
    let _ = ALLOCATIONS.try_with(|all| {
        let (times, bytes) = all.get();
        all.set((times + 1, bytes + size as u64));
    });
}

// SAFETY: all of it is done by the allocator of the system.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count(layout.size());
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, memory: *mut u8, layout: Layout) {
        unsafe { System.dealloc(memory, layout) }
    }

    unsafe fn realloc(&self, memory: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        count(size);
        unsafe { System.realloc(memory, layout, size) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

#[derive(Clone, Copy)]
struct Cost {
    time: Duration,
    allocations: u64,
    bytes: u64,
}

/// What each stage took at its best, in the order they first came in.
#[derive(Default)]
struct Costs(Vec<(&'static str, Cost)>);

impl Costs {
    fn add(&mut self, stage: &'static str, cost: Cost) {
        match self.0.iter_mut().find(|(name, _)| *name == stage) {
            Some((_, best)) => {
                best.time = best.time.min(cost.time);
                best.allocations = best.allocations.min(cost.allocations);
                best.bytes = best.bytes.min(cost.bytes);
            }
            None => self.0.push((stage, cost)),
        }
    }
}

struct Start(Instant, (u64, u64));

impl Start {
    fn now() -> Self {
        let allocations = ALLOCATIONS.get();
        Self(Instant::now(), allocations)
    }

    fn cost(self) -> Cost {
        let time = self.0.elapsed();
        let (allocations, bytes) = ALLOCATIONS.get();
        Cost {
            time,
            allocations: allocations - self.1.0,
            bytes: bytes - self.1.1,
        }
    }
}

thread_local! {
    /// Of the request that runs now.
    static STAGES: RefCell<Vec<(&'static str, Cost)>> = const { RefCell::new(Vec::new()) };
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
        Box::pin(async move {
            let start = Start::now();
            let response = next.run(ctx, operation_name).await;
            note("execution", start);
            response
        })
    }
}

struct Feed(Vec<Record0x2>);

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
struct Queries(query::Query, merged::List0, merged::List1, merged::List2, merged::List3, Feed);

const QUERY: &str = r#"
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

fn body() -> Vec<u8> {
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
    graphql_turbo_value::json::to_vec(&value!({
        "operationName": "Feed",
        "query": QUERY,
        "variables": variables,
    }))
    .unwrap()
}

fn main() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    let schema = |documents: Option<NonZeroUsize>| {
        let mut schema = Schema::build(
            Queries(
                query::Query,
                merged::List0,
                merged::List1,
                merged::List2,
                merged::List3,
                Feed((0..200).map(outer).collect()),
            ),
            mutation::Mutation,
            EmptySubscription,
        )
        .data(common::Store)
        .extension(Stages);
        if let Some(documents) = documents {
            schema = schema.document_cache(documents);
        }
        schema.finish()
    };
    let body = body();
    println!("query: {} bytes, body: {} bytes", QUERY.len(), body.len());

    for (title, documents) in [
        ("a query that is new", None),
        ("a query that is known", NonZeroUsize::new(16)),
    ] {
        let schema = schema(documents);
        let mut costs = Costs::default();
        let mut length = 0;
        for _ in 0..1000 {
            runtime.block_on(async {
                let start = Start::now();
                let request = http::receive_json(black_box(body.as_slice())).await;
                let decode = start.cost();

                let start = Start::now();
                let response = schema.execute(request.unwrap()).await;
                let all = start.cost();
                assert!(response.is_ok(), "{:?}", response.errors);

                let start = Start::now();
                let json = response.into_json_text();
                let write = start.cost();
                length = black_box(json).len();

                let mut stages = STAGES.take();
                let rest = stages.iter().fold(all, |all, (_, stage)| Cost {
                    time: all.time - stage.time,
                    allocations: all.allocations - stage.allocations,
                    bytes: all.bytes - stage.bytes,
                });
                stages.insert(0, ("JSON decoding", decode));
                stages.extend([("between them", rest), ("response", write)]);
                for (stage, cost) in stages {
                    costs.add(stage, cost);
                }
            });
        }
        println!("\n{title}, answered with {length} bytes");
        for (stage, cost) in costs.0 {
            println!(
                "{stage:>14} | {:9.2} us | {:6} allocations | {:8} bytes",
                cost.time.as_secs_f64() * 1e6,
                cost.allocations,
                cost.bytes,
            );
        }
    }
}
