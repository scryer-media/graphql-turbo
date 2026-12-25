// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! `cargo xtask ci`: the checks `.github/workflows/ci.yml` runs. The workflow
//! runs them through this task, so what passes here is what passes there.

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{Command, ExitCode, Stdio},
};

use crate::compile_bench;

const USAGE: &str = "\
cargo xtask ci <check>...

  fmt     formatting of every crate
  clippy  lints of the core crates, the integrations and this task
  build   the core crates and the integrations, with their default features and
          with all of them, and the root crate and the actix-web integration
          with sonic-rs in place of their default features, and the root crate as
          for a release, and the root,
          value, parser and derive crates by themselves with no features, and
          two crates that name the types of other crates in the public signatures
          of these
  test    their tests, for which cargo-nextest has to be installed, with each
          JSON library and with both, and with each hasher, and their
          documentation examples; and those of the root crate with few
          features: with its default ones, for which its benchmarks are checked
          too, its unit tests with sonic-rs alone, and without `resolvers`.
          It fails if their code names a feature that no manifest declares
  msrv    checks the core crates and the integrations with the oldest Rust
          version that Cargo.toml allows, for which that has to be installed
  miri    runs the tests of the unsafe code in Miri, for which the toolchain
          nightly has to be installed with miri and rust-src
  bench   checks the crate that `cargo xtask compile-bench` builds, which is a
          workspace of its own, and that a build without `resolvers` leaves its
          SDL as it is, and that the lock file of the comparison with
          async-graphql is up to date
  docs    runs the examples of the book, and builds its site, which fails for a
          link to what is not there. The site needs Node.js, and is left out
          without it

The core crates are graphql-turbo and its derive, codegen, parser and value
crates. The integrations are those for axum and actix-web.";

/// The core crates and the integrations.
const CRATES: &[&str] = &[
    "-p",
    "graphql-turbo",
    "-p",
    "graphql-turbo-derive",
    "-p",
    "graphql-turbo-codegen",
    "-p",
    "graphql-turbo-parser",
    "-p",
    "graphql-turbo-value",
    "-p",
    "graphql-turbo-axum",
    "-p",
    "graphql-turbo-actix-web",
];

/// What `test` runs in one build: `CRATES`, with the schema that guards against
/// overflowing the compiler's recursion limit, the crate that uses every macro, the one
/// that makes mistakes with them, and the tests of this task.
const TESTED: &[&str] = &[
    "-p",
    "graphql-turbo",
    "-p",
    "graphql-turbo-derive",
    "-p",
    "graphql-turbo-codegen",
    "-p",
    "graphql-turbo-parser",
    "-p",
    "graphql-turbo-value",
    "-p",
    "graphql-turbo-axum",
    "-p",
    "graphql-turbo-actix-web",
    "-p",
    "merge-recursion-merged-schema",
    "-p",
    "graphql-turbo-consumer",
    "-p",
    "graphql-turbo-messages",
    "-p",
    "xtask",
];

/// The crates that read or write JSON themselves. `test` runs their tests with
/// both JSON libraries enabled, and again with only one.
const JSON_CRATES: &[&str] = &["-p", "graphql-turbo", "-p", "graphql-turbo-value"];

/// The features that need `sonic-rs`.
const SONIC_FEATURES: &[&str] = &["sonic-rs"];

/// The features that need `serde_json`.
const SERDE_JSON_FEATURES: &[&str] = &["default", "serde_json", "raw_value"];

/// The features that choose another hasher. Each build of `test` has another
/// one, so that all three are tested.
const HASH_FEATURES: &[&str] = &["hash-rapidhash", "hash-siphash"];

pub fn ci(args: impl Iterator<Item = String>) -> ExitCode {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask sits one level under the repository root");
    env::set_current_dir(root).expect("enter the repository root");
    let checks: Vec<String> = args.collect();
    if checks.is_empty() {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    }
    if checks
        .iter()
        .any(|check| check == "-h" || check == "--help")
    {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    let mut failed = Vec::new();
    for check in &checks {
        let passed = match check.as_str() {
            "fmt" => fmt(),
            "clippy" => clippy(),
            "build" => build(),
            "test" => test(),
            "msrv" => msrv(),
            "miri" => miri(),
            "bench" => compile_bench::check() & versus_lock(),
            "docs" => docs(),
            other => {
                eprintln!("ci: unknown check '{other}'\n\n{USAGE}");
                return ExitCode::from(2);
            }
        };
        if !passed {
            failed.push(check.as_str());
        }
    }
    if failed.is_empty() {
        ExitCode::SUCCESS
    } else {
        eprintln!("ci: failed: {}", failed.join(", "));
        ExitCode::FAILURE
    }
}

// Every step of a check runs, also after one failed: `&`, not `&&`.

fn fmt() -> bool {
    // The fuzz target is a workspace of its own.
    files_have_headers()
        & cargo(&[&["fmt", "--all", "--check"]])
        & cargo(&[&[
            "fmt",
            "--manifest-path",
            "parser/fuzz/Cargo.toml",
            "--check",
        ]])
}

fn clippy() -> bool {
    cargo(&[
        &["clippy", "--locked"],
        CRATES,
        &["-p", "xtask"],
        &["--no-deps", "--", "-D", "warnings"],
    ])
}

fn build() -> bool {
    cargo(&[&["build", "--locked"], CRATES])
        & cargo(&[&["build", "--locked"], CRATES, &["--all-features"]])
        // One at a time: the integration turns on features of the root crate, which is
        // built without `resolvers` here.
        & cargo(&[&[
            "build",
            "--locked",
            "-p",
            "graphql-turbo",
            "--no-default-features",
            "--features",
            "sonic-rs",
        ]])
        // What writes a schema to a file reads and writes no JSON.
        & cargo(&[&[
            "build",
            "--locked",
            "-p",
            "graphql-turbo",
            "--no-default-features",
        ]])
        & cargo(&[&[
            "build",
            "--locked",
            "-p",
            "graphql-turbo-actix-web",
            "--no-default-features",
            "--features",
            "sonic-rs",
        ]])
        // Alone, since the other crates activate features of these.
        & cargo(&[&["build", "--locked", "-p", "graphql-turbo-value", "--no-default-features"]])
        & cargo(&[&["build", "--locked", "-p", "graphql-turbo-parser", "--no-default-features"]])
        & cargo(&[&["build", "--locked", "-p", "graphql-turbo-derive"]])
        // Every macro without `resolvers`.
        & cargo(&[&["build", "--locked", "-p", "graphql-turbo-consumer", "--no-default-features"]])
        // With optimizations a dynamic schema has other futures. Nothing else here is
        // compiled that way.
        & cargo(&[&[
            "check",
            "--locked",
            "--release",
            "-p",
            "graphql-turbo",
            "--features",
            "dynamic-schema",
        ]])
        // What is in public signatures has a name without a dependency on where it is from.
        & cargo(&[&["build", "--locked", "-p", "graphql-turbo-names"]])
        & cargo(&[&["build", "--locked", "-p", "graphql-turbo-names-integrations"]])
}

fn test() -> bool {
    let manifest = manifest();
    let features = tested_features(&manifest, HASH_FEATURES);
    let features: &[&str] = &["--features", &features];
    let serde_json = tested_features(&manifest, &[SONIC_FEATURES, &["hash-siphash"]].concat());
    let sonic = tested_features(&manifest, SERDE_JSON_FEATURES);
    features_are_declared()
        & cargo(&[
            &["nextest", "run", "--locked"],
            TESTED,
            features,
            &["--no-fail-fast"],
        ])
        & cargo(&[
            &["nextest", "run", "--locked"],
            JSON_CRATES,
            &["--features", &serde_json, "--no-fail-fast"],
        ])
        & cargo(&[
            &["nextest", "run", "--locked"],
            JSON_CRATES,
            &[
                "--no-default-features",
                "--features",
                &sonic,
                "--no-fail-fast",
            ],
        ])
        & few_features()
        & cargo(&[
            &["nextest", "run", "--locked", "-p", "graphql-turbo"],
            // Without `resolvers`.
            &["--no-default-features", "--features", "serde_json,tokio"],
            &["--tests", "--no-fail-fast"],
        ])
        & cargo(&[
            &["nextest", "run", "--locked", "-p", "graphql-turbo"],
            // Nor anything that has JSON.
            &["--no-default-features", "--test", "schema_only"],
            &["--no-fail-fast"],
        ])
        & cargo(&[
            &["test", "--doc", "--locked"],
            CRATES,
            features,
            &["--no-fail-fast"],
        ])
}

/// The runs above turn nearly every feature on, so a test that needs one and
/// does not say so passes there.
fn few_features() -> bool {
    const ROOT: &[&str] = &["--locked", "-p", "graphql-turbo"];
    cargo(&[&["nextest", "run"], ROOT, &["--no-fail-fast"]])
        & cargo(&[&["check"], ROOT, &["--benches"]])
        & cargo(&[
            &["nextest", "run", "--lib"],
            ROOT,
            &["--no-default-features", "--features", "resolvers,sonic-rs"],
            &["--no-fail-fast"],
        ])
}

fn msrv() -> bool {
    let manifest = manifest();
    let Some(version) = rust_version(&manifest) else {
        eprintln!("ci: Cargo.toml has no rust-version");
        return false;
    };
    println!("ci: RUSTUP_TOOLCHAIN='{version}'");
    // `CARGO` names the cargo of the toolchain that runs this task. The one on
    // the path is rustup's, which takes the toolchain from the variable, ahead
    // of rust-toolchain.toml.
    let mut command = Command::new("cargo");
    command.env("RUSTUP_TOOLCHAIN", version);
    run(
        &mut command,
        &[&["check", "--locked"], CRATES, &["--all-features"]],
    )
}

/// The tests of the modules with unsafe code. They run as on x86-64 whatever
/// this machine is, and those that have code for AVX2 with that as well.
fn miri() -> bool {
    // Some of the crates that the tests need are in C, so the target is one that
    // the compiler of this machine knows.
    const TARGET: &str = if cfg!(target_os = "macos") {
        "x86_64-apple-darwin"
    } else {
        "x86_64-unknown-linux-gnu"
    };
    const ROOT: &[&str] = &["-p", "graphql-turbo", "--lib", "--features", "multipart"];
    const VALUE: &[&str] = &["-p", "graphql-turbo-value", "--lib"];
    // What the macros make of the tables, for types as a user has them, and requests whose
    // futures share memory.
    const TABLES: &[&str] = &[
        "-p",
        "graphql-turbo",
        "--test",
        "drops_in_field_tables",
        "--test",
        "drops_when_a_value_fails",
        "--test",
        "field_table_shapes",
        "--test",
        "wrappers_in_field_tables",
        "--test",
        "waiting_lists",
    ];
    const TESTS: &[&str] = &[
        "resolver_utils::pinned::",
        "registry::static_desc::",
        "resolver_utils::layout::",
        "http::multipart_scan::",
        "response_stream::",
    ];
    // A subscription polls futures in streams in futures, which other crates pin.
    const SUBSCRIPTIONS: &[&str] = &[
        "-p",
        "graphql-turbo",
        "--features",
        "dynamic-schema",
        "--test",
        "one_proof_of_send",
        "--test",
        "subscription",
        "--test",
        "dynamic_subscription_completion",
    ];

    let run_with = |rust_flags: &str, miri_flags: &str, crate_: &[&str], tests: &[&str]| {
        println!("ci: RUSTFLAGS='{rust_flags}' MIRIFLAGS='{miri_flags}'");
        // As in `msrv`, this is rustup's cargo.
        let mut command = Command::new("cargo");
        command
            .env("RUSTUP_TOOLCHAIN", "nightly")
            .env("RUSTFLAGS", rust_flags)
            .env("MIRIFLAGS", miri_flags)
            // Another build than that of the tests.
            .env("CARGO_TARGET_DIR", "target/miri");
        run(
            &mut command,
            &[
                &["miri", "test", "--locked", "--target", TARGET],
                crate_,
                &["--"],
                tests,
            ],
        )
    };
    let once = "-Zmiri-strict-provenance";
    let many = "-Zmiri-strict-provenance -Zmiri-many-seeds=0..32";
    run_with("", once, ROOT, TESTS)
        & run_with("", once, TABLES, &[])
        & run_with("", once, SUBSCRIPTIONS, &[])
        & run_with("", once, VALUE, &["escape::"])
        & run_with("-Ctarget-feature=+avx2", once, VALUE, &["escape::"])
        // Each seed is another order of the threads.
        & run_with(
            "",
            many,
            ROOT,
            &["threads_drop_what", "the_thread_that_made", "a_thread_that_ends", "on_many_threads"],
        )
}

/// The comparison with async-graphql is a workspace of its own, which nothing here
/// builds. Its lock file has the crates of this library, so it goes stale with them.
fn versus_lock() -> bool {
    let cargo = env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    run(
        Command::new(cargo).stdout(Stdio::null()),
        &[&[
            "metadata",
            "--locked",
            "--format-version",
            "1",
            "--manifest-path",
            "benches/versus/Cargo.toml",
        ]],
    )
}

fn docs() -> bool {
    let examples = cargo(&[&["test", "--locked", "--doc", "-p", "book-tests"]]);
    let node = Command::new("node").arg("--version").output();
    if !node.is_ok_and(|node| node.status.success()) {
        println!("ci: there is no `node` here, so the site in docs/ is NOT built");
        return examples;
    }
    let npm = |args: &[&str]| {
        println!("ci: npm {} (in docs/)", args.join(" "));
        Command::new("npm")
            .current_dir("docs")
            .env("ASTRO_TELEMETRY_DISABLED", "1")
            .args(args)
            .status()
            .is_ok_and(|status| status.success())
    };
    // No package that this needs has to run anything when it is installed.
    examples
        & (npm(&["ci", "--ignore-scripts", "--no-audit", "--no-fund"]) && npm(&["run", "build"]))
}

/// Whether the manifests of the core crate and the value crate declare each feature
/// that their code and tests name. An optional dependency is a feature without being
/// declared, and then `tested_features` does not know it: the tests that need it
/// would be left out, and nobody would see it.
fn features_are_declared() -> bool {
    let mut passed = true;
    for directory in [".", "value"] {
        let directory = Path::new(directory);
        let manifest = fs::read_to_string(directory.join("Cargo.toml")).expect("read a manifest");
        let declared: Vec<&str> = features(&manifest).collect();
        for folder in ["src", "tests", "benches"] {
            for file in rust_files(&directory.join(folder)) {
                let source = fs::read_to_string(&file).expect("read a source file");
                // Names some that there are not, on purpose.
                if source.contains("allow(unexpected_cfgs)") {
                    continue;
                }
                for name in named_features(&source) {
                    if !declared.contains(&name) {
                        eprintln!(
                            "ci: {} needs the feature `{name}`, which is not in [features] of {}",
                            file.display(),
                            directory.join("Cargo.toml").display()
                        );
                        passed = false;
                    }
                }
            }
        }
    }
    passed
}

/// The two lines that every Rust file of the repository begins with.
const HEADER: &str = "// SPDX-License-Identifier: MIT OR Apache-2.0\n\
                      // Copyright (C) The graphql-turbo authors and the async-graphql authors.\n";

/// The cases of the test of the messages are left out: what is expected of them names
/// their lines.
const WITHOUT_HEADER: &str = "tests/messages/cases/";

/// Whether every Rust file that git knows begins with [`HEADER`].
fn files_have_headers() -> bool {
    let listed = Command::new("git")
        .args(["ls-files", "*.rs"])
        .output()
        .expect("run git");
    let mut passed = listed.status.success();
    for file in String::from_utf8_lossy(&listed.stdout).lines() {
        if file.starts_with(WITHOUT_HEADER) {
            continue;
        }
        let source = fs::read_to_string(file).expect("read a source file");
        if !source.starts_with(HEADER) {
            eprintln!("ci: {file} does not begin with the licence and copyright lines");
            passed = false;
        }
    }
    passed
}

/// The Rust files in a folder of a crate and in the folders in it. Folders that are
/// crates of their own are not part of it.
fn rust_files(folder: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let Ok(entries) = fs::read_dir(folder) else {
        return files;
    };
    for entry in entries {
        let path = entry.expect("read a folder").path();
        if path.is_dir() {
            if !path.join("Cargo.toml").exists() {
                files.extend(rust_files(&path));
            }
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            files.push(path);
        }
    }
    files
}

/// The features that the conditions in a source file name, without those of the
/// processor and those in comments.
fn named_features(source: &str) -> impl Iterator<Item = &str> {
    source
        .lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .flat_map(|line| {
            line.match_indices("feature = \"")
                .filter(|(at, _)| !line[..*at].ends_with('_'))
                .filter_map(|(at, start)| line[at + start.len()..].split('"').next())
        })
}

fn manifest() -> String {
    fs::read_to_string("Cargo.toml").expect("read Cargo.toml")
}

/// The core crate's features that `test` turns on, for `--features`, but for
/// those in `without`. They are read from the manifest so that a new feature is
/// tested without a change here.
fn tested_features(manifest: &str, without: &[&str]) -> String {
    features(manifest)
        .filter(|name| !without.contains(name))
        .map(|name| format!("graphql-turbo/{name}"))
        .collect::<Vec<_>>()
        .join(",")
}

/// The names in the table `[features]`.
fn features(manifest: &str) -> impl Iterator<Item = &str> {
    manifest
        .lines()
        .skip_while(|line| line.trim() != "[features]")
        .skip(1)
        .take_while(|line| !line.starts_with('['))
        .filter(|line| !line.starts_with('#'))
        .filter_map(|line| line.split_once('='))
        .map(|(name, _)| name.trim())
}

/// The oldest Rust version the core crate says it supports.
fn rust_version(manifest: &str) -> Option<&str> {
    manifest
        .lines()
        .find_map(|line| line.strip_prefix("rust-version = "))
        .map(|version| version.trim().trim_matches('"'))
}

fn cargo(args: &[&[&str]]) -> bool {
    let cargo = env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    run(&mut Command::new(cargo), args)
}

fn run(command: &mut Command, args: &[&[&str]]) -> bool {
    let args = args.concat();
    println!("ci: cargo {}", args.join(" "));
    command
        .args(args)
        .status()
        .is_ok_and(|status| status.success())
}

#[cfg(test)]
mod tests {
    use super::{
        SERDE_JSON_FEATURES, SONIC_FEATURES, named_features, rust_version, tested_features,
    };

    const MANIFEST: &str = r#"[package]
name = "graphql-turbo"
rust-version = "1.89.0"

[features]
default = ["tempfile"]
# off = ["nothing"]
tempfile = [
  "dep:blocking",
  "dep:tempfile",
]

string_number = []

[dependencies]
mime = "0.3.17"
"#;

    #[test]
    fn features_come_from_the_manifest() {
        assert_eq!(
            tested_features(MANIFEST, &[]),
            "graphql-turbo/default,graphql-turbo/tempfile,graphql-turbo/string_number"
        );
        assert_eq!(
            tested_features(MANIFEST, &["default"]),
            "graphql-turbo/tempfile,graphql-turbo/string_number"
        );
    }

    #[test]
    fn features_are_found_in_conditions() {
        let source = r#"
#![cfg(all(feature = "resolvers", not(feature = "chrono-tz")))]
// #[cfg(feature = "in-a-comment")]
#[cfg(target_feature = "avx2")]
fn a() {}
"#;
        assert_eq!(
            named_features(source).collect::<Vec<_>>(),
            ["resolvers", "chrono-tz"]
        );
    }

    /// The code of multipart requests has kernels of its own for each processor.
    #[test]
    fn multipart_is_tested_with_each_json_library() {
        let manifest = include_str!("../../Cargo.toml");
        for without in [&[][..], SONIC_FEATURES, SERDE_JSON_FEATURES] {
            let features = tested_features(manifest, without);
            assert!(
                features
                    .split(',')
                    .any(|name| name == "graphql-turbo/multipart"),
                "{features}"
            );
        }
    }

    #[test]
    fn oldest_rust_comes_from_the_manifest() {
        assert_eq!(rust_version(MANIFEST), Some("1.89.0"));
        assert_eq!(rust_version("[package]\n"), None);
    }
}
