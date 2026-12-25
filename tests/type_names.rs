// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Which types of a schema are the same one.
#![cfg(all(feature = "resolvers", feature = "dynamic-schema"))]

use graphql_turbo::*;

/// The names of the two have the same text, and may have the same address.
mod first {
    #[derive(graphql_turbo::SimpleObject)]
    pub struct Same {
        pub a: i32,
    }
}
mod second {
    #[derive(graphql_turbo::SimpleObject)]
    pub struct Same {
        pub b: i32,
    }
}

#[derive(SimpleObject)]
#[graphql(
    concrete(name = "IntBox", params(i32)),
    concrete(name = "TextBox", params(String))
)]
struct Holds<T: OutputType> {
    value: T,
}

#[derive(SimpleObject)]
#[graphql(
    concrete(name = "IntBox", params(i32)),
    concrete(name = "IntBox", params(String))
)]
struct Clash<T: OutputType> {
    value: T,
}

fn build<Q: ObjectType + 'static>(query: Q) -> Result<String, String> {
    Schema::new(query, EmptyMutation, EmptySubscription)
        .map(|schema| schema.sdl())
        .map_err(|error| error.to_string())
}

#[test]
fn types_that_only_share_a_name_are_two() {
    struct A;
    #[Object]
    impl A {
        async fn one(&self) -> first::Same {
            first::Same { a: 1 }
        }
        async fn again(&self) -> first::Same {
            first::Same { a: 1 }
        }
        async fn two(&self) -> second::Same {
            second::Same { b: 1 }
        }
    }
    let error = build(A).unwrap_err();
    assert!(error.contains("Same"), "{error}");

    struct B;
    #[Object]
    impl B {
        async fn one(&self) -> Holds<i32> {
            Holds { value: 1 }
        }
        async fn two(&self) -> Holds<String> {
            Holds {
                value: String::new(),
            }
        }
        async fn three(&self) -> Holds<i32> {
            Holds { value: 1 }
        }
    }
    let sdl = build(B).unwrap();
    assert!(sdl.contains("type IntBox {\n\tvalue: Int!"), "{sdl}");
    assert!(sdl.contains("type TextBox {\n\tvalue: String!"), "{sdl}");
    // Each schema starts with nothing.
    assert_eq!(build(B).unwrap(), sdl);

    struct C;
    #[Object]
    impl C {
        async fn one(&self) -> Clash<i32> {
            Clash { value: 1 }
        }
        async fn two(&self) -> Clash<String> {
            Clash {
                value: String::new(),
            }
        }
    }
    let error = build(C).unwrap_err();
    assert!(error.contains("IntBox"), "{error}");
}

#[test]
fn dynamic_types_have_names_of_their_own() {
    use dynamic::*;
    for _ in 0..3 {
        let mut root = Object::new("Query");
        let mut types = Vec::new();
        for n in 0..300 {
            // Made and dropped again, so that addresses come back.
            let name = format!("T{n:03}");
            root = root.field(Field::new(
                format!("f{n}"),
                TypeRef::named(name.clone()),
                |_| FieldFuture::from_value(None),
            ));
            types.push(Object::new(name).field(Field::new(
                format!("own{n}"),
                TypeRef::named(TypeRef::INT),
                |_| FieldFuture::from_value(None),
            )));
        }
        let mut builder = dynamic::Schema::build("Query", None, None).register(root);
        for object in types {
            builder = builder.register(object);
        }
        let sdl = builder.finish().unwrap().sdl();
        for n in 0..300 {
            assert!(
                sdl.contains(&format!("type T{n:03} {{\n\town{n}: Int\n}}")),
                "{n}"
            );
        }
    }
    let twice = dynamic::Schema::build("Query", None, None)
        .register(Object::new("Query"))
        .register(Object::new("Query".to_string()))
        .finish();
    assert!(twice.is_err());
}

mod ordered {
    use graphql_turbo::*;

    macro_rules! object {
        ($($name:ident),*) => {$(
            #[derive(SimpleObject, Clone)]
            #[graphql(getters)]
            pub struct $name {
                id: i32,
            }
        )*};
    }
    object!(Zebra, Moth, Ant);

    /// The objects are of `Living` because they are of `Named`.
    #[derive(Interface)]
    #[graphql(field(name = "id", ty = "&i32"))]
    pub enum Named {
        Zebra(Zebra),
        Moth(Moth),
        Ant(Ant),
    }

    #[derive(Interface)]
    #[graphql(field(name = "id", ty = "&i32"))]
    pub enum Living {
        Named(Named),
    }

    pub struct Query;

    #[Object]
    impl Query {
        async fn living(&self) -> Option<Living> {
            None
        }

        #[graphql(entity)]
        async fn zebra(&self, id: i32) -> Zebra {
            Zebra { id }
        }

        #[graphql(entity)]
        async fn moth(&self, id: i32) -> Moth {
            Moth { id }
        }

        #[graphql(entity)]
        async fn ant(&self, id: i32) -> Ant {
            Ant { id }
        }
    }
}

/// What is made from the types of a registry while it is built is in the order of
/// their names, and not in the one they were registered in.
#[test]
fn what_types_are_put_into_is_in_order() {
    use dynamic::{
        Field, FieldFuture, FieldValue, Interface, InterfaceField, Object, Type, TypeRef,
    };

    let possible = |text: String, of: &str| {
        let data: serde_json::Value = serde_json::from_str(&text).unwrap();
        let types = data[of]["possibleTypes"].as_array().unwrap().clone();
        let names = types.iter().map(|ty| ty["name"].as_str().unwrap());
        names.map(ToString::to_string).collect::<Vec<_>>()
    };
    let query = r#"{
        living: __type(name: "Living") { possibleTypes { name } }
        entity: __type(name: "_Entity") { possibleTypes { name } }
    }"#;
    let ask = |response: Response, living: [&str; 3]| {
        assert!(response.is_ok(), "{:?}", response.errors);
        let text = serde_json::to_string(&response.data).unwrap();
        assert_eq!(possible(text.clone(), "living"), living);
        assert_eq!(possible(text, "entity"), ["Ant", "Moth", "Zebra"]);
    };

    let schema = Schema::new(ordered::Query, EmptyMutation, EmptySubscription).unwrap();
    let living = ["Ant", "Moth", "Zebra"];
    ask(futures_executor(schema.execute(query)), living);

    let id = || Field::new("id", TypeRef::named_nn("Int"), |_| FieldFuture::Value(None));
    let interface =
        |name| Interface::new(name).field(InterfaceField::new("id", TypeRef::named_nn("Int")));
    let root = Object::new("Query").field(Field::new("living", TypeRef::named("Living"), |_| {
        FieldFuture::Value(None::<FieldValue>)
    }));
    let object = |name: &str| {
        let object = Object::new(name).field(id()).key("id");
        Type::from(object.implement("Named").implement("Living"))
    };
    let schema = dynamic::Schema::build("Query", None, None)
        .register(root)
        .register(object("Zebra"))
        .register(object("Moth"))
        .register(interface("Named").implement("Living"))
        .register(interface("Living"))
        .register(object("Ant"))
        .entity_resolver(|_| FieldFuture::Value(None))
        .finish()
        .unwrap();
    // The objects of an interface are in the order of the builder.
    let living = ["Zebra", "Moth", "Ant"];
    ask(futures_executor(schema.execute(query)), living);
}

fn futures_executor(run: impl Future<Output = Response>) -> Response {
    use futures_util::FutureExt;

    run.now_or_never().unwrap()
}
