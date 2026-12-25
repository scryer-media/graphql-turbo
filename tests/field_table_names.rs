// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What a derive makes does not lean on the names that are in scope where it is.
#![cfg(feature = "resolvers")]
#![no_implicit_prelude]
#![allow(non_camel_case_types, dead_code, non_local_definitions)]

mod std {}
mod core {}
struct Option;
struct Some;
struct None;
struct Result;
struct String;
struct Vec;
struct MaybeUninit;
struct object;
struct start;
struct fields;
struct more;
#[allow(unused_macros)]
macro_rules! concat {
    ($($t:tt)*) => {
        compile_error!("not this one")
    };
}
#[allow(unused_macros)]
macro_rules! module_path {
    ($($t:tt)*) => {
        compile_error!("not this one")
    };
}

/// Fields called as what the library's macros use, two of one type and one of no size.
#[derive(::graphql_turbo::SimpleObject, ::graphql_turbo::InputObject)]
#[graphql(input_name = "InnerIn")]
struct Inner {
    object: i32,
    start: i32,
    align: ::std::option::Option<i32>,
    #[graphql(skip)]
    nothing: (),
    fields: ::std::vec::Vec<::std::string::String>,
}

#[derive(::graphql_turbo::Enum, Clone, Copy, PartialEq, Eq)]
enum Kind {
    One,
    Two,
}

#[derive(::graphql_turbo::InputObject)]
struct Outer {
    more: Inner,
    #[graphql(default)]
    kind: Kind,
}

use ::std::{
    assert_eq,
    clone::Clone,
    cmp::{Eq, PartialEq},
    default::Default,
    marker::Copy,
    result::Result::Ok,
};

impl Default for Kind {
    fn default() -> Self {
        Self::Two
    }
}

struct Query;

#[::graphql_turbo::Object]
impl Query {
    async fn inner(&self, value: Outer) -> Inner {
        assert_eq!(value.kind as u8, 1);
        value.more
    }
}

#[test]
fn names_in_scope() {
    let schema = ::graphql_turbo::Schema::new(
        Query,
        ::graphql_turbo::EmptyMutation,
        ::graphql_turbo::EmptySubscription,
    );
    let Ok(schema) = schema else {
        ::std::panic!("the schema is fine")
    };
    let query = r#"{ inner(value: { more: { object: 1, start: 2, fields: ["a"] } }) {
        object start align fields
    } }"#;
    let response = ::futures_util::FutureExt::now_or_never(schema.execute(query));
    let data = response.and_then(|response| response.into_result().ok());
    let data = data.map(|response| ::std::string::ToString::to_string(&response.data));
    let expected = r#"{inner: {object: 1, start: 2, align: null, fields: ["a"]}}"#;
    assert_eq!(data.as_deref(), ::std::option::Option::Some(expected));
}
