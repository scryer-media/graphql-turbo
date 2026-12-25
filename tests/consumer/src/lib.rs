// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Uses every macro in the way a crate with strict lints does: `unsafe` is
//! forbidden, and so is each warning of rustc. The library has another
//! name here. What the macros expand to has to compile, and be silent, with and
//! without the feature `resolvers`.

// What only the bodies of resolvers use is not used without them.
#![cfg_attr(not(feature = "resolvers"), allow(dead_code, unused_imports))]

mod everything;
mod in_macro;
#[path = "names.rs"]
pub mod odd_names;
mod shadowed;

pub use everything::*;
pub use in_macro::made;
pub use shadowed::shadow;
