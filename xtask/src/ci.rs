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
cargo xtask ci <check>:<part>[:<shard>/<shards>]...
cargo xtask ci parts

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
          too, its unit tests with sonic-rs alone, and without `resolvers`; and
          with all but `incremental-delivery`, which the others have; and with
          that one alone, of which the benchmarks are checked too. The part
          `release` has those that measure memory and stack, with
          optimizations, as a server is built. The part `neon` has the tests of
          the code for vectors alone, and needs a processor of ARM with 64 bits:
          elsewhere it fails, and is left out of a run of all parts.
          It fails if their code names a feature that no manifest declares
  msrv    checks the core crates and the integrations with the oldest Rust
          version that Cargo.toml allows, for which that has to be installed
  targets checks that the core crates and the integrations compile for Android,
          for iOS, and for Linux on x86 and ARM with 32 bits, with their default
          features and with all of them, for which the targets have to be
          installed. sonic-rs is left out on x86 with 32 bits, where it has no
          code and serde_json reads and writes JSON. With 32 bits it also builds a crate that uses every macro
  miri    runs the tests of the unsafe code in Miri, for which the toolchain
          nightly-2026-12-28 has to be installed with miri and rust-src
  bench   checks the crate that `cargo xtask compile-bench` builds, which is a
          workspace of its own, and that a build without `resolvers` leaves its
          SDL as it is, and that the lock file of the comparison with
          async-graphql is up to date
  docs    runs the examples of the book, and builds its site, which fails for a
          link to what is not there. The site needs Node.js, and is left out
          without it

`build`, `test`, `targets`, `miri` and `docs` are made of parts, which the workflow gives to
one runner each: `cargo xtask ci test:sonic`. Some parts of `miri` are shared by
several runners, each of which runs its share of the tests:
`cargo xtask ci miri:lib:2/2`. `parts` prints them all. Without a part, a check
runs all of its parts here.

The core crates are graphql-turbo and its derive, codegen, parser and value
crates. The integrations are those for axum and actix-web.";

/// The parts of the checks that have them, and how many runners share each. The
/// workflow has one job for each, which a test here holds it to.
const PARTS: &[(&str, &[(&str, u32)])] = &[
    (
        "build",
        &[
            ("default", 1),
            ("all", 1),
            ("sonic", 1),
            ("alone", 1),
            ("release", 1),
        ],
    ),
    (
        "test",
        &[
            ("full", 1),
            ("serde-json", 1),
            ("sonic", 1),
            ("few", 1),
            ("schema-only", 1),
            ("release", 1),
            ("neon", 1),
            ("doc", 1),
        ],
    ),
    ("targets", &[("android", 1), ("ios", 1), ("32-bit", 1)]),
    (
        "miri",
        &[
            ("lib", 2),
            ("lib-32-bit", 1),
            ("tables", 2),
            ("subscriptions", 1),
            ("value", 1),
            ("neon", 1),
            ("seeds", 1),
        ],
    ),
    ("docs", &[("examples", 1), ("site", 1)]),
];

/// The toolchain that has Miri. It has a date, as the caches of CI go by the compiler: they
/// are written on `main` only, and would be of no use to anyone after the next nightly.
const MIRI_TOOLCHAIN: &str = "nightly-2026-12-28";

/// The seeds that `miri` runs [`MIRI_THREADS`] with: zero in the part `lib`, the others in
/// the part `seeds`. Each is another order of the threads.
const SEEDS: u32 = 16;

/// The tests in which threads use the same memory at the same time. A seed changes nothing
/// that matters for a test whose threads wait for each other.
const MIRI_THREADS: &[&str] = &[
    "resolver_utils::pinned::tests::threads_drop_what_others_made",
    "resolver_utils::pinned::tests::they_are_dropped_on_many_threads_at_once",
    "resolver_utils::pinned::tests::futures_side_by_side_on_other_threads",
    "resolver_utils::pinned::tests::others_use_them_while_the_memory_is_lent",
];

/// The tests of `tests/one_subscription_path.rs` that Miri runs: those where events are
/// resolved, go wrong, or are dropped. The others are about what is refused before that.
const MIRI_STREAMS: &[&str] = &[
    "an_error_in_an_event_is_only_of_that_event",
    "fields_that_an_extension_lets_pass_go_on_together",
    "a_subscription_that_is_dropped_drops_its_source",
];

/// The tests that measure the futures of a request, or the stack that it takes. Both have
/// another size with optimizations, and a server is built with them.
const MEASURED: &[&str] = &[
    "allocations",
    "dynamic_memory",
    "memory_limits",
    "plan_memory",
    "stack_depth",
    "stack_size",
    "subscription_memory",
    "waiting_memory",
];

/// The crates that have code for vectors, as the tests of it need them, and the names that
/// these tests begin with.
const MULTIPART_LIB: &[&str] = &["-p", "graphql-turbo", "--lib", "--features", "multipart"];
const MULTIPART_KERNELS: &str = "http::multipart_scan::";
const VALUE_LIB: &[&str] = &["-p", "graphql-turbo-value", "--lib"];
const VALUE_KERNELS: &str = "escape::";

/// What of a check to run: all of it, or one part, or one runner's share of a part.
struct Chosen<'a> {
    part: Option<&'a str>,
    /// This runner and how many there are, from 1.
    shard: Option<(u32, u32)>,
}

impl Chosen<'_> {
    fn has(&self, part: &str) -> bool {
        self.part.is_none_or(|chosen| chosen == part)
    }
}

/// `test`, `test:sonic` and `miri:lib:2/4` as a check and what of it to run.
fn chosen(selector: &str) -> Result<(&str, Chosen<'_>), String> {
    let mut pieces = selector.splitn(3, ':');
    let check = pieces.next().unwrap_or_default();
    let part = pieces.next();
    let shard = pieces.next();
    let Some(part) = part else {
        return Ok((
            check,
            Chosen {
                part: None,
                shard: None,
            },
        ));
    };
    let parts = PARTS
        .iter()
        .find(|(name, _)| *name == check)
        .map(|(_, parts)| *parts)
        .ok_or_else(|| format!("`{check}` has no parts"))?;
    let shards = parts
        .iter()
        .find(|(name, _)| *name == part)
        .map(|(_, shards)| *shards)
        .ok_or_else(|| format!("`{check}` has no part `{part}`"))?;
    let shard = match shard {
        None => None,
        Some(_) if shards == 1 => {
            return Err(format!("`{check}:{part}` is not shared between runners"));
        }
        Some(shard) => Some(
            shard
                .split_once('/')
                .and_then(|(this, all)| Some((this.parse().ok()?, all.parse().ok()?)))
                .filter(|(this, all)| (1..=*all).contains(this))
                .ok_or_else(|| format!("`{shard}` is not a share such as 2/4"))?,
        ),
    };
    Ok((
        check,
        Chosen {
            part: Some(part),
            shard,
        },
    ))
}

/// Every part, as the workflow names it.
fn selectors() -> Vec<String> {
    let mut selectors = Vec::new();
    for (check, parts) in PARTS {
        for (part, shards) in *parts {
            if *shards == 1 {
                selectors.push(format!("{check}:{part}"));
            } else {
                selectors
                    .extend((1..=*shards).map(|shard| format!("{check}:{part}:{shard}/{shards}")));
            }
        }
    }
    selectors
}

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

/// The features that need `sonic-rs`. A build without them has `--no-default-features`.
const SONIC_FEATURES: &[&str] = &["default", "sonic-rs"];

/// The features that need `serde_json`.
const SERDE_JSON_FEATURES: &[&str] = &["default", "serde_json", "raw_value"];

/// The feature for `@defer` and `@stream`. Lists and objects are resolved by other code with
/// it, so the tests run without it as well.
const PARTS_FEATURE: &str = "incremental-delivery";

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
    if checks == ["parts"] {
        println!("{}", selectors().join("\n"));
        return ExitCode::SUCCESS;
    }
    let mut failed = Vec::new();
    for check in &checks {
        let (name, chosen) = match chosen(check) {
            Ok(chosen) => chosen,
            Err(error) => {
                eprintln!("ci: {error}\n\n{USAGE}");
                return ExitCode::from(2);
            }
        };
        let passed = match name {
            "fmt" => fmt(),
            "clippy" => clippy(),
            "build" => build(&chosen),
            "test" => test(&chosen),
            "msrv" => msrv(),
            "targets" => targets(&chosen),
            "miri" => miri(&chosen),
            "bench" => compile_bench::check() & versus_lock(),
            "docs" => docs(&chosen),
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
    // What is behind a feature, such as a dynamic schema, is looked at as well.
    & cargo(&[
        &["clippy", "--locked"],
        CRATES,
        &["--all-features", "--no-deps", "--", "-D", "warnings"],
    ])
}

fn build(chosen: &Chosen) -> bool {
    let mut passed = true;
    if chosen.has("default") {
        passed &= cargo(&[&["build", "--locked"], CRATES]);
    }
    if chosen.has("all") {
        passed &= cargo(&[&["build", "--locked"], CRATES, &["--all-features"]]);
    }
    if chosen.has("sonic") {
        // One at a time: the integration turns on features of the root crate, which is
        // built without `resolvers` here.
        passed &= cargo(&[&[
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
        // The one feature for subscriptions that such a program can have.
        & cargo(&[&[
            "build",
            "--locked",
            "-p",
            "graphql-turbo",
            "--no-default-features",
            "--features",
            "shared-subscriptions",
        ]])
        & cargo(&[&[
            "build",
            "--locked",
            "-p",
            "graphql-turbo-actix-web",
            "--no-default-features",
            "--features",
            "sonic-rs",
        ]]);
    }
    if chosen.has("alone") {
        // Alone, since the other crates activate features of these.
        passed &= cargo(&[&["build", "--locked", "-p", "graphql-turbo-value", "--no-default-features"]])
        & cargo(&[&["build", "--locked", "-p", "graphql-turbo-parser", "--no-default-features"]])
        & cargo(&[&["build", "--locked", "-p", "graphql-turbo-derive"]])
        // Every macro without `resolvers`.
        & cargo(&[&["build", "--locked", "-p", "graphql-turbo-consumer", "--no-default-features"]])
        // What is in public signatures has a name without a dependency on where it is from.
        & cargo(&[&["build", "--locked", "-p", "graphql-turbo-names"]])
        & cargo(&[&["build", "--locked", "-p", "graphql-turbo-names-integrations"]]);
    }
    if chosen.has("release") {
        // With optimizations a dynamic schema has other futures. Nothing else here is
        // compiled that way.
        passed &= cargo(&[&[
            "check",
            "--locked",
            "--release",
            "-p",
            "graphql-turbo",
            "--features",
            "dynamic-schema",
        ]]);
    }
    passed
}

fn test(chosen: &Chosen) -> bool {
    let manifest = manifest();
    let features = tested_features(&manifest, HASH_FEATURES);
    let features: &[&str] = &["--features", &features];
    // One of them has the stack of the threads only.
    let without = [SONIC_FEATURES, &["hash-siphash", "grow-stack"]].concat();
    let serde_json = tested_features(&manifest, &without);
    let sonic = tested_features(&manifest, SERDE_JSON_FEATURES);
    let mut passed = true;
    if chosen.has("full") {
        passed &= features_are_declared()
            & cargo(&[
                &["nextest", "run", "--locked"],
                TESTED,
                features,
                &["--no-fail-fast"],
            ]);
    }
    if chosen.has("serde-json") {
        passed &= cargo(&[
            &["nextest", "run", "--locked"],
            JSON_CRATES,
            &[
                "--no-default-features",
                "--features",
                &serde_json,
                "--no-fail-fast",
            ],
        ]);
    }
    if chosen.has("sonic") {
        passed &= cargo(&[
            &["nextest", "run", "--locked"],
            JSON_CRATES,
            &[
                "--no-default-features",
                "--features",
                &sonic,
                "--no-fail-fast",
            ],
        ]);
    }
    if chosen.has("few") {
        passed &= few_features();
    }
    if chosen.has("schema-only") {
        passed &= cargo(&[
            &["nextest", "run", "--locked", "-p", "graphql-turbo"],
            // Without `resolvers`.
            &["--no-default-features", "--features", "serde_json,tokio"],
            &["--tests", "--no-fail-fast"],
        ]) & cargo(&[
            &["nextest", "run", "--locked", "-p", "graphql-turbo"],
            // Nor anything that has JSON.
            &["--no-default-features", "--test", "schema_only"],
            &["--no-fail-fast"],
        ]);
    }
    if chosen.has("release") {
        // Without `grow-stack`, with which no stack is too small.
        let tests: Vec<&str> = MEASURED.iter().flat_map(|name| ["--test", name]).collect();
        passed &= cargo(&[
            &["nextest", "run", "--locked", "--release"],
            &["-p", "graphql-turbo", "--features", &serde_json],
            &tests,
            &["--no-fail-fast"],
        ]);
    }
    if chosen.has("neon") {
        if cfg!(target_arch = "aarch64") {
            for (crate_, tests) in [
                (MULTIPART_LIB, MULTIPART_KERNELS),
                (VALUE_LIB, VALUE_KERNELS),
            ] {
                passed &= cargo(&[
                    &["nextest", "run", "--locked"],
                    crate_,
                    &["--no-fail-fast", tests],
                ]);
            }
        } else {
            eprintln!("ci: test:neon is NOT RUN: this processor has no NEON");
            passed &= chosen.part.is_none();
        }
    }
    if chosen.has("doc") {
        // The examples in the documentation are compiled by rustdoc, one program each.
        // cargo-nextest does not run them.
        passed &= cargo(&[
            &["test", "--doc", "--locked"],
            CRATES,
            features,
            &["--no-fail-fast"],
        ]);
    }
    passed
}

/// The runs above turn nearly every feature on, so a test that needs one and
/// does not say so passes there.
fn few_features() -> bool {
    const ROOT: &[&str] = &["--locked", "-p", "graphql-turbo"];
    let without = [SONIC_FEATURES, HASH_FEATURES, &[PARTS_FEATURE]].concat();
    let at_once = tested_features(&manifest(), &without);
    cargo(&[&["nextest", "run"], ROOT, &["--no-fail-fast"]])
        & cargo(&[&["check"], ROOT, &["--benches"]])
        & cargo(&[
            &["check"],
            ROOT,
            &["--benches", "--features", PARTS_FEATURE],
        ])
        // Elsewhere it is there with all others, and it has code for `dynamic-schema`. The
        // plan of a document is in the parser, which has tests of its own.
        & cargo(&[
            &["nextest", "run"],
            ROOT,
            &["-p", "graphql-turbo-parser"],
            &["--features", PARTS_FEATURE, "--no-fail-fast"],
        ])
        & cargo(&[
            &["nextest", "run", "--lib"],
            ROOT,
            &["--no-default-features", "--features", "resolvers,sonic-rs"],
            &["--no-fail-fast"],
        ])
        & cargo(&[
            &["nextest", "run"],
            ROOT,
            &[
                "--no-default-features",
                "--features",
                &at_once,
                "--no-fail-fast",
            ],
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

/// Nothing is linked and no test runs: this is whether the code compiles there. No
/// crate of these has code in C, so any machine can check them all. `grow-stack` brings
/// one that has, and is left out.
fn targets(chosen: &Chosen) -> bool {
    // sonic-rs has no code for x86 with 32 bits.
    let without_sonic = [SONIC_FEATURES, &["grow-stack"]].concat();
    // Those of the other crates that no feature of the root crate turns on.
    let others = "graphql-turbo-parser/serde,graphql-turbo-axum/ws,graphql-turbo-actix-web/ws";
    let features = |without| format!("{},{others}", tested_features(&manifest(), without));
    let (all, without_sonic) = (features(&["grow-stack"]), features(&without_sonic));
    let mut passed = true;
    for (part, target, sonic) in [
        ("android", "aarch64-linux-android", true),
        ("ios", "aarch64-apple-ios", true),
        ("32-bit", "i686-unknown-linux-musl", false),
        ("32-bit", "armv7-unknown-linux-musleabihf", true),
    ] {
        if chosen.has(part) {
            let check: &[&str] = &["check", "--locked", "--target", target];
            let all: &[&str] = &["--features", if sonic { &all } else { &without_sonic }];
            passed &= cargo(&[check, CRATES]) & cargo(&[check, CRATES, all]);
            // The tables that the macros write have sizes and alignments of their own there,
            // which the compiler looks at only for a type that has one.
            if part == "32-bit" {
                let consumer: &[&str] = &["-p", "graphql-turbo-consumer"];
                passed &= cargo(&[&["build", "--locked", "--target", target], consumer]);
            }
        }
    }
    passed
}

/// The tests that run unsafe code, in Miri, with cargo-nextest: each test is a process of
/// its own, so they run side by side, and a runner can take its share of them. A test that
/// does not end fails by itself, and by name: the profile `miri` of `.config/nextest.toml`
/// says after how long.
///
/// A test is here for the unsafe code that it runs. One that runs none is left out, and one
/// that runs the same code again and again has a smaller size in Miri.
///
/// The rules for references are those of Stacked Borrows, which are the default.
fn miri(chosen: &Chosen) -> bool {
    // As on x86-64, whatever this machine is. Some of the crates that the tests need are in
    // C, so the target is one that the compiler of this machine knows.
    const TARGET: &str = if cfg!(target_os = "macos") {
        "x86_64-apple-darwin"
    } else {
        "x86_64-unknown-linux-gnu"
    };
    // A `u64` has the alignment of a pointer on the first, and a larger one on the second.
    const TARGETS_32_BIT: &[&str] = &["i686-unknown-linux-gnu", "armv7-unknown-linux-gnueabihf"];
    // Miri has the vectors of ARM on any machine, but the crates in C need a compiler for it.
    const TARGET_NEON: &str = if cfg!(target_os = "macos") {
        "aarch64-apple-darwin"
    } else {
        "aarch64-unknown-linux-gnu"
    };
    const TESTS: &[&str] = &[
        "resolver_utils::pinned::",
        "resolver_utils::sent::",
        "registry::static_desc::",
        "resolver_utils::layout::",
        MULTIPART_KERNELS,
    ];
    // The modules that work out sizes and places from the width of a pointer while they run.
    const TESTS_32_BIT: &[&str] = &["registry::static_desc::", "resolver_utils::layout::"];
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
    // The methods of a user, and streams, whose futures are in streams in futures that
    // other crates pin.
    const SUBSCRIPTIONS: &[&str] = &[
        "-p",
        "graphql-turbo",
        "--features",
        "dynamic-schema",
        "--test",
        "one_proof_of_send",
        "--test",
        "one_subscription_path",
    ];

    let path = with_toolchain_first(MIRI_TOOLCHAIN);
    let command = |rust_flags: &str, miri_flags: &str| {
        println!("ci: RUSTFLAGS='{rust_flags}' MIRIFLAGS='{miri_flags}'");
        // As in `msrv`, this is rustup's cargo. cargo looks for `cargo-miri` on the path,
        // and not every rustup puts the folder of the toolchain there.
        let mut command = Command::new("cargo");
        if let Some(path) = &path {
            command.env("PATH", path);
        }
        command
            .env("RUSTUP_TOOLCHAIN", MIRI_TOOLCHAIN)
            .env("NEXTEST_PROFILE", "miri")
            .env("RUSTFLAGS", rust_flags)
            .env("MIRIFLAGS", miri_flags)
            // The benchmarks need a crate with a file in C, which includes no more than what
            // a compiler has of its own. So there need be no C library for 32 bits.
            .env("CFLAGS_i686_unknown_linux_gnu", "-ffreestanding")
            .env("CFLAGS_armv7_unknown_linux_gnueabihf", "-ffreestanding")
            // It compiles for ARM on any machine, and gcc does not.
            .env("CC_armv7_unknown_linux_gnueabihf", "clang")
            // Another build than that of the tests.
            .env("CARGO_TARGET_DIR", "target/miri");
        command
    };
    // By the name of a test, so that a test stays with its runner when another is added.
    let share = chosen.shard.map(|(this, all)| format!("hash:{this}/{all}"));
    let share: &[&str] = match &share {
        Some(share) => &["--partition", share],
        None => &[],
    };
    let once = "-Zmiri-strict-provenance";
    let run_with = |rust_flags: &str, target: &str, crate_: &[&str], tests: &[&str]| {
        run(
            &mut command(rust_flags, once),
            &[
                &["miri", "nextest", "run", "--locked", "--target", target],
                crate_,
                &["--no-fail-fast"],
                share,
                tests,
            ],
        )
    };
    let mut passed = true;
    if chosen.has("lib") {
        passed &= run_with("", TARGET, MULTIPART_LIB, TESTS);
    }
    if chosen.has("lib-32-bit") {
        for target in TARGETS_32_BIT {
            passed &= run_with("", target, MULTIPART_LIB, TESTS_32_BIT);
        }
    }
    if chosen.has("tables") {
        passed &= run_with("", TARGET, TABLES, &[]);
    }
    if chosen.has("subscriptions") {
        let only = format!(
            "binary(one_proof_of_send) | test(/^({})$/)",
            MIRI_STREAMS.join("|")
        );
        passed &= run_with("", TARGET, SUBSCRIPTIONS, &["-E", &only]);
    }
    if chosen.has("value") {
        // With AVX2 all kernels run: the one for SSE2 is called by its name too. Without it
        // Miri has no AVX2, and the tests fail instead of leaving that kernel out.
        passed &= run_with(
            "-Ctarget-feature=+avx2",
            TARGET,
            VALUE_LIB,
            &[VALUE_KERNELS],
        );
    }
    if chosen.has("neon") {
        // The tests fail if they were built without the kernels for NEON.
        passed &= run_with("", TARGET_NEON, MULTIPART_LIB, &[MULTIPART_KERNELS]);
        passed &= run_with("", TARGET_NEON, VALUE_LIB, &[VALUE_KERNELS]);
    }
    if chosen.has("seeds") {
        // Miri goes through the seeds by itself, on all processors, and loads the tests but
        // once. That is not for cargo-nextest, which asks a program for its tests first. Not
        // with zero, which is the seed that `lib` runs these tests with.
        let flags = format!("{once} -Zmiri-many-seeds=1..{SEEDS}");
        passed &= run(
            &mut command("", &flags),
            &[
                &["miri", "test", "--locked", "--target", TARGET],
                MULTIPART_LIB,
                &["--", "--exact"],
                MIRI_THREADS,
            ],
        );
    }
    passed
}

/// The path with the programs of a toolchain ahead of everything else, if rustup
/// knows where they are.
fn with_toolchain_first(toolchain: &str) -> Option<std::ffi::OsString> {
    let cargo = Command::new("rustup")
        .args(["which", "--toolchain", toolchain, "cargo"])
        .output()
        .ok()
        .filter(|found| found.status.success())?;
    let folder = PathBuf::from(String::from_utf8(cargo.stdout).ok()?.trim());
    let folder = folder.parent()?.to_owned();
    let rest = env::var_os("PATH").unwrap_or_default();
    env::join_paths(std::iter::once(folder).chain(env::split_paths(&rest))).ok()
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

fn docs(chosen: &Chosen) -> bool {
    let mut passed = true;
    if chosen.has("examples") {
        // The examples of the book are examples in documentation, which cargo-nextest
        // does not run.
        passed &= cargo(&[&["test", "--locked", "--doc", "-p", "book-tests"]]);
    }
    if chosen.has("site") {
        passed &= site();
    }
    passed
}

fn site() -> bool {
    let node = Command::new("node").arg("--version").output();
    if !node.is_ok_and(|node| node.status.success()) {
        println!("ci: there is no `node` here, so the site in docs/ is NOT built");
        return true;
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
    npm(&["ci", "--ignore-scripts", "--no-audit", "--no-fund"]) && npm(&["run", "build"])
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
    use std::{fs, path::Path};

    use super::{
        MIRI_STREAMS, MIRI_THREADS, MIRI_TOOLCHAIN, PARTS_FEATURE, SERDE_JSON_FEATURES,
        SONIC_FEATURES, USAGE, chosen, named_features, rust_files, rust_version, selectors,
        tested_features,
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

    /// Whether each JSON library answers with parts.
    #[test]
    fn parts_are_tested_with_each_json_library() {
        let manifest = include_str!("../../Cargo.toml");
        let name = format!("graphql-turbo/{PARTS_FEATURE}");
        for without in [&[][..], SONIC_FEATURES, SERDE_JSON_FEATURES] {
            let features = tested_features(manifest, without);
            assert!(features.split(',').any(|other| other == name), "{features}");
        }
    }

    /// What the macros expand to is the same with and without the feature: it turns nothing
    /// on in their crates, and these do not name it, nor does what they expand to.
    #[test]
    fn the_macros_do_not_depend_on_parts() {
        let manifest = include_str!("../../Cargo.toml");
        let line = manifest
            .lines()
            .find(|line| line.starts_with(PARTS_FEATURE))
            .unwrap();
        let (_, turned_on) = line.split_once(" = ").unwrap();
        assert_eq!(
            turned_on,
            r#"["resolvers", "graphql-turbo-parser/incremental-delivery"]"#
        );
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        for name in ["codegen", "derive"] {
            let directory = root.join(name);
            let mut files = rust_files(&directory.join("src"));
            assert!(!files.is_empty());
            files.push(directory.join("Cargo.toml"));
            for file in files {
                let text = fs::read_to_string(&file).unwrap();
                assert!(!text.contains(PARTS_FEATURE), "{}", file.display());
            }
        }
    }

    #[test]
    fn a_selector_names_a_part_and_a_share() {
        let (check, all) = chosen("test").unwrap();
        assert!(check == "test" && all.has("sonic") && all.has("doc") && all.shard.is_none());
        let (check, one) = chosen("test:sonic").unwrap();
        assert!(check == "test" && one.has("sonic") && !one.has("doc"));
        let (check, share) = chosen("miri:lib:2/2").unwrap();
        assert!(check == "miri" && share.has("lib") && share.shard == Some((2, 2)));
        for wrong in [
            "fmt:all",
            "test:nothing",
            "test:sonic:1/2",
            "miri:lib:0/2",
            "miri:lib:3/2",
            "miri:lib:two",
        ] {
            assert!(chosen(wrong).is_err(), "{wrong}");
        }
    }

    /// A part that no job runs is a check that nobody makes.
    #[test]
    fn the_workflow_runs_every_part_once() {
        let workflow = include_str!("../../.github/workflows/ci.yml");
        let checks = ["build:", "test:", "targets:", "miri:", "docs:"];
        let mut named: Vec<&str> = workflow
            .split('"')
            .skip(1)
            .step_by(2)
            .filter(|text| checks.iter().any(|check| text.starts_with(check)))
            .collect();
        named.sort_unstable();
        let mut parts = selectors();
        parts.sort_unstable();
        assert_eq!(named, parts);
    }

    /// A test that has another name by now would be left out without a word.
    #[test]
    fn the_tests_named_for_miri_are_there() {
        let pinned = include_str!("../../src/resolver_utils/pinned.rs");
        for name in MIRI_THREADS {
            let name = name
                .strip_prefix("resolver_utils::pinned::tests::")
                .unwrap();
            assert!(pinned.contains(&format!("fn {name}()")), "{name}");
        }
        let streams = include_str!("../../tests/one_subscription_path.rs");
        for name in MIRI_STREAMS {
            assert!(streams.contains(&format!("fn {name}()")), "{name}");
        }
    }

    #[test]
    fn miri_is_that_of_one_day() {
        let workflow = include_str!("../../.github/workflows/ci.yml");
        let line = format!("RUSTUP_TOOLCHAIN: {MIRI_TOOLCHAIN}\n");
        assert!(workflow.contains(&line));
        assert!(USAGE.contains(MIRI_TOOLCHAIN));
    }

    #[test]
    fn oldest_rust_comes_from_the_manifest() {
        assert_eq!(rust_version(MANIFEST), Some("1.89.0"));
        assert_eq!(rust_version("[package]\n"), None);
    }
}
