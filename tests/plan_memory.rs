//! What a schema keeps of the queries it has seen, for queries that are made to
//! take a lot. On its own, since it counts every allocation of the process.

#![cfg(feature = "resolvers")]

use std::{
    alloc::{GlobalAlloc, Layout, System},
    sync::atomic::{AtomicUsize, Ordering},
};

use graphql_turbo::{
    DocumentCacheOptions, EmptyMutation, EmptySubscription, Name, Object, Request, Schema,
    SimpleObject, Variables, hash, value,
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

/// Runs the requests on a schema of their own. Returns the most memory they
/// took at once, and what the schema still holds after them.
async fn run(requests: impl Iterator<Item = Request>) -> (usize, usize) {
    let schema = Schema::build(Node, EmptyMutation, EmptySubscription)
        .document_cache(DocumentCacheOptions {
            entries: 64,
            ..Default::default()
        })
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
    plans_take_little_memory().await;
    a_huge_object_does_not_make_the_next_ones_huge().await;
    the_cache_counts_what_it_takes().await;
    a_long_name_is_kept_once().await;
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
