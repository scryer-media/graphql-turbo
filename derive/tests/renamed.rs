// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The macros in a crate that has another name for graphql-turbo.

/// What a crate can add for a language server, which only knows this name.
mod for_language_servers {
    pub use ::graphql_turbo::ID;
}

extern crate async_graphql as graphql_turbo;

use async_graphql::{EmptyMutation, EmptySubscription, Object, Schema, SimpleObject};

#[derive(SimpleObject)]
struct User {
    name: String,
}

struct Query;

#[Object]
impl Query {
    async fn user(&self, #[graphql(default = "Ada")] name: String) -> User {
        User { name }
    }
}

#[test]
fn both_names_are_the_same_library() {
    let id: async_graphql::ID = for_language_servers::ID::from("a");
    assert_eq!(id.as_str(), "a");
}

#[test]
fn a_renamed_dependency_is_found() {
    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let sdl = schema.sdl();
    assert!(
        sdl.contains("user(name: String! = \"Ada\"): User!"),
        "{sdl}"
    );
}
