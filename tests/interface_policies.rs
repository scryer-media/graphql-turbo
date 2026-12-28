// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What an object says about caches counts for a field that is selected on an interface
//! of it too.

#![cfg(all(feature = "resolvers", feature = "dynamic-schema"))]

use graphql_turbo::{
    AnyExecutor, CacheControl, EmptyMutation, EmptySubscription, Executor, Interface, Object,
    Schema, SimpleObject, Union, dynamic,
};

#[derive(SimpleObject, Default)]
struct Child {
    x: i32,
    y: i32,
}

struct Free;

#[Object(cache_control(max_age = 40))]
impl Free {
    async fn id(&self) -> i32 {
        1
    }

    #[graphql(cache_control(max_age = 20))]
    async fn short(&self) -> i32 {
        1
    }

    async fn own(&self) -> i32 {
        1
    }

    async fn asked(&self) -> i32 {
        1
    }

    async fn some(&self, count: usize) -> Vec<Child> {
        let _ = count;
        Vec::new()
    }

    #[graphql(complexity = 0)]
    async fn cheap(&self) -> i32 {
        1
    }
}

struct Costly;

#[Object]
impl Costly {
    async fn id(&self) -> i32 {
        1
    }

    #[graphql(complexity = 50)]
    async fn short(&self) -> i32 {
        1
    }

    #[graphql(cache_control(private), complexity = 7)]
    async fn own(&self) -> i32 {
        1
    }

    #[graphql(cache_control(no_cache))]
    async fn asked(&self) -> i32 {
        1
    }

    #[graphql(complexity = "count.saturating_mul(child_complexity)")]
    async fn some(&self, count: usize) -> Vec<Child> {
        let _ = count;
        Vec::new()
    }

    #[graphql(complexity = 0)]
    async fn cheap(&self) -> i32 {
        1
    }
}

#[derive(Interface)]
#[graphql(
    field(name = "id", ty = "i32"),
    field(name = "short", ty = "i32"),
    field(name = "own", ty = "i32"),
    field(name = "asked", ty = "i32"),
    field(name = "some", ty = "Vec<Child>", arg(name = "count", ty = "usize")),
    field(name = "cheap", ty = "i32")
)]
enum Node {
    Free(Free),
    Costly(Costly),
}

#[derive(SimpleObject, Default)]
#[graphql(getters, cache_control(private))]
struct Mine {
    name: i32,
}

#[derive(SimpleObject, Default)]
#[graphql(getters)]
struct Open {
    name: i32,
}

#[derive(Interface)]
#[graphql(field(name = "name", ty = "&i32"))]
enum Named {
    Mine(Mine),
    Open(Open),
}

#[derive(Union)]
enum Any {
    Mine(Mine),
    Open(Open),
}

#[derive(Union)]
enum Public {
    Open(Open),
    Child(Child),
}

struct Query;

#[Object]
impl Query {
    #[graphql(cache_control(max_age = 60))]
    async fn node(&self) -> Node {
        Node::Costly(Costly)
    }

    #[graphql(cache_control(max_age = 60))]
    async fn named(&self) -> Named {
        Named::Mine(Mine::default())
    }

    #[graphql(cache_control(max_age = 60))]
    async fn any(&self) -> Any {
        Any::Open(Open::default())
    }

    #[graphql(cache_control(max_age = 60))]
    async fn public(&self) -> Public {
        Public::Open(Open::default())
    }
}

/// The same types, made at run time.
fn dynamic_builder() -> dynamic::SchemaBuilder {
    use dynamic::{
        Field, FieldFuture, FieldValue, InputValue, Interface, InterfaceField, Object, Schema,
        TypeRef, Union,
    };
    let number = |name: &str| {
        Field::new(name, TypeRef::named_nn(TypeRef::INT), |_| {
            FieldFuture::from_value(Some(1.into()))
        })
    };
    let count = || InputValue::new("count", TypeRef::named_nn(TypeRef::INT));
    let some = || {
        Field::new("some", TypeRef::named_nn_list_nn("Child"), |_| {
            FieldFuture::Value(Some(FieldValue::list(Vec::<FieldValue>::new())))
        })
        .argument(count())
    };
    let max_age = |max_age| CacheControl {
        public: true,
        max_age,
    };
    let private = CacheControl {
        public: false,
        max_age: 0,
    };
    let object = |name: &str, of: &'static str| {
        Field::new(name, TypeRef::named_nn(of), move |_| {
            let object = match of {
                "Node" => "Costly",
                "Named" => "Mine",
                _ => "Open",
            };
            FieldFuture::Value(Some(FieldValue::owned_any(()).with_type(object)))
        })
        .cache_control(max_age(60))
    };

    let free = Object::new("Free")
        .implement("Node")
        .cache_control(max_age(40))
        .field(number("id"))
        .field(number("short").cache_control(max_age(20)))
        .field(number("own"))
        .field(number("asked"))
        .field(some())
        .field(number("cheap").complexity(|_, _| 0));
    let costly = Object::new("Costly")
        .implement("Node")
        .field(number("id"))
        .field(number("short").complexity(|_, _| 50))
        .field(number("own").cache_control(private).complexity(|_, _| 7))
        .field(number("asked").cache_control(max_age(-1)))
        .field(some().complexity(|args, child| {
            let count = args.get("count").and_then(|count| count.u64().ok());
            usize::try_from(count.unwrap_or_default()).unwrap_or(usize::MAX) * child
        }))
        .field(number("cheap").complexity(|_, _| 0));
    let int = |name: &str| InterfaceField::new(name, TypeRef::named_nn(TypeRef::INT));
    let node = Interface::new("Node")
        .field(int("id"))
        .field(int("short"))
        .field(int("own"))
        .field(int("asked"))
        .field(int("cheap"))
        .field(InterfaceField::new("some", TypeRef::named_nn_list_nn("Child")).argument(count()));
    let query = Object::new("Query")
        .field(object("node", "Node"))
        .field(object("named", "Named"))
        .field(object("any", "Any"))
        .field(object("public", "Public"));
    Schema::build("Query", None, None)
        .register(free)
        .register(costly)
        .register(node)
        .register(Object::new("Child").field(number("x")).field(number("y")))
        .register(
            Object::new("Mine")
                .implement("Named")
                .cache_control(private)
                .field(number("name")),
        )
        .register(Object::new("Open").implement("Named").field(number("name")))
        .register(Interface::new("Named").field(int("name")))
        .register(
            Union::new("Any")
                .possible_type("Mine")
                .possible_type("Open"),
        )
        .register(
            Union::new("Public")
                .possible_type("Open")
                .possible_type("Child"),
        )
        .register(query)
}

fn schemas() -> [AnyExecutor; 2] {
    [
        Schema::build(Query, EmptyMutation, EmptySubscription)
            .finish()
            .unwrap()
            .into_any(),
        dynamic_builder().finish().unwrap().into_any(),
    ]
}

#[tokio::test]
async fn the_objects_of_an_interface_say_how_long_it_is_cached() {
    for (at, schema) in schemas().into_iter().enumerate() {
        for (query, expected) in [
            // The object and its field, of each that it may be.
            ("{ node { id } }", "max-age=40"),
            ("{ node { short } }", "max-age=20"),
            ("{ node { own } }", "max-age=40, private"),
            ("{ node { asked } }", "no-cache"),
            (
                "{ node { ...F } } fragment F on Node { own }",
                "max-age=40, private",
            ),
            ("{ named { name } }", "max-age=60, private"),
            ("{ named { n: name } }", "max-age=60, private"),
            // One that it is known to be.
            ("{ node { ... on Free { own } } }", "max-age=40"),
            ("{ node { ... on Costly { id } } }", "max-age=60"),
            ("{ named { ... on Open { name } } }", "max-age=60"),
            ("{ named { ... on Mine { name } } }", "max-age=60, private"),
            // The name of the type tells what it is.
            ("{ node { __typename } }", "max-age=40"),
            ("{ named { __typename } }", "max-age=60, private"),
            ("{ any { __typename } }", "max-age=60, private"),
            (
                "{ any { ... on Any { __typename } } }",
                "max-age=60, private",
            ),
            ("{ public { __typename } }", "max-age=60"),
            ("{ public { ... on Open { name } } }", "max-age=60"),
            // Through another type that it may be.
            ("{ any { ... on Named { name } } }", "max-age=60, private"),
            ("{ any { ... on Open { name } } }", "max-age=60"),
        ] {
            let response = schema.execute(query.into()).await;
            assert_eq!(response.errors, [], "{at}: {query}");
            let header = response.cache_control.value().unwrap_or_default();
            assert_eq!(header, expected, "{at}: {query}");
        }
    }
}
