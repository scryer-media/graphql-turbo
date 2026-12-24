#![forbid(unsafe_code)]

use std::{path::PathBuf, process::ExitCode};

use graphql_turbo_generator::{Error, Options, Report};

const USAGE: &str = "\
Generates the output of graphql-turbo's macros into `graphql_generated`.

Usage: graphql-turbo-generator [OPTIONS] [PATH]...

Arguments:
  [PATH]...  Folders and files of the crate to read [default: src]

Options:
      --manifest-dir <DIR>  The folder with the crate's Cargo.toml; repeat it
                            for more crates [default: .]
      --crate-path <PATH>   The path of graphql-turbo in the crate, if the
                            dependency is renamed [default: ::graphql_turbo]
      --check               Write nothing, and fail if the source changed since
                            the files were generated
      --verify              Write nothing, and fail if generating would change
                            any file
  -h, --help                Print this help
  -V, --version             Print the version
";

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Generate,
    Check,
    Verify,
}

struct Arguments {
    mode: Mode,
    crates: Vec<Options>,
}

fn arguments() -> Result<Option<Arguments>, String> {
    let mut mode = Mode::Generate;
    let mut dirs = Vec::new();
    let mut roots = Vec::new();
    let mut crate_path = None;
    let mut arguments = std::env::args_os().skip(1);
    while let Some(argument) = arguments.next() {
        let mut value = |name: &str| {
            arguments
                .next()
                .ok_or_else(|| format!("{name} needs a value"))
        };
        match argument.to_str() {
            Some("-h" | "--help") => {
                print!("{USAGE}");
                return Ok(None);
            }
            Some("-V" | "--version") => {
                println!("graphql-turbo-generator {}", env!("CARGO_PKG_VERSION"));
                return Ok(None);
            }
            Some("--check") => mode = Mode::Check,
            Some("--verify") => mode = Mode::Verify,
            Some("--manifest-dir") => dirs.push(PathBuf::from(value("--manifest-dir")?)),
            Some("--crate-path") => {
                crate_path = Some(
                    value("--crate-path")?
                        .into_string()
                        .map_err(|_| "--crate-path is not valid UTF-8".to_owned())?,
                );
            }
            Some(option) if option.starts_with('-') => {
                return Err(format!("unknown option {option}\n\n{USAGE}"));
            }
            _ => roots.push(PathBuf::from(argument)),
        }
    }
    if dirs.is_empty() {
        dirs.push(PathBuf::from("."));
    }
    let crates = dirs
        .into_iter()
        .map(|dir| {
            let mut options = Options::new(dir);
            if !roots.is_empty() {
                options.roots.clone_from(&roots);
            }
            if let Some(crate_path) = &crate_path {
                options.crate_path.clone_from(crate_path);
            }
            options
        })
        .collect();
    Ok(Some(Arguments { mode, crates }))
}

#[cfg(feature = "generate")]
fn run(mode: Mode, options: &Options) -> Result<Report, Error> {
    match mode {
        Mode::Generate => graphql_turbo_generator::generate(options),
        Mode::Check => graphql_turbo_generator::check(options),
        Mode::Verify => graphql_turbo_generator::verify(options),
    }
}

#[cfg(not(feature = "generate"))]
fn run(_: Mode, options: &Options) -> Result<Report, Error> {
    graphql_turbo_generator::check(options)
}

fn main() -> ExitCode {
    let arguments = match arguments() {
        Ok(Some(arguments)) => arguments,
        Ok(None) => return ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("error: {message}");
            return ExitCode::from(2);
        }
    };
    if arguments.mode != Mode::Check && cfg!(not(feature = "generate")) {
        eprintln!("error: this build of the tool can only --check");
        return ExitCode::from(2);
    }

    let mut is_current = true;
    for options in &arguments.crates {
        let dir = options.crate_dir.display();
        let report = match run(arguments.mode, options) {
            Ok(report) => report,
            Err(err) => {
                eprintln!("error: {dir}: {err}");
                return ExitCode::FAILURE;
            }
        };
        for warning in &report.warnings {
            eprintln!(
                "warning: {dir}: {}:{}: {}",
                warning.path.display(),
                warning.line,
                warning.message
            );
        }
        let (changed, removed) = match arguments.mode {
            Mode::Generate => ("wrote", "removed"),
            Mode::Check | Mode::Verify => ("out of date:", "not needed any more:"),
        };
        for path in &report.changed {
            println!("{dir}: {changed} {}", path.display());
        }
        for path in &report.removed {
            println!("{dir}: {removed} {}", path.display());
        }
        println!("{dir}: {} items", report.items);
        is_current &= arguments.mode == Mode::Generate || report.is_up_to_date();
    }
    if is_current {
        ExitCode::SUCCESS
    } else {
        eprintln!("error: run `graphql-turbo-generator` and commit the result");
        ExitCode::FAILURE
    }
}
