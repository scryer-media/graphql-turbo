//! `cargo xtask release`: the steps of a release. `.github/workflows/release.yml`
//! runs them through this task, and is what publishes to crates.io; the first
//! upload of a crate, which crates.io does not take from a workflow, is made
//! with the same steps on the maintainer's machine.

use std::{
    env, fs,
    path::Path,
    process::{Command, ExitCode, Stdio},
};

/// A crate that this repository publishes.
struct Package {
    name: &'static str,
    /// Where its manifest is.
    dir: &'static str,
    /// Whether it has a version of its own. The others all have the version of
    /// the release. One with its own is uploaded when that version is new.
    own_version: bool,
    /// Whether `cargo semver-checks` can compare it with the last release. It
    /// cannot read a crate of procedural macros, nor one without a library.
    api: bool,
}

const fn package(name: &'static str, dir: &'static str) -> Package {
    Package {
        name,
        dir,
        own_version: false,
        api: true,
    }
}

/// Every crate that a release publishes, in the order they are uploaded: a
/// crate comes after those it depends on. This is the only list of them.
const PACKAGES: &[Package] = &[
    package("graphql-turbo-value", "value"),
    package("graphql-turbo-parser", "parser"),
    package("graphql-turbo-pregenerated-core", "pregenerated/core"),
    package("graphql-turbo-generator", "codegen"),
    Package {
        api: false,
        ..package("graphql-turbo-derive", "derive")
    },
    Package {
        api: false,
        ..package("graphql-turbo-pregenerated", "pregenerated")
    },
    package(ROOT, "."),
    package("graphql-turbo-axum", "integrations/axum"),
    package("graphql-turbo-actix-web", "integrations/actix-web"),
    Package {
        own_version: true,
        ..package("graphql-turbo-extras", "extras")
    },
    Package {
        api: false,
        ..package("graphql-turbo-codegen", "codegen/cli")
    },
];

/// The crate whose version is the version of the release.
const ROOT: &str = "graphql-turbo";

const CHANGELOG: &str = "CHANGELOG.md";
const USER_AGENT: &str = "graphql-turbo release (https://github.com/scryer-media/graphql-turbo)";

const USAGE: &str = "\
cargo xtask release <step>...

  version  prints the version that the manifests have
  check    the manifests agree on the version, the crates are listed in an order
           they can be uploaded in, and CHANGELOG.md has a dated section for it
  api      every crate has been uploaded before, and none changed its public API
           by more than its version says, for which cargo-semver-checks has to be
           installed
  package  packages and builds every crate without uploading anything
  publish  runs `check`, then uploads to crates.io what is not there yet
  notes    prints the section of CHANGELOG.md for the version
  tag      on a clean, signed commit of main, runs `check` and `package`, then
           creates the signed tag and pushes it, which starts the release

The steps run in the order given and stop at the first that fails.";

pub fn release(args: impl Iterator<Item = String>) -> ExitCode {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask sits one level under the repository root");
    env::set_current_dir(root).expect("enter the repository root");
    let steps: Vec<String> = args.collect();
    if steps.is_empty() {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    }
    if steps.iter().any(|step| step == "-h" || step == "--help") {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    for step in &steps {
        let result = match step.as_str() {
            "version" => version().map(|version| println!("{version}")),
            "check" => check(),
            "api" => api(),
            "package" => package_all(),
            "publish" => publish(),
            "notes" => notes(),
            "tag" => tag(),
            other => {
                eprintln!("release: unknown step '{other}'\n\n{USAGE}");
                return ExitCode::from(2);
            }
        };
        if let Err(problem) = result {
            eprintln!("release: {step}: {problem}");
            return ExitCode::FAILURE;
        }
    }
    ExitCode::SUCCESS
}

type Step<T = ()> = Result<T, String>;

fn version() -> Step<String> {
    let manifest = read("Cargo.toml")?;
    package_version(&manifest)
        .map(str::to_owned)
        .ok_or_else(|| "Cargo.toml has no version".into())
}

fn check() -> Step {
    let version = version()?;
    let mut manifests = Vec::new();
    for package in PACKAGES {
        let manifest = read(&format!("{}/Cargo.toml", package.dir))?;
        manifests.push((package, manifest));
    }
    let workspace = read("Cargo.toml")?;
    let mut problems = version_problems(&manifests, &workspace, &version);
    problems.extend(order_problems(&manifests));
    for member in members(&workspace) {
        let manifest = read(&format!("{member}/Cargo.toml"))?;
        let listed = PACKAGES.iter().any(|package| package.dir == member);
        if !listed && !manifest.lines().any(|line| line == "publish = false") {
            problems.push(format!(
                "{member} is neither in the list of crates to publish nor `publish = false`"
            ));
        }
    }
    match section(&read(CHANGELOG)?, &version) {
        None => problems.push(format!("{CHANGELOG} has no '## {version}' section")),
        Some((heading, _)) if !is_dated(heading) => problems.push(format!(
            "{CHANGELOG} gives no date for {version}: '{heading}'"
        )),
        Some((_, notes)) if notes.is_empty() => {
            problems.push(format!("{CHANGELOG} says nothing about {version}"));
        }
        Some(_) => {}
    }
    if problems.is_empty() {
        println!("release: {version} is ready to be checked further");
        Ok(())
    } else {
        Err(problems.join("\nrelease: check: "))
    }
}

fn api() -> Step {
    for package in PACKAGES {
        let name = package.name;
        let version = version_of(package)?;
        match upload(name, &version)? {
            Upload::Never => {
                return Err(format!(
                    "{name} is not on crates.io; its first upload is made by hand, see AGENTS.md"
                ));
            }
            Upload::Done => println!("release: {name} {version} is already on crates.io"),
            Upload::Earlier if package.api => cargo(&["semver-checks", "-p", name])?,
            Upload::Earlier => println!("release: the API of {name} cannot be compared"),
        }
    }
    Ok(())
}

fn package_all() -> Step {
    // In one command: each is built against the others as they are here, not as
    // they are on crates.io.
    let mut args = vec!["publish", "--locked", "--dry-run"];
    for package in PACKAGES {
        args.extend(["-p", package.name]);
    }
    cargo(&args)
}

fn publish() -> Step {
    check()?;
    for package in PACKAGES {
        let name = package.name;
        let version = version_of(package)?;
        // A release that stopped halfway is taken up where it stopped.
        if let Upload::Done = upload(name, &version)? {
            println!("release: {name} {version} is already on crates.io");
            continue;
        }
        // Cargo waits until the next crate can depend on this one. `package`
        // has built them all.
        cargo(&["publish", "--locked", "--no-verify", "-p", name])?;
    }
    Ok(())
}

fn notes() -> Step {
    let version = version()?;
    let changelog = read(CHANGELOG)?;
    let (_, notes) = section(&changelog, &version)
        .ok_or_else(|| format!("{CHANGELOG} has no '## {version}' section"))?;
    println!("{notes}");
    Ok(())
}

fn tag() -> Step {
    let branch = capture("git", &["branch", "--show-current"])?;
    if branch != "main" {
        return Err(format!("on '{branch}'; a release is made from main"));
    }
    let changes = capture("git", &["status", "--porcelain"])?;
    if !changes.is_empty() {
        return Err(format!("there are uncommitted changes:\n{changes}"));
    }
    run("git", &["verify-commit", "HEAD"]).map_err(|_| "HEAD is not signed")?;
    check()?;
    package_all()?;

    let version = version()?;
    let tag = format!("v{version}");
    if capture("git", &["tag", "--list", &tag])?.is_empty() {
        let message = format!("graphql-turbo {version}");
        run("git", &["tag", "-s", &tag, "-m", &message])?;
    } else {
        // Left by a run that could not push it.
        let tagged = capture("git", &["rev-parse", &format!("{tag}^{{commit}}")])?;
        if tagged != capture("git", &["rev-parse", "HEAD"])? {
            return Err(format!("{tag} exists and is at another commit"));
        }
        run("git", &["verify-tag", &tag]).map_err(|_| format!("{tag} is not signed"))?;
    }
    run("git", &["push", "origin", &format!("refs/tags/{tag}")])
}

/// The version of a crate's manifest.
fn version_of(package: &Package) -> Step<String> {
    let path = format!("{}/Cargo.toml", package.dir);
    let manifest = read(&path)?;
    package_version(&manifest)
        .map(str::to_owned)
        .ok_or_else(|| format!("{path} has no version"))
}

fn package_version(manifest: &str) -> Option<&str> {
    table(manifest, "[package]").find_map(|line| quoted(line.strip_prefix("version = ")?))
}

/// Crates that do not have the version of the release, and those that the
/// workspace asks for in another version than they have.
fn version_problems(
    manifests: &[(&Package, String)],
    workspace: &str,
    release: &str,
) -> Vec<String> {
    let mut problems = Vec::new();
    for (package, manifest) in manifests {
        let name = package.name;
        let version = package_version(manifest);
        let Some(version) = version else {
            problems.push(format!("the manifest of {name} has no version"));
            continue;
        };
        if !package.own_version && version != release {
            problems.push(format!("{name} is {version}, not {release}"));
        }
        let asked = table(workspace, "[workspace.dependencies]")
            .filter(|line| is_entry(line, name))
            .find_map(|line| quoted(line.split_once("version = ")?.1));
        if asked.is_some_and(|asked| asked != version) {
            problems.push(format!(
                "[workspace.dependencies] asks for another version of {name} than {version}"
            ));
        }
    }
    problems
}

/// Crates that are listed before one they depend on. A dependency of the tests
/// counts, since crates.io has to have it too, unless it has a path alone:
/// Cargo leaves that out of the package.
fn order_problems(manifests: &[(&Package, String)]) -> Vec<String> {
    let mut problems = Vec::new();
    for (index, (package, manifest)) in manifests.iter().enumerate() {
        for (later, _) in &manifests[index + 1..] {
            let mut in_dependencies = false;
            let depends = manifest.lines().any(|line| {
                if line.starts_with('[') {
                    let of_crate = !line.starts_with("[workspace.");
                    in_dependencies = of_crate && line.ends_with("dependencies]");
                    return of_crate && line.ends_with(&format!("dependencies.{}]", later.name));
                }
                let path_alone = line.contains("path = ") && !line.contains("version = ");
                in_dependencies && is_entry(line, later.name) && !path_alone
            });
            if depends {
                problems.push(format!(
                    "{} is listed before {}, which it depends on",
                    package.name, later.name
                ));
            }
        }
    }
    problems
}

/// The directories of the workspace's members.
fn members(workspace: &str) -> impl Iterator<Item = &str> {
    table(workspace, "[workspace]")
        .skip_while(|line| *line != "members = [")
        .skip(1)
        .take_while(|line| *line != "]")
        .filter_map(|line| quoted(line.trim()))
}

/// The lines of a table of a manifest.
fn table<'a>(manifest: &'a str, heading: &str) -> impl Iterator<Item = &'a str> {
    manifest
        .lines()
        .skip_while(move |line| *line != heading)
        .skip(1)
        .take_while(|line| !line.starts_with('['))
}

/// Whether a line of a table is about `name`, and not a longer name.
fn is_entry(line: &str, name: &str) -> bool {
    line.strip_prefix(name)
        .is_some_and(|rest| rest.starts_with([' ', '=', '.']))
}

/// The string that `text` starts with.
fn quoted(text: &str) -> Option<&str> {
    text.strip_prefix('"')?
        .split_once('"')
        .map(|(text, _)| text)
}

/// The heading of a version and what stands below it. Headings of releases are
/// `## 9.0.0 - 2027-01-31`. Those of graphql-turbo's own releases, which come
/// after them, have a single number sign.
fn section<'a>(changelog: &'a str, version: &str) -> Option<(&'a str, &'a str)> {
    let mut at = 0;
    let mut found = None;
    for line in changelog.split_inclusive('\n') {
        let heading = line.starts_with("## ") || line.starts_with("# ");
        if heading && let Some((title, start)) = found {
            return Some((title, changelog[start..at].trim()));
        }
        at += line.len();
        if heading && names_version(line, version) {
            found = Some((line.trim_end(), at));
        }
    }
    found.map(|(title, start)| (title, changelog[start..].trim()))
}

fn names_version(heading: &str, version: &str) -> bool {
    heading
        .strip_prefix("## ")
        .and_then(|title| title.split_whitespace().next())
        .is_some_and(|name| name.trim_matches(['[', ']']) == version)
}

fn is_dated(heading: &str) -> bool {
    heading.split_whitespace().any(|word| {
        word.len() == 10
            && word.bytes().enumerate().all(|(place, byte)| match place {
                4 | 7 => byte == b'-',
                _ => byte.is_ascii_digit(),
            })
    })
}

/// What crates.io has of a crate.
enum Upload {
    /// Nothing.
    Never,
    /// Other versions.
    Earlier,
    /// This version.
    Done,
}

fn upload(name: &str, version: &str) -> Step<Upload> {
    Ok(if on_crates_io(&format!("{name}/{version}"))? {
        Upload::Done
    } else if on_crates_io(name)? {
        Upload::Earlier
    } else {
        Upload::Never
    })
}

/// Any answer but yes and no is an error. It must not pass for a no.
fn on_crates_io(path: &str) -> Step<bool> {
    let url = format!("https://crates.io/api/v1/crates/{path}");
    let status = capture(
        "curl",
        &[
            "--silent",
            "--show-error",
            "--max-time",
            "30",
            "--retry",
            "3",
            "--output",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
            "--write-out",
            "%{http_code}",
            "--user-agent",
            USER_AGENT,
            &url,
        ],
    )?;
    match status.as_str() {
        "200" => Ok(true),
        "404" => Ok(false),
        other => Err(format!("crates.io answered {other} for {path}")),
    }
}

fn read(path: &str) -> Step<String> {
    fs::read_to_string(path).map_err(|error| format!("{path}: {error}"))
}

fn cargo(args: &[&str]) -> Step {
    let cargo = env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    println!("release: cargo {}", args.join(" "));
    run(&cargo, args)
}

fn run(program: &str, args: &[&str]) -> Step {
    let status = Command::new(program).args(args).status();
    if status.is_ok_and(|status| status.success()) {
        Ok(())
    } else {
        Err(format!("failed: {program} {}", args.join(" ")))
    }
}

/// What a program prints.
fn capture(program: &str, args: &[&str]) -> Step<String> {
    let output = Command::new(program)
        .args(args)
        .stderr(Stdio::inherit())
        .output()
        .map_err(|error| format!("{program}: {error}"))?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).trim_end().into())
    } else {
        Err(format!("failed: {program} {}", args.join(" ")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHANGES: &str = "\
# Changelog

## Fork

How it differs.

## 9.1.0

- Not dated

## 9.0.0 - 2027-01-31

### Fixed

- A bug

## 9.0.0-rc.1 - 2027-01-01

- First

# [8.0.0-rc.5] 2026-04-22

- Not ours
";

    #[test]
    fn a_section_ends_at_the_next_release() {
        assert_eq!(
            section(CHANGES, "9.0.0"),
            Some(("## 9.0.0 - 2027-01-31", "### Fixed\n\n- A bug"))
        );
        assert_eq!(
            section(CHANGES, "9.0.0-rc.1"),
            Some(("## 9.0.0-rc.1 - 2027-01-01", "- First"))
        );
        assert_eq!(section(CHANGES, "9.0"), None);
        assert_eq!(section(CHANGES, "8.0.0-rc.5"), None);
        assert_eq!(
            section("## [1.0.0]\nLast", "1.0.0"),
            Some(("## [1.0.0]", "Last"))
        );
    }

    #[test]
    fn a_release_is_dated() {
        assert!(is_dated("## 9.0.0 - 2027-01-31"));
        assert!(!is_dated("## 9.1.0"));
        assert!(!is_dated("## 9.1.0 - unreleased"));
    }

    fn manifest(version: &str, dependencies: &str) -> String {
        format!("[package]\nname = \"any\"\nversion = \"{version}\"\n\n{dependencies}")
    }

    #[test]
    fn crates_have_the_version_of_the_release() {
        let extra = Package {
            own_version: true,
            ..package("extra", "extra")
        };
        let (one, two) = (package("one", "one"), package("two", "two"));
        let manifests = [
            (&one, manifest("9.0.0", "")),
            (&two, manifest("8.0.0", "")),
            (&extra, manifest("0.1.0", "")),
        ];
        let workspace = "[workspace.dependencies]\n\
            one = { path = \"one\", version = \"8.0.0\" }\n\
            extra = { path = \"extra\", version = \"0.1.0\" }\n";
        assert_eq!(
            version_problems(&manifests, workspace, "9.0.0"),
            [
                "[workspace.dependencies] asks for another version of one than 9.0.0",
                "two is 8.0.0, not 9.0.0",
            ]
        );
    }

    #[test]
    fn a_crate_comes_after_its_dependencies() {
        let packages = ["a", "b", "b-c", "d", "e"].map(|name| package(name, name));
        let manifests = [
            "[dependencies]\nb-c.workspace = true\n",
            "[dependencies]\na.workspace = true\n",
            "[dev-dependencies]\nd = { path = \"../d\" }\ne = { workspace = true }\n",
            "[target.'cfg(unix)'.dependencies.e]\nversion = \"1\"\n",
            "[workspace.dependencies]\ne = \"1\"\n",
        ]
        .map(|dependencies| manifest("1.0.0", dependencies));
        let manifests: Vec<_> = packages.iter().zip(manifests).collect();
        assert_eq!(
            order_problems(&manifests),
            [
                "a is listed before b-c, which it depends on",
                "b-c is listed before e, which it depends on",
                "d is listed before e, which it depends on",
            ]
        );
    }

    /// The list, against the manifests as they are.
    #[test]
    fn the_list_can_be_uploaded_in_its_order() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let read = |dir: &str| fs::read_to_string(root.join(dir).join("Cargo.toml")).unwrap();
        let manifests: Vec<_> = PACKAGES
            .iter()
            .map(|package| (package, read(package.dir)))
            .collect();
        for (package, manifest) in &manifests {
            assert!(
                manifest.contains(&format!("\nname = \"{}\"\n", package.name)),
                "{} is not in {}",
                package.name,
                package.dir
            );
        }
        assert_eq!(order_problems(&manifests), [""; 0]);

        for member in members(&read(".")) {
            assert!(
                PACKAGES.iter().any(|package| package.dir == member)
                    || read(member).lines().any(|line| line == "publish = false"),
                "{member} is neither listed nor `publish = false`"
            );
        }
    }
}
