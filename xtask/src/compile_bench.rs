// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! `cargo xtask compile-bench`: what a crate with a large schema costs to build
//! with this library.

mod features;
mod ir;
mod json;
mod kinds;
mod profile;
mod schema;
mod shapes;
mod versus;
mod wide;

use std::{
    env,
    fs::{self, File},
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    process::{Command, ExitCode, Stdio},
};

use json::Json;
use profile::{Activity, Macro, Pass, Stage};

const USAGE: &str = "\
cargo xtask compile-bench [--server | --schema-only] [--runs <n>] [--keep] [--json <file>]
    Builds benches/compile-schema and everything it depends on from nothing, in
    the debug profile, and prints what that cost.
    --server       also builds an HTTP and WebSocket server for the schema. The
                   numbers cannot be compared with those of a run without it
    --schema-only  builds only what writes the schema to a file, without the
                   feature `resolvers`
    --runs <n>     builds n times and prints the best of each measure
    --keep         leaves the build in target/compile-bench
    --json <file>  also writes the measures to a file, for `compare`

cargo xtask compile-bench compare <before.json> <after.json>
    Prints how two runs differ.

cargo xtask compile-bench passes [--server | --schema-only] [--top <n>] [--json <file>]
    Prints what rustc does with its time when it builds the consumer: how long
    each stage takes, the 25 longest activities, the passes as rustc times them,
    and how much each macro expands to. The times include what profiling costs.
    The build stays in target/compile-ir.

cargo xtask compile-bench ir-report [--server | --schema-only | --binary] [--top <n>]
    Prints what the LLVM IR of the consumer is made of: how many lines come from
    each function of the source, over all of its copies, and how many of those
    there are. The first 40 are printed of the consumer, of this library and of
    all other crates. The build stays in target/compile-ir, so the next report
    builds only what changed.
    --binary       reports on benches/compile-server instead: the last crate of
                   an application, which builds a schema that other crates
                   define, and serves it

cargo xtask compile-bench shapes [<part of a name>]
    Prints what one more field of an `#[Object]` takes to compile, for resolvers
    of many shapes: sync and async, with and without arguments, by what they
    return, and with a large application in the future. Then the same for a part
    of each other kind of type: a field, a value, a member, a stream, a guard, a
    validator, with the feature `resolvers` and without it. In instructions,
    which `perf` counts on Linux.

cargo xtask compile-bench features [<feature>...]
    Builds this library and what it depends on from nothing with its default
    features, and again with each other feature, and prints how many
    instructions the runs of rustc take. These are the numbers in the README.
    It runs on macOS, whose /usr/bin/time counts them.

cargo xtask compile-bench versus [--sizes <names>] [--runs <n>] [--release] [--json <file>]
    Builds one schema with this library and with async-graphql 8.0.0-rc.5, which
    it was forked at, and prints what each build took: the time, the
    instructions of rustc and the most memory it held. The schema is that of a
    shop, in five sizes from 24 types to 2,752. Each library is built from
    nothing, and each size on top of that, once with its default features and
    once with every feature. It runs on macOS, whose /usr/bin/time counts the
    instructions.
    --sizes <names>  s, m, l, xl and xxl, with commas between

cargo xtask compile-bench generate [--types <n> --to <directory>]
    Writes the sources of benches/compile-schema. With `--types`, writes those of a
    schema of that many types to a directory instead, for a look at another size:
    1600 is that of a large application. A copy of the manifest of
    benches/compile-schema builds them.

The sizes do not depend on what else the machine is doing. The times do.";

const CONSUMER: &str = "compile-schema";
const CONSUMER_DIR: &str = "benches/compile-schema";
const BINARY: &str = "compile-server";
const BINARY_DIR: &str = "benches/compile-server";
/// Cleared before and after a run.
const SCRATCH: &str = "target/compile-bench";
/// Kept from one report to the next.
const IR_SCRATCH: &str = "target/compile-ir";

/// What the names of this repository's crates start with.
const OWN: &[&str] = &["graphql-turbo"];

/// A measure: its name in a file, its name in the table, and whether it is a
/// time in seconds rather than a count.
type Measure = (&'static str, &'static str, bool);

const IR_LINES: Measure = ("consumer_ir_lines", "consumer: lines of LLVM IR", false);
const IR_FUNCTIONS: Measure = ("consumer_ir_functions", "consumer: LLVM functions", false);
const RLIB: Measure = ("consumer_rlib_bytes", "consumer: rlib, bytes", false);
const UNITS: Measure = ("units", "units built", false);
const WALL: Measure = ("wall_s", "wall time", true);
const START: Measure = ("consumer_start_s", "until the consumer starts", true);
const CONSUMER_TIME: Measure = ("consumer_s", "consumer", true);
const FRONTEND: Measure = ("consumer_frontend_s", "consumer: frontend", true);
const CODEGEN: Measure = ("consumer_codegen_s", "consumer: codegen", true);
const OWN_TIME: Measure = ("own_s", "our crates, summed", true);
const OTHER_TIME: Measure = ("other_s", "other dependencies, summed", true);

const MACRO_USES: Measure = ("macro_uses", "macros: uses", false);
const MACRO_BYTES: Measure = ("macro_bytes", "macros: bytes they expand to", false);

/// Without the time of other stages that ran inside.
const STAGES: &[(Stage, Measure)] = &[
    (
        Stage::Expansion,
        ("pass_expansion_s", "rustc: macro expansion", true),
    ),
    (
        Stage::Resolution,
        ("pass_resolution_s", "rustc: name resolution", true),
    ),
    (
        Stage::Lowering,
        ("pass_lowering_s", "rustc: lowering to HIR", true),
    ),
    (
        Stage::TypeCheck,
        ("pass_type_check_s", "rustc: type checking", true),
    ),
    (
        Stage::Traits,
        ("pass_traits_s", "rustc: trait solving", true),
    ),
    (
        Stage::BorrowCheck,
        ("pass_borrow_check_s", "rustc: borrow checking", true),
    ),
    (
        Stage::MirBuild,
        ("pass_mir_build_s", "rustc: building MIR", true),
    ),
    (
        Stage::MirPasses,
        ("pass_mir_passes_s", "rustc: MIR passes", true),
    ),
    (
        Stage::Collection,
        ("pass_collection_s", "rustc: monomorphization", true),
    ),
    (
        Stage::CodegenIr,
        ("pass_codegen_ir_s", "rustc: making LLVM IR", true),
    ),
    (Stage::Llvm, ("pass_llvm_s", "rustc: LLVM", true)),
    (
        Stage::Metadata,
        ("pass_metadata_s", "rustc: metadata and link", true),
    ),
    (Stage::Other, ("pass_other_s", "rustc: other", true)),
];

/// In the order of the table. The ones of `STAGES` follow.
const MEASURES: &[Measure] = &[
    IR_LINES,
    IR_FUNCTIONS,
    RLIB,
    UNITS,
    WALL,
    START,
    CONSUMER_TIME,
    FRONTEND,
    CODEGEN,
    OWN_TIME,
    OTHER_TIME,
    MACRO_USES,
    MACRO_BYTES,
];

/// What is built.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Consumer {
    /// A schema, and what executes a request.
    Schema,
    /// The same, behind an HTTP and WebSocket server.
    Server,
    /// The schema, and nothing that executes a request.
    SchemaOnly,
    /// A program that serves a schema of other crates.
    Binary,
}

impl Consumer {
    /// What Cargo is told to build it.
    fn features(self) -> &'static [&'static str] {
        match self {
            Self::Schema | Self::Binary => &[],
            Self::Server => &["--features", "server"],
            Self::SchemaOnly => &["--no-default-features"],
        }
    }

    fn package(self) -> &'static str {
        match self {
            Self::Binary => BINARY,
            Self::Schema | Self::Server | Self::SchemaOnly => CONSUMER,
        }
    }

    fn dir(self) -> &'static str {
        match self {
            Self::Binary => BINARY_DIR,
            Self::Schema | Self::Server | Self::SchemaOnly => CONSUMER_DIR,
        }
    }

    /// What Cargo is told to give the options for rustc to.
    fn target(self) -> &'static str {
        match self {
            Self::Binary => "--bins",
            Self::Schema | Self::Server | Self::SchemaOnly => "--lib",
        }
    }

    fn builds(self, file: &str) -> bool {
        self == Self::Server || file != schema::SERVER
    }
}

/// What two runs have to share for their numbers to be comparable.
const CONDITIONS: &[&str] = &["rustc", "host", "schema"];

type Step<T = ()> = Result<T, String>;
type Values = Vec<(Measure, f64)>;

/// What rustc says of one build of the consumer.
struct Profile {
    activities: Vec<Activity>,
    passes: Vec<Pass>,
    macros: Vec<Macro>,
}

/// The parts of a file that name their own entries: the name of the part, what
/// it is in the output of `compare`, and whether it holds times.
const PARTS: [Measure; 3] = [
    ("activities_s", "activity of rustc", true),
    ("passes_s", "pass of rustc, with those inside", true),
    ("macros_bytes", "macro, bytes it expands to", false),
];
type Part = Vec<(String, f64)>;

pub fn compile_bench(args: impl Iterator<Item = String>) -> ExitCode {
    let args: Vec<String> = args.collect();
    if args.iter().any(|arg| arg == "-h" || arg == "--help") {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let result = match args[..] {
        ["generate"] => generate(schema::TYPES, &root().join(CONSUMER_DIR).join("src")),
        ["generate", "--types", types, "--to", to] => match types.parse() {
            Ok(types) if types >= 20 => generate(types, Path::new(to)),
            _ => Err(format!("{types} is not a number of types from 20 on")),
        },
        ["features", ref names @ ..] => features::report(names),
        ["versus", ref rest @ ..] => versus::report(rest),
        ["ir-report", "--binary", ref rest @ ..] | ["ir-report", ref rest @ .., "--binary"] => {
            match report_options(rest, 40) {
                Some(options) if options.json.is_none() && options.consumer == Consumer::Schema => {
                    ir_report(&ReportOptions {
                        consumer: Consumer::Binary,
                        ..options
                    })
                }
                _ => {
                    eprintln!("{USAGE}");
                    return ExitCode::from(2);
                }
            }
        }
        ["ir-report", ref rest @ ..] => match report_options(rest, 40) {
            Some(options) if options.json.is_none() => ir_report(&options),
            _ => {
                eprintln!("{USAGE}");
                return ExitCode::from(2);
            }
        },
        ["passes", ref rest @ ..] => match report_options(rest, 25) {
            Some(options) => passes(&options),
            None => {
                eprintln!("{USAGE}");
                return ExitCode::from(2);
            }
        },
        ["shapes"] => shapes::report(None),
        ["shapes", only] if !only.starts_with('-') => shapes::report(Some(only)),
        ["compare", before, after] => compare(before, after),
        _ => match options(&args) {
            Some(options) => bench(&options),
            None => {
                eprintln!("{USAGE}");
                return ExitCode::from(2);
            }
        },
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(problem) => {
            eprintln!("compile-bench: {problem}");
            ExitCode::FAILURE
        }
    }
}

#[derive(Debug, PartialEq)]
struct Options {
    consumer: Consumer,
    runs: u32,
    keep: bool,
    json: Option<PathBuf>,
}

fn options(args: &[&str]) -> Option<Options> {
    let mut options = Options {
        consumer: Consumer::Schema,
        runs: 1,
        keep: false,
        json: None,
    };
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match *arg {
            "--server" => options.consumer = Consumer::Server,
            "--schema-only" => options.consumer = Consumer::SchemaOnly,
            "--runs" => options.runs = args.next()?.parse().ok().filter(|runs| *runs > 0)?,
            "--keep" => options.keep = true,
            "--json" => options.json = Some(PathBuf::from(args.next()?)),
            _ => return None,
        }
    }
    Some(options)
}

/// What `passes` and `ir-report` are asked for.
#[derive(Debug, PartialEq)]
struct ReportOptions {
    consumer: Consumer,
    top: usize,
    json: Option<PathBuf>,
}

fn report_options(args: &[&str], top: usize) -> Option<ReportOptions> {
    let mut options = ReportOptions {
        consumer: Consumer::Schema,
        top,
        json: None,
    };
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match *arg {
            "--server" => options.consumer = Consumer::Server,
            "--schema-only" => options.consumer = Consumer::SchemaOnly,
            "--top" => options.top = args.next()?.parse().ok()?,
            "--json" => options.json = Some(PathBuf::from(args.next()?)),
            _ => return None,
        }
    }
    Some(options)
}

/// Whether the consumer compiles, and has the same schema without resolvers, for
/// `cargo xtask ci`.
pub fn check() -> bool {
    let root = root();
    let result = lock(&root, Consumer::Server).and_then(|manifest| {
        let mut check = cargo("check", &manifest);
        check
            .args(["--locked", "--target-dir"])
            .arg(root.join(IR_SCRATCH))
            .args(Consumer::Server.features());
        run(check)?;
        let mut binary = cargo("check", &lock(&root, Consumer::Binary)?);
        binary
            .args(["--locked", "--target-dir"])
            .arg(root.join(IR_SCRATCH));
        run(binary)?;
        let full = sdl(Consumer::Schema, &root, &manifest)?;
        if full == sdl(Consumer::SchemaOnly, &root, &manifest)? {
            Ok(())
        } else {
            Err("a build without `resolvers` changes the SDL of the consumer".into())
        }
    });
    if let Err(problem) = &result {
        eprintln!("compile-bench: {problem}");
    }
    result.is_ok()
}

/// The schema that a build of the consumer writes.
fn sdl(consumer: Consumer, root: &Path, manifest: &Path) -> Step<Vec<u8>> {
    let mut example = cargo("run", manifest);
    example
        .args(["--locked", "--example", "sdl", "--target-dir"])
        .arg(root.join(IR_SCRATCH))
        .args(consumer.features())
        .stderr(Stdio::inherit());
    let output = example
        .output()
        .map_err(|error| format!("{example:?}: {error}"))?;
    if output.status.success() && !output.stdout.is_empty() {
        Ok(output.stdout)
    } else {
        Err("the consumer wrote no schema".into())
    }
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask sits one level under the repository root")
        .to_path_buf()
}

fn generate(types: usize, src: &Path) -> Step {
    fs::create_dir_all(src).map_err(|error| at(src, error))?;
    for (name, text) in schema::files(types) {
        let path = src.join(name);
        fs::write(&path, text).map_err(|error| at(&path, error))?;
    }
    Ok(())
}

fn bench(options: &Options) -> Step {
    let root = root();
    let scratch = root.join(SCRATCH);
    let conditions = conditions(options.consumer)?;
    let result = measure(options.consumer, &root, &scratch, options.runs);
    if options.keep {
        println!("compile-bench: the build is in {SCRATCH}");
    } else {
        clear(&scratch)?;
    }
    let (values, profile) = result?;

    println!();
    for (name, value) in &conditions {
        println!("{name}: {value}");
    }
    println!("runs: {}", options.runs);
    if let Some(load) = load() {
        println!("load averages at the end: {load}");
    }
    println!();
    for (measure, value) in &values {
        println!("{:<28} {:>14}", measure.1, show(*measure, *value));
    }
    if let Some(path) = &options.json {
        fs::write(path, to_json(&conditions, &values, &profile.parts()))
            .map_err(|error| at(path, error))?;
    }
    Ok(())
}

fn passes(options: &ReportOptions) -> Step {
    let root = root();
    let conditions = conditions(options.consumer)?;
    let profile = profile(
        options.consumer,
        &lock(&root, options.consumer)?,
        &root.join(IR_SCRATCH),
    )?;
    let values = profile.values();
    let of = |name: &str| values.iter().find(|((known, ..), _)| *known == name);
    let all: f64 = profile.activities.iter().map(|one| one.seconds).sum();
    let percent = |seconds: f64| seconds / all * 100.0;

    println!();
    for (name, value) in &conditions {
        println!("{name}: {value}");
    }
    if let Some(load) = load() {
        println!("load averages at the end: {load}");
    }
    println!("\n{:<28} {:>9} {:>7}", "stage", "time", "share");
    for (_, measure) in STAGES {
        let seconds = of(measure.0).map_or(0.0, |(_, seconds)| *seconds);
        println!(
            "{:<28} {:>9} {:>6.1}%",
            measure.1.trim_start_matches("rustc: "),
            show(*measure, seconds),
            percent(seconds)
        );
    }
    println!("{:<28} {all:>7.2} s", "all threads, summed");

    println!("\n{:>9} {:>7} {:>8}  activity", "time", "share", "count");
    for one in profile.activities.iter().take(options.top) {
        println!(
            "{:>7.2} s {:>6.1}% {:>8}  {}",
            one.seconds,
            percent(one.seconds),
            one.count,
            one.name
        );
    }

    println!("\n{:>9}  pass as rustc times it, with those inside", "time");
    for pass in profile.passes.iter().filter(|pass| pass.seconds >= 0.01) {
        println!("{:>7.2} s  {}", pass.seconds, pass.name);
    }

    println!(
        "\n{:>6} {:>8} {:>10} {:>10}  macro",
        "uses", "lines", "bytes", "per use"
    );
    for one in &profile.macros {
        println!(
            "{:>6} {:>8} {:>10} {:>10.0}  {}",
            one.uses,
            one.lines,
            one.bytes,
            one.bytes / one.uses,
            one.name
        );
    }
    if let Some(path) = &options.json {
        fs::write(path, to_json(&conditions, &values, &profile.parts()))
            .map_err(|error| at(path, error))?;
    }
    Ok(())
}

fn ir_report(options: &ReportOptions) -> Step {
    let root = root();
    let manifest = lock(&root, options.consumer)?;
    let file = emit_ir(options.consumer, &manifest, &root.join(IR_SCRATCH))?;
    let (lines, functions) = count_ir(&file)?;
    let text = BufReader::new(File::open(&file).map_err(|error| at(&file, error))?);
    let name = options.consumer.package().replace('-', "_");
    let groups = ir::groups(text, &name, "graphql_turbo").map_err(|error| at(&file, error))?;

    let percent = |part: u64| part as f64 / lines * 100.0;
    println!("{} lines, {} functions", show(IR_LINES, lines), functions);
    for (origin, title) in [
        (
            ir::Origin::Consumer,
            "the consumer, with what the macros made",
        ),
        (
            ir::Origin::Library,
            "this library, copied into the consumer",
        ),
        (
            ir::Origin::Elsewhere,
            "other crates, copied into the consumer",
        ),
    ] {
        let groups: Vec<_> = groups
            .iter()
            .filter(|group| group.origin == origin)
            .collect();
        let lines: u64 = groups.iter().map(|group| group.lines).sum();
        let copies: u64 = groups.iter().map(|group| group.copies).sum();
        println!(
            "\n{title}: {lines} lines ({:.1}%), {copies} functions\n{:>9} {:>6} {:>7}",
            percent(lines),
            "lines",
            "share",
            "copies"
        );
        for group in groups.iter().take(options.top) {
            println!(
                "{:>9} {:>5.1}% {:>7}  {}",
                group.lines,
                percent(group.lines),
                group.copies,
                group.name
            );
        }
    }
    Ok(())
}

/// Gives the consumer the versions the repository is tested with, and returns
/// its manifest.
fn lock(root: &Path, consumer: Consumer) -> Step<PathBuf> {
    let dir = root.join(consumer.dir());
    let manifest = dir.join("Cargo.toml");
    // Cargo removes from the copy what the consumer does not use, so `fetch`
    // cannot have `--locked`.
    let lock = dir.join("Cargo.lock");
    fs::copy(root.join("Cargo.lock"), &lock).map_err(|error| at(&lock, error))?;
    run(cargo("fetch", &manifest))?;
    Ok(manifest)
}

fn measure(consumer: Consumer, root: &Path, scratch: &Path, runs: u32) -> Step<(Values, Profile)> {
    let manifest = lock(root, consumer)?;
    let mut best: Values = Vec::new();
    for _ in 0..runs {
        clear(scratch)?;
        let mut build = cargo("build", &manifest);
        build
            .args(["--locked", "--timings", "--target-dir"])
            .arg(scratch)
            .args(consumer.features());
        run(build)?;
        let timings = scratch.join("cargo-timings/cargo-timing.html");
        let timings = fs::read_to_string(&timings).map_err(|error| at(&timings, error))?;
        let mut values =
            times(&timings).ok_or("Cargo's timings are not in the form this task knows")?;
        let rlib = scratch.join("debug/libcompile_schema.rlib");
        let rlib = fs::metadata(&rlib).map_err(|error| at(&rlib, error))?;
        values.push((RLIB, rlib.len() as f64));
        for (measure, value) in values {
            match best.iter_mut().find(|(known, _)| *known == measure) {
                Some((_, known)) => *known = known.min(value),
                None => best.push((measure, value)),
            }
        }
    }

    let (lines, functions) = count_ir(&emit_ir(consumer, &manifest, scratch)?)?;
    best.push((IR_LINES, lines));
    best.push((IR_FUNCTIONS, functions));

    let profile = profile(consumer, &manifest, scratch)?;
    best.extend(profile.values());

    best.sort_by_key(|(measure, _)| measures().position(|known| known == *measure));
    Ok((best, profile))
}

fn measures() -> impl Iterator<Item = Measure> {
    let stages = STAGES.iter().map(|(_, measure)| *measure);
    MEASURES.iter().copied().chain(stages)
}

impl Profile {
    fn values(&self) -> Values {
        let sum = |of: fn(&Macro) -> f64| self.macros.iter().map(of).sum();
        let mut values = vec![
            (MACRO_USES, sum(|one| one.uses)),
            (MACRO_BYTES, sum(|one| one.bytes)),
        ];
        values.extend(STAGES.iter().map(|(stage, measure)| {
            let activities = self.activities.iter();
            let of_stage = activities.filter(|one| one.stage == *stage);
            (*measure, of_stage.map(|one| one.seconds).sum())
        }));
        values
    }

    /// In the order of `PARTS`. What takes less than a millisecond is left out.
    fn parts(&self) -> [Part; 3] {
        const LEAST: f64 = 0.001;
        let activities = self.activities.iter();
        let passes = self.passes.iter();
        [
            activities
                .filter(|one| one.seconds >= LEAST)
                .map(|one| (one.name.clone(), one.seconds))
                .collect(),
            passes
                .filter(|one| one.seconds >= LEAST)
                .map(|one| (one.name.clone(), one.seconds))
                .collect(),
            self.macros
                .iter()
                .map(|one| (one.name.clone(), one.bytes))
                .collect(),
        ]
    }
}

/// Builds the consumer once more, with rustc profiling itself. The options for
/// that are unstable, and `rustc_wrapper` has this toolchain accept them.
fn profile(consumer: Consumer, manifest: &Path, scratch: &Path) -> Step<Profile> {
    clean_consumer(consumer, manifest, scratch)?;
    let dir = scratch.join("profile");
    clear(&dir)?;
    fs::create_dir_all(&dir).map_err(|error| at(&dir, error))?;

    let this = env::current_exe().map_err(|error| format!("the path of this task: {error}"))?;
    let mut build = cargo("rustc", manifest);
    build
        .args(["--locked", consumer.target(), "--target-dir"])
        .arg(scratch)
        .args(consumer.features())
        .args(["--", "-Ztime-passes", "-Ztime-passes-format=json"])
        .arg("-Zmacro-stats")
        .arg(format!("-Zself-profile={}", dir.display()))
        // Only the consumer is built through it, so nothing else changes.
        .env("RUSTC_WORKSPACE_WRAPPER", this)
        .env(WRAPPER, "1");
    let output = build
        .stderr(Stdio::piped())
        .output()
        .map_err(|error| format!("{build:?}: {error}"))?;
    let text = String::from_utf8_lossy(&output.stderr);
    if !output.status.success() {
        eprint!("{text}");
        return Err("Cargo failed".into());
    }

    let mut files = Vec::new();
    find("mm_profdata", &dir, &mut files)?;
    let [file] = &files[..] else {
        return Err(format!("rustc wrote {} profiles", files.len()));
    };
    let file = fs::read(file).map_err(|error| at(file, error))?;
    let profile = Profile {
        activities: profile::activities(&file)
            .ok_or("rustc's profile is not in the form this task knows")?,
        passes: profile::passes(&text),
        macros: profile::macros(&text),
    };
    // It is large, and nothing reads it again.
    clear(&dir)?;
    Ok(profile)
}

/// Set where Cargo runs this program in place of rustc.
const WRAPPER: &str = "XTASK_WRAPS_RUSTC";
/// The file that the instructions of that rustc are written to, if they are counted.
const COUNTS: &str = "XTASK_COUNTS_RUSTC";

/// Runs the rustc that Cargo names, with the unstable options of a nightly one.
/// `None` when Cargo did not start this program for that.
pub fn rustc_wrapper() -> Option<ExitCode> {
    if let Some(wrapped) = features::rustc_wrapper() {
        return Some(wrapped);
    }
    env::var_os(WRAPPER)?;
    let args = env::args_os().skip(1);
    let mut command: Vec<_> = Vec::new();
    // Cargo also asks rustc for its version, and names no crate then.
    if let Some(file) = env::var_os(COUNTS)
        && env::args_os().any(|arg| arg == "--crate-name")
    {
        command = shapes::counter(Path::new(&file));
    }
    command.extend(args);
    let mut rustc = Command::new(command.first()?);
    let status = rustc
        .args(&command[1..])
        .env("RUSTC_BOOTSTRAP", "1")
        .status();
    Some(match status {
        Ok(status) if status.success() => ExitCode::SUCCESS,
        Ok(_) => ExitCode::FAILURE,
        Err(error) => {
            eprintln!("compile-bench: {rustc:?}: {error}");
            ExitCode::FAILURE
        }
    })
}

/// A folder that was used before may hold the consumer built against other
/// dependencies, under another file name.
fn clean_consumer(consumer: Consumer, manifest: &Path, scratch: &Path) -> Step {
    let mut clean = cargo("clean", manifest);
    clean
        .args(["--locked", "--package", consumer.package(), "--target-dir"])
        .arg(scratch);
    run(clean)
}

/// Builds the consumer once more, for its LLVM IR. One codegen unit makes one
/// file, and the IR is taken as rustc hands it to LLVM.
fn emit_ir(consumer: Consumer, manifest: &Path, scratch: &Path) -> Step<PathBuf> {
    clean_consumer(consumer, manifest, scratch)?;
    let mut stale = Vec::new();
    if scratch.exists() {
        find("ll", scratch, &mut stale)?;
    }
    for file in stale {
        fs::remove_file(&file).map_err(|error| at(&file, error))?;
    }

    let mut emit = cargo("rustc", manifest);
    emit.args(["--locked", consumer.target(), "--target-dir"])
        .arg(scratch)
        .args(consumer.features())
        .args(["--", "--emit=llvm-ir", "-Ccodegen-units=1"])
        .arg("-Cno-prepopulate-passes");
    run(emit)?;
    let mut files = Vec::new();
    find("ll", scratch, &mut files)?;
    match (files.pop(), files.len()) {
        (Some(file), 0) => Ok(file),
        (None, _) => Err("rustc wrote no LLVM IR".into()),
        (Some(_), others) => Err(format!("found {} files of LLVM IR", others + 1)),
    }
}

/// Cargo, as it is on a CI runner and whatever the caller's shell sets.
fn cargo(command: &str, manifest: &Path) -> Command {
    let mut cargo = Command::new(env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
    cargo.arg(command).arg("--manifest-path").arg(manifest);
    for name in [
        "RUSTFLAGS",
        "CARGO_ENCODED_RUSTFLAGS",
        "CARGO_BUILD_RUSTFLAGS",
        "CARGO_BUILD_TARGET",
        "CARGO_PROFILE_DEV_DEBUG",
    ] {
        cargo.env_remove(name);
    }
    cargo
        .env("CARGO_INCREMENTAL", "0")
        // Empty means none, also when a configuration file names one.
        .env("RUSTC_WRAPPER", "")
        .env("RUSTC_WORKSPACE_WRAPPER", "");
    cargo
}

fn run(mut command: Command) -> Step {
    let status = command
        .status()
        .map_err(|error| format!("{command:?}: {error}"))?;
    if status.success() {
        Ok(())
    } else {
        Err("Cargo failed".into())
    }
}

/// What the page that `--timings` writes says. It holds the data as JSON.
fn times(page: &str) -> Option<Values> {
    let (_, data) = page.split_once("const UNIT_DATA = ")?;
    let units = json::parse(data)?;
    let units = units.array()?;

    let mut first = f64::INFINITY;
    let mut last = 0.0_f64;
    let (mut own, mut other) = (0.0, 0.0);
    let mut consumer = None;
    for unit in units {
        let name = unit.get("name")?.string()?;
        let start = unit.get("start")?.number()?;
        let duration = unit.get("duration")?.number()?;
        first = first.min(start);
        last = last.max(start + duration);
        if name == CONSUMER {
            consumer = Some((unit, start, duration));
        } else if OWN.iter().any(|own| name.starts_with(own)) {
            own += duration;
        } else {
            other += duration;
        }
    }
    let (consumer, start, duration) = consumer?;
    let mut values = vec![
        (UNITS, units.len() as f64),
        // Not the time Cargo took, which includes waiting for another Cargo.
        (WALL, last - first),
        (START, start - first),
        (CONSUMER_TIME, duration),
        (OWN_TIME, own),
        (OTHER_TIME, other),
    ];
    for (name, measure) in [("frontend", FRONTEND), ("codegen", CODEGEN)] {
        if let Some(time) = section(consumer, name) {
            values.push((measure, time));
        }
    }
    Some(values)
}

/// The length of a section of a unit: `["codegen", { "start": 1, "end": 2 }]`.
fn section(unit: &Json, name: &str) -> Option<f64> {
    unit.get("sections")?.array()?.iter().find_map(|section| {
        let [title, span] = section.array()? else {
            return None;
        };
        let found = title.string()?.eq_ignore_ascii_case(name);
        found.then_some(span.get("end")?.number()? - span.get("start")?.number()?)
    })
}

fn find(extension: &str, dir: &Path, files: &mut Vec<PathBuf>) -> Step {
    for entry in fs::read_dir(dir).map_err(|error| at(dir, error))? {
        let entry = entry.map_err(|error| at(dir, error))?;
        let path = entry.path();
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            find(extension, &path, files)?;
        } else if path.extension().is_some_and(|found| found == extension) {
            files.push(path);
        }
    }
    Ok(())
}

/// The lines and the functions of a file of LLVM IR.
fn count_ir(path: &Path) -> Step<(f64, f64)> {
    let mut file = BufReader::new(File::open(path).map_err(|error| at(path, error))?);
    let (mut lines, mut functions) = (0_u32, 0_u32);
    let mut line = Vec::new();
    while file
        .read_until(b'\n', &mut line)
        .map_err(|error| at(path, error))?
        > 0
    {
        lines += 1;
        functions += u32::from(line.starts_with(b"define "));
        line.clear();
    }
    Ok((lines.into(), functions.into()))
}

fn clear(scratch: &Path) -> Step {
    match fs::remove_dir_all(scratch) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(at(scratch, error)),
        _ => Ok(()),
    }
}

fn conditions(consumer: Consumer) -> Step<Vec<(&'static str, String)>> {
    let output = Command::new("rustc")
        .arg("-vV")
        .output()
        .map_err(|error| format!("rustc: {error}"))?;
    let output = String::from_utf8_lossy(&output.stdout);
    let field = |name: &str| {
        output
            .lines()
            .find_map(|line| line.strip_prefix(name))
            .unwrap_or("unknown")
            .to_owned()
    };
    let bytes: usize = schema::files(schema::TYPES)
        .iter()
        .filter(|(file, _)| consumer.builds(file))
        .map(|(_, text)| text.len())
        .sum();
    Ok(vec![
        ("rustc", field("release: ")),
        ("host", field("host: ")),
        ("schema", format!("{bytes} bytes of source")),
    ])
}

/// How busy the machine is, where `uptime` says it.
fn load() -> Option<String> {
    let output = Command::new("uptime").output().ok()?;
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    let (_, load) = text.split_once("load average")?;
    Some(load.trim_start_matches(['s', ':', ' ']).trim().to_owned())
}

fn to_json(conditions: &[(&str, String)], values: &Values, parts: &[Part]) -> String {
    let conditions = conditions
        .iter()
        .map(|(name, value)| format!("  {}: {}", json::quote(name), json::quote(value)));
    let values = values
        .iter()
        .map(|((name, ..), value)| format!("  {}: {value}", json::quote(name)));
    let parts = PARTS.iter().zip(parts).map(|((name, ..), part)| {
        let entries: Vec<String> = part
            .iter()
            .map(|(name, value)| format!("    {}: {value}", json::quote(name)))
            .collect();
        format!("  {}: {{\n{}\n  }}", json::quote(name), entries.join(",\n"))
    });
    let lines: Vec<String> = conditions.chain(values).chain(parts).collect();
    format!("{{\n{}\n}}\n", lines.join(",\n"))
}

fn compare(before: &str, after: &str) -> Step {
    let read = |path: &str| {
        let text = fs::read_to_string(path).map_err(|error| format!("{path}: {error}"))?;
        json::parse(&text).ok_or_else(|| format!("{path} is not a file of `--json`"))
    };
    for line in differences(&read(before)?, &read(after)?) {
        println!("{line}");
    }
    Ok(())
}

/// How many lines `compare` prints of each of `PARTS`.
const CHANGES: usize = 25;

fn differences(before: &Json, after: &Json) -> Vec<String> {
    let mut lines = Vec::new();
    for name in CONDITIONS {
        let of = |file: &Json| {
            let value = file.get(name).and_then(Json::string).unwrap_or("unknown");
            value.to_owned()
        };
        let (before, after) = (of(before), of(after));
        if before != after {
            lines.push(format!("not comparable: {name} is {before}, then {after}"));
        }
    }
    lines.push(format!(
        "{:<28} {:>14} {:>14} {:>14} {:>8}",
        "", "before", "after", "change", ""
    ));
    let columns = |name: &str, measure: Measure, before, after| {
        Some(match (before, after) {
            (None, None) => return None,
            (Some(before), Some(after)) => {
                let change = after - before;
                let percent = if before == 0.0 {
                    String::new()
                } else {
                    format!("{:+.1}%", change / before * 100.0)
                };
                format!(
                    "{:<28} {:>14} {:>14} {:>14} {:>8}",
                    name,
                    show(measure, before),
                    show(measure, after),
                    format!(
                        "{}{}",
                        if change > 0.0 { "+" } else { "" },
                        show(measure, change)
                    ),
                    percent
                )
            }
            (before, after) => {
                let show = |value: Option<f64>| {
                    value.map_or_else(|| "-".to_owned(), |value| show(measure, value))
                };
                format!("{:<28} {:>14} {:>14}", name, show(before), show(after))
            }
        })
    };
    for measure in measures() {
        let of = |file: &Json| file.get(measure.0).and_then(Json::number);
        lines.extend(columns(measure.1, measure, of(before), of(after)));
    }
    for part in PARTS {
        // In a file from before there were parts, there is nothing to compare.
        let (Some(before), Some(after)) = (before.get(part.0), after.get(part.0)) else {
            continue;
        };
        let of = |file: &Json, name: &str| file.get(name).and_then(Json::number);
        let mut names: Vec<(&str, f64)> = Vec::new();
        for (name, _) in before.entries().iter().chain(after.entries()) {
            if !names.iter().any(|(known, _)| known == name) {
                let change = of(after, name).unwrap_or(0.0) - of(before, name).unwrap_or(0.0);
                names.push((name, change.abs()));
            }
        }
        names.sort_by(|a, b| b.1.total_cmp(&a.1));
        lines.push(format!("\n{}: the largest changes", part.1));
        for (name, _) in names.iter().take(CHANGES) {
            lines.extend(columns(name, part, of(before, name), of(after, name)));
        }
    }
    lines
}

fn show((_, _, is_time): Measure, value: f64) -> String {
    if is_time {
        return format!("{value:.2} s");
    }
    let digits = format!("{:.0}", value.abs());
    let mut out = String::from(if value < 0.0 { "-" } else { "" });
    for (place, digit) in digits.chars().enumerate() {
        if place > 0 && (digits.len() - place) % 3 == 0 {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

fn at(path: &Path, error: std::io::Error) -> String {
    format!("{}: {error}", path.display())
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = r#"<script>
const UNIT_DATA = [
  {"i": 0, "name": "syn", "start": 0.5, "duration": 2.0, "sections": null},
  {"i": 1, "name": "graphql-turbo-value", "start": 1.0, "duration": 1.5, "sections": null},
  {"i": 2, "name": "graphql-turbo", "start": 2.5, "duration": 3.0, "sections": null},
  {"i": 3, "name": "compile-schema", "start": 4.5, "duration": 6.0, "sections": [
    ["frontend", {"start": 0.0, "end": 4.0}],
    ["codegen", {"start": 4.0, "end": 6.0}]
  ]}
];
const CONCURRENCY_DATA = [];
"#;

    fn value(values: &Values, measure: Measure) -> Option<f64> {
        values
            .iter()
            .find_map(|(known, value)| (*known == measure).then_some(*value))
    }

    #[test]
    fn times_come_from_the_page() {
        let values = times(PAGE).unwrap();
        for (measure, expected) in [
            (UNITS, 4.0),
            (WALL, 10.0),
            (START, 4.0),
            (CONSUMER_TIME, 6.0),
            (FRONTEND, 4.0),
            (CODEGEN, 2.0),
            (OWN_TIME, 4.5),
            (OTHER_TIME, 2.0),
        ] {
            assert_eq!(value(&values, measure), Some(expected), "{}", measure.0);
        }
        assert_eq!(times("<script></script>"), None);
        assert_eq!(times("const UNIT_DATA = [];"), None);
    }

    #[test]
    fn options_are_read() {
        assert_eq!(
            options(&["--server", "--runs", "3", "--keep", "--json", "a.json"]),
            Some(Options {
                consumer: Consumer::Server,
                runs: 3,
                keep: true,
                json: Some("a.json".into())
            })
        );
        for wrong in [&["--runs"][..], &["--runs", "0"], &["--json"], &["other"]] {
            assert_eq!(options(wrong), None, "{wrong:?}");
        }
        assert_eq!(
            report_options(&["--top", "3"], 40),
            Some(ReportOptions {
                consumer: Consumer::Schema,
                top: 3,
                json: None
            })
        );
        for wrong in [&["--top"][..], &["--top", "many"], &["--runs", "2"]] {
            assert_eq!(report_options(wrong, 40), None, "{wrong:?}");
        }
    }

    #[test]
    fn two_runs_are_compared() {
        let run = |rustc: &str, lines, wall| {
            let text = to_json(
                &[("rustc", rustc.to_owned())],
                &vec![(IR_LINES, lines), (WALL, wall)],
                &[
                    vec![("typeck_root".to_owned(), wall)],
                    Vec::new(),
                    Vec::new(),
                ],
            );
            json::parse(&text).unwrap()
        };
        let before = run("1.97.1", 2_000_000.0, 10.0);
        let lines = differences(&before, &run("1.97.1", 1_500_000.0, 12.5));
        let words = |line: &str| line.split_whitespace().collect::<Vec<_>>().join(" ");
        assert_eq!(
            lines[1..]
                .iter()
                .map(|line| words(line))
                .collect::<Vec<_>>(),
            [
                "consumer: lines of LLVM IR 2,000,000 1,500,000 -500,000 -25.0%",
                "wall time 10.00 s 12.50 s +2.50 s +25.0%",
                "activity of rustc: the largest changes",
                "typeck_root 10.00 s 12.50 s +2.50 s +25.0%",
                "pass of rustc, with those inside: the largest changes",
                "macro, bytes it expands to: the largest changes",
            ]
        );
        let lines = differences(&before, &run("1.98.0", 1.0, 1.0));
        assert_eq!(lines[0], "not comparable: rustc is 1.97.1, then 1.98.0");
    }
}
