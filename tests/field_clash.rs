// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Two fields of one name in one type, where no macro sees them both.

// Only the resolvers read the fields and need all of the imports.
#![cfg_attr(not(feature = "resolvers"), allow(dead_code, unused_imports))]

use futures_util::{Stream, stream};
use graphql_turbo::{
    connection::{Connection, Edge, EmptyFields},
    registry::SchemaError,
    *,
};

/// Where the schema with these fields of its query has a name twice.
fn clash<Query: ObjectType + 'static>(query: Query) -> String {
    clash_with(Schema::build(query, EmptyMutation, EmptySubscription).finish())
}

fn clash_with<Q, M, S>(schema: Result<Schema<Q, M, S>, SchemaError>) -> String {
    match schema {
        Ok(_) => "none".into(),
        Err(SchemaError::Duplicate { at }) => at,
        Err(error) => panic!("{error}"),
    }
}

#[derive(SimpleObject, Default)]
struct Part {
    id: i32,
    part: i32,
}

#[test]
fn a_simple_object_and_its_complex_object() {
    #[derive(SimpleObject, Default)]
    #[graphql(complex)]
    struct Film {
        id: i32,
        title: String,
    }

    #[ComplexObject]
    impl Film {
        async fn year(&self) -> i32 {
            1
        }

        async fn title(&self) -> String {
            self.title.to_uppercase()
        }
    }

    // The type of a field is made while that of the query is.
    #[derive(SimpleObject, Default)]
    struct Query {
        film: Film,
        title: String,
    }

    assert_eq!(clash(Film::default()), "Film.title");
    assert_eq!(clash(Query::default()), "Film.title");
}

#[test]
fn a_generic_object_and_its_complex_object() {
    #[derive(SimpleObject, Default)]
    #[graphql(complex, concrete(name = "IntPage", params(i32)))]
    struct Page<T: OutputType> {
        item: T,
        size: i32,
    }

    #[ComplexObject]
    impl Page<i32> {
        async fn size(&self) -> i32 {
            2
        }
    }

    assert_eq!(clash(Page::<i32>::default()), "IntPage.size");
}

#[test]
fn a_flattened_object() {
    #[derive(SimpleObject, Default)]
    struct Before {
        #[graphql(flatten)]
        part: Part,
        id: String,
    }

    #[derive(SimpleObject, Default)]
    struct After {
        id: String,
        #[graphql(flatten)]
        part: Part,
    }

    #[derive(SimpleObject, Default)]
    struct Twice {
        #[graphql(flatten)]
        one: Part,
        #[graphql(flatten)]
        two: Part,
    }

    struct Methods;

    #[Object]
    impl Methods {
        async fn id(&self) -> i32 {
            1
        }

        #[graphql(flatten)]
        async fn other(&self) -> Part {
            Part::default()
        }
    }

    #[derive(SimpleObject, Default)]
    #[graphql(complex)]
    struct Both {
        id: i32,
    }

    #[ComplexObject]
    impl Both {
        #[graphql(flatten)]
        async fn other(&self) -> Part {
            Part::default()
        }
    }

    assert_eq!(clash(Before::default()), "Before.id");
    assert_eq!(clash(After::default()), "After.id");
    assert_eq!(clash(Twice::default()), "Twice.id");
    assert_eq!(clash(Methods), "Methods.id");
    assert_eq!(clash(Both::default()), "Both.id");
}

#[test]
fn merged_objects() {
    #[derive(SimpleObject, Default)]
    struct Other {
        other: i32,
        part: i32,
    }

    #[derive(MergedObject, Default)]
    struct Query(Part, Other);

    #[derive(MergedObject, Default)]
    struct Nested(EmptyPart, Query);

    #[derive(SimpleObject, Default)]
    struct EmptyPart {
        more: i32,
    }

    assert_eq!(clash(Query::default()), "Query.part");
    assert_eq!(clash(Nested::default()), "Query.part");
}

#[tokio::test]
async fn merged_subscriptions() {
    #[derive(Default)]
    struct One;

    #[Subscription]
    impl One {
        async fn events(&self) -> impl Stream<Item = i32> {
            stream::iter([1])
        }
    }

    #[derive(Default)]
    struct Two;

    #[Subscription]
    impl Two {
        async fn events(&self) -> impl Stream<Item = String> {
            stream::iter([String::new()])
        }
    }

    #[derive(MergedSubscription, Default)]
    struct Events(One, Two);

    let schema = Schema::build(Part::default(), EmptyMutation, Events::default()).finish();
    assert_eq!(clash_with(schema), "Events.events");
}

#[test]
fn a_flattened_input_object() {
    #[derive(InputObject)]
    struct Page {
        first: i32,
    }

    #[derive(InputObject)]
    struct Before {
        #[graphql(flatten)]
        page: Page,
        first: String,
    }

    #[derive(InputObject)]
    struct After {
        first: String,
        #[graphql(flatten)]
        page: Page,
    }

    struct WithBefore;

    #[Object]
    impl WithBefore {
        async fn films(&self, filter: Before) -> String {
            format!("{}{}", filter.first, filter.page.first)
        }
    }

    struct WithAfter;

    #[Object]
    impl WithAfter {
        async fn films(&self, filter: After) -> String {
            format!("{}{}", filter.first, filter.page.first)
        }
    }

    assert_eq!(clash(WithBefore), "Before.first");
    assert_eq!(clash(WithAfter), "After.first");
}

#[test]
fn the_added_fields_of_a_connection() {
    #[derive(SimpleObject)]
    struct Nodes {
        nodes: i32,
    }

    #[derive(SimpleObject)]
    struct Cursor {
        cursor: i32,
    }

    struct OfConnection;

    #[Object]
    impl OfConnection {
        async fn films(&self) -> Connection<i32, i32, Nodes> {
            Connection::with_additional_fields(false, false, Nodes { nodes: 1 })
        }
    }

    struct OfEdge;

    #[Object]
    impl OfEdge {
        async fn films(&self) -> Connection<i32, i32, EmptyFields, Cursor> {
            let mut films = Connection::new(false, false);
            films
                .edges
                .push(Edge::with_additional_fields(1, 2, Cursor { cursor: 3 }));
            films
        }
    }

    assert_eq!(clash(OfConnection), "IntConnection.nodes");
    assert_eq!(clash(OfEdge), "IntEdge.cursor");
}

/// One name in several types, in fields that are left out, and in an object that
/// is in the schema by itself and in another one.
#[test]
fn no_clash() {
    #[derive(SimpleObject, Default)]
    #[graphql(complex)]
    struct Film {
        id: i32,
        #[graphql(skip)]
        title: String,
        #[graphql(flatten)]
        more: More,
        part: Part,
    }

    #[derive(SimpleObject, Default)]
    struct More {
        more: i32,
        whole: Part,
    }

    #[ComplexObject]
    impl Film {
        async fn title(&self) -> &str {
            &self.title
        }
    }

    #[derive(MergedObject, Default)]
    struct Query(Film, Last);

    #[derive(SimpleObject, Default)]
    struct Last {
        film: Film,
        last: More,
    }

    assert_eq!(clash(Query::default()), "none");
}
