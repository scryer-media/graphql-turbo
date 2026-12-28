// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What a schema keeps of the queries it has seen, for queries that are made to
//! take a lot. On its own, since it counts every allocation of the process.

#![cfg(feature = "resolvers")]

use std::{
    alloc::{GlobalAlloc, Layout, System},
    sync::atomic::{AtomicUsize, Ordering},
};

use graphql_turbo::{
    DocumentCacheOptions, EmptyMutation, EmptySubscription, ErrorCode, Name, Object, Request,
    Schema, SimpleObject, Variables, hash, value,
};

struct Counting;

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let live = LIVE.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
        PEAK.fetch_max(live, Ordering::Relaxed);
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, memory: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
        unsafe { System.dealloc(memory, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

const KB: usize = 1024;

struct Node;

#[Object]
impl Node {
    async fn node(&self) -> Node {
        Node
    }

    async fn len(&self, text: String) -> usize {
        text.len()
    }
}

/// An object that has a buffer of its own until those before it are done.
#[derive(SimpleObject)]
#[graphql(complex)]
struct Part {
    #[graphql(skip)]
    turns: usize,
    numbers: Vec<i32>,
}

#[graphql_turbo::ComplexObject]
impl Part {
    async fn waits(&self) -> bool {
        for _ in 0..self.turns {
            tokio::task::yield_now().await;
        }
        true
    }

    /// Is there a turn after `waits`.
    async fn later(&self) -> bool {
        for _ in 0..self.turns + 1 {
            tokio::task::yield_now().await;
        }
        true
    }

    /// Parts within this one, as large and as late as it is.
    async fn parts(&self) -> Vec<Part> {
        vec![Part {
            turns: self.turns,
            numbers: self.numbers.clone(),
        }]
    }

    /// Texts of which only the first is long.
    async fn texts(&self, first: usize) -> Vec<String> {
        let long = "x".repeat(first);
        std::iter::once(long)
            .chain(std::iter::repeat_n(String::new(), 1000))
            .collect()
    }

    /// Waits only in a part with numbers.
    async fn maybe(&self, #[graphql(default)] _n: i32) -> bool {
        if !self.numbers.is_empty() {
            tokio::task::yield_now().await;
        }
        true
    }
}

struct Parts;

#[Object]
impl Parts {
    /// One of `size` numbers that is done last, and `after` empty ones.
    async fn parts(&self, size: i32, after: usize) -> Vec<Part> {
        let first = Part {
            turns: 5,
            numbers: (0..size).collect(),
        };
        let empty = || Part {
            turns: 1,
            numbers: Vec::new(),
        };
        std::iter::once(first)
            .chain(std::iter::repeat_with(empty).take(after))
            .collect()
    }
}

/// How often the resolver for many rows was called.
static BATCHES: AtomicUsize = AtomicUsize::new(0);

#[derive(SimpleObject)]
#[graphql(complex)]
struct Row {
    id: usize,
}

#[graphql_turbo::ComplexObject]
impl Row {
    #[graphql(batch)]
    async fn both(rows: &[&Self]) -> Vec<usize> {
        BATCHES.fetch_add(1, Ordering::Relaxed);
        rows.iter().map(|row| row.id % 10).collect()
    }

    fn own(&self) -> usize {
        self.id % 10
    }
}

struct Rows;

#[Object]
impl Rows {
    async fn rows(&self, len: usize) -> Vec<Row> {
        (0..len).map(|id| Row { id }).collect()
    }
}

/// Runs the requests on a schema of their own. Returns the most memory they
/// took at once, and what the schema still holds after them.
async fn run(requests: impl Iterator<Item = Request>) -> (usize, usize) {
    let schema = Schema::build(Node, EmptyMutation, EmptySubscription)
        .document_cache(DocumentCacheOptions {
            entries: 64,
            ..Default::default()
        })
        .limit_selections(250_000)
        .limit_input_values(10_000_000)
        .finish()
        .unwrap();
    // What the first request sets up is not about the query.
    schema.execute("{ node { __typename } }").await;
    let before = LIVE.load(Ordering::Relaxed);
    PEAK.store(before, Ordering::Relaxed);
    for request in requests {
        let response = schema.execute(request).await;
        assert_eq!(response.errors, []);
    }
    let peak = PEAK.load(Ordering::Relaxed) - before;
    (peak, LIVE.load(Ordering::Relaxed).saturating_sub(before))
}

#[tokio::test]
async fn memory_stays_small() {
    many_plans_share_one_allowance().await;
    plans_take_little_memory().await;
    places_of_a_fragment_share_a_plan().await;
    a_huge_object_does_not_make_the_next_ones_huge().await;
    huge_objects_do_not_make_the_next_ones_huge().await;
    huge_and_tiny_ones_in_turn().await;
    the_first_item_does_not_stand_for_all_of_them().await;
    the_cache_counts_what_it_takes().await;
    a_long_name_is_kept_once().await;
    plans_share_the_names_of_fields().await;
    fields_of_many_rows_take_what_they_have().await;
    rows_that_do_not_fit_are_not_begun().await;
}

/// 1000 fields, and what a list of 1000 rows with them takes at most. Half of the fields
/// have a resolver for all rows, so each field is resolved for all of them at once.
async fn rows_of(limit: usize) -> (usize, graphql_turbo::Response) {
    let schema = Schema::build(Rows, EmptyMutation, EmptySubscription)
        .limit_response_bytes(limit)
        .finish()
        .unwrap();
    let fields = (0..500).map(|n| format!("a{n}: both b{n}: own "));
    let query = format!("{{ rows(len: 1000) {{ {} }} }}", fields.collect::<String>());
    schema.execute("{ rows(len: 1) { id } }").await;
    BATCHES.store(0, Ordering::Relaxed);
    let before = LIVE.load(Ordering::Relaxed);
    PEAK.store(before, Ordering::Relaxed);
    let response = schema.execute(query).await;
    (PEAK.load(Ordering::Relaxed) - before, response)
}

async fn fields_of_many_rows_take_what_they_have() {
    let (peak, response) = rows_of(usize::MAX).await;
    assert_eq!(response.errors, []);
    assert_eq!(BATCHES.load(Ordering::Relaxed), 500);
    let len = response.into_json_text().len();
    println!("rows: {} KB for {} KB", peak / KB, len / KB);
    // 81,304 KB: nearly all of it is what became of each of the million values. A path for
    // each that is kept makes it 104,789 KB.
    assert!(peak < 90_000 * KB, "{} KB", peak / KB);
}

/// The names of the fields alone are more than the response may have.
async fn rows_that_do_not_fit_are_not_begun() {
    let (peak, response) = rows_of(1000 * KB).await;
    let codes: Vec<_> = response.errors.iter().map(|err| err.code).collect();
    assert_eq!(codes, [Some(ErrorCode::ResponseTooLarge)]);
    assert_eq!(BATCHES.load(Ordering::Relaxed), 0);
    println!("refused rows: {} KB", peak / KB);
    // 489 KB: the rows and what is known of the query.
    assert!(peak < 2000 * KB, "{} KB", peak / KB);
}

/// The names of the fields in a fragment are kept once, wherever it is used.
async fn plans_share_the_names_of_fields() {
    let name = "n".repeat(100 * KB);
    let places = (0..64).map(|n| format!("p{n}: node {{ ...Long }} "));
    let query = format!(
        "{{ {} }} fragment Long on Node {{ {name}: __typename }}",
        places.collect::<String>()
    );
    let (peak, _) = run(std::iter::once_with(|| Request::new(&query))).await;
    // The response has all 64 of them, in the texts it is made of as well. With one more
    // for each plan it would be 6400 KB more.
    assert!(peak < 22_000 * KB, "{} KB", peak / KB);
}

/// Each way to run a document has the name of its operation.
async fn a_long_name_is_kept_once() {
    let requests = (0..8 * 64).map(|n| {
        let name = format!("Q{}{}", n / 8, "x".repeat(50 * KB));
        let used =
            ["a", "b", "c"].map(|it| format!("{it}: node @skip(if: ${it}) {{ __typename }}"));
        let query = format!(
            "query {name}($a: Boolean!, $b: Boolean!, $c: Boolean!) {{ __typename {} }}",
            used.join(" ")
        );
        let variables = value!({ "a": n & 1 == 0, "b": n & 2 == 0, "c": n & 4 == 0 });
        Request::new(query)
            .variables(Variables::from_value(variables))
            .operation_name(name)
    });
    let (_, held) = run(requests).await;
    // The texts of 64 documents, and the names in them.
    assert!(held < 64 * 200 * KB, "{} KB", held / KB);
}

async fn the_cache_counts_what_it_takes() {
    let limit = 4000 * KB;
    let schema = Schema::build(Node, EmptyMutation, EmptySubscription)
        .document_cache(DocumentCacheOptions {
            entries: usize::MAX,
            bytes: limit,
            ..Default::default()
        })
        .finish()
        .unwrap();
    schema.execute("{ node { __typename } }").await;
    let before = LIVE.load(Ordering::Relaxed);
    let mut most = 0;
    for n in 0..4000 {
        // Long texts, large documents and small ones.
        let query = match n % 3 {
            0 => format!("# {n} {}\n{{ __typename }}", "x".repeat(20 * KB)),
            1 => format!(
                "{{ a{n}: __typename {} }}",
                "node { __typename } ".repeat(50)
            ),
            _ => format!("{{ a{n}: __typename }}"),
        };
        assert_eq!(schema.execute(query).await.errors, []);
        most = most.max(LIVE.load(Ordering::Relaxed).saturating_sub(before));
    }
    println!("{} KB of {} KB", most / KB, limit / KB);
    assert!(most > limit / 2, "{} KB is far below the limit", most / KB);
    assert!(most < limit * 5 / 4, "{} KB is above the limit", most / KB);
}

async fn a_huge_object_does_not_make_the_next_ones_huge() {
    // The document is kept, and with it what the last objects took.
    let schema = Schema::build(Parts, EmptyMutation, EmptySubscription)
        .document_cache(DocumentCacheOptions {
            entries: 4,
            ..Default::default()
        })
        .finish()
        .unwrap();
    let request = |size: i32, after: usize| {
        Request::new(
            "query($size: Int!, $after: Int!) { parts(size: $size, after: $after) { waits numbers } }",
        )
        .variables(Variables::from_value(
            value!({ "size": size, "after": after }),
        ))
    };
    for size in [1, 500_000] {
        let response = schema.execute(request(size, 0)).await;
        assert_eq!(response.errors, []);
    }
    let before = LIVE.load(Ordering::Relaxed);
    PEAK.store(before, Ordering::Relaxed);
    let response = schema.execute(request(1, 500)).await;
    assert_eq!(response.errors, []);
    let peak = PEAK.load(Ordering::Relaxed) - before;
    assert!(peak < 2000 * KB, "500 small objects take {} KB", peak / KB);
}

fn parts() -> Schema<Parts, EmptyMutation, EmptySubscription> {
    Schema::build(Parts, EmptyMutation, EmptySubscription)
        .document_cache(DocumentCacheOptions {
            entries: 4,
            ..Default::default()
        })
        .finish()
        .unwrap()
}

/// The most memory that a request took at once. There is one object of `size`
/// numbers, and `after` empty ones.
async fn peak(
    schema: &Schema<Parts, EmptyMutation, EmptySubscription>,
    query: &str,
    size: i32,
    after: usize,
) -> usize {
    let variables = value!({ "size": size, "after": after });
    let request = Request::new(query).variables(Variables::from_value(variables));
    let before = LIVE.load(Ordering::Relaxed);
    PEAK.store(before, Ordering::Relaxed);
    let response = schema.execute(request).await;
    assert_eq!(response.errors, []);
    PEAK.load(Ordering::Relaxed) - before
}

fn query_for(selection: &str) -> String {
    format!(
        "query($size: Int!, $after: Int!) {{ parts(size: $size, after: $after) {{ {selection} }} }}"
    )
}

async fn huge_objects_do_not_make_the_next_ones_huge() {
    // Each has a part of its text while it waits for the last field.
    for (selection, most) in [
        ("numbers waits", 3000),
        ("waits numbers later", 3000),
        ("numbers waits parts { numbers waits }", 6000),
        ("numbers waits parts { waits numbers later } later", 6000),
    ] {
        let (schema, query) = (parts(), query_for(selection));
        // As many as it takes to have the size of the largest one remembered.
        for _ in 0..20 {
            peak(&schema, &query, 500_000, 0).await;
        }
        let taken = peak(&schema, &query, 1, 1000).await;
        let first = peak(&parts(), &query, 1, 1000).await;
        println!("{selection}: {} KB, {} KB", taken / KB, first / KB);
        assert!(
            taken < most * KB,
            "1000 small `{selection}` take {} KB",
            taken / KB
        );
    }
}

async fn huge_and_tiny_ones_in_turn() {
    let many: String = (0..40).map(|n| format!("m{n}: maybe(n: {n}) ")).collect();
    let selections = [
        "numbers waits",
        "waits numbers later",
        "numbers later parts { waits numbers later } waits",
        &format!("numbers {many} waits"),
    ];
    // The same numbers each time, but in no order that anything goes by.
    let mut random = 7_u32;
    let mut below = |end: u32| {
        random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (random >> 8) % end
    };
    for selection in selections {
        let query = query_for(selection);
        let schema = parts();
        // What tiny ones take if there never was another.
        let alone = parts();
        for round in 0..30 {
            // Any number of objects of any size, most of these alone in their list.
            for _ in 0..below(16) {
                let (size, after) = ((1000 << below(8)) as i32, below(8).saturating_sub(5));
                peak(&schema, &query, size, after as usize).await;
            }
            let after = [0, 1, 10, 100, 1000][below(5) as usize];
            peak(&alone, &query, 1, after).await;
            let own = peak(&alone, &query, 1, after).await;
            let taken = peak(&schema, &query, 1, after).await;
            assert!(
                taken <= 2 * own + 64 * KB,
                "round {round}: {after} small `{selection}` take {} KB, not {} KB",
                taken / KB,
                own / KB
            );
        }
    }
}

async fn the_first_item_does_not_stand_for_all_of_them() {
    // About 5 KB of text in each.
    let query = query_for("texts(first: 2000) later");
    let taken = peak(&parts(), &query, 1, 300).await;
    println!("lists: {} KB", taken / KB);
    assert!(taken < 6000 * KB, "300 lists take {} KB", taken / KB);
}

/// A short query with hundreds of plans, each of which remembers large objects.
async fn many_plans_share_one_allowance() {
    let nested: String = (0..800)
        .map(|n| format!("a{n}: parts {{ ...F }} "))
        .collect();
    let roots: String = (0..1000)
        .map(|n| format!("a{n}: parts(size: $size, after: $after) {{ ...F }} "))
        .collect();
    for (name, selection) in [
        (
            "nested",
            format!("parts(size: $size, after: $after) {{ {nested} }}"),
        ),
        ("roots", roots),
    ] {
        let query = format!(
            "query($size: Int!, $after: Int!) {{ {selection} }} \
             fragment F on Part {{ waits numbers later }}"
        );
        let schema = parts();
        for _ in 0..4 {
            peak(&schema, &query, 5000, 0).await;
        }
        let taken = peak(&schema, &query, 1, 0).await;
        let first = peak(&parts(), &query, 1, 0).await;
        println!("{name}: {} KB, {} KB", taken / KB, first / KB);
        assert!(
            taken < first + 1500 * KB,
            "{name}: {} KB after large ones, {} KB without",
            taken / KB,
            first / KB
        );
    }
}

/// A plan has more than 200 bytes for each field. The response has 9 for each here.
async fn places_of_a_fragment_share_a_plan() {
    let query = |uses: usize| {
        let uses = (0..uses).map(|n| format!("a{n}: node {{ ...F }} "));
        let fields = (0..500).map(|n| format!("b{n}: __typename "));
        format!(
            "{{ {} }} fragment F on Node {{ {} }}",
            uses.collect::<String>(),
            fields.collect::<String>()
        )
    };
    let (one, _) = run(std::iter::once_with(|| Request::new(query(1)))).await;
    let (peak, kept) = run(std::iter::once_with(|| Request::new(query(400)))).await;
    println!(
        "200,000 fields: {} KB, {} KB kept, {} KB for 500",
        peak / KB,
        kept / KB,
        one / KB
    );
    assert!(peak < 10_000 * KB, "{} KB", peak / KB);
    assert!(kept < 2_000 * KB, "{} KB", kept / KB);
}

async fn plans_take_little_memory() {
    let text = "x".repeat(100 * KB);

    // A long argument far down is not copied into the plan of every level.
    let deep = format!(
        r#"{}len(text: "{text}"){}"#,
        "{ node ".repeat(25) + "{ ",
        "}".repeat(26)
    );
    let (_, kept) = run(std::iter::once_with(|| Request::new(&deep))).await;
    assert!(kept < 300 * KB, "a deep query keeps {} KB", kept / KB);

    // Nor into every place a fragment is used, not even while it runs.
    let uses: String = (0..500)
        .map(|n| format!("a{n}: node {{ ...F }} "))
        .collect();
    let wide = format!(r#"{{ {uses} }} fragment F on Node {{ len(text: "{text}") }}"#);
    let (peak, kept) = run(std::iter::once_with(|| Request::new(&wide))).await;
    assert!(peak < 3000 * KB, "a wide query takes {} KB", peak / KB);
    assert!(kept < 1500 * KB, "a wide query keeps {} KB", kept / KB);

    // Fragments that double at every level make a small text a huge plan.
    let doubling = |seed: usize| {
        let levels: String = (0..11)
            .map(|n| {
                let next = n + 1;
                format!(
                    "fragment F{n} on Node {{ a: node {{ ...F{next} }} b: node {{ ...F{next} }} }} "
                )
            })
            .collect();
        format!("query Q{seed} {{ ...F0 }} {levels} fragment F11 on Node {{ __typename }}")
    };
    let (_, kept) = run((0..8).map(|seed| Request::new(doubling(seed)))).await;
    assert!(kept < 1000 * KB, "small texts keep {} KB", kept / KB);

    // The variables that pick what is skipped do not add up without end.
    let fields: String = (0..300)
        .map(|n| format!("a{n}: node @include(if: $v{}) {{ __typename }} ", n % 6))
        .collect();
    let query = format!(
        "query({}) {{ __typename {fields} }}",
        (0..6)
            .map(|n| format!("$v{n}: Boolean! "))
            .collect::<String>()
    );
    let (_, kept) = run((0..64).map(|bits| {
        let variables = (0..6)
            .map(|n| (Name::new(format!("v{n}")), (bits >> n & 1 == 1).into()))
            .collect::<hash::IndexMap<_, _>>();
        Request::new(&query).variables(Variables::from_value(variables.into()))
    }))
    .await;
    assert!(kept < 3000 * KB, "skipped fields keep {} KB", kept / KB);
}
