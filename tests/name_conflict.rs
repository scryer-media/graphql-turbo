// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

// Only the resolvers read the fields.
#![cfg_attr(not(feature = "resolvers"), allow(dead_code))]

use graphql_turbo::*;

/// Two Rust types of one name are an error of the schema, which names both.
fn assert_duplicate<Q, M, S>(schema: Result<Schema<Q, M, S>, SchemaError>, expected: &str) {
    let error = schema.map(|_| ()).unwrap_err();
    let message = error.to_string();
    let SchemaError::DuplicateType {
        name,
        rust_types: Some([first, second]),
    } = error
    else {
        panic!("{message}");
    };
    assert_eq!(name, expected);
    assert_ne!(first, second);
    assert!(message.contains(first) && message.contains(second));
}

#[test]
fn object() {
    mod t {
        use graphql_turbo::*;

        pub struct MyObj;

        #[Object]
        impl MyObj {
            async fn a(&self) -> i32 {
                1
            }
        }
    }

    struct MyObj;

    #[Object]
    impl MyObj {
        async fn b(&self) -> i32 {
            1
        }
    }

    #[derive(SimpleObject)]
    struct Query {
        a: MyObj,
        b: t::MyObj,
    }

    assert_duplicate(
        Schema::new(
            Query {
                a: MyObj,
                b: t::MyObj,
            },
            EmptyMutation,
            EmptySubscription,
        ),
        "MyObj",
    );
}

#[test]
fn simple_object() {
    mod t {
        use graphql_turbo::*;

        #[derive(SimpleObject, Default)]
        pub struct MyObj {
            a: i32,
        }
    }

    #[derive(SimpleObject, Default)]
    struct MyObj {
        a: i32,
    }

    #[derive(SimpleObject)]
    struct Query {
        a: MyObj,
        b: t::MyObj,
    }

    assert_duplicate(
        Schema::new(
            Query {
                a: MyObj::default(),
                b: t::MyObj::default(),
            },
            EmptyMutation,
            EmptySubscription,
        ),
        "MyObj",
    );
}

#[test]
fn merged_object() {
    mod t {
        use graphql_turbo::*;

        #[derive(SimpleObject, Default)]
        pub struct Query {
            a: i32,
        }
    }

    #[derive(SimpleObject, Default)]
    struct Query {
        a: i32,
    }

    #[derive(MergedObject)]
    struct QueryRoot(Query, t::Query);

    assert_duplicate(
        Schema::new(
            QueryRoot(Query::default(), t::Query::default()),
            EmptyMutation,
            EmptySubscription,
        ),
        "Query",
    );
}

#[test]
fn merged_object_root() {
    mod example {
        use graphql_turbo::{MergedObject, SimpleObject};

        #[derive(SimpleObject, Default)]
        pub struct Obj {
            i: i32,
        }

        #[derive(MergedObject, Default)]
        pub struct Merged(Obj);
    }

    #[derive(SimpleObject, Default)]
    pub struct Obj2 {
        j: i32,
    }

    #[derive(MergedObject, Default)]
    pub struct Merged(example::Merged, Obj2);

    assert_duplicate(
        Schema::new(Merged::default(), EmptyMutation, EmptySubscription),
        "Merged",
    );
}

/// What tells two types apart is the type, and not how it is written.
#[test]
fn types_that_are_written_the_same() {
    mod a {
        #[derive(Default)]
        pub struct Item;
        #[derive(Default)]
        pub struct Same;
    }
    mod b {
        #[derive(Default)]
        pub struct Item;
        #[derive(Default)]
        pub struct Same;
    }

    #[Object]
    impl a::Item {
        async fn left(&self) -> i32 {
            1
        }
    }

    #[Object]
    impl b::Item {
        async fn right(&self) -> i32 {
            2
        }
    }

    // Two that look the same are still two.
    #[Object(name = "SameA")]
    impl a::Same {
        async fn n(&self) -> i32 {
            1
        }
    }

    #[Object(name = "SameB")]
    impl b::Same {
        async fn n(&self) -> i32 {
            2
        }
    }

    #[derive(SimpleObject, Default)]
    struct Items {
        a: a::Item,
        b: b::Item,
    }

    #[derive(SimpleObject, Default)]
    struct Named {
        a: a::Same,
        b: b::Same,
        again: a::Same,
    }

    let items = || Schema::build(Items::default(), EmptyMutation, EmptySubscription);
    assert_duplicate(items().finish(), "Item");
    let schema = Schema::new(Named::default(), EmptyMutation, EmptySubscription).unwrap();
    let sdl = schema.sdl();
    assert!(
        sdl.contains("a: SameA!") && sdl.contains("b: SameB!"),
        "{sdl}"
    );
    let ignored = Schema::build_with_ignore_name_conflicts(
        Items::default(),
        EmptyMutation,
        EmptySubscription,
        ["Item"],
    );
    assert!(ignored.finish().is_ok());
}

/// The module and the name of types in two functions are the same.
#[test]
fn types_in_functions() {
    fn object() -> impl ObjectType + 'static {
        #[derive(SimpleObject, Default)]
        struct Item {
            left: i32,
        }
        #[derive(SimpleObject, Default)]
        struct One {
            item: Item,
        }
        One::default()
    }

    fn other_object() -> impl ObjectType + 'static {
        #[derive(SimpleObject, Default)]
        struct Item {
            right: i32,
        }
        #[derive(SimpleObject, Default)]
        struct Two {
            other: Item,
        }
        Two::default()
    }

    fn choice() -> impl ObjectType + 'static {
        #[derive(Enum, Eq, PartialEq, Copy, Clone)]
        enum Choice {
            A,
        }
        #[derive(SimpleObject)]
        struct Three {
            choice: Choice,
        }
        Three { choice: Choice::A }
    }

    fn other_choice() -> impl ObjectType + 'static {
        #[derive(Enum, Eq, PartialEq, Copy, Clone)]
        enum Choice {
            B,
        }
        #[derive(SimpleObject)]
        struct Four {
            other: Choice,
        }
        Four { other: Choice::B }
    }

    #[derive(MergedObject)]
    #[graphql(name = "Query")]
    struct Both<A: ObjectType, B: ObjectType>(A, B);

    fn duplicate(query: impl ObjectType + 'static) -> String {
        let schema = Schema::new(query, EmptyMutation, EmptySubscription);
        match schema.map(|_| ()).unwrap_err() {
            SchemaError::DuplicateType {
                name,
                rust_types: Some(_),
            } => name,
            error => panic!("{error}"),
        }
    }

    assert_eq!(duplicate(Both(object(), other_object())), "Item");
    assert_eq!(duplicate(Both(choice(), other_choice())), "Choice");
    assert!(Schema::new(Both(object(), choice()), EmptyMutation, EmptySubscription).is_ok());
}

/// A scalar of the application that has the name of one of the library.
#[test]
fn scalar() {
    struct Long(i64);

    #[Scalar]
    impl ScalarType for Long {
        fn parse(value: Value) -> InputValueResult<Self> {
            match &value {
                Value::String(text) => Ok(Self(text.parse()?)),
                _ => Err(InputValueError::expected_type(value)),
            }
        }

        fn to_value(&self) -> Value {
            Value::from(self.0.to_string())
        }
    }

    #[derive(NewType)]
    #[graphql(name = "Duration")]
    struct Seconds(i32);

    struct Theirs;

    #[Object]
    impl Theirs {
        async fn long(&self, n: Long) -> Long {
            n
        }

        async fn duration(&self, of: Seconds) -> Seconds {
            of
        }
    }

    struct Both;

    #[Object]
    impl Both {
        async fn a(&self) -> graphql_turbo::Long {
            1.into()
        }

        async fn b(&self, n: Long) -> i32 {
            n.0 as i32
        }
    }

    #[derive(SimpleObject)]
    struct Durations {
        a: Seconds,
        b: std::time::Duration,
    }

    #[derive(SimpleObject)]
    struct Object {
        id: Id,
    }

    #[derive(SimpleObject)]
    #[graphql(name = "ID")]
    struct Id {
        value: i32,
    }

    let build = |query| Schema::new(query, EmptyMutation, EmptySubscription);
    assert!(build(Theirs).is_ok());
    assert_duplicate(Schema::new(Both, EmptyMutation, EmptySubscription), "Long");
    let durations = Durations {
        a: Seconds(1),
        b: std::time::Duration::from_secs(1),
    };
    assert_duplicate(
        Schema::new(durations, EmptyMutation, EmptySubscription),
        "Duration",
    );
    let object = Object {
        id: Id { value: 1 },
    };
    assert_duplicate(Schema::new(object, EmptyMutation, EmptySubscription), "ID");
    let ignored =
        Schema::build_with_ignore_name_conflicts(Both, EmptyMutation, EmptySubscription, ["Long"]);
    assert!(ignored.finish().is_ok());
}

/// What the library has several Rust types for, and a generic scalar.
#[test]
fn one_scalar_of_many_types() {
    use std::{
        collections::{BTreeMap, HashMap},
        marker::PhantomData,
        num::NonZeroU8,
    };

    struct Key<T>(i32, PhantomData<T>);

    #[Scalar]
    impl<T: Send + Sync> ScalarType for Key<T> {
        fn parse(value: Value) -> InputValueResult<Self> {
            <i32 as ScalarType>::parse(value)
                .map(|n| Self(n, PhantomData))
                .map_err(InputValueError::propagate)
        }

        fn to_value(&self) -> Value {
            self.0.into()
        }
    }

    struct Query;

    #[Object]
    impl Query {
        async fn numbers(&self, a: i32, b: u64, c: NonZeroU8, d: f32, e: f64) -> Vec<f64> {
            vec![f64::from(a), b as f64, f64::from(c.get()), f64::from(d), e]
        }

        async fn maps(&self, a: HashMap<String, i32>) -> BTreeMap<String, i32> {
            a.into_iter().collect()
        }

        async fn json(&self, a: Json<i32>) -> Json<Vec<i32>> {
            Json(vec![a.0])
        }

        async fn keys(&self, a: Key<i32>) -> Key<String> {
            Key(a.0, PhantomData)
        }

        async fn text(&self, a: String) -> &str {
            let _ = a;
            ""
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription);
    assert!(schema.is_ok(), "{:?}", schema.err());
}

#[test]
fn enum_type() {
    mod t {
        use graphql_turbo::*;

        #[derive(Enum, Eq, PartialEq, Copy, Clone)]
        pub enum MyEnum {
            A,
        }
    }

    #[derive(Enum, Eq, PartialEq, Copy, Clone)]
    enum MyEnum {
        B,
    }

    #[derive(SimpleObject)]
    struct Query {
        a: MyEnum,
        b: t::MyEnum,
    }

    assert_duplicate(
        Schema::new(
            Query {
                a: MyEnum::B,
                b: t::MyEnum::A,
            },
            EmptyMutation,
            EmptySubscription,
        ),
        "MyEnum",
    );
}

#[test]
fn union() {
    mod t {
        use graphql_turbo::*;

        #[derive(SimpleObject, Default)]
        pub struct ObjA {
            a: i32,
        }

        #[derive(SimpleObject, Default)]
        pub struct ObjB {
            a: i32,
        }

        #[derive(SimpleObject, Default)]
        pub struct ObjC {
            a: i32,
        }

        #[derive(Union)]
        pub enum MyUnion {
            ObjA(ObjA),
            ObjB(ObjB),
        }
    }

    #[derive(Union)]
    pub enum MyUnion {
        ObjA(t::ObjA),
        ObjB(t::ObjB),
        ObjC(t::ObjC),
    }

    #[derive(SimpleObject)]
    struct Query {
        a: MyUnion,
        b: t::MyUnion,
    }

    assert_duplicate(
        Schema::new(
            Query {
                a: MyUnion::ObjA(t::ObjA::default()),
                b: t::MyUnion::ObjB(t::ObjB::default()),
            },
            EmptyMutation,
            EmptySubscription,
        ),
        "MyUnion",
    );
}

#[test]
fn interface() {
    mod t {
        use graphql_turbo::*;

        #[derive(SimpleObject, Default)]
        #[graphql(getters)]
        pub struct ObjA {
            pub a: i32,
        }

        #[derive(SimpleObject, Default)]
        #[graphql(getters)]
        pub struct ObjB {
            pub a: i32,
        }

        #[derive(SimpleObject, Default)]
        #[graphql(getters)]
        pub struct ObjC {
            pub a: i32,
        }

        #[derive(Interface)]
        #[graphql(field(name = "a", ty = "&i32"))]
        pub enum MyInterface {
            ObjA(ObjA),
            ObjB(ObjB),
            ObjC(ObjC),
        }
    }

    #[derive(Interface)]
    #[graphql(field(name = "a", ty = "&i32"))]
    enum MyInterface {
        ObjA(t::ObjA),
        ObjB(t::ObjB),
    }

    #[derive(SimpleObject)]
    struct Query {
        a: MyInterface,
        b: t::MyInterface,
    }

    assert_duplicate(
        Schema::new(
            Query {
                a: MyInterface::ObjA(t::ObjA::default()),
                b: t::MyInterface::ObjB(t::ObjB::default()),
            },
            EmptyMutation,
            EmptySubscription,
        ),
        "MyInterface",
    );
}

#[test]
fn directive() {
    struct Nothing;

    impl CustomDirective for Nothing {}

    #[Directive(location = "Field")]
    fn nothing() -> impl CustomDirective {
        Nothing
    }

    #[Directive(name = "skip", location = "Field")]
    fn other_skip() -> impl CustomDirective {
        Nothing
    }

    #[derive(SimpleObject)]
    struct Query {
        a: i32,
    }

    let build = || Schema::build(Query { a: 1 }, EmptyMutation, EmptySubscription);
    let error = |builder: SchemaBuilder<Query, EmptyMutation, EmptySubscription>| {
        builder.finish().map(|_| ()).unwrap_err()
    };
    let duplicate = |at: &str| SchemaError::Duplicate { at: at.into() };
    assert!(build().directive(nothing).finish().is_ok());
    let builder = build().directive(nothing).directive(nothing);
    assert_eq!(error(builder), duplicate("@nothing"));
    assert_eq!(error(build().directive(other_skip)), duplicate("@skip"));
}

#[test]
fn directives_of_the_library() {
    struct Nothing;

    impl CustomDirective for Nothing {}

    #[Directive(name = "include", location = "Field")]
    fn include() -> impl CustomDirective {
        Nothing
    }

    #[Directive(name = "deprecated", location = "Field")]
    fn deprecated() -> impl CustomDirective {
        Nothing
    }

    #[Directive(name = "specifiedBy", location = "Field")]
    fn specified_by() -> impl CustomDirective {
        Nothing
    }

    #[Directive(name = "oneOf", location = "Field")]
    fn one_of() -> impl CustomDirective {
        Nothing
    }

    // Directives of the schema with the names of others.
    #[TypeDirective(name = "skip", location = "Object")]
    fn skip_type() {}

    #[TypeDirective(location = "Object")]
    fn note() {}

    #[Directive(name = "note", location = "Field")]
    fn other_note() -> impl CustomDirective {
        Nothing
    }

    mod other {
        use graphql_turbo::*;

        #[TypeDirective(location = "FieldDefinition")]
        pub fn note() {}
    }

    #[derive(SimpleObject)]
    struct Query {
        a: i32,
    }

    #[derive(SimpleObject)]
    #[graphql(name = "Query", directive = skip_type::apply())]
    struct Skipped {
        a: i32,
    }

    #[derive(SimpleObject)]
    #[graphql(name = "Query", directive = note::apply())]
    struct Noted {
        a: i32,
    }

    #[derive(SimpleObject)]
    #[graphql(name = "Query", directive = note::apply())]
    struct NotedTwice {
        #[graphql(directive = other::note::apply())]
        a: i32,
    }

    fn build<Q: ObjectType + 'static>(
        query: Q,
    ) -> SchemaBuilder<Q, EmptyMutation, EmptySubscription> {
        Schema::build(query, EmptyMutation, EmptySubscription)
    }

    fn error<Q: ObjectType + 'static>(
        builder: SchemaBuilder<Q, EmptyMutation, EmptySubscription>,
    ) -> SchemaError {
        builder.finish().map(|_| ()).unwrap_err()
    }

    let duplicate = |at: &str| SchemaError::Duplicate { at: at.into() };
    let query = || build(Query { a: 1 });
    assert_eq!(error(query().directive(include)), duplicate("@include"));
    assert_eq!(
        error(query().directive(deprecated)),
        duplicate("@deprecated")
    );
    assert_eq!(
        error(query().directive(specified_by)),
        duplicate("@specifiedBy")
    );
    assert_eq!(error(query().directive(one_of)), duplicate("@oneOf"));
    assert!(build(Noted { a: 1 }).finish().is_ok());
    assert_eq!(
        error(build(Noted { a: 1 }).directive(other_note)),
        duplicate("@note")
    );
    assert_eq!(error(build(Skipped { a: 1 })), duplicate("@skip"));
    assert_eq!(error(build(NotedTwice { a: 1 })), duplicate("@note"));

    #[cfg(feature = "dynamic-schema")]
    {
        use graphql_turbo::dynamic::{self, FieldFuture, TypeRef};

        let builder = || {
            let field = dynamic::Field::new("a", TypeRef::named("Int"), |_| {
                FieldFuture::from_value(None)
            });
            dynamic::Schema::build("Query", None, None)
                .register(dynamic::Object::new("Query").field(field))
        };
        let error = |builder: dynamic::SchemaBuilder| builder.finish().map(|_| ()).unwrap_err();
        assert_eq!(error(builder().directive(include)), duplicate("@include"));
        assert_eq!(
            error(builder().directive(deprecated)),
            duplicate("@deprecated")
        );
        assert_eq!(
            error(builder().directive(specified_by)),
            duplicate("@specifiedBy")
        );
        assert_eq!(error(builder().directive(one_of)), duplicate("@oneOf"));
        assert_eq!(
            error(builder().type_directive(note).directive(other_note)),
            duplicate("@note")
        );
    }
}
