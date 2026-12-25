// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What each feature of the library adds to a build of it, in instructions.

use std::{
    env, fs,
    path::Path,
    process::{self, Command, ExitCode},
};

use super::{SCRATCH, Step, at, cargo, clear, root, run};

/// Set where Cargo runs this program in place of rustc, to the folder for what
/// each run took.
pub(super) const COUNTS: &str = "XTASK_COUNTS_EACH_RUSTC";
/// Prints what a program took, the instructions among it.
const TIME: &str = "/usr/bin/time";

pub fn report(names: &[&str]) -> Step {
    let root = root();
    let manifest = root.join("Cargo.toml");
    let text = fs::read_to_string(&manifest).map_err(|error| at(&manifest, error))?;
    let known = features(&text);
    if let Some(name) = names.iter().find(|name| !known.contains(*name)) {
        return Err(format!("there is no feature `{name}`"));
    }
    let is_asked = |name: &str| names.is_empty() || names.contains(&name);

    let result = (|| {
        let default = count(&root, &[])?;
        println!("{:<18} {:>8}", "feature", "adds");
        let show = |name: &str, count: f64| println!("{name:<18} {count:>6.1} G");
        if is_asked("resolvers") || is_asked("serde_json") {
            let none = count(&root, &["--no-default-features"])?;
            let json = count(
                &root,
                &["--no-default-features", "--features", "serde_json"],
            )?;
            show("(none)", none);
            show("serde_json", json - none);
            show("resolvers", default - json);
        }
        show("(default)", default);
        for name in known {
            if is_asked(name) && !["default", "resolvers", "serde_json"].contains(&name) {
                show(name, count(&root, &["--features", name])? - default);
            }
        }
        Ok(())
    })();
    clear(&root.join(SCRATCH))?;
    result
}

/// The names in the table `[features]` of a manifest.
pub(super) fn features(manifest: &str) -> Vec<&str> {
    manifest
        .lines()
        .skip_while(|line| *line != "[features]")
        .skip(1)
        .take_while(|line| !line.starts_with('['))
        .filter(|line| !line.starts_with('#'))
        .filter_map(|line| Some(line.split_once(" = [")?.0))
        .collect()
}

/// The instructions of all runs of rustc for a build from nothing, in billions.
fn count(root: &Path, args: &[&str]) -> Step<f64> {
    let scratch = root.join(SCRATCH);
    let counts = scratch.join("counts");
    clear(&scratch)?;
    fs::create_dir_all(&counts).map_err(|error| at(&counts, error))?;

    let this = env::current_exe().map_err(|error| format!("the path of this task: {error}"))?;
    let mut build = cargo("build", &root.join("Cargo.toml"));
    build
        .args(["--quiet", "--locked", "--package", "graphql-turbo"])
        .args(args)
        .arg("--target-dir")
        .arg(scratch.join("build"))
        .env("RUSTC_WRAPPER", this)
        .env(COUNTS, &counts);
    run(build)?;

    let mut sum = 0;
    for file in fs::read_dir(&counts).map_err(|error| at(&counts, error))? {
        let path = file.map_err(|error| at(&counts, error))?.path();
        let text = fs::read_to_string(&path).map_err(|error| at(&path, error))?;
        sum += instructions(&text).ok_or("/usr/bin/time does not count instructions here")?;
    }
    Ok(sum as f64 / 1e9)
}

pub(super) fn instructions(text: &str) -> Option<u64> {
    let mut lines = text.lines();
    lines.find_map(|line| {
        line.trim()
            .strip_suffix(" instructions retired")?
            .trim()
            .parse()
            .ok()
    })
}

/// Runs the rustc that Cargo names, and writes down what it took.
pub fn rustc_wrapper() -> Option<ExitCode> {
    let counts = env::var_os(COUNTS)?;
    let file = Path::new(&counts).join(process::id().to_string());
    let mut time = Command::new(TIME);
    time.args(["-l", "-o"])
        .arg(file)
        .args(env::args_os().skip(1));
    Some(match time.status() {
        Ok(status) if status.success() => ExitCode::SUCCESS,
        Ok(_) => ExitCode::FAILURE,
        Err(error) => {
            eprintln!("compile-bench: {time:?}: {error}");
            ExitCode::FAILURE
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_features_of_a_manifest() {
        let manifest = "[package]\na = [1]\n[features]\n# b = [\nb = [\n  \"c\",\n]\nd = []\n\n[lib]\ne = []\n";
        assert_eq!(features(manifest), ["b", "d"]);
    }

    #[test]
    fn what_time_prints() {
        let text =
            "  0.5 real\n   12  voluntary context switches\n   34567  instructions retired\n";
        assert_eq!(instructions(text), Some(34567));
        assert_eq!(instructions("0.5 real"), None);
    }
}
