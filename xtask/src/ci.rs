// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! `cargo xtask ci`: the checks `.github/workflows/ci.yml` runs. The workflow
//! runs them through this task, so what passes here is what passes there.

use std::{
    env, fs,
    num::NonZeroU32,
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
          with all of them, and the root crate with few features and without
          any, and as for a release, and it and the crates around it with the
          deprecated feature `sonic-rs`, and the value, parser and derive crates
          by themselves with no features, and two crates that name the types of
          other crates in the public signatures of these
  test    their tests, for which cargo-nextest has to be installed, with each
          hasher, and their documentation examples; and those of the root crate
          with few features: with its default ones, for which its benchmarks are
          checked too, and without `resolvers`; and with all but
          `incremental-delivery`, which the others have; and with that one
          alone, of which the benchmarks are checked too. The part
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
          installed. With 32 bits it also builds a crate that uses every macro
  miri    runs the tests of the unsafe code in Miri, for which the toolchain
          nightly-2026-12-28 has to be installed with miri and rust-src
  asan    runs the tests of the code for vectors with AddressSanitizer, on the
          same toolchain. Miri runs them too, but at a few lengths and with
          instructions of its own. This runs those of the processor at every
          length. The other unsafe code is left to Miri, which finds more in
          the same tests. Each part needs its processor, and is left out of a
          run of all parts on another one
  fuzz    runs the fuzz targets of `parser/fuzz`, on the same toolchain, with
          cargo-fuzz and AddressSanitizer: what is made of bytes that anyone
          can send. Each has a minute, from the same start, or as many seconds
          as FUZZ_SECONDS says, from one of its own. CI runs some for every
          change and all of them for longer each week. What they start with is
          in `parser/fuzz/seeds`
  bench   checks the crate that `cargo xtask compile-bench` builds, which is a
          workspace of its own, and that a build without `resolvers` leaves its
          SDL as it is, and that the lock file of the comparison with
          async-graphql is up to date
  docs    runs the examples of the book, and builds its site, which fails for a
          link to what is not there. The site needs Node.js, and is left out
          without it

`build`, `test`, `targets`, `miri`, `asan`, `fuzz` and `docs` are made of parts, which the
workflow gives to one runner each: `cargo xtask ci test:few`. Some parts of `miri` are shared by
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
            ("few", 1),
            ("alone", 1),
            ("release", 1),
        ],
    ),
    (
        "test",
        &[
            ("full", 1),
            ("rapidhash", 1),
            ("siphash", 1),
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
    ("asan", &[("x86-64", 1), ("neon", 1)]),
    (
        "fuzz",
        &[
            ("accept", 1),
            ("client_message", 1),
            ("cursor", 1),
            ("json_reader", 1),
            ("multipart", 1),
            ("multipart_scan", 1),
            ("parse_json", 1),
            ("parse_query", 1),
            ("parse_schema", 1),
            ("persisted_query", 1),
            ("request", 1),
        ],
    ),
    ("docs", &[("examples", 1), ("site", 1)]),
];

/// The parts that `.github/workflows/fuzz.yml` runs each week, and no change waits for. What
/// they read is short and read by safe code, or is read in another target too, or is the
/// schema of a server, which no client sends.
#[cfg(test)]
const WEEKLY: &[&str] = &[
    "fuzz:accept",
    "fuzz:cursor",
    "fuzz:multipart_scan",
    "fuzz:parse_json",
    "fuzz:parse_schema",
    "fuzz:persisted_query",
];

/// The toolchain that has Miri and the sanitizers. It has a date, as the caches of CI go by the compiler: they
/// are written on `main` only, and would be of no use to anyone after the next nightly.
const NIGHTLY: &str = "nightly-2026-12-28";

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
const KERNELS: [(&[&str], &str); 2] = [
    (MULTIPART_LIB, MULTIPART_KERNELS),
    (VALUE_LIB, VALUE_KERNELS),
];

/// The crate of the fuzz targets, which is a workspace of its own.
const FUZZ: &str = "parser/fuzz";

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

/// `test`, `test:few` and `miri:lib:2/4` as a check and what of it to run.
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

/// The crates whose tests `test` runs with each hasher: the one that has the hash tables, and
/// the one that answers requests with them.
const HASH_CRATES: &[&str] = &["-p", "graphql-turbo", "-p", "graphql-turbo-value"];

/// The feature for `@defer` and `@stream`. Lists and objects are resolved by other code with
/// it, so the tests run without it as well.
const PARTS_FEATURE: &str = "incremental-delivery";

/// The features that choose another hasher. Each build of `test` has another
/// one, so that all three are tested.
const HASH_FEATURES: &[&str] = &["hash-rapidhash", "hash-siphash"];

/// What is left out to test with `hash-rapidhash`: the hasher that is used if both are
/// enabled, and the feature that gives a deep request another stack, so that the tests run
/// without that as well.
const NOT_WITH_RAPIDHASH: &[&str] = &["hash-siphash", "grow-stack"];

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
            "asan" => asan(&chosen),
            "fuzz" => fuzz(&chosen),
            "bench" => compile_bench::check() & lock_is_current("benches/versus"),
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
    if chosen.has("few") {
        passed &= cargo(&[&[
            "build",
            "--locked",
            "-p",
            "graphql-turbo",
            "--no-default-features",
            "--features",
            "serde_json",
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
        & deprecated_feature();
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

/// Whether `sonic-rs` alone still is a feature for JSON, as it was when it chose a library.
fn deprecated_feature() -> bool {
    // One at a time: the others turn on features of the root crate.
    [
        ("graphql-turbo", "resolvers,sonic-rs"),
        ("graphql-turbo-axum", "sonic-rs"),
        ("graphql-turbo-actix-web", "sonic-rs"),
        ("graphql-turbo-extras", "sonic-rs"),
    ]
    .into_iter()
    .fold(true, |passed, (name, features)| {
        cargo(&[
            &["check", "--locked", "-p", name, "--no-default-features"],
            &["--features", features],
        ]) & passed
    })
}

fn test(chosen: &Chosen) -> bool {
    let manifest = manifest();
    let features = tested_features(&manifest, HASH_FEATURES);
    let features: &[&str] = &["--features", &features];
    let rapidhash = tested_features(&manifest, NOT_WITH_RAPIDHASH);
    // Both are enabled, and this is the one that is used then.
    let siphash = tested_features(&manifest, &[]);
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
    for (part, features) in [("rapidhash", &rapidhash), ("siphash", &siphash)] {
        if chosen.has(part) {
            passed &= cargo(&[
                &["nextest", "run", "--locked"],
                HASH_CRATES,
                &["--features", features, "--no-fail-fast"],
            ]);
        }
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
            &["-p", "graphql-turbo", "--features", &rapidhash],
            &tests,
            &["--no-fail-fast"],
        ]);
    }
    if chosen.has("neon") {
        if cfg!(target_arch = "aarch64") {
            for (crate_, tests) in KERNELS {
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
    let without = [HASH_FEATURES, &[PARTS_FEATURE]].concat();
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
            &["nextest", "run"],
            ROOT,
            &["--features", &at_once, "--no-fail-fast"],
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
    // Those of the other crates that no feature of the root crate turns on.
    let others = "graphql-turbo-parser/serde,graphql-turbo-axum/ws,graphql-turbo-actix-web/ws";
    let all = format!("{},{others}", tested_features(&manifest(), &["grow-stack"]));
    let all: &[&str] = &["--features", &all];
    let mut passed = true;
    for (part, target) in [
        ("android", "aarch64-linux-android"),
        ("ios", "aarch64-apple-ios"),
        ("32-bit", "i686-unknown-linux-musl"),
        ("32-bit", "armv7-unknown-linux-musleabihf"),
    ] {
        if chosen.has(part) {
            let check: &[&str] = &["check", "--locked", "--target", target];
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

    let command = |rust_flags: &str, miri_flags: &str| {
        println!("ci: RUSTFLAGS='{rust_flags}' MIRIFLAGS='{miri_flags}'");
        let mut command = on_nightly("cargo");
        command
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

/// The tests of the code for vectors with AddressSanitizer, which sees a read or a write
/// past an allocation. The tests compare that code with the slow one at every length, so it
/// comes near each end of one.
fn asan(chosen: &Chosen) -> bool {
    let mut passed = true;
    for (part, is_here) in [
        ("x86-64", cfg!(target_arch = "x86_64")),
        ("neon", cfg!(target_arch = "aarch64")),
    ] {
        if !chosen.has(part) {
            continue;
        }
        if !is_here {
            eprintln!("ci: asan:{part} is NOT RUN: it needs another processor");
            passed &= chosen.part.is_none();
            continue;
        }
        let Some(host) = nightly_host() else {
            return false;
        };
        for (crate_, tests) in KERNELS {
            println!("ci: RUSTFLAGS='-Zsanitizer=address'");
            passed &= run(
                on_nightly("cargo")
                    .env("RUSTFLAGS", "-Zsanitizer=address")
                    // Another build than that of the tests.
                    .env("CARGO_TARGET_DIR", "target/asan"),
                &[
                    // With a target named, macros and build scripts are built without it.
                    &["nextest", "run", "--locked", "--target", &host],
                    crate_,
                    &["--no-fail-fast", tests],
                ],
            );
        }
    }
    passed
}

/// How long a fuzz target runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FuzzTime {
    /// A minute. It starts with the same numbers each time, so that a change is not told of
    /// what another run would have found anywhere else.
    OfAChange,
    /// So many seconds, and other numbers each time.
    Seconds(NonZeroU32),
}

impl FuzzTime {
    /// From the value of `FUZZ_SECONDS`.
    fn from_variable(value: Option<&str>) -> Result<Self, String> {
        match value {
            None => Ok(Self::OfAChange),
            Some(value) => (value.parse().map(Self::Seconds))
                .map_err(|_| format!("FUZZ_SECONDS is `{value}`, which is no number of seconds")),
        }
    }

    fn arguments(self) -> Vec<String> {
        match self {
            Self::OfAChange => vec!["-max_total_time=60".into(), "-seed=1".into()],
            Self::Seconds(seconds) => vec![format!("-max_total_time={seconds}")],
        }
    }
}

/// Each fuzz target for a while. What it starts with is in `seeds`, and what it finds goes to
/// `corpus`, which git does not have. An input that makes it fail is in `artifacts`.
fn fuzz(chosen: &Chosen) -> bool {
    /// An input that takes ten seconds or this much memory is a failure too. Most take less
    /// than a millisecond.
    const LIMITS: [&str; 2] = ["-timeout=10", "-rss_limit_mb=2048"];

    let time = match env::var("FUZZ_SECONDS") {
        Ok(value) => FuzzTime::from_variable(Some(&value)),
        Err(env::VarError::NotPresent) => FuzzTime::from_variable(None),
        Err(err) => Err(format!("FUZZ_SECONDS: {err}")),
    };
    let time = match time {
        Ok(time) => time.arguments(),
        Err(err) => {
            eprintln!("ci: {err}");
            return false;
        }
    };
    let time: Vec<&str> = time.iter().map(String::as_str).collect();
    // cargo-fuzz has no `--locked`, and would bring the lock file up to date.
    if !lock_is_current(FUZZ) {
        return false;
    }
    // Without a target it takes the one that cargo-fuzz was built for, which may be one that
    // has no AddressSanitizer.
    let Some(host) = nightly_host() else {
        return false;
    };
    let mut passed = true;
    for target in parts_of("fuzz").filter(|target| chosen.has(target)) {
        let corpus = format!("{FUZZ}/corpus/{target}");
        let seeds = format!("{FUZZ}/seeds/{target}");
        if let Err(err) = fs::create_dir_all(&corpus) {
            eprintln!("ci: {corpus}: {err}");
            return false;
        }
        passed &= run(
            &mut on_nightly("cargo"),
            &[
                &["fuzz", "run", "--fuzz-dir", FUZZ, "--target", &host],
                &[target, &corpus, &seeds, "--"],
                &LIMITS,
                &time,
            ],
        );
    }
    passed
}

/// The names of the parts of a check.
fn parts_of(check: &str) -> impl Iterator<Item = &'static str> {
    PARTS
        .iter()
        .filter(move |(name, _)| *name == check)
        .flat_map(|(_, parts)| parts.iter().map(|(part, _)| *part))
}

/// A program of [`NIGHTLY`]. As in `msrv`, cargo is that of rustup. It looks for
/// `cargo-miri` on the path, and not every rustup puts the folder of the toolchain there.
fn on_nightly(program: &str) -> Command {
    let mut command = Command::new(program);
    if let Some(path) = with_toolchain_first(NIGHTLY) {
        command.env("PATH", path);
    }
    command.env("RUSTUP_TOOLCHAIN", NIGHTLY);
    command
}

/// The target that [`NIGHTLY`] builds for by itself.
fn nightly_host() -> Option<String> {
    let version = on_nightly("rustc").arg("-vV").output().ok();
    let host = version
        .filter(|version| version.status.success())
        .and_then(|version| String::from_utf8(version.stdout).ok())
        .and_then(|version| Some(version.split_once("host: ")?.1.lines().next()?.to_owned()));
    if host.is_none() {
        eprintln!("ci: the toolchain {NIGHTLY} is not there");
    }
    host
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

/// Whether the lock file in a folder fits. That of a workspace of its own has the crates of
/// this library, so it goes stale with them. The comparison with async-graphql is one that
/// nothing here builds.
fn lock_is_current(folder: &str) -> bool {
    let manifest = format!("{folder}/Cargo.toml");
    let cargo = env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    run(
        Command::new(cargo).stdout(Stdio::null()),
        &[&[
            "metadata",
            "--locked",
            "--format-version",
            "1",
            "--manifest-path",
            &manifest,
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
        FUZZ, FuzzTime, HASH_FEATURES, MIRI_STREAMS, MIRI_THREADS, NIGHTLY, NOT_WITH_RAPIDHASH,
        PARTS_FEATURE, USAGE, WEEKLY, chosen, named_features, parts_of, rust_files, rust_version,
        selectors, tested_features,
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
    fn multipart_is_tested_with_each_hasher() {
        let manifest = include_str!("../../Cargo.toml");
        for without in [&[][..], HASH_FEATURES, NOT_WITH_RAPIDHASH] {
            let features = tested_features(manifest, without);
            assert!(
                features
                    .split(',')
                    .any(|name| name == "graphql-turbo/multipart"),
                "{features}"
            );
        }
    }

    /// Whether the answers in parts are tested with each hasher.
    #[test]
    fn parts_are_tested_with_each_hasher() {
        let manifest = include_str!("../../Cargo.toml");
        let name = format!("graphql-turbo/{PARTS_FEATURE}");
        for without in [&[][..], HASH_FEATURES, NOT_WITH_RAPIDHASH] {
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
        assert!(check == "test" && all.has("few") && all.has("doc") && all.shard.is_none());
        let (check, one) = chosen("test:few").unwrap();
        assert!(check == "test" && one.has("few") && !one.has("doc"));
        let (check, share) = chosen("miri:lib:2/2").unwrap();
        assert!(check == "miri" && share.has("lib") && share.shard == Some((2, 2)));
        for wrong in [
            "fmt:all",
            "test:nothing",
            "test:few:1/2",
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
        let checks = [
            "build:", "test:", "targets:", "miri:", "asan:", "fuzz:", "docs:",
        ];
        let mut parts = selectors();
        parts.sort_unstable();
        for weekly in WEEKLY {
            assert!(parts.iter().any(|part| part == weekly), "{weekly}");
        }
        parts.retain(|part| !WEEKLY.contains(&part.as_str()));
        assert_eq!(named(workflow, &checks), parts);
    }

    /// What a workflow has in quotes that begins with the name of a check.
    fn named<'a>(workflow: &'a str, checks: &[&str]) -> Vec<&'a str> {
        let mut named: Vec<&str> = workflow
            .split('"')
            .skip(1)
            .step_by(2)
            .filter(|text| checks.iter().any(|check| text.starts_with(check)))
            .collect();
        named.sort_unstable();
        named
    }

    /// Each fuzz target is run each week, and has something to start with.
    #[test]
    fn every_fuzz_target_is_run() {
        let weekly = include_str!("../../.github/workflows/fuzz.yml");
        let targets: Vec<&str> = parts_of("fuzz").collect();
        let parts: Vec<String> = targets.iter().map(|name| format!("fuzz:{name}")).collect();
        assert_eq!(named(weekly, &["fuzz:"]), parts);

        let manifest = include_str!("../../parser/fuzz/Cargo.toml");
        let mut declared: Vec<&str> = manifest
            .split("[[bin]]\nname = \"")
            .skip(1)
            .filter_map(|rest| rest.split('"').next())
            .collect();
        declared.sort_unstable();
        assert_eq!(declared, targets);

        let seeds = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join(FUZZ)
            .join("seeds");
        for target in targets {
            let files = fs::read_dir(seeds.join(target)).expect(target).count();
            assert!((3..=12).contains(&files), "{target} has {files}");
        }
    }

    #[test]
    fn a_change_is_fuzzed_for_a_minute() {
        let time = |value| FuzzTime::from_variable(value).map(FuzzTime::arguments);
        assert_eq!(time(None).unwrap(), ["-max_total_time=60", "-seed=1"]);
        assert_eq!(time(Some("600")).unwrap(), ["-max_total_time=600"]);
        // Zero would have no end.
        for wrong in ["", "0", "-1", "1m"] {
            assert!(time(Some(wrong)).is_err(), "{wrong}");
        }
    }

    /// As that of `xtask::apollo`.
    #[test]
    fn what_the_sanitizer_and_the_fuzz_targets_run_for_is_there() {
        let workflow = include_str!("../../.github/workflows/ci.yml");
        let (_, rest) = workflow.split_once("HOSTILE = (").unwrap();
        let (listed, _) = rest.split_once(")\n").unwrap();
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        for name in listed.split('"').skip(1).step_by(2) {
            assert!(root.join(name).exists(), "{name}");
            assert_eq!(root.join(name).is_dir(), name.ends_with('/'), "{name}");
        }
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
    fn nightly_is_that_of_one_day() {
        // `miri`, `asan` and `fuzz`, and that of each week.
        for (workflow, jobs) in [
            (include_str!("../../.github/workflows/ci.yml"), 3),
            (include_str!("../../.github/workflows/fuzz.yml"), 1),
        ] {
            let line = format!("RUSTUP_TOOLCHAIN: {NIGHTLY}\n");
            assert_eq!(workflow.matches(&line).count(), jobs);
            assert_eq!(workflow.matches("RUSTUP_TOOLCHAIN: ").count(), jobs);
        }
        assert!(USAGE.contains(NIGHTLY));
    }

    #[test]
    fn oldest_rust_comes_from_the_manifest() {
        assert_eq!(rust_version(MANIFEST), Some("1.89.0"));
        assert_eq!(rust_version("[package]\n"), None);
    }
}
