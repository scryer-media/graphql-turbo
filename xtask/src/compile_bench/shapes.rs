// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! `compile-bench shapes`: what one more field takes to compile, by the shape of its
//! resolver.
//!
//! A crate has 200 resolvers of one shape. It is built with the macro, and with each
//! resolver behind a function that is written by hand in its place. The difference is
//! what the macro takes, and the methods themselves are not in it.

use std::{
    env,
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
};

use super::{
    COUNTS, SCRATCH, Step, WRAPPER, at, cargo, clear,
    kinds::{self, KINDS},
    root, run,
    wide::ALL,
};

const PACKAGE: &str = "compile-shapes";
const TYPES: usize = 10;
const FIELDS: usize = 20;

/// The services that an application holds.
const SERVICES: usize = 10;
/// The traits that each service holds an implementation of.
const PORTS: usize = 30;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Returns {
    Number,
    Result,
    Objects,
}

#[derive(Clone, Copy)]
struct Shape {
    is_async: bool,
    args: usize,
    returns: Returns,
    /// Whether it holds a large application while it waits, by value. The compiler has
    /// to know that all of that is `Send`.
    holds: bool,
}

const ARGS: [(&str, &str); 4] = [
    ("first", "i32"),
    ("after", "Option<String>"),
    ("name", "String"),
    ("all", "bool"),
];

fn shapes() -> Vec<Shape> {
    let mut shapes = Vec::new();
    for is_async in [false, true] {
        for args in [0, 1, 4] {
            for returns in [Returns::Number, Returns::Result, Returns::Objects] {
                shapes.push(Shape {
                    is_async,
                    args,
                    returns,
                    holds: false,
                });
            }
        }
    }
    shapes.push(Shape {
        is_async: true,
        args: 1,
        returns: Returns::Result,
        holds: true,
    });
    shapes
}

impl Shape {
    fn name(self) -> String {
        let returns = match self.returns {
            Returns::Number => "a number",
            Returns::Result => "a Result",
            Returns::Objects => "a Vec of objects",
        };
        format!(
            "{}, {} argument{}, {returns}{}",
            if self.is_async { "async" } else { "sync" },
            self.args,
            if self.args == 1 { "" } else { "s" },
            if self.holds {
                ", holds an application"
            } else {
                ""
            },
        )
    }

    fn source(self, with_macro: bool) -> Result<String, std::fmt::Error> {
        let mut out = String::from(
            "#![allow(dead_code, unused_variables)]\nuse graphql_turbo::*;\n\
             #[derive(SimpleObject, Clone)] pub struct Item { id: i32, name: String }\n",
        );
        if self.holds {
            application(&mut out)?;
        }
        let args = &ARGS[..self.args];
        let mut signature = String::new();
        let mut names = String::new();
        for (name, ty) in args {
            write!(signature, ", {name}: {ty}")?;
            write!(names, ", {name}")?;
        }
        let returns = match self.returns {
            Returns::Number => "i32",
            Returns::Result => "Result<i32>",
            Returns::Objects => "Vec<Item>",
        };
        let sum = match self.args {
            0 => "self.id",
            1 => "self.id + first",
            _ => {
                "self.id + first + name.len() as i32 \
                 + after.map_or(0, |it| it.len() as i32) + i32::from(all)"
            }
        };
        let value = match self.returns {
            Returns::Number => "number",
            Returns::Result => "Ok(number)",
            Returns::Objects => "vec![Item { id: number, name: String::new() }]",
        };
        let keyword = if self.is_async { "async " } else { "" };
        for ty in 0..TYPES {
            writeln!(out, "pub struct Type{ty} {{ id: i32 }}")?;
            if with_macro {
                writeln!(out, "#[Object]")?;
            }
            writeln!(out, "impl Type{ty} {{")?;
            for field in 0..FIELDS {
                let number = ty * FIELDS + field;
                let before = if self.holds {
                    format!(
                        "let app = ctx.data::<Application>()?.clone(); \
                         app.service{}.port{}.wait().await; drop(app);",
                        number % SERVICES,
                        number % PORTS
                    )
                } else if self.is_async {
                    "std::future::ready(()).await;".to_owned()
                } else {
                    String::new()
                };
                writeln!(
                    out,
                    "    {keyword}fn field{field}(&self, ctx: &Context<'_>{signature}) -> {returns} \
                     {{ {before} let number = {sum}; {value} }}"
                )?;
            }
            writeln!(out, "}}")?;
            if with_macro {
                continue;
            }
            for field in 0..FIELDS {
                let (result, call) = if self.is_async {
                    (
                        format!("std::pin::Pin<Box<dyn Future<Output = {returns}> + 'a>>"),
                        format!("Box::pin(it.field{field}(ctx{names}))"),
                    )
                } else {
                    (returns.to_owned(), format!("it.field{field}(ctx{names})"))
                };
                writeln!(
                    out,
                    "pub fn call{ty}_{field}<'a>(it: &'a Type{ty}, ctx: &'a Context<'a>{signature}) \
                     -> {result} {{ {call} }}"
                )?;
            }
        }
        Ok(out)
    }
}

/// An application as services have one: a lot of traits, each in an `Arc`.
fn application(out: &mut String) -> std::fmt::Result {
    writeln!(
        out,
        "use std::{{pin::Pin, sync::Arc}};\ntype Waits = Pin<Box<dyn Future<Output = ()> + Send>>;"
    )?;
    for service in 0..SERVICES {
        for port in 0..PORTS {
            writeln!(
                out,
                "pub trait Port{service}x{port}: Send + Sync {{ fn wait(&self) -> Waits; }}"
            )?;
        }
        writeln!(out, "#[derive(Clone)] pub struct Service{service} {{")?;
        for port in 0..PORTS {
            writeln!(out, "    port{port}: Arc<dyn Port{service}x{port}>,")?;
        }
        writeln!(out, "}}")?;
    }
    writeln!(out, "#[derive(Clone)] pub struct Application {{")?;
    for service in 0..SERVICES {
        writeln!(out, "    service{service}: Service{service},")?;
    }
    writeln!(out, "}}")
}

/// `only` is a part of the names of the shapes to measure.
pub fn report(only: Option<&str>) -> Step {
    let root = root();
    let scratch = root.join(SCRATCH);
    clear(&scratch)?;
    let manifest = package(&root, &scratch)?;
    println!("millions of instructions of rustc for each field, without its method\n");
    for shape in shapes() {
        let name = shape.name();
        if only.is_some_and(|only| !name.contains(only)) {
            continue;
        }
        let source = |with| shape.source(with);
        let each = difference(source, true, &manifest, &scratch)? / (TYPES * FIELDS) as f64;
        println!("{name:<52} {each:>7.2}");
    }
    println!("\nthe same for each part of other types, and without the feature `resolvers`\n");
    for kind in KINDS {
        let name = kind.name();
        if only.is_some_and(|only| !name.contains(only)) {
            continue;
        }
        let source = |with| kind.source(with);
        let [full, schema] = [true, false].map(|resolvers| {
            difference(source, resolvers, &manifest, &scratch).map(|all| all / kinds::COUNT as f64)
        });
        println!("{name:<52} {:>7.2} {:>7.2}", full?, schema?);
    }
    println!(
        "\nthe same by size: for each field or argument, and for each one more than in the size \
         before\n"
    );
    for wide in ALL {
        if only.is_some_and(|only| !wide.name().contains(only)) {
            continue;
        }
        let mut before = None;
        for size in wide.sizes().iter().copied() {
            let source = |with| wide.source(size, with);
            let [full, schema] = [true, false].map(|resolvers| {
                difference(source, resolvers, &manifest, &scratch)
                    .map(|all| all / wide.count() as f64)
            });
            let all = [full?, schema?];
            let mut line = format!("{:<40} {size:>3}", wide.name());
            for (at, all) in all.into_iter().enumerate() {
                write!(line, "   {:>6.2}", all / size as f64).map_err(|it| it.to_string())?;
                match before {
                    Some((old, less)) => {
                        let less: [f64; 2] = less;
                        write!(line, " {:>6.2}", (all - less[at]) / (size - old) as f64)
                    }
                    None => write!(line, " {:>6}", ""),
                }
                .map_err(|it| it.to_string())?;
            }
            println!("{line}");
            before = Some((size, all));
        }
    }
    clear(&scratch)
}

/// How many millions of instructions the crate takes more with the macros than without.
fn difference(
    source: impl Fn(bool) -> Result<String, std::fmt::Error>,
    resolvers: bool,
    manifest: &Path,
    scratch: &Path,
) -> Step<f64> {
    let [with, without] = [true, false].map(|with| {
        let source = source(with).map_err(|error| error.to_string())?;
        instructions(&source, resolvers, manifest, scratch)
    });
    Ok((with? - without?) / 1e6)
}

/// A package without sources, with the versions the repository is tested with.
fn package(root: &Path, scratch: &Path) -> Step<PathBuf> {
    let dir = scratch.join("shapes");
    let src = dir.join("src");
    fs::create_dir_all(&src).map_err(|error| at(&src, error))?;
    let manifest = dir.join("Cargo.toml");
    let text = format!(
        "[package]\nname = \"{PACKAGE}\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n\
         [dependencies]\ngraphql-turbo = {{ path = {:?}, default-features = false, \
         features = [\"serde_json\"] }}\nfutures-core = \"0.3\"\n\n\
         [features]\nresolvers = [\"graphql-turbo/resolvers\"]\n\n\
         [profile.dev]\ndebug = false\n\n[workspace]\n",
        root.display().to_string()
    );
    fs::write(&manifest, text).map_err(|error| at(&manifest, error))?;
    let lib = src.join("lib.rs");
    fs::write(&lib, "").map_err(|error| at(&lib, error))?;
    let lock = dir.join("Cargo.lock");
    fs::copy(root.join("Cargo.lock"), &lock).map_err(|error| at(&lock, error))?;
    run(cargo("fetch", &manifest))?;
    Ok(manifest)
}

/// How many instructions rustc takes to build the crate with this source.
fn instructions(source: &str, resolvers: bool, manifest: &Path, scratch: &Path) -> Step<f64> {
    let lib = manifest.with_file_name("src").join("lib.rs");
    fs::write(&lib, source).map_err(|error| at(&lib, error))?;
    let counts = scratch.join("counts");
    if counts.exists() {
        fs::remove_file(&counts).map_err(|error| at(&counts, error))?;
    }

    let this = env::current_exe().map_err(|error| format!("the path of this task: {error}"))?;
    let mut build = cargo("build", manifest);
    build
        .args(["--quiet", "--locked", "--lib", "--target-dir"])
        .arg(scratch.join("build"))
        .env("RUSTC_WORKSPACE_WRAPPER", this)
        .env(WRAPPER, "1")
        .env(COUNTS, &counts);
    if resolvers {
        build.args(["--features", "resolvers"]);
    }
    run(build)?;
    let text = fs::read_to_string(&counts).map_err(|error| at(&counts, error))?;
    counted(&text).ok_or_else(|| "the instructions of rustc were not counted".into())
}

/// What counts the instructions of a command that comes after this.
pub fn counter(file: &Path) -> Vec<std::ffi::OsString> {
    let (command, file_option): (&[&str], _) = if cfg!(target_os = "macos") {
        (&["/usr/bin/time", "-l"], "-o")
    } else {
        (&["perf", "stat", "-x", " ", "-e", "instructions:u"], "-o")
    };
    let mut args: Vec<_> = command.iter().map(Into::into).collect();
    args.push(file_option.into());
    args.push(file.into());
    args
}

/// Both write the number first in a line that names it.
fn counted(text: &str) -> Option<f64> {
    text.lines()
        .find(|line| line.contains("instructions"))?
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_shape_has_its_name_and_its_methods() {
        let shapes = shapes();
        let mut names: Vec<_> = shapes.iter().map(|shape| shape.name()).collect();
        assert_eq!(names[0], "sync, 0 arguments, a number");
        assert_eq!(
            names[names.len() - 1],
            "async, 1 argument, a Result, holds an application"
        );
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), shapes.len());

        for shape in shapes {
            let with = shape.source(true).unwrap();
            assert_eq!(with.matches("#[Object]").count(), TYPES);
            assert_eq!(with.matches(" fn field").count(), TYPES * FIELDS);
            assert!(!with.contains("pub fn call"));
            let without = shape.source(false).unwrap();
            assert_eq!(without.matches("pub fn call").count(), TYPES * FIELDS);
            assert_eq!(without.matches("#[Object]").count(), 0);
        }
    }

    #[test]
    fn what_counts_is_read() {
        let macos = "        0.10 real\n   12345678  instructions retired\n   99  cycles elapsed\n";
        assert_eq!(counted(macos), Some(12_345_678.0));
        let linux = "# started on\n\n987654  instructions:u 100 100.00\n";
        assert_eq!(counted(linux), Some(987_654.0));
        assert_eq!(counted("nothing"), None);
    }
}
