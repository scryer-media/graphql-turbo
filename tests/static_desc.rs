// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The derive macros describe non-generic types as static tables
//! (`registry::TypeDesc`), and the schema built from them is the same as the
//! one built by the generated `create_type_info` functions they replace.

// Only the resolvers read the fields.
#![cfg_attr(not(feature = "resolvers"), allow(dead_code))]

use graphql_turbo::*;

/// An enum.
#[derive(Enum, Copy, Clone, Eq, PartialEq)]
enum Color {
    /// Red.
    Red,
    #[graphql(deprecation = "use red")]
    Crimson,
}

/// A simple object.
#[derive(SimpleObject)]
#[graphql(complex)]
struct Simple {
    /// The id.
    id: ID,
    #[graphql(deprecation)]
    old: Option<Vec<Option<String>>>,
    children: Vec<Simple>,
    color: Color,
    #[graphql(skip)]
    _hidden: i32,
}

#[ComplexObject]
impl Simple {
    /// Doubled.
    async fn double(&self, #[graphql(default = 2, desc = "times")] times: i32) -> i32 {
        times * 2
    }

    async fn me(&self) -> Option<&Simple> {
        Some(self)
    }
}

/// An input.
#[derive(InputObject)]
struct Filter {
    #[graphql(default = "x")]
    name: String,
    #[graphql(secret)]
    token: Option<String>,
    nested: Option<Box<Filter>>,
    colors: Vec<Color>,
}

#[derive(OneofObject)]
enum Pick {
    Id(ID),
    Name(String),
}

struct Other;

#[Object]
impl Other {
    async fn value(&self) -> i32 {
        1
    }
}

/// A union.
#[derive(Union)]
enum Thing {
    Simple(Simple),
    Other(Other),
}

struct Query;

/// The query.
#[Object]
impl Query {
    async fn simple(&self) -> Simple {
        Simple {
            id: "1".into(),
            old: None,
            children: Vec::new(),
            color: Color::Red,
            _hidden: 0,
        }
    }

    async fn things(&self, filter: Option<Filter>, pick: Pick, first: Option<i32>) -> Vec<Thing> {
        let _ = (filter, pick, first);
        Vec::new()
    }

    async fn me(&self) -> &Self {
        self
    }

    async fn result(&self) -> Result<Option<&str>> {
        Ok(None)
    }
}

#[test]
fn derived_types_have_tables() {
    assert!(<Color as OutputType>::TYPE_REF.is_desc());
    assert!(<Color as InputType>::TYPE_REF.is_desc());
    assert!(<Simple as OutputType>::TYPE_REF.is_desc());
    assert!(<Filter as InputType>::TYPE_REF.is_desc());
    assert!(<Pick as InputType>::TYPE_REF.is_desc());
    assert!(<Other as OutputType>::TYPE_REF.is_desc());
    assert!(<Thing as OutputType>::TYPE_REF.is_desc());
    assert!(<Query as OutputType>::TYPE_REF.is_desc());
    assert!(!<String as OutputType>::TYPE_REF.is_desc());
}

#[test]
fn sdl_from_tables() {
    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let sdl = schema.sdl();
    for expected in [
        "\"\"\"\nAn enum.\n\"\"\"\nenum Color {\n\t\"\"\"\n\tRed.\n\t\"\"\"\n\tRED\n\tCRIMSON @deprecated(reason: \"use red\")\n}",
        "type Simple {\n\t\"\"\"\n\tThe id.\n\t\"\"\"\n\tid: ID!\n\told: [String] @deprecated\n\tchildren: [Simple!]!\n\tcolor: Color!\n\t\"\"\"\n\tDoubled.\n\t\"\"\"\n\tdouble(\n\t\t\"\"\"\n\t\ttimes\n\t\t\"\"\"\n\t\ttimes: Int! = 2\n\t): Int!\n\tme: Simple\n}",
        "input Filter {\n\tname: String! = \"x\"\n\ttoken: String\n\tnested: Filter\n\tcolors: [Color!]!\n}",
        "input Pick @oneOf {\n\tid: ID\n\tname: String\n}",
        "union Thing = Simple | Other",
        "things(filter: Filter, pick: Pick!, first: Int): [Thing!]!",
        "me: Query!",
        "result: String",
    ] {
        assert!(sdl.contains(expected), "missing:\n{expected}\n\nin:\n{sdl}");
    }
}
