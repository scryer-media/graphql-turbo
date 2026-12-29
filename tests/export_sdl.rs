// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

// Only the resolvers read the fields.
#![cfg_attr(not(feature = "resolvers"), allow(dead_code))]

#[path = "support/own_sdl.rs"]
mod own_sdl;

use graphql_turbo::*;
use own_sdl::own_sdl;

#[tokio::test]
async fn test_spaces() {
    #[derive(SimpleObject)]
    struct A {
        a: i32,
        b: i32,
    }

    #[derive(SimpleObject)]
    struct B {
        a: A,
        b: i32,
    }

    struct Query;

    #[Object]
    impl Query {
        async fn obj(&self) -> B {
            B {
                a: A { a: 100, b: 200 },
                b: 300,
            }
        }

        async fn a(&self) -> A {
            A { a: 100, b: 200 }
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let sdl = schema.sdl_with_options(
        SDLExportOptions::new()
            .use_space_ident()
            .indent_width(2)
            .sorted_fields()
            .sorted_enum_items(),
    );

    let expected = include_str!("schemas/test_space_schema.graphql");
    assert_eq!(own_sdl(sdl), expected);
}

#[test]
fn the_schema_definition() {
    struct Films;

    #[Object]
    impl Films {
        async fn a(&self) -> i32 {
            1
        }
    }

    struct Query;

    #[Object]
    impl Query {
        async fn a(&self) -> i32 {
            1
        }
    }

    #[derive(SimpleObject)]
    struct Mutation {
        a: i32,
    }

    /// Its name is that of a root, but it is not one.
    struct Medical;

    #[Object]
    impl Medical {
        async fn mutation(&self) -> Mutation {
            Mutation { a: 1 }
        }
    }

    // It says nothing if the roots have their usual names.
    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    assert_eq!(own_sdl(schema.sdl()), "type Query {\n\ta: Int!\n}\n\n");

    let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
        .description("Films")
        .finish()
        .unwrap();
    assert_eq!(
        own_sdl(schema.sdl()),
        "type Query {\n\ta: Int!\n}\n\n\"\"\"\nFilms\n\"\"\"\nschema {\n\tquery: Query\n}\n"
    );

    let schema = Schema::new(Films, EmptyMutation, EmptySubscription).unwrap();
    assert!(schema.sdl().ends_with("schema {\n\tquery: Films\n}\n"));

    // Without it, that type would be a root.
    let schema = Schema::new(Medical, EmptyMutation, EmptySubscription).unwrap();
    assert!(schema.sdl().ends_with("schema {\n\tquery: Medical\n}\n"));
    #[derive(MergedObject)]
    #[graphql(name = "Query")]
    struct Named(Medical);
    let schema = Schema::new(Named(Medical), EmptyMutation, EmptySubscription).unwrap();
    assert!(
        schema.sdl().ends_with("schema {\n\tquery: Query\n}\n"),
        "{}",
        schema.sdl()
    );
}
