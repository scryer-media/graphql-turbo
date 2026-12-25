// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! That the environments may go to another thread, proved once.
//!
//! A future that holds a [`Context`](super::Context) is `Send` if the environments
//! are `Sync`, and the compiler goes through all of the registry to find that out. It
//! remembers the answer only for the same bounds, so it did that again for each
//! function with bounds of its own, in the crates of the users as well. An `impl` is an
//! answer for all of them.

use super::QueryEnv;
use crate::schema::SchemaEnv;

const fn is_shared<T: Send + Sync>(_: &T) {}

/// Never called: it does not compile if a field is not `Send` and `Sync`, and it names
/// every field.
const _: fn(&SchemaEnv, &QueryEnv) = |schema, query| {
    let SchemaEnv(inner) = schema;
    is_shared(inner);
    let QueryEnv(inner, answer) = query;
    is_shared(inner);
    is_shared(answer);
};

// SAFETY: all of its fields are `Send`, see above, which is when the compiler would say
// so as well.
unsafe impl Send for SchemaEnv {}
// SAFETY: the same for `Sync`.
unsafe impl Sync for SchemaEnv {}
// SAFETY: as for `SchemaEnv`.
unsafe impl Send for QueryEnv {}
// SAFETY: as for `SchemaEnv`.
unsafe impl Sync for QueryEnv {}
