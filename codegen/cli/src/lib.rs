//! Generates the output of graphql-turbo's macros ahead of time.
//!
//! For each source file with items that use a macro, the output goes to a file
//! with the same path under `graphql_generated`. A crate that depends on
//! graphql-turbo without its `macros` feature takes it from there instead of
//! running the code generator while it is compiled.

#![forbid(unsafe_code)]

mod cfg;
mod check;
#[cfg(feature = "generate")]
mod generate;
mod output;
mod scan;

use std::{
    fmt::{self, Display, Formatter},
    io,
    path::PathBuf,
};

pub use check::check;
#[cfg(feature = "generate")]
pub use generate::{generate, verify};
pub use scan::Warning;

/// What to work on.
#[derive(Debug, Clone)]
pub struct Options {
    /// The folder with the `Cargo.toml` of the crate.
    pub crate_dir: PathBuf,
    /// The folders and files to read, relative to `crate_dir`.
    pub roots: Vec<PathBuf>,
    /// The path of graphql-turbo in that crate.
    pub crate_path: String,
}

impl Options {
    pub fn new(crate_dir: impl Into<PathBuf>) -> Self {
        Self {
            crate_dir: crate_dir.into(),
            roots: vec![PathBuf::from("src")],
            crate_path: "::graphql_turbo".to_owned(),
        }
    }
}

/// What was done, or found.
#[derive(Debug, Default)]
pub struct Report {
    /// The number of items that use a macro.
    pub items: usize,
    /// Generated files that were written, or for a check, that have to be.
    pub changed: Vec<PathBuf>,
    /// Generated files whose source has no such item any more: removed, or for
    /// a check, to be removed.
    pub removed: Vec<PathBuf>,
    pub warnings: Vec<Warning>,
}

impl Report {
    pub fn is_up_to_date(&self) -> bool {
        self.changed.is_empty() && self.removed.is_empty()
    }
}

#[derive(Debug)]
pub enum Error {
    Io {
        path: PathBuf,
        source: io::Error,
    },
    /// The source cannot be read, or a macro reports an error in it.
    Source {
        path: PathBuf,
        line: usize,
        message: String,
    },
    /// A file is where generated code belongs, but the tool did not write it.
    NotGenerated(PathBuf),
    /// A crate path that is not a path.
    CratePath(String),
}

impl Display for Error {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io { path, source } => write!(f, "{}: {source}", path.display()),
            Error::Source {
                path,
                line,
                message,
            } => write!(f, "{}:{line}: {message}", path.display()),
            Error::NotGenerated(path) => write!(
                f,
                "{} was not written by this tool, so it is not overwritten",
                path.display()
            ),
            Error::CratePath(path) => write!(f, "`{path}` is not a path"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io { source, .. } => Some(source),
            Error::Source { .. } | Error::NotGenerated(_) | Error::CratePath(_) => None,
        }
    }
}
