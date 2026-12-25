// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! `cargo xtask run-bench`: the instructions that requests take at run time, for two
//! settings that a program may be built with.
//!
//! What LLVM inlines depends on how many units a crate is split into, and the units of a
//! default build are inlined into each other later. A function that is left out of line
//! with one of the settings can cost a small query a quarter more there, which a
//! benchmark with the other one does not show.

use std::{
    path::Path,
    process::{Command, ExitCode, Stdio},
};

const USAGE: &str = "\
cargo xtask run-bench [<option of `cargo bench`>...]

    Runs `cargo bench --bench instructions` as Cargo builds it by default, which
    is what a program gets that says nothing in its profile, and once more with
    `codegen-units = 1`. Prints the instructions of each case for both, the least of
    three runs. Options are passed on, such as `--features dataloader`. Only macOS
    counts the instructions of a program for anybody.";

/// The name of a setting, the directory of its build, and what it sets.
type Setting = (
    &'static str,
    &'static str,
    &'static [(&'static str, &'static str)],
);

/// The settings that are measured.
const SETTINGS: [Setting; 2] = [
    ("default", "target/run-bench/default", &[]),
    (
        "one unit",
        "target/run-bench/one-unit",
        &[("CARGO_PROFILE_BENCH_CODEGEN_UNITS", "1")],
    ),
];

/// How often the program runs. Whatever else the machine does can add to the count
/// of a run, and takes nothing off it.
const RUNS: usize = 3;

/// What makes another build of the default one.
const OVERRIDES: [&str; 4] = [
    "CARGO_PROFILE_BENCH_CODEGEN_UNITS",
    "CARGO_PROFILE_BENCH_LTO",
    "CARGO_PROFILE_RELEASE_CODEGEN_UNITS",
    "CARGO_PROFILE_RELEASE_LTO",
];

pub fn run_bench(args: impl Iterator<Item = String>) -> ExitCode {
    let args: Vec<_> = args.collect();
    if args.iter().any(|arg| arg == "-h" || arg == "--help") {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    if !cfg!(target_os = "macos") {
        eprintln!("xtask: only macOS counts the instructions of a program for anybody");
        return ExitCode::FAILURE;
    }
    let mut columns = Vec::new();
    for (name, directory, set) in SETTINGS {
        let runs = (0..RUNS).map(|_| run(&args, directory, set).map(|text| cases(&text)));
        match runs.collect::<Result<Vec<_>, _>>() {
            Ok(runs) => columns.push((name, least(runs))),
            Err(error) => {
                eprintln!("xtask: {name}: {error}");
                return ExitCode::FAILURE;
            }
        }
    }
    let table = table(&columns);
    print!("{table}");
    ExitCode::SUCCESS
}

fn run(args: &[String], directory: &str, set: &[(&str, &str)]) -> Result<String, String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .ok_or("xtask is not in the repository")?;
    let mut cargo = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
    cargo
        .args(["bench", "--locked", "-p", "graphql-turbo"])
        .args(["--bench", "instructions"])
        .args(args)
        .current_dir(root)
        .env("CARGO_TARGET_DIR", root.join(directory))
        .stderr(Stdio::inherit());
    for name in OVERRIDES {
        cargo.env_remove(name);
    }
    let output = cargo
        .envs(set.iter().copied())
        .output()
        .map_err(|error| format!("{cargo:?}: {error}"))?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        Err("the benchmark failed".into())
    }
}

type Cases = Vec<(String, u64)>;

/// The name of each case and its instructions, from lines like
/// `row |  35943 instructions |  1318 ns`.
fn cases(text: &str) -> Cases {
    text.lines()
        .filter_map(|line| {
            let (name, rest) = line.split_once('|')?;
            let (count, _) = rest.split_once(" instructions")?;
            Some((name.trim().to_owned(), count.trim().parse().ok()?))
        })
        .collect()
}

/// The least that each case took in one of the runs.
fn least(runs: Vec<Cases>) -> Cases {
    let mut runs = runs.into_iter();
    let mut least = runs.next().unwrap_or_default();
    for run in runs {
        for ((_, least), (_, count)) in least.iter_mut().zip(run) {
            *least = count.min(*least);
        }
    }
    least
}

/// A line for each case of the first column, and how the others differ from it.
fn table(columns: &[(&str, Cases)]) -> String {
    let mut out = format!("{:<14}", "instructions");
    for (name, _) in columns {
        out += &format!(" {name:>19}");
    }
    out.push('\n');
    let Some(((_, first), others)) = columns.split_first() else {
        return out;
    };
    for (case, count) in first {
        out += &format!("{case:<14} {count:>19}");
        for (_, other) in others {
            match other.iter().find(|(name, _)| name == case) {
                Some((_, other)) => {
                    let more = (*other as f64 / *count as f64 - 1.0) * 100.0;
                    out += &format!(" {other:>10} {more:>+7.1}%");
                }
                None => out += &format!(" {:>19}", "-"),
            }
        }
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_least_of_the_runs_counts() {
        let runs = [(200, 50), (199, 53), (210, 49)];
        let runs = runs.map(|(row, text)| vec![("row".into(), row), ("text".into(), text)]);
        assert_eq!(
            least(runs.into()),
            [("row".into(), 199), ("text".into(), 49)]
        );
        assert_eq!(least(Vec::new()), []);
    }

    #[test]
    fn both_settings_are_in_one_table() {
        let default =
            "\n  row       |   200 instructions |   7 ns\n  text | 50 instructions | 3 ns\n";
        let one_unit = "Running x\n  row       |   250 instructions |   6 ns\n";
        let columns = [("default", cases(default)), ("one unit", cases(one_unit))];
        assert_eq!(columns[0].1, [("row".into(), 200), ("text".into(), 50)]);
        assert_eq!(
            table(&columns),
            "instructions               default            one unit\n\
             row                            200        250   +25.0%\n\
             text                            50                   -\n"
        );
    }
}
