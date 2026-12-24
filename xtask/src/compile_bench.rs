//! `cargo xtask compile-bench`: what a crate with a large schema costs to build
//! with this library.

mod ir;
mod json;
mod schema;

use std::{
    env,
    fs::{self, File},
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    process::{Command, ExitCode},
};

use json::Json;

const USAGE: &str = "\
cargo xtask compile-bench [--runs <n>] [--keep] [--json <file>]
    Builds benches/compile-schema and everything it depends on from nothing, in
    the debug profile, and prints what that cost.
    --runs <n>     builds n times and prints the best of each measure
    --keep         leaves the build in target/compile-bench
    --json <file>  also writes the measures to a file, for `compare`

cargo xtask compile-bench compare <before.json> <after.json>
    Prints how two runs differ.

cargo xtask compile-bench ir-report [--top <n>]
    Prints what the LLVM IR of the consumer is made of: how many lines come from
    each function of the source, over all of its copies, and how many of those
    there are. The first 40 are printed of the consumer, of this library and of
    all other crates. The build stays in target/compile-ir, so the next report
    builds only what changed.

cargo xtask compile-bench generate
    Writes the sources of benches/compile-schema.

The sizes do not depend on what else the machine is doing. The times do.";

const CONSUMER: &str = "compile-schema";
const CONSUMER_DIR: &str = "benches/compile-schema";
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

/// In the order of the table.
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
];

/// What two runs have to share for their numbers to be comparable.
const CONDITIONS: &[&str] = &["rustc", "host", "schema"];

type Step<T = ()> = Result<T, String>;
type Values = Vec<(Measure, f64)>;

pub fn compile_bench(args: impl Iterator<Item = String>) -> ExitCode {
    let args: Vec<String> = args.collect();
    if args.iter().any(|arg| arg == "-h" || arg == "--help") {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let result = match args[..] {
        ["generate"] => generate(),
        ["ir-report"] => ir_report(40),
        ["ir-report", "--top", top] => match top.parse() {
            Ok(top) => ir_report(top),
            Err(_) => Err(format!("'{top}' is not a number")),
        },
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
    runs: u32,
    keep: bool,
    json: Option<PathBuf>,
}

fn options(args: &[&str]) -> Option<Options> {
    let mut options = Options {
        runs: 1,
        keep: false,
        json: None,
    };
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match *arg {
            "--runs" => options.runs = args.next()?.parse().ok().filter(|runs| *runs > 0)?,
            "--keep" => options.keep = true,
            "--json" => options.json = Some(PathBuf::from(args.next()?)),
            _ => return None,
        }
    }
    Some(options)
}

/// Whether the consumer compiles, for `cargo xtask ci`.
pub fn check() -> bool {
    let root = root();
    let result = lock(&root).and_then(|manifest| {
        let mut check = cargo("check", &manifest);
        check
            .args(["--locked", "--target-dir"])
            .arg(root.join(IR_SCRATCH));
        run(check)
    });
    if let Err(problem) = &result {
        eprintln!("compile-bench: {problem}");
    }
    result.is_ok()
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask sits one level under the repository root")
        .to_path_buf()
}

fn generate() -> Step {
    let src = root().join(CONSUMER_DIR).join("src");
    fs::create_dir_all(&src).map_err(|error| at(&src, error))?;
    for (name, text) in schema::files() {
        let path = src.join(name);
        fs::write(&path, text).map_err(|error| at(&path, error))?;
    }
    Ok(())
}

fn bench(options: &Options) -> Step {
    let root = root();
    let scratch = root.join(SCRATCH);
    let conditions = conditions()?;
    let result = measure(&root, &scratch, options.runs);
    if options.keep {
        println!("compile-bench: the build is in {SCRATCH}");
    } else {
        clear(&scratch)?;
    }
    let values = result?;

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
        fs::write(path, to_json(&conditions, &values)).map_err(|error| at(path, error))?;
    }
    Ok(())
}

fn ir_report(top: usize) -> Step {
    let root = root();
    let manifest = lock(&root)?;
    let file = emit_ir(&manifest, &root.join(IR_SCRATCH))?;
    let (lines, functions) = count_ir(&file)?;
    let text = BufReader::new(File::open(&file).map_err(|error| at(&file, error))?);
    let groups =
        ir::groups(text, "compile_schema", "graphql_turbo").map_err(|error| at(&file, error))?;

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
        for group in groups.iter().take(top) {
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
fn lock(root: &Path) -> Step<PathBuf> {
    let manifest = root.join(CONSUMER_DIR).join("Cargo.toml");
    // Cargo removes from the copy what the consumer does not use, so `fetch`
    // cannot have `--locked`.
    let lock = root.join(CONSUMER_DIR).join("Cargo.lock");
    fs::copy(root.join("Cargo.lock"), &lock).map_err(|error| at(&lock, error))?;
    run(cargo("fetch", &manifest))?;
    Ok(manifest)
}

fn measure(root: &Path, scratch: &Path, runs: u32) -> Step<Values> {
    let manifest = lock(root)?;
    let mut best: Values = Vec::new();
    for _ in 0..runs {
        clear(scratch)?;
        let mut build = cargo("build", &manifest);
        build
            .args(["--locked", "--timings", "--target-dir"])
            .arg(scratch);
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

    let (lines, functions) = count_ir(&emit_ir(&manifest, scratch)?)?;
    best.push((IR_LINES, lines));
    best.push((IR_FUNCTIONS, functions));

    best.sort_by_key(|(measure, _)| MEASURES.iter().position(|known| known == measure));
    Ok(best)
}

/// Builds the consumer once more, for its LLVM IR. One codegen unit makes one
/// file, and the IR is taken as rustc hands it to LLVM.
fn emit_ir(manifest: &Path, scratch: &Path) -> Step<PathBuf> {
    // A folder that was used before may hold the consumer built against other
    // dependencies, under another file name.
    let mut clean = cargo("clean", manifest);
    clean
        .args(["--locked", "--package", "compile-schema", "--target-dir"])
        .arg(scratch);
    run(clean)?;
    let mut stale = Vec::new();
    if scratch.exists() {
        find_ir(scratch, &mut stale)?;
    }
    for file in stale {
        fs::remove_file(&file).map_err(|error| at(&file, error))?;
    }

    let mut emit = cargo("rustc", manifest);
    emit.args(["--locked", "--lib", "--target-dir"])
        .arg(scratch)
        .args(["--", "--emit=llvm-ir", "-Ccodegen-units=1"])
        .arg("-Cno-prepopulate-passes");
    run(emit)?;
    let mut files = Vec::new();
    find_ir(scratch, &mut files)?;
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

fn find_ir(dir: &Path, files: &mut Vec<PathBuf>) -> Step {
    for entry in fs::read_dir(dir).map_err(|error| at(dir, error))? {
        let entry = entry.map_err(|error| at(dir, error))?;
        let path = entry.path();
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            find_ir(&path, files)?;
        } else if path.extension().is_some_and(|extension| extension == "ll") {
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

fn conditions() -> Step<Vec<(&'static str, String)>> {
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
    let bytes: usize = schema::files().iter().map(|(_, text)| text.len()).sum();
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

fn to_json(conditions: &[(&str, String)], values: &Values) -> String {
    let conditions = conditions
        .iter()
        .map(|(name, value)| format!("  {}: {}", json::quote(name), json::quote(value)));
    let values = values
        .iter()
        .map(|((name, ..), value)| format!("  {}: {value}", json::quote(name)));
    let lines: Vec<String> = conditions.chain(values).collect();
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
    for measure in MEASURES {
        let of = |file: &Json| file.get(measure.0).and_then(Json::number);
        let line = match (of(before), of(after)) {
            (None, None) => continue,
            (Some(before), Some(after)) => {
                let change = after - before;
                let percent = if before == 0.0 {
                    String::new()
                } else {
                    format!("{:+.1}%", change / before * 100.0)
                };
                format!(
                    "{:<28} {:>14} {:>14} {:>14} {:>8}",
                    measure.1,
                    show(*measure, before),
                    show(*measure, after),
                    format!(
                        "{}{}",
                        if change > 0.0 { "+" } else { "" },
                        show(*measure, change)
                    ),
                    percent
                )
            }
            (before, after) => {
                let show = |value: Option<f64>| {
                    value.map_or_else(|| "-".to_owned(), |value| show(*measure, value))
                };
                format!("{:<28} {:>14} {:>14}", measure.1, show(before), show(after))
            }
        };
        lines.push(line);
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
            options(&["--runs", "3", "--keep", "--json", "a.json"]),
            Some(Options {
                runs: 3,
                keep: true,
                json: Some("a.json".into())
            })
        );
        for wrong in [&["--runs"][..], &["--runs", "0"], &["--json"], &["other"]] {
            assert_eq!(options(wrong), None, "{wrong:?}");
        }
    }

    #[test]
    fn two_runs_are_compared() {
        let run = |rustc: &str, lines, wall| {
            let text = to_json(
                &[("rustc", rustc.to_owned())],
                &vec![(IR_LINES, lines), (WALL, wall)],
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
            ]
        );
        let lines = differences(&before, &run("1.98.0", 1.0, 1.0));
        assert_eq!(lines[0], "not comparable: rustc is 1.97.1, then 1.98.0");
    }
}
