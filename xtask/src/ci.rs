//! `cargo xtask ci`: the checks `.github/workflows/ci.yml` runs. The workflow
//! runs them through this task, so what passes here is what passes there.

use std::{
    env, fs,
    path::Path,
    process::{Command, ExitCode},
};

use crate::compile_bench;

const USAGE: &str = "\
cargo xtask ci <check>...

  fmt     formatting of every crate
  clippy  lints of the core crates, the integrations and this task
  build   the core crates and the integrations, with their default features and
          with all of them, and the root crate and the actix-web integration
          with sonic-rs in place of their default features
  test    their tests, for which cargo-nextest has to be installed, with each
          JSON library and with both, and their documentation examples
  msrv    checks the core crates and the integrations with the oldest Rust
          version that Cargo.toml allows, for which that has to be installed
  generated
          the committed macro output belongs to the source it is next to
  bench   checks the crate that `cargo xtask compile-bench` builds, which is a
          workspace of its own

The core crates are graphql-turbo, its derive, parser and value crates, and the
crates that generate the output of its macros ahead of time. The integrations
are those for axum and actix-web.";

/// The core crates and the integrations.
const CRATES: &[&str] = &[
    "-p",
    "graphql-turbo",
    "-p",
    "graphql-turbo-derive",
    "-p",
    "graphql-turbo-codegen",
    "-p",
    "graphql-turbo-pregenerated",
    "-p",
    "graphql-turbo-pregenerated-core",
    "-p",
    "graphql-turbo-generator",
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
/// overflowing the compiler's recursion limit, and with the tests of this task.
const TESTED: &[&str] = &[
    "-p",
    "graphql-turbo",
    "-p",
    "graphql-turbo-derive",
    "-p",
    "graphql-turbo-codegen",
    "-p",
    "graphql-turbo-pregenerated",
    "-p",
    "graphql-turbo-pregenerated-core",
    "-p",
    "graphql-turbo-generator",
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
    "xtask",
];

/// The crate whose schema uses macro output that was generated ahead of time.
///
/// It is built on its own. The other crates turn on the core crate's `macros`
/// feature, and with it these macros would be expanded like any others.
const PREGENERATED: &[&str] = &["-p", "test-pregenerated"];

/// The crates with committed macro output.
const GENERATED: &[&str] = &[
    "--manifest-dir",
    ".",
    "--manifest-dir",
    "extras",
    "--manifest-dir",
    "tests/pregenerated",
];

/// The crates that read or write JSON themselves. `test` runs their tests with
/// both JSON libraries enabled, and again with only one.
const JSON_CRATES: &[&str] = &["-p", "graphql-turbo", "-p", "graphql-turbo-value"];

/// The features that need `sonic-rs`.
const SONIC_FEATURES: &[&str] = &["sonic-rs"];

/// The features that need `serde_json`.
const SERDE_JSON_FEATURES: &[&str] = &["default", "serde_json", "raw_value"];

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
            "generated" => generated(),
            "bench" => compile_bench::check(),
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
    cargo(&[&["fmt", "--all", "--check"]])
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
        &["-p", "xtask", "--no-deps", "--", "-D", "warnings"],
    ]) & cargo(&[
        &["clippy", "--locked"],
        PREGENERATED,
        &["--no-deps", "--", "-D", "warnings"],
    ])
}

fn build() -> bool {
    cargo(&[&["build", "--locked"], CRATES])
        & cargo(&[&["build", "--locked"], CRATES, &["--all-features"]])
        // One at a time: the integration turns on a feature of the root crate.
        & cargo(&[&[
            "build",
            "--locked",
            "-p",
            "graphql-turbo",
            "--no-default-features",
            "--features",
            "sonic-rs",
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
}

fn test() -> bool {
    let manifest = manifest();
    let features = tested_features(&manifest, &[]);
    let features: &[&str] = &["--features", &features];
    let serde_json = tested_features(&manifest, SONIC_FEATURES);
    let sonic = tested_features(&manifest, SERDE_JSON_FEATURES);
    cargo(&[
        &["nextest", "run", "--locked"],
        TESTED,
        features,
        &["--no-fail-fast"],
    ]) & cargo(&[
        &["nextest", "run", "--locked"],
        JSON_CRATES,
        &["--features", &serde_json, "--no-fail-fast"],
    ]) & cargo(&[
        &["nextest", "run", "--locked"],
        JSON_CRATES,
        &[
            "--no-default-features",
            "--features",
            &sonic,
            "--no-fail-fast",
        ],
    ]) & cargo(&[&["nextest", "run", "--locked"], PREGENERATED])
        & cargo(&[
            &["nextest", "run", "--locked"],
            PREGENERATED,
            &["--all-features"],
        ])
        & cargo(&[
            &["test", "--doc", "--locked"],
            CRATES,
            features,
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

// Without its default features the tool can only check, and builds in the time a
// consumer's CI needs for it. That generating again gives the same files is one
// of its tests.
fn generated() -> bool {
    cargo(&[
        &[
            "run",
            "--locked",
            "-p",
            "graphql-turbo-generator",
            "--no-default-features",
            "--",
            "--check",
        ],
        GENERATED,
    ])
}

fn manifest() -> String {
    fs::read_to_string("Cargo.toml").expect("read Cargo.toml")
}

/// The core crate's features that `test` turns on, for `--features`, but for
/// those in `without`. They are read from the manifest so that a new feature is
/// tested without a change here.
fn tested_features(manifest: &str, without: &[&str]) -> String {
    manifest
        .lines()
        .skip_while(|line| line.trim() != "[features]")
        .skip(1)
        .take_while(|line| !line.starts_with('['))
        .filter(|line| !line.starts_with('#'))
        .filter_map(|line| line.split_once('='))
        .map(|(name, _)| name.trim())
        .filter(|name| !without.contains(name))
        .map(|name| format!("graphql-turbo/{name}"))
        .collect::<Vec<_>>()
        .join(",")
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
    use super::{rust_version, tested_features};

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
    fn oldest_rust_comes_from_the_manifest() {
        assert_eq!(rust_version(MANIFEST), Some("1.89.0"));
        assert_eq!(rust_version("[package]\n"), None);
    }
}
