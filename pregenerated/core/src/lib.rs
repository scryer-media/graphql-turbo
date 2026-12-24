//! What the `graphql-turbo-generator` tool and the macros that read its output
//! have to agree on: which macros there are, how an item is identified, how an
//! annotated `impl` block is rewritten, and what a generated file looks like.
//!
//! It works on tokens only. The macros are built by every crate that uses
//! graphql-turbo, so nothing here needs a Rust parser.

#![forbid(unsafe_code)]

mod fingerprint;
mod format;
mod kind;
mod rewrite;
pub mod tokens;

pub use fingerprint::fingerprint;
pub use format::{
    OUTPUT_DIR, ParsedFile, Section, SectionHeader, VERSION, parse_file, render_file,
};
pub use kind::{MacroKind, MacroStyle};
pub use rewrite::rewrite_item;
