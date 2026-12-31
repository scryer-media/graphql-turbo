// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

#![cfg(all(feature = "resolvers", feature = "dataloader"))]
#![cfg(feature = "tokio")]
#![allow(unreachable_code)]
#![allow(dead_code)]
#![allow(clippy::diverging_sub_expression)]

use std::convert::Infallible;

use graphql_turbo::{
    dataloader::{DataLoader, Loader},
    runtime::{TokioSpawner, TokioTimer},
    *,
};

#[tokio::test]
pub async fn test_nested_key() {
    #[derive(InputObject)]
    struct MyInputA {
        a: i32,
        b: i32,
        c: MyInputB,
    }

    #[derive(InputObject)]
    struct MyInputB {
        v: i32,
    }

    struct Query;

    #[derive(SimpleObject)]
    struct MyObj {
        a: i32,
        b: i32,
        c: i32,
    }

    #[Object]
    impl Query {
        #[graphql(entity)]
        async fn find_obj(&self, input: MyInputA) -> MyObj {
            MyObj {
                a: input.a,
                b: input.b,
                c: input.c.v,
            }
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let sdl = schema.sdl_with_options(SDLExportOptions::new().federation());
    assert!(
        sdl.contains(r#"@key(fields: "input { a b c { v } }")"#),
        "{sdl}"
    );
    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let query = r#"{
            _entities(representations: [{__typename: "MyObj", input: {a: 1, b: 2, c: { v: 3 }}}]) {
                __typename
                ... on MyObj {
                    a b c
                }
            }
        }"#;
    assert_eq!(
        schema.execute(query).await.into_result().unwrap().data,
        value!({
            "_entities": [
                {"__typename": "MyObj", "a": 1, "b": 2, "c": 3},
            ]
        })
    );
}

#[tokio::test]
pub async fn test_key_of_boxed_and_flattened_inputs() {
    #[derive(InputObject)]
    struct Shared {
        x: i32,
        y: Option<Inner>,
    }

    #[derive(InputObject)]
    struct Inner {
        v: i32,
    }

    #[derive(InputObject)]
    struct Key {
        #[graphql(flatten)]
        shared: Shared,
        inner: Box<Inner>,
        many: Vec<Inner>,
    }

    #[derive(SimpleObject)]
    struct Found {
        v: i32,
    }

    struct Query;

    #[Object]
    impl Query {
        #[graphql(entity)]
        async fn find(&self, id: i32, key: Key) -> Found {
            Found {
                v: id + key.shared.x + key.inner.v,
            }
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let sdl = schema.sdl_with_options(SDLExportOptions::new().federation());
    assert!(
        sdl.contains(r#"@key(fields: "id key { x y { v } inner { v } many { v } }")"#),
        "{sdl}"
    );
}

#[tokio::test]
pub async fn test_federation() {
    struct User {
        id: ID,
    }

    #[Object(extends)]
    impl User {
        #[graphql(external)]
        async fn id(&self) -> &ID {
            &self.id
        }

        async fn reviews(&self) -> Vec<Review> {
            todo!()
        }
    }

    struct Review;

    #[Object]
    impl Review {
        async fn body(&self) -> String {
            todo!()
        }

        async fn author(&self) -> User {
            todo!()
        }

        async fn product(&self) -> Product {
            todo!()
        }
    }

    struct Product {
        upc: String,
    }

    #[Object(extends)]
    impl Product {
        #[graphql(external)]
        async fn upc(&self) -> &str {
            &self.upc
        }

        async fn reviews(&self) -> Vec<Review> {
            todo!()
        }
    }

    struct Query;

    #[Object]
    impl Query {
        #[graphql(entity)]
        async fn find_user_by_id(&self, id: ID) -> User {
            User { id }
        }

        #[graphql(entity)]
        async fn find_product_by_upc(&self, upc: String) -> Product {
            Product { upc }
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let query = r#"{
            _entities(representations: [{__typename: "Product", upc: "B00005N5PF"}]) {
                __typename
                ... on Product {
                    upc
                }
            }
        }"#;
    assert_eq!(
        schema.execute(query).await.into_result().unwrap().data,
        value!({
            "_entities": [
                {"__typename": "Product", "upc": "B00005N5PF"},
            ]
        })
    );
}

#[tokio::test]
pub async fn test_find_entity_with_context() {
    struct MyLoader;

    impl Loader<ID> for MyLoader {
        type Value = MyObj;
        type Error = Infallible;

        async fn load(&self, keys: &[ID]) -> Result<Vec<Option<MyObj>>, Infallible> {
            Ok(keys
                .iter()
                .map(|id| {
                    (id.as_str() != "999").then(|| MyObj {
                        id: id.clone(),
                        value: 999,
                    })
                })
                .collect())
        }
    }

    #[derive(Clone, SimpleObject)]
    struct MyObj {
        id: ID,
        value: i32,
    }

    struct Query;

    #[Object]
    impl Query {
        #[graphql(entity)]
        async fn find_user_by_id(&self, ctx: &Context<'_>, id: ID) -> Result<MyObj> {
            let loader = ctx.data_unchecked::<DataLoader<MyLoader>>();
            loader
                .load_one(id)
                .await
                .unwrap()
                .ok_or_else(|| "Not found".into())
        }
    }

    let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
        .data(DataLoader::new(
            MyLoader,
            TokioSpawner::current(),
            TokioTimer::default(),
        ))
        .finish()
        .unwrap();
    let query = r#"{
            _entities(representations: [
                {__typename: "MyObj", id: "1"},
                {__typename: "MyObj", id: "2"},
                {__typename: "MyObj", id: "3"},
                {__typename: "MyObj", id: "4"}
            ]) {
                __typename
                ... on MyObj {
                    id
                    value
                }
            }
        }"#;
    assert_eq!(
        schema.execute(query).await.into_result().unwrap().data,
        value!({
            "_entities": [
                {"__typename": "MyObj", "id": "1", "value": 999 },
                {"__typename": "MyObj", "id": "2", "value": 999 },
                {"__typename": "MyObj", "id": "3", "value": 999 },
                {"__typename": "MyObj", "id": "4", "value": 999 },
            ]
        })
    );

    let query = r#"{
            _entities(representations: [
                {__typename: "MyObj", id: "1"},
                {__typename: "MyObj", id: "999"},
                {__typename: "Other", id: "1"},
                {id: "1"},
                {__typename: "MyObj", id: "2"}
            ]) {
                ... on MyObj {
                    id
                }
            }
        }"#;
    let response = schema.execute(query).await;
    assert_eq!(
        response.data,
        value!({ "_entities": [{ "id": "1" }, null, null, null, { "id": "2" }] })
    );
    let mut errors = response
        .errors
        .into_iter()
        .map(|err| (err.path().to_vec(), err.message))
        .collect::<Vec<_>>();
    errors.sort_by_key(|(path, _)| format!("{path:?}"));
    let path = |idx| {
        vec![
            PathSegment::Field("_entities".to_owned()),
            PathSegment::Index(idx),
        ]
    };
    assert_eq!(
        errors,
        [
            (path(1), "Not found".to_string()),
            (
                path(2),
                "No entity resolver takes this representation.".to_string()
            ),
            (
                path(3),
                r#""__typename" must be an existing string."#.to_string()
            ),
        ]
    );
}

#[tokio::test]
pub async fn test_entity_that_is_not_there() {
    #[derive(SimpleObject)]
    struct MyObj {
        id: i32,
    }

    struct Query;

    #[Object]
    impl Query {
        #[graphql(entity)]
        async fn find_obj(&self, id: i32) -> Option<MyObj> {
            (id == 1).then_some(MyObj { id })
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let query = r#"{
            _entities(representations: [{__typename: "MyObj", id: 2}, {__typename: "MyObj", id: 1}]) {
                ... on MyObj { id }
            }
        }"#;
    assert_eq!(
        schema.execute(query).await.into_result().unwrap().data,
        value!({ "_entities": [null, { "id": 1 }] })
    );
}

#[tokio::test]
pub async fn test_service() {
    #[derive(SimpleObject)]
    struct Query {
        value: i32,
    }

    let schema = Schema::build(Query { value: 1 }, EmptyMutation, EmptySubscription)
        .enable_federation()
        .finish()
        .unwrap();
    let query = r#"{ __type(name: "_Service") { fields { name type { kind ofType { name } } } } }"#;
    assert_eq!(
        schema.execute(query).await.into_result().unwrap().data,
        value!({
            "__type": {
                "fields": [
                    { "name": "sdl", "type": { "kind": "NON_NULL", "ofType": { "name": "String" } } },
                ]
            }
        })
    );
}

#[tokio::test]
pub async fn test_entity_union_of_an_interface() {
    #[derive(SimpleObject)]
    #[graphql(getters)]
    struct A {
        id: i32,
    }

    #[derive(SimpleObject)]
    #[graphql(getters)]
    struct B {
        id: i32,
    }

    #[derive(Interface)]
    #[graphql(field(name = "id", ty = "&i32"))]
    enum Node {
        A(A),
        B(B),
    }

    struct Query;

    #[Object]
    impl Query {
        #[graphql(entity)]
        async fn node(&self, id: i32) -> Node {
            Node::B(B { id })
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let query = r#"{
            __type(name: "_Entity") { possibleTypes { name kind } }
            _entities(representations: [{__typename: "Node", id: 7}]) {
                __typename
                ... on Node { id }
            }
        }"#;
    assert_eq!(
        schema.execute(query).await.into_result().unwrap().data,
        value!({
            "__type": {
                "possibleTypes": [
                    { "name": "A", "kind": "OBJECT" },
                    { "name": "B", "kind": "OBJECT" },
                ]
            },
            "_entities": [{ "__typename": "B", "id": 7 }]
        })
    );
}

/// What the text of a schema has to keep, whatever is in the strings.
#[tokio::test]
pub async fn test_federation_sdl() {
    #[derive(SimpleObject)]
    #[graphql(name = "Things")]
    struct Query {
        /// Says """hello""" and C:\new.
        #[graphql(tag = "a\\b\"c")]
        thing: Entity,
        #[graphql(deprecation = "Not \"good\".")]
        id: Id,
    }

    #[derive(SimpleObject)]
    #[graphql(getters)]
    struct Thing {
        id: i32,
    }

    #[derive(Interface)]
    #[graphql(field(name = "id", ty = "&i32"), tag = "inner")]
    enum Node {
        Thing(Thing),
    }

    #[derive(Interface)]
    #[graphql(field(name = "id", ty = "&i32"))]
    enum Entity {
        Node(Node),
    }

    struct Id;

    #[Scalar(specified_by_url = "https://example.com/id")]
    impl ScalarType for Id {
        fn parse(_value: Value) -> InputValueResult<Self> {
            Ok(Id)
        }

        fn to_value(&self) -> Value {
            Value::Null
        }
    }

    let schema = Schema::build(
        Query {
            thing: Entity::Node(Node::Thing(Thing { id: 1 })),
            id: Id,
        },
        EmptyMutation,
        EmptySubscription,
    )
    .enable_federation()
    .finish()
    .unwrap();
    let sdl = schema.sdl_with_options(SDLExportOptions::new().federation());
    for part in [
        "schema {\n\tquery: Things\n}\n",
        "interface Node implements Entity @tag(name: \"inner\") {",
        r#"Says \"""hello\""" and C:\new."#,
        r#"@tag(name: "a\\b\"c")"#,
        r#"@deprecated(reason: "Not \"good\".")"#,
        "type Thing implements Node & Entity {",
        r#"scalar Id @specifiedBy(url: "https://example.com/id")"#,
    ] {
        assert!(sdl.contains(part), "{part}\n---\n{sdl}");
    }
    graphql_turbo::parser::parse_schema(&sdl).unwrap();
}

#[tokio::test]
pub async fn test_entity_union() {
    #[derive(SimpleObject)]
    struct MyObj {
        a: i32,
    }

    struct Query;

    #[Object]
    impl Query {
        #[graphql(entity)]
        async fn find_obj(&self, _id: i32) -> MyObj {
            todo!()
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let query = r#"{
            __type(name: "_Entity") { possibleTypes { name } }
        }"#;
    assert_eq!(
        schema.execute(query).await.into_result().unwrap().data,
        value!({
            "__type": {
                "possibleTypes": [
                    {"name": "MyObj"},
                ]
            }
        })
    );
}

#[tokio::test]
pub async fn test_entity_shareable() {
    #[derive(SimpleObject)]
    struct MyObjFieldShareable {
        #[graphql(shareable)]
        field_shareable_a: i32,
    }

    #[derive(SimpleObject)]
    #[graphql(shareable)]
    struct MyObjShareable {
        a: i32,
    }

    struct Query;

    #[Object(extends)]
    impl Query {
        #[graphql(entity)]
        async fn find_obj_field_shareable(&self, _id: i32) -> MyObjFieldShareable {
            todo!()
        }
        #[graphql(entity)]
        async fn find_obj_shareable(&self, _id: i32) -> MyObjShareable {
            todo!()
        }
    }

    let schema_sdl = Schema::new(Query, EmptyMutation, EmptySubscription)
        .unwrap()
        .sdl_with_options(SDLExportOptions::new().federation());
    assert!(schema_sdl.contains("fieldShareableA: Int! @shareable"),);

    assert!(schema_sdl.contains(r#"MyObjShareable @key(fields: "id") @shareable"#),);
}

#[tokio::test]
pub async fn test_field_override_directive() {
    #[derive(SimpleObject)]
    struct MyObjFieldOverride {
        #[graphql(override_from = "AnotherSubgraph")]
        field_override_a: i32,
    }

    struct Query;

    #[Object(extends)]
    impl Query {
        #[graphql(entity)]
        async fn find_obj_field_override(&self, _id: i32) -> MyObjFieldOverride {
            todo!()
        }
    }

    let schema_sdl = Schema::new(Query, EmptyMutation, EmptySubscription)
        .unwrap()
        .sdl_with_options(SDLExportOptions::new().federation());
    assert!(schema_sdl.contains("fieldOverrideA: Int! @override(from: \"AnotherSubgraph\")"),);
}

#[tokio::test]
pub async fn test_entity_inaccessible() {
    struct MyCustomObjInaccessible;

    #[Object(inaccessible)]
    impl MyCustomObjInaccessible {
        async fn a(&self) -> i32 {
            todo!()
        }

        #[graphql(inaccessible)]
        async fn custom_object_inaccessible(&self) -> i32 {
            todo!()
        }
    }

    #[derive(SimpleObject)]
    struct MyObjFieldInaccessible {
        #[graphql(inaccessible)]
        obj_field_inaccessible_a: i32,
    }

    #[derive(SimpleObject)]
    #[graphql(inaccessible)]
    struct MyObjInaccessible {
        a: i32,
    }

    #[derive(InputObject)]
    struct MyInputObjFieldInaccessible {
        #[graphql(inaccessible)]
        input_field_inaccessible_a: i32,
    }

    #[derive(InputObject)]
    #[graphql(inaccessible)]
    struct MyInputObjInaccessible {
        a: i32,
    }

    #[derive(Enum, PartialEq, Eq, Copy, Clone)]
    enum MyEnumVariantInaccessible {
        #[graphql(inaccessible)]
        OptionAInaccessible,
        OptionB,
        OptionC,
    }

    #[derive(Enum, PartialEq, Eq, Copy, Clone)]
    #[graphql(inaccessible)]
    enum MyEnumInaccessible {
        OptionA,
        OptionB,
        OptionC,
    }

    #[derive(SimpleObject)]
    #[graphql(getters)]
    struct MyInterfaceObjA {
        inaccessible_interface_value: String,
    }

    #[derive(SimpleObject)]
    #[graphql(getters)]
    #[graphql(inaccessible)]
    struct MyInterfaceObjB {
        inaccessible_interface_value: String,
    }

    #[derive(Interface)]
    #[graphql(field(name = "inaccessible_interface_value", ty = "String", inaccessible))]
    #[graphql(inaccessible)]
    enum MyInterfaceInaccessible {
        MyInterfaceObjA(MyInterfaceObjA),
        MyInterfaceObjB(MyInterfaceObjB),
    }

    #[derive(Union)]
    #[graphql(inaccessible)]
    enum MyUnionInaccessible {
        MyInterfaceObjA(MyInterfaceObjA),
        MyInterfaceObjB(MyInterfaceObjB),
    }

    struct MyNumberInaccessible(i32);

    #[Scalar(inaccessible)]
    impl ScalarType for MyNumberInaccessible {
        fn parse(_value: Value) -> InputValueResult<Self> {
            todo!()
        }

        fn to_value(&self) -> Value {
            todo!()
        }
    }

    struct Query;

    #[Object(extends)]
    impl Query {
        #[graphql(entity)]
        async fn find_obj_field_inaccessible(&self, _id: i32) -> MyObjFieldInaccessible {
            todo!()
        }

        #[graphql(entity)]
        async fn find_obj_inaccessible(&self, _id: i32) -> MyObjInaccessible {
            todo!()
        }

        async fn enum_variant_inaccessible(&self, _id: i32) -> MyEnumVariantInaccessible {
            todo!()
        }

        async fn enum_inaccessible(&self, _id: i32) -> MyEnumInaccessible {
            todo!()
        }

        #[graphql(inaccessible)]
        async fn inaccessible_field(&self, _id: i32) -> i32 {
            todo!()
        }

        async fn inaccessible_argument(&self, #[graphql(inaccessible)] _id: i32) -> i32 {
            todo!()
        }

        async fn inaccessible_interface(&self) -> MyInterfaceInaccessible {
            todo!()
        }

        async fn inaccessible_union(&self) -> MyUnionInaccessible {
            todo!()
        }

        async fn inaccessible_scalar(&self) -> MyNumberInaccessible {
            todo!()
        }

        async fn inaccessible_input_field(&self, _value: MyInputObjFieldInaccessible) -> i32 {
            todo!()
        }

        async fn inaccessible_input(&self, _value: MyInputObjInaccessible) -> i32 {
            todo!()
        }

        async fn inaccessible_custom_object(&self) -> MyCustomObjInaccessible {
            todo!()
        }
    }

    let schema_sdl = Schema::new(Query, EmptyMutation, EmptySubscription)
        .unwrap()
        .sdl_with_options(SDLExportOptions::new().federation());

    // FIELD_DEFINITION
    assert!(schema_sdl.contains("inaccessibleField(id: Int!): Int! @inaccessible"));
    assert!(schema_sdl.contains("objFieldInaccessibleA: Int! @inaccessible"));
    assert!(schema_sdl.contains("inaccessibleInterfaceValue: String! @inaccessible"));
    assert!(schema_sdl.contains("customObjectInaccessible: Int! @inaccessible"));
    // INTERFACE
    assert!(schema_sdl.contains("interface MyInterfaceInaccessible @inaccessible"));
    // OBJECT
    assert!(schema_sdl.contains("type MyCustomObjInaccessible @inaccessible"));
    assert!(schema_sdl.contains(r#"type MyObjInaccessible @key(fields: "id") @inaccessible"#));
    assert!(
        schema_sdl
            .contains("type MyInterfaceObjB implements MyInterfaceInaccessible @inaccessible")
    );
    // UNION
    assert!(schema_sdl.contains("union MyUnionInaccessible @inaccessible ="));
    // ARGUMENT_DEFINITION
    assert!(schema_sdl.contains("inaccessibleArgument(id: Int! @inaccessible): Int!"));
    // SCALAR
    assert!(schema_sdl.contains("scalar MyNumberInaccessible @inaccessible"));
    // ENUM
    assert!(schema_sdl.contains("enum MyEnumInaccessible @inaccessible"));
    // ENUM_VALUE
    assert!(schema_sdl.contains("OPTION_A_INACCESSIBLE @inaccessible"));
    // INPUT_OBJECT
    assert!(schema_sdl.contains("input MyInputObjInaccessible @inaccessible"));
    // INPUT_FIELD_DEFINITION
    assert!(schema_sdl.contains("inputFieldInaccessibleA: Int! @inaccessible"));
    // no trailing spaces
    assert!(!schema_sdl.contains(" \n"));

    // compare to expected schema
    let path = std::path::Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap())
        .join("tests/schemas/test_entity_inaccessible.schema.graphql");
    let expected_schema = std::fs::read_to_string(&path).unwrap();
    if schema_sdl != expected_schema {
        std::fs::write(path, schema_sdl).unwrap();
        panic!("schema was not up-to-date. rerun")
    }
}

#[tokio::test]
pub async fn test_link_directive() {
    struct User {
        id: ID,
    }

    #[Object(extends)]
    impl User {
        #[graphql(external)]
        async fn id(&self) -> &ID {
            &self.id
        }

        async fn reviews(&self) -> Vec<Review> {
            todo!()
        }
    }

    struct Review;

    #[Object]
    impl Review {
        async fn body(&self) -> String {
            todo!()
        }

        async fn author(&self) -> User {
            todo!()
        }

        async fn product(&self) -> Product {
            todo!()
        }
    }

    struct Product {
        upc: String,
    }

    #[Object(extends)]
    impl Product {
        #[graphql(external)]
        async fn upc(&self) -> &str {
            &self.upc
        }

        async fn reviews(&self) -> Vec<Review> {
            todo!()
        }
    }

    struct Query;

    #[Object]
    impl Query {
        #[graphql(entity)]
        async fn find_user_by_id(&self, id: ID) -> User {
            User { id }
        }

        #[graphql(entity)]
        async fn find_product_by_upc(&self, upc: String) -> Product {
            Product { upc }
        }
    }

    let schema_sdl = Schema::build(Query, EmptyMutation, EmptySubscription)
        .finish()
        .unwrap()
        .sdl_with_options(SDLExportOptions::new().federation());

    let path = std::path::Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap())
        .join("tests/schemas/test_fed2_link.schema.graphqls");
    let expected_schema = std::fs::read_to_string(&path).unwrap();
    if schema_sdl != expected_schema {
        std::fs::write(path, schema_sdl).unwrap();
        panic!("schema was not up-to-date. verify changes and re-run if correct.")
    }
}

#[tokio::test]
pub async fn test_entity_tag() {
    struct MyCustomObjTagged;

    #[Object(
        tag = "tagged",
        tag = "object",
        tag = "with",
        tag = "multiple",
        tag = "tags"
    )]
    impl MyCustomObjTagged {
        async fn a(&self) -> i32 {
            todo!()
        }

        #[graphql(tag = "tagged_custom_object_field")]
        async fn custom_object_tagged(&self) -> i32 {
            todo!()
        }
    }

    #[derive(SimpleObject)]
    struct MyObjFieldTagged {
        #[graphql(tag = "tagged_field")]
        obj_field_tagged_a: i32,
    }

    #[derive(SimpleObject)]
    #[graphql(tag = "tagged_simple_object")]
    struct MyObjTagged {
        a: i32,
    }

    #[derive(InputObject)]
    struct MyInputObjFieldTagged {
        #[graphql(tag = "tagged_input_object_field")]
        input_field_tagged_a: i32,
    }

    #[derive(InputObject)]
    #[graphql(tag = "input_object_tag")]
    struct MyInputObjTagged {
        a: i32,
    }

    #[derive(Enum, PartialEq, Eq, Copy, Clone)]
    enum MyEnumVariantTagged {
        #[graphql(tag = "tagged_enum_option")]
        OptionATagged,
        OptionB,
        OptionC,
    }

    #[derive(Enum, PartialEq, Eq, Copy, Clone)]
    #[graphql(tag = "tagged_num")]
    enum MyEnumTagged {
        OptionA,
        OptionB,
        OptionC,
    }

    #[derive(SimpleObject)]
    #[graphql(getters)]
    struct MyInterfaceObjA {
        tagged_interface_value: String,
    }

    #[derive(SimpleObject)]
    #[graphql(getters)]
    #[graphql(tag = "interface_object")]
    struct MyInterfaceObjB {
        tagged_interface_value: String,
    }

    #[derive(Interface)]
    #[graphql(field(
        name = "tagged_interface_value",
        ty = "String",
        tag = "tagged_interface_field"
    ))]
    #[graphql(tag = "tagged_interface")]
    enum MyInterfaceTagged {
        MyInterfaceObjA(MyInterfaceObjA),
        MyInterfaceObjB(MyInterfaceObjB),
    }

    #[derive(Union)]
    #[graphql(tag = "tagged_union")]
    enum MyUnionTagged {
        MyInterfaceObjA(MyInterfaceObjA),
        MyInterfaceObjB(MyInterfaceObjB),
    }

    struct MyNumberTagged(i32);

    #[Scalar(tag = "tagged_scalar")]
    impl ScalarType for MyNumberTagged {
        fn parse(_value: Value) -> InputValueResult<Self> {
            todo!()
        }

        fn to_value(&self) -> Value {
            todo!()
        }
    }

    struct Query;

    #[Object(extends)]
    impl Query {
        #[graphql(entity)]
        async fn find_obj_field_tagged(&self, _id: i32) -> MyObjFieldTagged {
            todo!()
        }

        #[graphql(entity)]
        async fn find_obj_tagged(&self, _id: i32) -> MyObjTagged {
            todo!()
        }

        async fn enum_variant_tagged(&self, _id: i32) -> MyEnumVariantTagged {
            todo!()
        }

        async fn enum_tagged(&self, _id: i32) -> MyEnumTagged {
            todo!()
        }

        #[graphql(tag = "tagged_\"field\"")]
        async fn tagged_field(&self, _id: i32) -> i32 {
            todo!()
        }

        async fn tagged_argument(&self, #[graphql(tag = "tagged_argument")] _id: i32) -> i32 {
            todo!()
        }

        async fn tagged_interface(&self) -> MyInterfaceTagged {
            todo!()
        }

        async fn tagged_union(&self) -> MyUnionTagged {
            todo!()
        }

        async fn tagged_scalar(&self) -> MyNumberTagged {
            todo!()
        }

        async fn tagged_input_field(&self, _value: MyInputObjFieldTagged) -> i32 {
            todo!()
        }

        async fn tagged_input(&self, _value: MyInputObjTagged) -> i32 {
            todo!()
        }

        async fn tagged_custom_object(&self) -> MyCustomObjTagged {
            todo!()
        }
    }

    let schema_sdl = Schema::new(Query, EmptyMutation, EmptySubscription)
        .unwrap()
        .sdl_with_options(SDLExportOptions::new().federation());

    // FIELD_DEFINITION
    assert!(schema_sdl.contains(r#"taggedField(id: Int!): Int! @tag(name: "tagged_\"field\"")"#));
    assert!(schema_sdl.contains(r#"objFieldTaggedA: Int! @tag(name: "tagged_field")"#));
    assert!(
        schema_sdl
            .contains(r#"taggedInterfaceValue: String! @tag(name: "tagged_interface_field")"#)
    );
    assert!(
        schema_sdl.contains(r#"customObjectTagged: Int! @tag(name: "tagged_custom_object_field")"#)
    );
    // INTERFACE
    assert!(schema_sdl.contains(r#"interface MyInterfaceTagged @tag(name: "tagged_interface")"#));
    // OBJECT
    assert!(schema_sdl.contains(r#"type MyCustomObjTagged @tag(name: "tagged") @tag(name: "object") @tag(name: "with") @tag(name: "multiple") @tag(name: "tags") {"#));
    assert!(
        schema_sdl.contains(
            r#"type MyObjTagged @key(fields: "id") @tag(name: "tagged_simple_object") {"#
        )
    );
    assert!(schema_sdl.contains(
        r#"type MyInterfaceObjB implements MyInterfaceTagged @tag(name: "interface_object")"#
    ));
    // UNION
    assert!(schema_sdl.contains(r#"union MyUnionTagged @tag(name: "tagged_union") ="#));
    // ARGUMENT_DEFINITION
    assert!(schema_sdl.contains(r#"taggedArgument(id: Int! @tag(name: "tagged_argument")): Int!"#));
    // SCALAR
    assert!(schema_sdl.contains(r#"scalar MyNumberTagged @tag(name: "tagged_scalar")"#));
    // ENUM
    assert!(schema_sdl.contains(r#"enum MyEnumTagged @tag(name: "tagged_num")"#));
    // ENUM_VALUE
    assert!(schema_sdl.contains(r#"OPTION_A_TAGGED @tag(name: "tagged_enum_option")"#));
    // INPUT_OBJECT
    assert!(schema_sdl.contains(r#"input MyInputObjTagged @tag(name: "input_object_tag")"#));
    // INPUT_FIELD_DEFINITION
    assert!(
        schema_sdl.contains(r#"inputFieldTaggedA: Int! @tag(name: "tagged_input_object_field")"#)
    );
    // no trailing spaces
    assert!(!schema_sdl.contains(" \n"));

    // compare to expected schema
    let path = std::path::Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap())
        .join("tests/schemas/test_entity_tag.schema.graphql");
    let expected_schema = std::fs::read_to_string(&path).unwrap();
    if schema_sdl != expected_schema {
        std::fs::write(path, schema_sdl).unwrap();
        panic!("schema was not up-to-date. rerun")
    }
}

#[tokio::test]
pub async fn test_entity_requires_scopes() {
    struct MyCustomObjRequiresScoped;

    #[Object(
        requires_scopes = "requires scopes with",
        requires_scopes = "multiple scopes"
    )]
    impl MyCustomObjRequiresScoped {
        async fn a(&self) -> i32 {
            todo!()
        }

        #[graphql(requires_scopes = "custom:field")]
        async fn custom_object_requires_scoped(&self) -> i32 {
            todo!()
        }
    }

    #[derive(SimpleObject)]
    struct MyObjFieldRequiresScoped {
        #[graphql(
            requires_scopes = "fielda:scoped read:all",
            requires_scopes = "read:others"
        )]
        obj_field_requires_scoped_a: i32,
    }

    #[derive(SimpleObject)]
    #[graphql(requires_scopes = "myobj:read")]
    struct MyObjRequiresScoped {
        a: i32,
    }

    #[derive(Enum, PartialEq, Eq, Copy, Clone)]
    #[graphql(requires_scopes = "enum:read")]
    enum MyEnumRequiresScoped {
        OptionA,
        OptionB,
        OptionC,
    }

    #[derive(SimpleObject)]
    #[graphql(getters)]
    struct MyInterfaceObjA {
        requires_scoped_interface_value: String,
    }

    #[derive(SimpleObject)]
    #[graphql(getters)]
    #[graphql(requires_scopes = "objB:read")]
    struct MyInterfaceObjB {
        requires_scoped_interface_value: String,
    }

    #[derive(Interface)]
    #[graphql(field(
        name = "requires_scoped_interface_value",
        ty = "String",
        requires_scopes = "read:interface"
    ))]
    #[graphql(requires_scopes = "read:all")]
    enum MyInterfaceRequiresScoped {
        MyInterfaceObjA(MyInterfaceObjA),
        MyInterfaceObjB(MyInterfaceObjB),
    }

    struct MyNumberRequiresScoped(i32);

    #[Scalar(requires_scopes = "scalar:read")]
    impl ScalarType for MyNumberRequiresScoped {
        fn parse(_value: Value) -> InputValueResult<Self> {
            todo!()
        }

        fn to_value(&self) -> Value {
            todo!()
        }
    }

    #[derive(SimpleObject)]
    #[graphql(complex)]
    struct MyComplexObjRequiresScoped {
        complex_a: i32,
    }

    #[ComplexObject]
    impl MyComplexObjRequiresScoped {
        #[graphql(requires_scopes = "read:complex")]
        async fn complex_b(&self) -> i32 {
            self.complex_a
        }
    }

    struct Query;

    #[Object(extends)]
    impl Query {
        #[graphql(requires_scopes = "scoped:field")]
        async fn requires_scoped_field(&self, _id: i32) -> i32 {
            todo!()
        }

        #[graphql(entity)]
        async fn find_obj_field_requires_scoped(&self, _id: i32) -> MyObjFieldRequiresScoped {
            todo!()
        }

        #[graphql(entity)]
        async fn find_obj_requires_scoped(&self, _id: i32) -> MyObjRequiresScoped {
            todo!()
        }

        async fn requires_scoped_enum(&self, _id: i32) -> MyEnumRequiresScoped {
            todo!()
        }

        async fn requires_scoped_interface(&self) -> MyInterfaceRequiresScoped {
            todo!()
        }

        async fn requires_scoped_scalar(&self) -> MyNumberRequiresScoped {
            todo!()
        }

        async fn requires_scoped_custom_object(&self) -> MyCustomObjRequiresScoped {
            todo!()
        }

        async fn requires_scoped_complex_object(&self) -> MyComplexObjRequiresScoped {
            MyComplexObjRequiresScoped { complex_a: 10 }
        }
    }

    let schema_sdl = Schema::new(Query, EmptyMutation, EmptySubscription)
        .unwrap()
        .sdl_with_options(SDLExportOptions::new().federation());

    // FIELD_DEFINITION
    assert!(schema_sdl.contains(
        r#"requiresScopedField(id: Int!): Int! @requiresScopes(scopes: [["scoped:field"]])"#
    ));
    assert!(schema_sdl.contains(
        r#"objFieldRequiresScopedA: Int! @requiresScopes(scopes: [["fielda:scoped", "read:all"], ["read:others"]])"#
    ));
    assert!(schema_sdl.contains(
        r#"requiresScopedInterfaceValue: String! @requiresScopes(scopes: [["read:interface"]])"#
    ));
    assert!(schema_sdl.contains(
        r#"customObjectRequiresScoped: Int! @requiresScopes(scopes: [["custom:field"]])"#
    ));
    assert!(schema_sdl.contains(r#"complexB: Int! @requiresScopes(scopes: [["read:complex"]])"#));
    // INTERFACE
    assert!(schema_sdl.contains(
        r#"interface MyInterfaceRequiresScoped @requiresScopes(scopes: [["read:all"]])"#
    ));
    // OBJECT
    assert!(schema_sdl
        .contains(r#"type MyCustomObjRequiresScoped @requiresScopes(scopes: [["requires", "scopes", "with"], ["multiple", "scopes"]]) {"#));
    assert!(schema_sdl.contains(
        r#"type MyObjRequiresScoped @key(fields: "id") @requiresScopes(scopes: [["myobj:read"]]) {"#
    ));
    assert!(schema_sdl.contains(
        r#"type MyInterfaceObjB implements MyInterfaceRequiresScoped @requiresScopes(scopes: [["objB:read"]])"#
    ));
    // SCALAR
    assert!(
        schema_sdl.contains(
            r#"scalar MyNumberRequiresScoped @requiresScopes(scopes: [["scalar:read"]])"#
        )
    );
    // ENUM
    assert!(
        schema_sdl
            .contains(r#"enum MyEnumRequiresScoped @requiresScopes(scopes: [["enum:read"]])"#)
    );
    // no trailing spaces
    assert!(!schema_sdl.contains(" \n"));
}

#[tokio::test]
pub async fn test_interface_object() {
    #[derive(SimpleObject)]
    #[graphql(getters)]
    struct VariantA {
        pub id: u64,
    }

    #[derive(Interface)]
    #[graphql(field(name = "id", ty = "&u64"))]
    enum MyInterface {
        VariantA(VariantA),
    }

    #[derive(SimpleObject)]
    #[graphql(interface_object)]
    struct MyInterfaceObject1 {
        pub id: u64,
    }

    struct MyInterfaceObject2;

    #[Object(interface_object)]
    impl MyInterfaceObject2 {
        pub async fn id(&self) -> u64 {
            todo!()
        }
    }

    struct Query;

    #[Object(extends)]
    impl Query {
        #[graphql(entity)]
        async fn my_interface(&self, _id: u64) -> MyInterface {
            todo!()
        }

        #[graphql(entity)]
        async fn my_interface_object1(&self, _id: u64) -> MyInterfaceObject1 {
            todo!()
        }

        #[graphql(entity)]
        async fn my_interface_object2(&self, _id: u64) -> MyInterfaceObject2 {
            todo!()
        }
    }

    let schema_sdl = Schema::new(Query, EmptyMutation, EmptySubscription)
        .unwrap()
        .sdl_with_options(SDLExportOptions::new().federation());

    // Interface with @key directive
    assert!(schema_sdl.contains("interface MyInterface @key(fields: \"id\")"));

    // Object with @interfaceObject directive
    assert!(schema_sdl.contains("type MyInterfaceObject1 @key(fields: \"id\") @interfaceObject"));
    assert!(schema_sdl.contains("type MyInterfaceObject2 @key(fields: \"id\") @interfaceObject"));
}

#[tokio::test]
pub async fn test_unresolvable_entity() {
    #[derive(SimpleObject)]
    struct ResolvableObject {
        id: u64,
    }

    #[derive(SimpleObject)]
    #[graphql(unresolvable = "id")]
    struct SimpleExplicitUnresolvable {
        id: u64,
    }

    #[derive(SimpleObject)]
    #[graphql(unresolvable)]
    struct SimpleImplicitUnresolvable {
        a: u64,
        #[graphql(skip)]
        _skipped: bool,
    }

    struct ExplicitUnresolvable;

    #[Object(unresolvable = "id1 id2")]
    impl ExplicitUnresolvable {
        async fn id1(&self) -> u64 {
            todo!()
        }

        async fn id2(&self) -> u64 {
            todo!()
        }
    }

    struct ImplicitUnresolvable;

    #[Object(unresolvable)]
    impl ImplicitUnresolvable {
        async fn a(&self) -> &'static str {
            todo!()
        }

        async fn b(&self) -> bool {
            todo!()
        }

        #[graphql(skip)]
        async fn _skipped(&self) {}
    }

    struct Query;

    #[Object]
    impl Query {
        async fn simple_explicit_reference(&self, _id: u64) -> SimpleExplicitUnresolvable {
            todo!()
        }

        async fn simple_implicit_reference(&self, _a: u64) -> SimpleImplicitUnresolvable {
            todo!()
        }

        async fn explicit_reference(&self, _id1: u64, _id2: u64) -> ExplicitUnresolvable {
            todo!()
        }

        async fn implicit_unresolvable(&self, _a: String, _b: bool) -> ImplicitUnresolvable {
            todo!()
        }

        #[graphql(entity)]
        async fn object_entity(&self, _id: u64) -> ResolvableObject {
            todo!()
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let schema_sdl = schema.sdl_with_options(SDLExportOptions::new().federation());

    assert!(schema_sdl.contains(r#"type ResolvableObject @key(fields: "id")"#));
    assert!(
        schema_sdl
            .contains(r#"type SimpleExplicitUnresolvable @key(fields: "id", resolvable: false)"#)
    );
    assert!(
        schema_sdl
            .contains(r#"type SimpleImplicitUnresolvable @key(fields: "a", resolvable: false)"#)
    );
    assert!(
        schema_sdl
            .contains(r#"type ExplicitUnresolvable @key(fields: "id1 id2", resolvable: false)"#)
    );
    assert!(
        schema_sdl.contains(r#"type ImplicitUnresolvable @key(fields: "a b", resolvable: false)"#)
    );

    let query = r#"{
            __type(name: "_Entity") { possibleTypes { name } }
        }"#;
    assert_eq!(
        schema.execute(query).await.into_result().unwrap().data,
        value!({
            "__type": {
                "possibleTypes": [
                    {"name": "ResolvableObject"},
                ]
            }
        })
    );
}

#[tokio::test]
pub async fn test_entity_key_of_another_type() {
    struct Query;

    #[derive(SimpleObject)]
    struct Book {
        id: i32,
        title: String,
    }

    #[Object]
    impl Query {
        #[graphql(entity)]
        async fn by_shelf(&self, id: i32, shelf: i32) -> Book {
            let title = format!("shelf {shelf}");
            Book { id, title }
        }

        #[graphql(entity)]
        async fn by_id(&self, id: i32) -> Book {
            let title = "id".to_string();
            Book { id, title }
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let find = async |keys: &str| {
        let query = format!(
            r#"{{ _entities(representations: [{{ __typename: "Book", {keys} }}]) {{
                ... on Book {{ id title }}
            }} }}"#
        );
        schema.execute(query).await
    };
    assert_eq!(
        find("id: 1, shelf: 2").await.into_result().unwrap().data,
        value!({ "_entities": [{ "id": 1, "title": "shelf 2" }] })
    );
    assert_eq!(
        find("id: 1").await.into_result().unwrap().data,
        value!({ "_entities": [{ "id": 1, "title": "id" }] })
    );
    let errors = find(r#"id: "one""#).await.errors;
    assert_eq!(errors.len(), 1);
    assert_eq!(
        errors[0].message,
        r#"Expected input type "Int", found "one"."#
    );
}

#[tokio::test]
pub async fn test_interface_field_federation_directives() {
    #[derive(SimpleObject)]
    #[graphql(getters)]
    struct Parcel {
        weight: i32,
        cost: i32,
        owner: i32,
        plain: i32,
    }

    #[derive(Interface)]
    #[graphql(
        field(name = "weight", ty = "&i32", external),
        field(name = "cost", ty = "&i32", requires = "weight"),
        field(name = "owner", ty = "&i32", provides = "id", override_from = "Users"),
        field(name = "plain", ty = "&i32")
    )]
    enum Shipped {
        Parcel(Parcel),
    }

    struct Query;

    #[Object]
    impl Query {
        async fn shipped(&self) -> Shipped {
            todo!()
        }
    }

    let sdl = Schema::new(Query, EmptyMutation, EmptySubscription)
        .unwrap()
        .sdl_with_options(SDLExportOptions::new().federation());
    let start = sdl.find("interface Shipped {").expect("the interface");
    let interface = &sdl[start..start + sdl[start..].find('}').expect("its end")];
    let fields: Vec<_> = interface.lines().skip(1).map(str::trim).collect();
    assert_eq!(
        fields,
        [
            "weight: Int! @external",
            "cost: Int! @requires(fields: \"weight\")",
            "owner: Int! @provides(fields: \"id\") @override(from: \"Users\")",
            "plain: Int!",
        ]
    );
}

#[tokio::test]
pub async fn test_concrete_object_requires_scopes() {
    #[derive(SimpleObject)]
    #[graphql(concrete(name = "HeldInt", params(i32)), requires_scopes = "held:read")]
    struct Held<T: OutputType> {
        value: T,
    }

    struct Made<T>(T);

    #[Object(concrete(name = "MadeInt", params(i32)), requires_scopes = "made:read")]
    impl<T: OutputType> Made<T> {
        async fn value(&self) -> &T {
            &self.0
        }
    }

    struct Query;

    #[Object]
    impl Query {
        async fn held(&self) -> Held<i32> {
            todo!()
        }

        async fn made(&self) -> Made<i32> {
            todo!()
        }
    }

    let sdl = Schema::new(Query, EmptyMutation, EmptySubscription)
        .unwrap()
        .sdl_with_options(SDLExportOptions::new().federation());
    assert!(
        sdl.contains("type HeldInt @requiresScopes(scopes: [[\"held:read\"]])"),
        "{sdl}"
    );
    assert!(
        sdl.contains("type MadeInt @requiresScopes(scopes: [[\"made:read\"]])"),
        "{sdl}"
    );
}

#[tokio::test]
pub async fn test_subscription_argument_marks() {
    struct Query;

    #[Object]
    impl Query {
        async fn value(&self) -> i32 {
            0
        }
    }

    struct Subscription;

    #[Subscription]
    impl Subscription {
        async fn events(
            &self,
            #[graphql(inaccessible)] from: i32,
            #[graphql(tag = "internal")] to: i32,
        ) -> impl futures_util::Stream<Item = i32> {
            futures_util::stream::iter(from..to)
        }
    }

    let schema = Schema::build(Query, EmptyMutation, Subscription)
        .enable_subscription_in_federation()
        .finish()
        .unwrap();
    let sdl = schema.sdl_with_options(SDLExportOptions::new().federation());
    assert!(
        sdl.contains("events(from: Int! @inaccessible, to: Int! @tag(name: \"internal\")): Int!"),
        "{sdl}"
    );
}

/// The scalar of federation is `_Any`. One that is named `Any` is the user's.
#[test]
fn test_scalar_named_any() {
    struct Anything(Value);

    #[Scalar(name = "Any")]
    impl ScalarType for Anything {
        fn parse(value: Value) -> InputValueResult<Self> {
            Ok(Self(value))
        }

        fn to_value(&self) -> Value {
            self.0.clone()
        }
    }

    struct Query;

    #[Object]
    impl Query {
        async fn anything(&self) -> Anything {
            Anything(Value::Null)
        }
    }

    let sdl = Schema::new(Query, EmptyMutation, EmptySubscription)
        .unwrap()
        .sdl_with_options(SDLExportOptions::new().federation());
    assert!(sdl.contains("anything: Any!"), "{sdl}");
    assert_eq!(sdl.matches("scalar Any\n").count(), 1, "{sdl}");
    assert!(!sdl.contains("scalar _Any"), "{sdl}");
}

/// An entity that `cfg` takes away is not in the schema, and neither is what only it has.
#[tokio::test]
async fn entities_that_are_not_compiled() {
    #[derive(SimpleObject)]
    struct User {
        id: ID,
    }

    #[derive(SimpleObject)]
    struct Product {
        id: ID,
        name: String,
    }

    struct Query;

    #[Object]
    impl Query {
        async fn product(&self, id: ID) -> Product {
            Product {
                id,
                name: String::new(),
            }
        }

        #[cfg(all())]
        #[graphql(entity)]
        async fn user(&self, id: ID) -> User {
            User { id }
        }

        #[cfg(any())]
        #[graphql(entity)]
        async fn product_by_id(
            &self,
            #[graphql(validator(regex = "^[a-z]+$"))] id: String,
        ) -> Product {
            Product {
                id: id.into(),
                name: String::new(),
            }
        }

        // Its types are not there either.
        #[cfg(any())]
        #[graphql(entity)]
        async fn gone(&self, id: Missing) -> Gone {
            Gone { id }
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let sdl = schema.sdl_with_options(SDLExportOptions::new().federation());
    assert!(sdl.contains("type User @key(fields: \"id\")"), "{sdl}");
    assert!(sdl.contains("type Product {"), "{sdl}");
    let query = r#"{ _entities(representations: [{ __typename: "User", id: "1" }]) {
        ... on User { id }
    } }"#;
    assert_eq!(
        schema.execute(query).await.into_result().unwrap().data,
        value!({ "_entities": [{ "id": "1" }] })
    );
}

/// A key has the fields of an input object however it is wrapped. One that has itself in it
/// ends there, and a scalar has no fields, not even one whose value is an object.
#[test]
fn test_key_of_wrapped_inputs() {
    #[derive(InputObject)]
    struct Part {
        id: i32,
        next: Option<Box<Part>>,
        more: Vec<Leaf>,
    }

    #[derive(InputObject)]
    struct Leaf {
        v: Option<i32>,
    }

    #[derive(SimpleObject)]
    struct Found {
        id: i32,
    }

    struct Query;

    #[Object]
    impl Query {
        #[graphql(entity)]
        async fn find(
            &self,
            _parts: Option<Vec<Option<Part>>>,
            _json: Json<Vec<i32>>,
            _jsons: Option<Vec<Json<i32>>>,
            _leaf: Option<Leaf>,
        ) -> Option<Found> {
            None
        }
    }

    let sdl = Schema::new(Query, EmptyMutation, EmptySubscription)
        .unwrap()
        .sdl_with_options(SDLExportOptions::new().federation());
    assert!(
        sdl.contains(
            r#"type Found @key(fields: "parts { id next more { v } } json jsons leaf { v }") {"#
        ),
        "{sdl}"
    );
}
