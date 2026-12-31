// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

#![cfg(feature = "resolvers")]

use graphql_turbo::*;

/// No type and no field says anything about caches unless its name does.
#[derive(SimpleObject, Default)]
struct Plain {
    id: i32,
    #[graphql(cache_control(max_age = 10))]
    ten: i32,
}

#[derive(SimpleObject, Default)]
#[graphql(cache_control(max_age = 50))]
struct Hinted {
    id: i32,
    plain: Plain,
    #[graphql(cache_control(max_age = 40))]
    plain_forty: Plain,
}

#[derive(Interface)]
#[graphql(field(name = "id", ty = "&i32"))]
enum Node {
    Item(Item),
}

#[derive(SimpleObject, Default)]
#[graphql(getters, cache_control(max_age = 20))]
struct Item {
    id: i32,
}

struct Query;

#[Object]
impl Query {
    async fn number(&self) -> i32 {
        1
    }

    #[graphql(cache_control(max_age = 60))]
    async fn number_sixty(&self) -> i32 {
        1
    }

    #[graphql(cache_control(max_age = 30, private))]
    async fn number_private(&self) -> i32 {
        1
    }

    #[graphql(cache_control(private))]
    async fn number_only_private(&self) -> i32 {
        1
    }

    #[graphql(cache_control(no_cache))]
    async fn number_no_cache(&self) -> i32 {
        1
    }

    async fn plain(&self) -> Plain {
        Plain::default()
    }

    #[graphql(cache_control(max_age = 60))]
    async fn plain_sixty(&self) -> Plain {
        Plain::default()
    }

    async fn hinted(&self) -> Hinted {
        Hinted::default()
    }

    #[graphql(cache_control(max_age = 60))]
    async fn hinted_list(&self) -> Vec<Option<Hinted>> {
        vec![Some(Hinted::default()), None]
    }

    async fn node(&self) -> Node {
        Node::Item(Item::default())
    }

    #[graphql(cache_control(max_age = 60))]
    async fn node_sixty(&self) -> Node {
        Node::Item(Item::default())
    }

    #[graphql(entity)]
    async fn find_item(&self, id: i32) -> Item {
        Item { id }
    }

    #[graphql(entity)]
    async fn find_plain(&self, id: i32) -> Plain {
        Plain { id, ten: 10 }
    }
}

async fn header(schema: &Schema<Query, EmptyMutation, EmptySubscription>, query: &str) -> String {
    let response = schema.execute(query).await;
    assert_eq!(response.errors, [], "{query}");
    response.cache_control.value().unwrap_or_default()
}

const ITEM: &str = r#"_entities(representations: [{ __typename: "Item", id: 1 }])"#;

#[tokio::test]
async fn header_of_a_response() {
    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    for (query, expected) in [
        // The lowest of what is given.
        ("{ numberSixty }", "max-age=60"),
        ("{ numberSixty numberPrivate }", "max-age=30, private"),
        ("{ numberSixty numberNoCache }", "no-cache"),
        // A field of the root that says nothing.
        ("{ number }", "no-store"),
        ("{ numberSixty number }", "no-store"),
        ("{ number numberNoCache }", "no-store"),
        ("{ numberOnlyPrivate }", "no-store"),
        (
            "{ numberSixty ...F } fragment F on Query { number }",
            "no-store",
        ),
        // An object, by its field or its type.
        ("{ plain { id } }", "no-store"),
        ("{ plainSixty { id } }", "max-age=60"),
        ("{ plainSixty { id ten } }", "max-age=10"),
        ("{ hinted { id } }", "max-age=50"),
        ("{ hintedList { id } }", "max-age=50"),
        ("{ hinted {} }", "max-age=50"),
        ("{ nodeSixty {} }", "max-age=20"),
        // One further down takes nothing from the one around it.
        ("{ hinted { plain { id } } }", "no-store"),
        ("{ hinted { plainForty { id } } }", "max-age=40"),
        // An interface has what its field says, and what the objects do that it can be.
        ("{ node { id } }", "no-store"),
        ("{ nodeSixty { id } }", "max-age=20"),
        ("{ nodeSixty { id ... on Item { id } } }", "max-age=20"),
        // These have no place to say something, and are not cached.
        ("{ __typename }", "no-store"),
        ("{ __schema { queryType { name } } }", "no-store"),
    ] {
        assert_eq!(header(&schema, query).await, expected, "{query}");
    }
}

#[tokio::test]
async fn header_of_entities() {
    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    for (fields, expected) in [
        ("... on Item { id }", "max-age=20"),
        ("__typename ... on Item { id }", "max-age=20"),
        (
            "...F } } fragment F on _Entity { ... on Item { id",
            "max-age=20",
        ),
        ("...F } } fragment F on Plain { ... { id", "no-store"),
        ("... on Plain { id }", "no-store"),
        ("... on Item { id } ... on Plain { id }", "no-store"),
        ("__typename", "no-store"),
    ] {
        let query = format!("{{ {ITEM} {{ {fields} }} }}");
        assert_eq!(header(&schema, &query).await, expected, "{query}");
    }
}

#[tokio::test]
async fn default_max_age() {
    let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
        .default_max_age(45)
        .finish()
        .unwrap();
    for (query, expected) in [
        ("{ number }", "max-age=45"),
        ("{ numberOnlyPrivate }", "max-age=45, private"),
        ("{ numberSixty }", "max-age=60"),
        ("{ numberSixty number }", "max-age=45"),
        ("{ hinted { id } }", "max-age=50"),
        ("{ hinted { plain { id } } }", "max-age=45"),
        ("{ node { id } }", "max-age=20"),
        ("{ plainSixty { id } }", "max-age=60"),
        ("{ plain { ten } }", "max-age=10"),
    ] {
        assert_eq!(header(&schema, query).await, expected, "{query}");
    }
}

#[tokio::test]
async fn no_header_unless_asked_for() {
    #[derive(SimpleObject)]
    struct Query {
        number: i32,
    }

    let build = || Schema::build(Query { number: 1 }, EmptyMutation, EmptySubscription);
    let response = build().finish().unwrap().execute("{ number }").await;
    assert_eq!(response.cache_control, CacheControl::default());
    assert_eq!(response.cache_control.value(), None);

    // Zero is a default too.
    let schema = build().default_max_age(0).finish().unwrap();
    let response = schema.execute("{ number }").await;
    assert_eq!(response.cache_control.value().unwrap(), "no-store");
}

#[tokio::test]
async fn header_of_a_batch() {
    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    for (queries, expected) in [
        (
            ["{ numberSixty }", "{ numberPrivate }"],
            "max-age=30, private",
        ),
        (["{ numberSixty }", "{ number }"], "no-store"),
        (["{ number }", "{ numberNoCache }"], "no-store"),
    ] {
        let batch = BatchRequest::Batch(queries.into_iter().map(Request::new).collect());
        let response = schema.execute_batch(batch).await;
        let header = response.cache_control().value();
        assert_eq!(header.as_deref(), Some(expected), "{queries:?}");
    }
}

/// What the root object says is for its own scalars.
#[tokio::test]
async fn max_age_of_the_root() {
    struct Query;

    #[Object(cache_control(max_age = 60))]
    impl Query {
        async fn number(&self) -> i32 {
            1
        }

        async fn plain(&self) -> Plain {
            Plain::default()
        }

        async fn hinted(&self) -> Hinted {
            Hinted::default()
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    for (query, expected) in [
        ("{ number }", "max-age=60"),
        ("{ hinted { id } }", "max-age=50"),
        ("{ plain { id } }", "no-store"),
    ] {
        let response = schema.execute(query).await;
        let header = response.cache_control.value();
        assert_eq!(header.as_deref(), Some(expected), "{query}");
    }
}

/// What a merged object says is for the fields of all its members.
#[tokio::test]
async fn max_age_of_a_merged_object() {
    #[derive(SimpleObject, Default)]
    #[graphql(cache_control(max_age = 20))]
    struct Counted {
        count: i32,
    }

    #[derive(SimpleObject, Default)]
    #[graphql(cache_control(private))]
    struct Named {
        name: String,
    }

    #[derive(MergedObject, Default)]
    #[graphql(cache_control(max_age = 30))]
    struct Kept(Hinted, Counted);

    #[derive(MergedObject, Default)]
    #[graphql(cache_control(max_age = 40, private))]
    struct Mixed(Plain);

    #[derive(MergedObject, Default)]
    #[graphql(cache_control(max_age = 5))]
    struct InCode<T: ObjectType>(T, Named);

    #[derive(SimpleObject, Default)]
    struct Query {
        kept: Kept,
        mixed: Mixed,
        in_code: InCode<Kept>,
    }

    let schema = Schema::new(Query::default(), EmptyMutation, EmptySubscription).unwrap();
    for (query, expected) in [
        ("{ kept { id } }", "max-age=20"),
        ("{ mixed { ten } }", "max-age=10, private"),
        ("{ mixed { id } }", "max-age=40, private"),
        ("{ inCode { id } }", "max-age=5, private"),
    ] {
        let response = schema.execute(query).await;
        assert!(response.is_ok(), "{query}: {:?}", response.errors);
        let header = response.cache_control.value();
        assert_eq!(header.as_deref(), Some(expected), "{query}");
    }
}
