// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The name that the crate being compiled has for graphql-turbo.
//!
//! Cargo gives every dependency to the compiler as `--extern name=file`. The
//! name is the one from the manifest of the crate, which may be another than
//! that of the library, and the file is always called after the library. The
//! macros run in the compiler, so they can read its arguments.

use std::{env, fs, path::Path, sync::OnceLock};

/// The name of the library, and what it is called if the arguments do not say
/// so: in the library itself, or if a language server runs the macros.
const LIBRARY: &str = "graphql_turbo";

pub fn crate_name() -> &'static str {
    // A compiler has the same arguments for all macros that it runs.
    static NAME: OnceLock<String> = OnceLock::new();
    NAME.get_or_init(|| {
        let args = env::args_os().map(|arg| arg.to_string_lossy().into_owned());
        find(args, |file| fs::read_to_string(file).ok()).unwrap_or_else(|| LIBRARY.to_owned())
    })
}

/// Looks for the library in the arguments of a compiler. `read` is for the
/// files that hold more arguments, one in each line.
fn find(
    args: impl IntoIterator<Item = String>,
    read: impl Fn(&str) -> Option<String>,
) -> Option<String> {
    let mut args = args
        .into_iter()
        .flat_map(|arg| match arg.strip_prefix('@').and_then(&read) {
            Some(more) => more.lines().map(str::to_owned).collect(),
            None => vec![arg],
        });
    let mut found = None;
    while let Some(arg) = args.next() {
        let dependency = match arg.strip_prefix("--extern") {
            Some("") => args.next()?,
            Some(rest) => match rest.strip_prefix('=') {
                Some(dependency) => dependency.to_owned(),
                None => continue,
            },
            None => continue,
        };
        match name_of_library(&dependency) {
            Some(LIBRARY) => return Some(LIBRARY.to_owned()),
            Some(name) if found.is_none() => found = Some(name.to_owned()),
            _ => {}
        }
    }
    found
}

/// The name in `options:name=path/liblibrary-hash.rlib` if it is our library.
fn name_of_library(dependency: &str) -> Option<&str> {
    let (name, file) = dependency.split_once('=')?;
    let name = name.rsplit(':').next()?;
    let file = Path::new(file).file_stem()?.to_str()?;
    let library = file.strip_prefix("lib").unwrap_or(file);
    let library = library
        .split_once('-')
        .map_or(library, |(library, _)| library);
    (library == LIBRARY).then_some(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find_in(args: &[&str]) -> Option<String> {
        find(args.iter().map(|arg| (*arg).to_owned()), |file| {
            (file == "more").then(|| {
                "--edition=2024\n--extern=json=/t/libjson-1.rlib\n--extern\n\
                 graph=/t/libgraphql_turbo-0f.rlib\n"
                    .to_owned()
            })
        })
    }

    #[test]
    fn a_dependency_is_found_by_its_file() {
        for (args, name) in [
            (
                &[
                    "rustc",
                    "--extern",
                    "graphql_turbo=/t/libgraphql_turbo-0f1e.rmeta",
                ][..],
                Some("graphql_turbo"),
            ),
            (
                &[
                    "rustc",
                    "--extern",
                    "async_graphql=/t/libgraphql_turbo-0f1e.rlib",
                    "-O",
                ],
                Some("async_graphql"),
            ),
            (
                &["rustc", "--extern=graph=/t/libgraphql_turbo.rlib"],
                Some("graph"),
            ),
            (
                &[
                    "rustc",
                    "--extern",
                    "priv,noprelude:graph=/t/libgraphql_turbo-1.rlib",
                ],
                Some("graph"),
            ),
            // The name of the library wins over another name of it.
            (
                &[
                    "rustc",
                    "--extern",
                    "graph=/t/libgraphql_turbo-1.rlib",
                    "--extern",
                    "graphql_turbo=/t/libgraphql_turbo-2.rlib",
                ],
                Some("graphql_turbo"),
            ),
            (&["rustc", "@more"], Some("graph")),
            (&["rustc", "@missing"], None),
            // Other crates of this library, and one that only has its name.
            (
                &[
                    "rustc",
                    "--extern",
                    "graphql_turbo_axum=/t/libgraphql_turbo_axum-1.rlib",
                    "--extern",
                    "graphql_turbo=/t/libother-1.rlib",
                    "--extern",
                    "graphql_turbo",
                    "--extern",
                ],
                None,
            ),
            (&["rustc", "--crate-name", "graphql_turbo"], None),
        ] {
            assert_eq!(find_in(args).as_deref(), name, "{args:?}");
        }
    }
}
