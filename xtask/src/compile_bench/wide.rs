// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! `compile-bench shapes`, by the size of a type: whether a field of a large type takes as
//! long to compile as one of a small type.
//!
//! The library has types and functions for so many fields and arguments at once. The macros
//! join some of these, or write the code out, for what has more.

use std::fmt::{self, Write as _};

/// As many of each size are in a crate.
pub const TYPES: usize = 20;
/// The methods of each type, if it is about arguments.
const METHODS: usize = 5;

/// The macros hand the library 16 fields at a time. The largest is more than a type of an
/// application has.
const FIELDS: [usize; 7] = [8, 16, 17, 32, 33, 57, 100];
/// The functions of the library that read arguments and call are for 4 at most, or 8.
const ARGS: [usize; 5] = [4, 5, 8, 9, 14];

const NAMES: [&str; 8] = [
    "i32",
    "String",
    "Option<i32>",
    "bool",
    "Option<String>",
    "Vec<String>",
    "f64",
    "ID",
];

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Wide {
    Object,
    Input,
    Method,
}

pub const ALL: [Wide; 3] = [Wide::Object, Wide::Input, Wide::Method];

impl Wide {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Object => "SimpleObject, wide",
            Self::Input => "InputObject, wide",
            Self::Method => "Object, a method with many arguments",
        }
    }

    /// What it has a lot of.
    pub const fn sizes(self) -> &'static [usize] {
        match self {
            Self::Object | Self::Input => &FIELDS,
            Self::Method => &ARGS,
        }
    }

    /// How many types or methods of the size are in a crate.
    pub const fn count(self) -> usize {
        match self {
            Self::Object | Self::Input => TYPES,
            Self::Method => TYPES * METHODS,
        }
    }

    /// The crate with the macros, or the one without them.
    pub fn source(self, size: usize, with: bool) -> Result<String, fmt::Error> {
        let mut out =
            String::from("#![allow(dead_code, unused_variables)]\nuse graphql_turbo::*;\n");
        let attribute = match self {
            _ if !with => "",
            Self::Object => "#[derive(SimpleObject)] ",
            Self::Input => "#[derive(InputObject)] ",
            Self::Method => "#[Object] ",
        };
        let parts = |before: &str| -> String {
            let one = |part| format!("{before}part{part}: {}, ", NAMES[part % NAMES.len()]);
            (0..size).map(one).collect()
        };
        for ty in 0..TYPES {
            if self != Self::Method {
                writeln!(out, "{attribute}pub struct Type{ty} {{ {}}}", parts("pub "))?;
                continue;
            }
            writeln!(out, "pub struct Type{ty};\n{attribute}impl Type{ty} {{")?;
            for method in 0..METHODS {
                writeln!(
                    out,
                    "    pub async fn method{method}(&self, {}) -> i32 {{ part0 }}",
                    parts("")
                )?;
            }
            writeln!(out, "}}")?;
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_has_its_size() {
        for wide in ALL {
            for size in wide.sizes() {
                let source = wide.source(*size, true).unwrap();
                assert_eq!(source.matches(": ").count(), wide.count() * size);
                assert!(source.contains("#["));
                let plain = wide.source(*size, false).unwrap();
                assert_eq!(plain.matches("#[").count(), 0);
                assert_eq!(plain.matches(": ").count(), wide.count() * size);
            }
        }
    }
}
