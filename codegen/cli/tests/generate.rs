#![cfg(feature = "generate")]

use std::{
    fs,
    path::{Path, PathBuf},
};

use graphql_turbo_generator::{Error, Options, check, generate, verify};

const SOURCE: &str = "
use graphql_turbo::*;

#[derive(SimpleObject)]
pub struct A {
    pub a: i32,
    #[cfg(feature = \"b\")]
    pub b: i32,
}

pub struct Query;

#[Object]
impl Query {
    async fn a(&self) -> i32 { 1 }
}
";

const OUTPUT: &str = "graphql_generated/src/lib.rs";

fn crate_with(source: &str) -> (tempfile::TempDir, Options) {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("src")).unwrap();
    fs::write(dir.path().join("src/lib.rs"), source).unwrap();
    let options = Options::new(dir.path());
    (dir, options)
}

#[test]
fn a_second_run_changes_nothing() {
    let (dir, options) = crate_with(SOURCE);
    assert_eq!(check(&options).unwrap().changed, [PathBuf::from(OUTPUT)]);
    let report = generate(&options).unwrap();
    assert_eq!((report.items, report.changed.len()), (2, 1));
    let text = fs::read_to_string(dir.path().join(OUTPUT)).unwrap();
    // One for each form of the struct, and the object.
    assert_eq!(text.matches("// @item ").count(), 3);

    assert!(generate(&options).unwrap().is_up_to_date());
    assert!(verify(&options).unwrap().is_up_to_date());
    assert!(check(&options).unwrap().is_up_to_date());
    assert_eq!(fs::read_to_string(dir.path().join(OUTPUT)).unwrap(), text);
}

#[test]
fn check_sees_a_changed_signature_but_not_a_changed_body() {
    let (dir, options) = crate_with(SOURCE);
    generate(&options).unwrap();
    let source = dir.path().join("src/lib.rs");

    fs::write(&source, SOURCE.replace("{ 1 }", "{ 2 }")).unwrap();
    assert!(check(&options).unwrap().is_up_to_date());
    assert!(verify(&options).unwrap().is_up_to_date());

    fs::write(&source, SOURCE.replace("a(&self)", "c(&self)")).unwrap();
    assert!(!check(&options).unwrap().is_up_to_date());
}

#[test]
fn verify_sees_an_edited_output() {
    let (dir, options) = crate_with(SOURCE);
    generate(&options).unwrap();
    let output = dir.path().join(OUTPUT);
    let text = fs::read_to_string(&output).unwrap();
    fs::write(&output, text + "\n// Edited.\n").unwrap();
    assert!(check(&options).unwrap().is_up_to_date());
    assert!(!verify(&options).unwrap().is_up_to_date());
}

#[test]
fn a_file_the_tool_did_not_write_is_kept() {
    let (dir, options) = crate_with(SOURCE);
    let output = dir.path().join(OUTPUT);
    fs::create_dir_all(output.parent().unwrap()).unwrap();
    fs::write(&output, "// By hand.\n").unwrap();
    assert!(matches!(generate(&options), Err(Error::NotGenerated(_))));
    assert!(matches!(check(&options), Err(Error::NotGenerated(_))));
    assert_eq!(fs::read_to_string(&output).unwrap(), "// By hand.\n");
}

#[test]
fn only_its_own_unused_files_are_removed() {
    let (dir, options) = crate_with(SOURCE);
    generate(&options).unwrap();
    let by_hand = dir.path().join("graphql_generated/src/by_hand.rs");
    fs::write(&by_hand, "// By hand.\n").unwrap();
    fs::write(dir.path().join("src/lib.rs"), "pub struct A;").unwrap();
    assert_eq!(check(&options).unwrap().removed, [PathBuf::from(OUTPUT)]);
    assert_eq!(generate(&options).unwrap().removed, [PathBuf::from(OUTPUT)]);
    assert!(!dir.path().join(OUTPUT).exists());
    assert!(by_hand.exists());
}

#[test]
fn an_error_of_a_macro_is_reported_and_nothing_is_written() {
    let (dir, options) = crate_with("#[derive(SimpleObject)]\nstruct A;\n");
    let Err(Error::Source { line, .. }) = generate(&options) else {
        panic!("a struct without fields is not an object");
    };
    assert_eq!(line, 1);
    assert!(!dir.path().join("graphql_generated").exists());
}

#[test]
fn what_cannot_be_generated_is_a_warning() {
    let (_dir, options) = crate_with(
        "macro_rules! object { ($name:ident) => {\n#[derive(SimpleObject)]\nstruct $name { a: i32 } } }\n\
         #[cfg_attr(x, derive(SimpleObject))]\nstruct B { a: i32 }",
    );
    let report = generate(&options).unwrap();
    let lines: Vec<_> = report.warnings.iter().map(|warning| warning.line).collect();
    assert_eq!((report.items, lines), (0, vec![2, 4]));
}

/// The committed output in this repository is what the generator makes now.
#[test]
fn committed_output_is_up_to_date() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for dir in [".", "extras", "tests/pregenerated"] {
        let options = Options::new(root.join(dir));
        let report = verify(&options).unwrap();
        assert!(
            report.is_up_to_date(),
            "run `cargo run -p graphql-turbo-generator -- --manifest-dir {dir}`: {report:?}"
        );
        assert!(check(&options).unwrap().is_up_to_date());
    }
}
