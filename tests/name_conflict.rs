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
        "Query_MergedObjectTail",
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
