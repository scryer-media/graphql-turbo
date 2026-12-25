//! What each stage of a request takes: time, and memory from the allocator.
//!
//! ```sh
//! cargo bench --bench request_stages --features chrono,dataloader,tokio
//! ```
//!
//! With `sonic-rs` among the features, JSON is read with that.

#[path = "../tests/support/mod.rs"]
mod support;

use std::num::NonZeroUsize;

use support::{
    counting::{Cost, Start},
    stages::*,
};

fn print(stage: &str, cost: Cost) {
    println!(
        "{stage:>14} | {:9.2} us | {:6} allocations | {:8} bytes | {:8} peak | {:8} kept",
        cost.time.as_secs_f64() * 1e6,
        cost.allocations,
        cost.bytes,
        cost.peak,
        cost.kept,
    );
}

fn main() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();

    let feed = records();
    let start = Start::now();
    let without_cache = schema(feed, None);
    print("first schema", start.cost());
    let feed = records();
    let start = Start::now();
    let with_cache = schema(feed, NonZeroUsize::new(16));
    print("second schema", start.cost());

    let request = body();
    println!(
        "query: {} bytes, body: {} bytes",
        QUERY.len(),
        request.len()
    );

    for (title, schema) in [
        ("a query that is new", without_cache),
        ("a query that is known", with_cache),
    ] {
        // The best of each.
        let mut costs: Vec<(&str, Cost)> = Vec::new();
        let mut length = 0;
        for _ in 0..1000 {
            let (stages, json) = runtime.block_on(run(&schema, &request));
            length = json.len();
            for (stage, cost) in stages {
                match costs.iter_mut().find(|(name, _)| *name == stage) {
                    Some((_, best)) => {
                        best.time = best.time.min(cost.time);
                        best.allocations = best.allocations.min(cost.allocations);
                        best.bytes = best.bytes.min(cost.bytes);
                        best.peak = best.peak.min(cost.peak);
                        best.kept = best.kept.min(cost.kept);
                    }
                    None => costs.push((stage, cost)),
                }
            }
        }
        println!("\n{title}, answered with {length} bytes");
        for (stage, cost) in costs {
            print(stage, cost);
        }
    }
}
