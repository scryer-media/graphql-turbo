// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What an object says about caches and about the complexity of its fields counts for a
//! field that is selected on an interface of it too.

#![cfg(all(feature = "resolvers", feature = "dynamic-schema"))]

use graphql_turbo::{
    AnyExecutor, CacheControl, EmptyMutation, EmptySubscription, ErrorCode, Executor, Interface,
    Object, Schema, SimpleObject, Union, dynamic, extensions::Analyzer, value,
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
            .extension(Analyzer)
            .finish()
            .unwrap()
            .into_any(),
        dynamic_builder()
            .extension(Analyzer)
            .finish()
            .unwrap()
            .into_any(),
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

#[tokio::test]
async fn a_field_of_an_interface_costs_what_it_does_for_its_objects() {
    for (at, schema) in schemas().into_iter().enumerate() {
        // A field, what it costs in `node`, and in that of each object.
        for (field, of_node, of_free, of_costly) in [
            ("id", 2, 2, 2),
            ("short", 51, 2, 51),
            ("own", 8, 2, 8),
            ("some(count: 10) { x y }", 21, 4, 21),
            // The one that leaves it as it is may be the greater one.
            ("some(count: 1) { x y }", 4, 4, 3),
            // No object takes the one that is there for all others.
            ("cheap", 1, 1, 1),
            ("__typename", 1, 1, 1),
        ] {
            for (query, expected) in [
                (format!("{{ node {{ {field} }} }}"), of_node),
                (
                    format!("{{ node {{ ...F }} }} fragment F on Node {{ {field} }}"),
                    of_node,
                ),
                (
                    format!("{{ node {{ ... on Free {{ {field} }} }} }}"),
                    of_free,
                ),
                (
                    format!("{{ node {{ ... on Costly {{ {field} }} }} }}"),
                    of_costly,
                ),
            ] {
                let response = schema.execute(query.as_str().into()).await;
                assert_eq!(response.errors, [], "{at}: {query}");
                let depth = if field.contains('{') { 3 } else { 2 };
                let depth = if field == "__typename" { 1 } else { depth };
                assert_eq!(
                    response.extensions["analyzer"],
                    value!({ "complexity": expected, "depth": depth }),
                    "{at}: {query}"
                );
            }
        }
    }
}

#[tokio::test]
async fn the_limit_holds_behind_an_interface() {
    let schemas = [
        Schema::build(Query, EmptyMutation, EmptySubscription)
            .limit_complexity(20)
            .finish()
            .unwrap()
            .into_any(),
        dynamic_builder()
            .limit_complexity(20)
            .finish()
            .unwrap()
            .into_any(),
    ];
    for schema in schemas {
        let response = schema.execute("{ node { short } }".into()).await;
        assert_eq!(response.errors.len(), 1, "{response:?}");
        assert_eq!(response.errors[0].code, Some(ErrorCode::QueryTooComplex));
        // It is one error, however many objects the wrong value is for.
        let document = "query($c: Int!) { node { some(count: $c) { x } } }";
        let response = schema.execute(document.into()).await;
        assert_eq!(response.errors.len(), 1, "{response:?}");
    }
}

/// Each object may calculate for itself, so a field of an interface that has many
/// takes as many steps of those that a document has.
#[tokio::test]
async fn the_objects_of_an_interface_take_steps() {
    use dynamic::{
        Field, FieldFuture, FieldValue, Interface, InterfaceField, Object, Schema, TypeRef,
    };
    let schema = |steps: usize| {
        let node = Field::new("node", TypeRef::named("Node"), |_| {
            FieldFuture::Value(None::<FieldValue>)
        });
        let field = InterfaceField::new("n", TypeRef::named(TypeRef::INT));
        let mut schema = Schema::build("Query", None, None)
            .register(Object::new("Query").field(node))
            .register(Interface::new("Node").field(field));
        for at in 0..50usize {
            let field = Field::new("n", TypeRef::named(TypeRef::INT), |_| {
                FieldFuture::Value(None::<FieldValue>)
            });
            let object = Object::new(format!("N{at}")).implement("Node");
            schema = schema.register(object.field(field.complexity(move |_, _| at)));
        }
        schema
            .limit_field_comparisons(steps)
            .limit_complexity(1000)
            .finish()
            .unwrap()
    };
    let fields = |count: usize| {
        let fields = (0..count).map(|at| format!("a{at}: n")).collect::<Vec<_>>();
        format!("{{ node {{ {} }} }}", fields.join(" "))
    };
    let response = schema(10_000).execute(fields(10)).await;
    assert_eq!(response.errors, []);
    let response = schema(200).execute(fields(10)).await;
    assert_eq!(response.errors.len(), 1, "{response:?}");
    assert_eq!(
        serde_json::to_value(&response.errors[0]).unwrap()["extensions"],
        serde_json::json!({"code": "TOO_MANY_COMPLEXITY_CALCULATIONS", "limit": 200})
    );
}
