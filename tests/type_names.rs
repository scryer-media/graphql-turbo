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
