// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Repository tasks, run as `cargo xtask <task>`. Plain Rust with no
//! dependencies, so every task runs wherever `cargo` does.

mod apollo;
mod ci;
mod compile_bench;
mod release;
mod run_bench;

use std::{env, process::ExitCode};

const TASKS: &str = "\
cargo xtask ci             run what CI runs
cargo xtask apollo         run Apollo Client against the axum integration
cargo xtask compile-bench  measure what a large schema costs to build
cargo xtask run-bench      count what requests take, for two settings of a build
cargo xtask release        the steps of a release

Each says more with `--help`.";

fn main() -> ExitCode {
    if let Some(code) = compile_bench::rustc_wrapper() {
        return code;
    }
    let mut args = env::args().skip(1);
    match args.next().as_deref() {
        Some("ci") => ci::ci(args),
        Some("apollo") => apollo::apollo(args),
        Some("compile-bench") => compile_bench::compile_bench(args),
        Some("run-bench") => run_bench::run_bench(args),
        Some("release") => release::release(args),
        Some("-h" | "--help") | None => {
            println!("{TASKS}");
            ExitCode::SUCCESS
        }
        Some(other) => {
            eprintln!("xtask: unknown task '{other}'\n\n{TASKS}");
            ExitCode::from(2)
        }
    }
}
