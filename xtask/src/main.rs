//! Repository tasks, run as `cargo xtask <task>`. Plain Rust with no
//! dependencies, so every task runs wherever `cargo` does.

mod ci;
mod release;

use std::{env, process::ExitCode};

const TASKS: &str = "\
cargo xtask ci       run what CI runs; see `cargo xtask ci --help`
cargo xtask release  the steps of a release; see `cargo xtask release --help`";

fn main() -> ExitCode {
    let mut args = env::args().skip(1);
    match args.next().as_deref() {
        Some("ci") => ci::ci(args),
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
