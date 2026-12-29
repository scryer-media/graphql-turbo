// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! `cargo xtask apollo`: has Apollo Client talk to the servers of the integrations. The
//! tests are in `tests/apollo`, and they build and start the servers.

use std::{
    path::Path,
    process::{Command, ExitCode},
};

const USAGE: &str = "\
cargo xtask apollo

Runs queries, mutations and subscriptions through Apollo Client, against an example
server of the axum integration and one of the actix-web integration, each built with
@defer and @stream and without. Needs Node 24 or later, and installs the packages of
tests/apollo/package-lock.json from the npm registry. Not a part of `cargo xtask ci`.";

pub fn apollo(mut args: impl Iterator<Item = String>) -> ExitCode {
    match args.next().as_deref() {
        None => {}
        Some("-h" | "--help") => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Some(other) => {
            eprintln!("apollo: unknown argument '{other}'\n\n{USAGE}");
            return ExitCode::from(2);
        }
    }
    let node = Command::new("node").arg("--version").output();
    let Some(node) = node.ok().filter(|node| node.status.success()) else {
        eprintln!("apollo: there is no `node` here, so nothing was tested");
        return ExitCode::FAILURE;
    };
    let version = String::from_utf8_lossy(&node.stdout);
    println!("apollo: with Node {}", version.trim());
    let folder = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask sits one level under the repository root")
        .join("tests/apollo");
    let run = |program: &str, args: &[&str]| {
        println!("apollo: {program} {} (in tests/apollo)", args.join(" "));
        Command::new(program)
            .current_dir(&folder)
            .args(args)
            .status()
            .is_ok_and(|status| status.success())
    };
    // No package that this needs has to run anything when it is installed.
    let passed = run(
        "npm",
        &["ci", "--ignore-scripts", "--no-audit", "--no-fund"],
    ) && run("node", &["--test"]);
    if passed {
        ExitCode::SUCCESS
    } else {
        eprintln!("apollo: failed");
        ExitCode::FAILURE
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    const WORKFLOW: &str = include_str!("../../.github/workflows/ci.yml");

    #[test]
    fn the_workflow_has_a_job_for_it() {
        assert_eq!(WORKFLOW.matches("run: cargo xtask apollo\n").count(), 1);
    }

    /// A file that has another name by now would no longer make the job run, and nobody
    /// would see it.
    #[test]
    fn what_the_job_runs_for_is_there() {
        let (_, rest) = WORKFLOW.split_once("APOLLO = (").unwrap();
        let (listed, _) = rest.split_once(")\n").unwrap();
        let names: Vec<&str> = listed.split('"').skip(1).step_by(2).collect();
        assert!(names.contains(&"tests/apollo/"));
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        for name in names {
            assert!(root.join(name).exists(), "{name}");
            assert_eq!(root.join(name).is_dir(), name.ends_with('/'), "{name}");
        }
    }
}
