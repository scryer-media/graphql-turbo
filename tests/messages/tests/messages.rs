// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What the compiler says of the mistakes that are easy to make.
//!
//! Each file in `cases` has one mistake, and a text next to it has what has to be said:
//! the line that the error is at, as it is in the file, and below it the parts of the
//! message that are ours. The compiler may word the rest as it likes, and say more. What
//! it said of all of them is in `target/tmp/messages/said.txt`.

use std::{
    collections::BTreeMap,
    env,
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use serde_json::Value;

/// One error.
struct Said {
    /// The first line of the primary span, in the file of the case.
    line: String,
    /// The part of the line that the span is of.
    of: String,
    /// The message, the labels and the notes.
    texts: String,
}

#[test]
fn mistakes_are_named_where_they_are() {
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let scratch = Path::new(env!("CARGO_TARGET_TMPDIR")).join("messages");
    let mut cases: Vec<PathBuf> = fs::read_dir(here.join("cases"))
        .unwrap()
        .map(|file| file.unwrap().path())
        .filter(|path| path.extension().is_some_and(|it| it == "rs"))
        .collect();
    cases.sort();
    assert!(!cases.is_empty());

    let output = check(here, &scratch, &cases);
    let mut said = BTreeMap::<String, Vec<Said>>::new();
    let mut all = String::new();
    for message in output.lines().filter_map(|line| line.parse::<Value>().ok()) {
        let error = &message["message"];
        if message["reason"] != "compiler-message" || error["level"] != "error" {
            continue;
        }
        let case = text(&message["target"]["name"]);
        // What there are any number of errors for has none itself.
        if let Some(it) = read(error) {
            writeln!(all, "=== {case}\n{}", text(&error["rendered"])).unwrap();
            said.entry(case.to_owned()).or_default().push(it);
        }
    }
    fs::write(scratch.join("said.txt"), &all).unwrap();

    let mut wrong = String::new();
    for path in &cases {
        let case = path.file_stem().unwrap().to_str().unwrap();
        let expected = fs::read_to_string(path.with_extension("txt")).unwrap_or_default();
        let problem = match said.get(case) {
            None => "it compiles".to_owned(),
            Some(said) => match missing(&expected, said) {
                None => continue,
                Some(problem) => problem,
            },
        };
        writeln!(wrong, "{case}: {problem}").unwrap();
    }
    assert!(
        wrong.is_empty(),
        "{wrong}\nwhat was said is in {}/said.txt",
        scratch.display()
    );
}

/// Builds all cases as programs of one package, and returns the messages.
fn check(here: &Path, scratch: &Path, cases: &[PathBuf]) -> String {
    let library = here.join("../..");
    let mut manifest = format!(
        "[package]\nname = \"mistakes\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n\
         [dependencies]\ngraphql-turbo = {{ path = {:?}, default-features = false, \
         features = [\"resolvers\", \"serde_json\"] }}\n\n[workspace]\n",
        library.to_str().unwrap()
    );
    for case in cases {
        let name = case.file_stem().unwrap().to_str().unwrap();
        let path = case.to_str().unwrap();
        write!(manifest, "\n[[bin]]\nname = {name:?}\npath = {path:?}\n").unwrap();
    }
    fs::create_dir_all(scratch).unwrap();
    fs::write(scratch.join("Cargo.toml"), manifest).unwrap();
    // The versions that the repository is tested with.
    fs::copy(library.join("Cargo.lock"), scratch.join("Cargo.lock")).unwrap();
    let output = Command::new(env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
        .args(["check", "--bins", "--keep-going", "--message-format=json"])
        .args([
            "--manifest-path".as_ref(),
            scratch.join("Cargo.toml").as_os_str(),
        ])
        .args(["--target-dir".as_ref(), scratch.join("build").as_os_str()])
        .output()
        .unwrap();
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(errors.contains("could not compile `mistakes`"), "{errors}");
    String::from_utf8(output.stdout).unwrap()
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

fn read(error: &Value) -> Option<Said> {
    let spans = |of: &Value| of["spans"].as_array().cloned().unwrap_or_default();
    let primary = spans(error)
        .into_iter()
        .find(|span| span["is_primary"] == true)?;
    let written = &primary["text"][0];
    let line = text(&written["text"]);
    let at = |name: &str| written[name].as_u64().unwrap_or(1) as usize - 1;
    let of = line
        .chars()
        .skip(at("highlight_start"))
        .take(at("highlight_end").saturating_sub(at("highlight_start")))
        .collect();
    let mut texts = String::new();
    let children = error["children"].as_array().cloned().unwrap_or_default();
    for part in std::iter::once(error).chain(&children) {
        texts += text(&part["message"]);
        texts.push('\n');
        for span in spans(part) {
            texts += text(&span["label"]);
            texts.push('\n');
        }
    }
    Some(Said {
        line: line.trim().to_owned(),
        of,
        texts,
    })
}

/// What is expected and not said by one of these errors. The first line is where the error
/// is: the line, and after ` @ ` the part of it.
fn missing(expected: &str, said: &[Said]) -> Option<String> {
    let mut lines = expected.lines();
    let Some((line, of)) = lines.next().and_then(|place| place.split_once(" @ ")) else {
        return Some("there is no text for it".to_owned());
    };
    let texts: Vec<&str> = lines.filter(|line| !line.is_empty()).collect();
    if texts.is_empty() {
        return Some("nothing is expected of the message".to_owned());
    }
    let there: Vec<&Said> = said
        .iter()
        .filter(|said| said.line == line && said.of == of)
        .collect();
    if there.is_empty() {
        let places: Vec<String> = said
            .iter()
            .map(|said| format!("{} @ {}", said.line, said.of))
            .collect();
        return Some(format!(
            "no error is at `{of}` of `{line}`, but at {places:#?}"
        ));
    }
    let lacks = |said: &&Said| {
        texts
            .iter()
            .find(|text| !said.texts.contains(**text))
            .copied()
    };
    let lacking: Option<Vec<&str>> = there.iter().map(lacks).collect();
    lacking.map(|lacking| format!("it does not say {lacking:#?}"))
}
