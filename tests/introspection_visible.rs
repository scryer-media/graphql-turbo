// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

#![cfg(feature = "resolvers")]
#![allow(clippy::diverging_sub_expression)]

use futures_util::Stream;
use graphql_turbo::*;
use serde::Deserialize;

#[tokio::test]
pub async fn test_type_visible() {
    #[derive(SimpleObject)]
    #[graphql(visible = false)]
    struct MyObj {
        a: i32,
    }

    struct Query;

    #[Object]
    #[allow(unreachable_code)]
    impl Query {
        async fn obj(&self) -> MyObj {
            todo!()
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();

    assert_eq!(
        schema
            .execute(r#"{ __type(name: "MyObj") { name } }"#)
            .await
            .into_result()
            .unwrap()
            .data,
        value!({
            "__type": null,
        })
    );

    #[derive(Deserialize)]
    struct QueryResponse {
        #[serde(rename = "__schema")]
        schema: SchemaResponse,
    }

    #[derive(Deserialize)]
    struct SchemaResponse {
        types: Vec<TypeResponse>,
    }

    #[derive(Deserialize)]
    struct TypeResponse {
        name: String,
    }

    let resp: QueryResponse = from_value(
        schema
            .execute(r#"{ __schema { types { name } } }"#)
            .await
            .into_result()
            .unwrap()
            .data,
    )
    .unwrap();

    assert!(!resp.schema.types.into_iter().any(|ty| ty.name == "MyObj"));
}

#[tokio::test]
pub async fn test_field_visible() {
    #[derive(SimpleObject)]
    struct MyObj {
        a: i32,
        #[graphql(visible = false)]
        b: i32,
    }

    struct Query;

    #[Object]
    #[allow(unreachable_code)]
    impl Query {
        async fn obj(&self) -> MyObj {
            todo!()
        }

        #[graphql(visible = false)]
        async fn c(&self) -> i32 {
            todo!()
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();

    #[derive(Debug, Deserialize)]
    struct QueryResponse {
        #[serde(rename = "__type")]
        ty: TypeResponse,
    }

    #[derive(Debug, Deserialize)]
    struct TypeResponse {
        fields: Vec<FieldResponse>,
    }

    #[derive(Debug, Deserialize)]
    struct FieldResponse {
        name: String,
    }

    let resp: QueryResponse = from_value(
        schema
            .execute(r#"{ __type(name: "MyObj") { fields { name } } }"#)
            .await
            .into_result()
            .unwrap()
            .data,
    )
    .unwrap();
    assert_eq!(
        resp.ty
            .fields
            .iter()
            .map(|field| field.name.as_str())
            .collect::<Vec<_>>(),
        vec!["a"]
    );

    let resp: QueryResponse = from_value(
        schema
            .execute(r#"{ __type(name: "Query") { fields { name } } }"#)
            .await
            .into_result()
            .unwrap()
            .data,
    )
    .unwrap();
    assert_eq!(
        resp.ty
            .fields
            .iter()
            .map(|field| field.name.as_str())
            .collect::<Vec<_>>(),
        vec!["obj"]
    );
}

#[tokio::test]
pub async fn test_enum_value_visible() {
    #[derive(Enum, Eq, PartialEq, Copy, Clone)]
    enum MyEnum {
        A,
        B,
        #[graphql(visible = false)]
        C,
    }

    struct Query;

    #[Object]
    #[allow(unreachable_code)]
    impl Query {
        async fn e(&self) -> MyEnum {
            todo!()
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();

    #[derive(Debug, Deserialize)]
    struct QueryResponse {
        #[serde(rename = "__type")]
        ty: TypeResponse,
    }

    #[derive(Debug, Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct TypeResponse {
        enum_values: Vec<EnumValueResponse>,
    }

    #[derive(Debug, Deserialize)]
    struct EnumValueResponse {
        name: String,
    }

    let resp: QueryResponse = from_value(
        schema
            .execute(r#"{ __type(name: "MyEnum") { enumValues { name } } }"#)
            .await
            .into_result()
            .unwrap()
            .data,
    )
    .unwrap();
    assert_eq!(
        resp.ty
            .enum_values
            .iter()
            .map(|value| value.name.as_str())
            .collect::<Vec<_>>(),
        vec!["A", "B"]
    );
}

#[tokio::test]
pub async fn test_visible_fn() {
    mod nested {
        use graphql_turbo::Context;

        pub struct IsAdmin(pub bool);

        pub fn is_admin(ctx: &Context<'_>) -> bool {
            ctx.data_unchecked::<IsAdmin>().0
        }
    }

    use nested::IsAdmin;

    #[derive(SimpleObject)]
    #[graphql(visible = "nested::is_admin")]
    struct MyObj {
        a: i32,
    }

    struct Query;

    #[Object]
    #[allow(unreachable_code)]
    impl Query {
        async fn obj(&self) -> MyObj {
            todo!()
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();

    assert_eq!(
        schema
            .execute(Request::new(r#"{ __type(name: "MyObj") { name } }"#).data(IsAdmin(false)))
            .await
            .into_result()
            .unwrap()
            .data,
        value!({
            "__type": null,
        })
    );

    assert_eq!(
        schema
            .execute(Request::new(r#"{ __type(name: "MyObj") { name } }"#).data(IsAdmin(true)))
            .await
            .into_result()
            .unwrap()
            .data,
        value!({
            "__type": {
                "name": "MyObj",
            },
        })
    );
}

#[tokio::test]
pub async fn test_indirect_hiding_type() {
    #[derive(Enum, Eq, PartialEq, Copy, Clone)]
    enum MyEnum1 {
        A,
    }

    #[derive(Enum, Eq, PartialEq, Copy, Clone)]
    enum MyEnum2 {
        A,
    }

    struct MyDirective;

    impl CustomDirective for MyDirective {}

    #[Directive(location = "Field")]
    fn my_directive1(_a: MyEnum1) -> impl CustomDirective {
        MyDirective
    }

    #[Directive(location = "Field", visible = false)]
    fn my_directive2(_a: MyEnum2) -> impl CustomDirective {
        MyDirective
    }

    #[derive(SimpleObject)]
    struct MyObj1 {
        a: i32,
        b: MyObj2,
        c: MyObj3,
    }

    #[derive(SimpleObject)]
    struct MyObj2 {
        a: i32,
    }

    #[derive(SimpleObject)]
    #[graphql(getters)]
    struct MyObj3 {
        a: i32,
        #[graphql(visible = false)]
        b: MyObj5,
    }

    #[derive(SimpleObject)]
    #[graphql(getters)]
    #[graphql(visible = false)]
    struct MyObj4 {
        a: i32,
    }

    #[derive(SimpleObject)]
    struct MyObj5 {
        a: i32,
    }

    #[derive(InputObject)]
    struct MyInputObj1 {
        a: i32,
        b: MyInputObj2,
        c: MyInputObj3,
    }

    #[derive(InputObject)]
    struct MyInputObj2 {
        a: i32,
    }

    #[derive(InputObject)]
    struct MyInputObj3 {
        a: i32,
        #[graphql(visible = false)]
        b: MyInputObj4,
    }

    #[derive(InputObject)]
    struct MyInputObj4 {
        a: i32,
    }

    #[derive(InputObject)]
    struct MyInputObj5 {
        a: i32,
    }

    #[derive(Union)]
    enum MyUnion {
        MyObj3(MyObj3),
        MyObj4(MyObj4),
    }

    #[derive(Interface)]
    #[graphql(field(name = "a", ty = "&i32"))]
    enum MyInterface {
        MyObj3(MyObj3),
        MyObj4(MyObj4),
    }

    #[derive(Interface)]
    #[graphql(visible = false, field(name = "a", ty = "&i32"))]
    enum MyInterface2 {
        MyObj3(MyObj3),
        MyObj4(MyObj4),
    }

    struct Query;

    #[Object]
    #[allow(unreachable_code)]
    impl Query {
        #[graphql(visible = false)]
        async fn obj1(&self) -> MyObj1 {
            todo!()
        }

        async fn obj3(&self) -> MyObj3 {
            todo!()
        }

        #[graphql(visible = false)]
        async fn input_obj1(&self, _obj: MyInputObj1) -> i32 {
            todo!()
        }

        async fn input_obj3(&self, _obj: MyInputObj3) -> i32 {
            todo!()
        }

        async fn input_obj5(&self, #[graphql(visible = false)] _obj: Option<MyInputObj5>) -> i32 {
            todo!()
        }

        async fn union1(&self) -> MyUnion {
            todo!()
        }

        async fn interface1(&self) -> MyInterface {
            todo!()
        }

        async fn interface2(&self) -> MyInterface2 {
            todo!()
        }
    }

    let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
        .directive(my_directive1)
        .directive(my_directive2)
        .finish()
        .unwrap();
    assert_eq!(
        schema
            .execute(r#"{ __type(name: "MyObj1") { name } }"#)
            .await
            .into_result()
            .unwrap()
            .data,
        value!({ "__type": null })
    );
    assert_eq!(
        schema
            .execute(r#"{ __type(name: "MyObj2") { name } }"#)
            .await
            .into_result()
            .unwrap()
            .data,
        value!({ "__type": null })
    );
    assert_eq!(
        schema
            .execute(r#"{ __type(name: "MyObj3") { name } }"#)
            .await
            .into_result()
            .unwrap()
            .data,
        value!({ "__type": { "name": "MyObj3" } })
    );

    assert_eq!(
        schema
            .execute(r#"{ __type(name: "MyInputObj1") { name } }"#)
            .await
            .into_result()
            .unwrap()
            .data,
        value!({ "__type": null })
    );
    assert_eq!(
        schema
            .execute(r#"{ __type(name: "MyInputObj2") { name } }"#)
            .await
            .into_result()
            .unwrap()
            .data,
        value!({ "__type": null })
    );
    assert_eq!(
        schema
            .execute(r#"{ __type(name: "MyInputObj3") { name } }"#)
            .await
            .into_result()
            .unwrap()
            .data,
        value!({ "__type": { "name": "MyInputObj3" } })
    );

    assert_eq!(
        schema
            .execute(r#"{ __type(name: "MyUnion") { possibleTypes { name } } }"#)
            .await
            .into_result()
            .unwrap()
            .data,
        value!({ "__type": { "possibleTypes": [{ "name": "MyObj3" }] } })
    );

    assert_eq!(
        schema
            .execute(r#"{ __type(name: "MyInterface") { possibleTypes { name } } }"#)
            .await
            .into_result()
            .unwrap()
            .data,
        value!({ "__type": { "possibleTypes": [{ "name": "MyObj3" }] } })
    );

    assert_eq!(
        schema
            .execute(r#"{ __type(name: "MyInterface2") { name } }"#)
            .await
            .into_result()
            .unwrap()
            .data,
        value!({ "__type": null })
    );

    assert_eq!(
        schema
            .execute(r#"{ __type(name: "MyObj3") { interfaces { name } } }"#)
            .await
            .into_result()
            .unwrap()
            .data,
        value!({ "__type": { "interfaces": [{ "name": "MyInterface" }] } })
    );

    assert_eq!(
        schema
            .execute(r#"{ __type(name: "MyObj3") { fields { name } } }"#)
            .await
            .into_result()
            .unwrap()
            .data,
        value!({ "__type": { "fields": [
            { "name": "a" },
        ]}})
    );

    assert_eq!(
        schema
            .execute(r#"{ __type(name: "MyObj5") { name } }"#)
            .await
            .into_result()
            .unwrap()
            .data,
        value!({ "__type": null })
    );

    assert_eq!(
        schema
            .execute(r#"{ __type(name: "MyInputObj3") { inputFields { name } } }"#)
            .await
            .into_result()
            .unwrap()
            .data,
        value!({ "__type": { "inputFields": [
            { "name": "a" },
        ]}})
    );

    assert_eq!(
        schema
            .execute(r#"{ __type(name: "MyInputObj4") { name } }"#)
            .await
            .into_result()
            .unwrap()
            .data,
        value!({ "__type": null })
    );

    assert_eq!(
        schema
            .execute(r#"{ __type(name: "MyInputObj5") { name } }"#)
            .await
            .into_result()
            .unwrap()
            .data,
        value!({ "__type": null })
    );

    assert_eq!(
        schema
            .execute(r#"{ __type(name: "MyEnum1") { name } }"#)
            .await
            .into_result()
            .unwrap()
            .data,
        value!({ "__type": { "name": "MyEnum1" } })
    );

    assert_eq!(
        schema
            .execute(r#"{ __type(name: "MyEnum2") { name } }"#)
            .await
            .into_result()
            .unwrap()
            .data,
        value!({ "__type": null })
    );
}

#[tokio::test]
pub async fn root() {
    struct Query;

    #[Object]
    #[allow(unreachable_code)]
    impl Query {
        async fn value(&self) -> i32 {
            todo!()
        }
    }

    struct Mutation;

    #[Object(visible = false)]
    #[allow(unreachable_code)]
    impl Mutation {
        async fn value(&self) -> i32 {
            todo!()
        }
    }

    struct Subscription;

    #[Subscription(visible = false)]
    #[allow(unreachable_code)]
    impl Subscription {
        async fn value(&self) -> impl Stream<Item = i32> {
            futures_util::stream::iter(vec![1, 2, 3])
        }
    }

    let schema = Schema::new(Query, Mutation, Subscription).unwrap();
    assert_eq!(
        schema
            .execute(r#"{ __type(name: "Mutation") { name } }"#)
            .await
            .into_result()
            .unwrap()
            .data,
        value!({ "__type": null })
    );

    let schema = Schema::new(Query, Mutation, Subscription).unwrap();
    assert_eq!(
        schema
            .execute(r#"{ __schema { mutationType { name } } }"#)
            .await
            .into_result()
            .unwrap()
            .data,
        value!({ "__schema": { "mutationType": null } })
    );

    assert_eq!(
        schema
            .execute(r#"{ __type(name: "Subscription") { name } }"#)
            .await
            .into_result()
            .unwrap()
            .data,
        value!({ "__type": null })
    );

    let schema = Schema::new(Query, Mutation, Subscription).unwrap();
    assert_eq!(
        schema
            .execute(r#"{ __schema { subscriptionType { name } } }"#)
            .await
            .into_result()
            .unwrap()
            .data,
        value!({ "__schema": { "subscriptionType": null } })
    );

    let schema = Schema::new(Query, Mutation, Subscription).unwrap();
    assert_eq!(
        schema
            .execute(r#"{ __schema { queryType { name } } }"#)
            .await
            .into_result()
            .unwrap()
            .data,
        value!({ "__schema": { "queryType": { "name": "Query" } } })
    );
}

/// The answer to a query for the schema is kept, which nothing but the time may show.
mod kept {
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    };

    use graphql_turbo::{
        extensions::{
            BoxFuture, Extension, ExtensionContext, ExtensionFactory, NextParseQuery, NextResolve,
            ResolveInfo,
        },
        parser::{parse_query, types::ExecutableDocument},
        *,
    };

    struct Query;

    #[Object]
    impl Query {
        async fn value(&self) -> i32 {
            1
        }

        #[graphql(deprecation = "Old")]
        async fn old(&self) -> i32 {
            2
        }
    }

    type Plain = Schema<Query, EmptyMutation, EmptySubscription>;

    fn schemas() -> [Plain; 2] {
        let schema = || Schema::build(Query, EmptyMutation, EmptySubscription);
        let cached = schema().document_cache(DocumentCacheOptions::default());
        [schema().finish().unwrap(), cached.finish().unwrap()]
    }

    async fn data<Q, M, S>(schema: &Schema<Q, M, S>, request: impl Into<Request>) -> Value
    where
        Q: ObjectType + 'static,
        M: ObjectType + 'static,
        S: SubscriptionType + 'static,
    {
        schema.execute(request).await.into_result().unwrap().data
    }

    #[cfg(feature = "resolvers")]
    #[tokio::test]
    async fn every_query_has_its_own_answer() {
        for schema in schemas() {
            for _ in 0..3 {
                for (query, expected) in [
                    (
                        "{ __schema { queryType { name } } }",
                        value!({ "__schema": { "queryType": { "name": "Query" } } }),
                    ),
                    (
                        "{ __schema { queryType { name } } value }",
                        value!({ "__schema": { "queryType": { "name": "Query" } }, "value": 1 }),
                    ),
                    (
                        "{ a: __schema { queryType { ...T } } } fragment T on __Type { kind }",
                        value!({ "a": { "queryType": { "kind": "OBJECT" } } }),
                    ),
                    (
                        "{ __schema { queryType { name } } __schema { queryType { kind } } }",
                        value!({ "__schema": { "queryType": { "name": "Query", "kind": "OBJECT" } } }),
                    ),
                    (
                        "{ __schema { queryType { name } } ...Q } \
                         fragment Q on Query { __schema { queryType { kind } } }",
                        value!({ "__schema": { "queryType": { "name": "Query", "kind": "OBJECT" } } }),
                    ),
                    (
                        "{ __schema { mutationType { name } queryType { fields { name } } } }",
                        value!({ "__schema": {
                            "mutationType": null,
                            "queryType": { "fields": [{ "name": "value" }] },
                        } }),
                    ),
                    (
                        "{ __schema { queryType { fields(includeDeprecated: true) { name } } } }",
                        value!({ "__schema": {
                            "queryType": { "fields": [{ "name": "value" }, { "name": "old" }] },
                        } }),
                    ),
                ] {
                    // The second time it is known.
                    for _ in 0..2 {
                        assert_eq!(data(&schema, query).await, expected, "{query}");
                    }
                }
            }
        }
    }

    #[tokio::test]
    async fn what_a_request_decides_is_decided_each_time() {
        for schema in schemas() {
            for all in [true, false, true] {
                let with = |query: &str| {
                    Request::new(query).variables(Variables::from_value(value!({ "all": all })))
                };
                let mut names = vec![value!({ "name": "value" })];
                if all {
                    names.push(value!({ "name": "old" }));
                }
                let query = "query($all: Boolean!) { __schema { queryType { \
                             fields(includeDeprecated: $all) { name } } } }";
                assert_eq!(
                    data(&schema, with(query)).await,
                    value!({ "__schema": { "queryType": { "fields": (Value::List(names)) } } })
                );

                let query = "query($all: Boolean!) { __schema { queryType { \
                             name kind @include(if: $all) } } }";
                let expected = if all {
                    value!({ "name": "Query", "kind": "OBJECT" })
                } else {
                    value!({ "name": "Query" })
                };
                assert_eq!(
                    data(&schema, with(query)).await,
                    value!({ "__schema": { "queryType": (expected) } })
                );
            }

            let query = "{ __schema { queryType { name } } }";
            for _ in 0..2 {
                assert!(schema.execute(query).await.is_ok());
                let request = Request::new(query).disable_introspection();
                let response = schema.execute(request).await;
                assert_eq!(
                    response.errors[0].code,
                    Some(ErrorCode::IntrospectionDisabled)
                );
            }

            // Its text says something else.
            let mut request = Request::new(query);
            request.set_parsed_query(parse_query("{ __schema { queryType { kind } } }").unwrap());
            assert_eq!(
                data(&schema, request).await,
                value!({ "__schema": { "queryType": { "kind": "OBJECT" } } })
            );
        }
    }

    struct IsAdmin(bool);

    fn is_admin(ctx: &Context<'_>) -> bool {
        ctx.data_unchecked::<IsAdmin>().0
    }

    #[tokio::test]
    async fn rules_are_asked_each_time() {
        struct Fields;

        #[Object]
        impl Fields {
            async fn value(&self) -> i32 {
                1
            }

            #[graphql(visible = "is_admin")]
            async fn secret(&self) -> i32 {
                2
            }
        }

        struct Argument;

        #[Object]
        impl Argument {
            async fn value(&self, #[graphql(visible = "is_admin", default)] by: i32) -> i32 {
                by
            }
        }

        #[derive(Enum, Clone, Copy, PartialEq, Eq)]
        enum Kind {
            Open,
            #[graphql(visible = "is_admin")]
            Secret,
        }

        #[derive(InputObject)]
        struct By {
            #[graphql(default)]
            value: i32,
            #[graphql(visible = "is_admin", default)]
            secret: i32,
        }

        #[derive(SimpleObject)]
        #[graphql(visible = "is_admin")]
        struct Hidden {
            value: i32,
        }

        struct Types;

        #[Object]
        impl Types {
            async fn kind(&self) -> Kind {
                Kind::Open
            }

            async fn by(&self, by: By) -> i32 {
                by.value + by.secret
            }

            async fn hidden(&self) -> Option<Hidden> {
                None
            }
        }

        async fn check<Q: ObjectType + 'static>(root: Q, query: &str, seen: [&str; 2]) {
            let schema = Schema::new(root, EmptyMutation, EmptySubscription).unwrap();
            for _ in 0..2 {
                for (admin, seen) in [(false, seen[0]), (true, seen[1])] {
                    let request = Request::new(query).data(IsAdmin(admin));
                    let names = data(&schema, request).await.to_string();
                    let names: Vec<_> = names.split('"').skip(1).step_by(2).collect();
                    assert_eq!(names.join(" "), seen, "{query}");
                }
            }
        }

        check(
            Fields,
            "{ __schema { queryType { fields { name } } } }",
            ["value", "value secret"],
        )
        .await;
        check(
            Argument,
            "{ __schema { queryType { fields { args { name } } } } }",
            ["", "by"],
        )
        .await;
        let query = "{ __schema { types { enumValues { name } inputFields { name } } } }";
        let schema = Schema::new(Types, EmptyMutation, EmptySubscription).unwrap();
        for _ in 0..2 {
            for admin in [false, true] {
                let request = Request::new(query).data(IsAdmin(admin));
                let names = data(&schema, request).await.to_string();
                assert_eq!(names.contains("SECRET"), admin);
                assert_eq!(names.contains("secret"), admin);
                let request = Request::new("{ __schema { types { name } } }").data(IsAdmin(admin));
                let names = data(&schema, request).await.to_string();
                assert_eq!(names.contains("Hidden"), admin);
            }
        }
    }

    struct Count(Arc<AtomicUsize>);

    impl ExtensionFactory for Count {
        fn create(&self) -> Arc<dyn Extension> {
            Arc::new(Self(self.0.clone()))
        }
    }

    impl Extension for Count {
        fn resolve<'a>(
            &'a self,
            ctx: &'a ExtensionContext<'_>,
            info: ResolveInfo<'a>,
            next: NextResolve<'a>,
        ) -> BoxFuture<'a, ServerResult<Option<Value>>> {
            Box::pin(async move {
                self.0.fetch_add(1, Ordering::Relaxed);
                next.run(ctx, info).await
            })
        }
    }

    struct Replace(Arc<Mutex<&'static str>>);

    impl ExtensionFactory for Replace {
        fn create(&self) -> Arc<dyn Extension> {
            Arc::new(Self(self.0.clone()))
        }
    }

    impl Extension for Replace {
        fn parse_query<'a>(
            &'a self,
            _: &'a ExtensionContext<'_>,
            _: &'a str,
            _: &'a Variables,
            _: NextParseQuery<'a>,
        ) -> BoxFuture<'a, ServerResult<Arc<ExecutableDocument>>> {
            Box::pin(async move { Ok(Arc::new(parse_query(*self.0.lock().unwrap())?)) })
        }
    }

    #[tokio::test]
    async fn extensions_see_what_they_did() {
        let count = Arc::new(AtomicUsize::new(0));
        let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
            .extension(Count(count.clone()))
            .finish()
            .unwrap();
        for times in 1..=3 {
            data(&schema, "{ __schema { queryType { name } } }").await;
            assert_eq!(count.load(Ordering::Relaxed), 3 * times);
        }

        let query = Arc::new(Mutex::new("{ __schema { queryType { name } } }"));
        let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
            .extension(Replace(query.clone()))
            .finish()
            .unwrap();
        for (other, expected) in [
            (
                "{ __schema { queryType { name } } }",
                value!({ "name": "Query" }),
            ),
            (
                "{ __schema { queryType { kind } } }",
                value!({ "kind": "OBJECT" }),
            ),
        ] {
            *query.lock().unwrap() = other;
            assert_eq!(
                data(&schema, "{ __schema { queryType { name } } }").await,
                value!({ "__schema": { "queryType": (expected) } })
            );
        }
    }

    #[cfg(feature = "resolvers")]
    #[tokio::test]
    async fn directives_of_the_application_run_each_time() {
        struct Hide(Arc<AtomicUsize>);

        impl CustomDirective for Hide {
            fn resolve_field<'a>(
                &'a self,
                _: &'a Context<'_>,
                resolve: ResolveFut<'a>,
            ) -> BoxFuture<'a, ServerResult<Option<Value>>> {
                self.0.fetch_add(1, Ordering::Relaxed);
                Box::pin(resolve)
            }
        }

        static CALLS: std::sync::LazyLock<Arc<AtomicUsize>> =
            std::sync::LazyLock::new(Arc::default);

        #[Directive(location = "Field")]
        fn counted() -> impl CustomDirective {
            Hide(CALLS.clone())
        }

        let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
            .directive(counted)
            .finish()
            .unwrap();
        for times in 1..=3 {
            data(&schema, "{ __schema { queryType { name @counted } } }").await;
            assert_eq!(CALLS.load(Ordering::Relaxed), times);
        }
    }

    #[cfg(feature = "dynamic-schema")]
    #[tokio::test]
    async fn of_a_schema_made_at_run_time() {
        use graphql_turbo::dynamic::{self, Field, FieldFuture, Object, TypeRef};

        let field = Field::new("value", TypeRef::named(TypeRef::INT), |_| {
            FieldFuture::new(async { Ok(Some(Value::from(1))) })
        });
        let schema = dynamic::Schema::build("Root", None, None)
            .register(Object::new("Root").field(field))
            .finish()
            .unwrap();
        for part in ["name", "kind", "name", "name"] {
            let expected = if part == "name" { "Root" } else { "OBJECT" };
            let query = format!("{{ value __schema {{ queryType {{ {part} }} }} }}");
            let response = schema.execute(query).await.into_result().unwrap();
            let expected = value!({ (part): expected });
            assert_eq!(
                response.data,
                value!({ "value": 1, "__schema": { "queryType": (expected) } })
            );
        }
    }
}

/// What is visible only leads to what is visible: a type that is hidden is not found
/// through a field, an argument or an input field that has it.
mod closed {
    use super::*;

    struct IsAdmin(bool);

    fn is_admin(ctx: &Context<'_>) -> bool {
        ctx.data_unchecked::<IsAdmin>().0
    }

    fn never(_: &Context<'_>) -> bool {
        false
    }

    macro_rules! schema {
        ($visible:literal) => {{
            #[derive(SimpleObject)]
            #[graphql(visible = $visible)]
            struct Secret {
                code: i32,
            }

            #[derive(InputObject)]
            #[graphql(visible = $visible)]
            struct SecretInput {
                code: i32,
            }

            #[derive(Enum, Clone, Copy, PartialEq, Eq)]
            #[graphql(visible = $visible)]
            enum SecretKind {
                A,
            }

            #[derive(InputObject)]
            struct Open {
                value: Option<i32>,
                kind: Option<SecretKind>,
                inner: Option<Vec<SecretInput>>,
            }

            #[derive(SimpleObject)]
            #[graphql(getters)]
            struct Plain {
                value: i32,
                secret: Option<Secret>,
            }

            #[derive(Interface)]
            #[graphql(
                field(name = "value", ty = "&i32"),
                field(name = "secret", ty = "&Option<Secret>")
            )]
            enum Any {
                Plain(Plain),
            }

            struct Marked;

            impl CustomDirective for Marked {}

            #[Directive(location = "Field")]
            fn marked(_by: Option<i32>, _kind: Option<SecretKind>) -> impl CustomDirective {
                Marked
            }

            struct Query;

            #[Object]
            impl Query {
                async fn plain(&self, open: Option<Open>, kind: Option<SecretKind>) -> i32 {
                    let _ = (open.map(|it| (it.value, it.kind, it.inner)), kind);
                    1
                }

                async fn any(&self) -> Option<Any> {
                    Some(
                        Plain {
                            value: 1,
                            secret: Some(Secret { code: 5 }),
                        }
                        .into(),
                    )
                }

                async fn secret(&self) -> Option<Secret> {
                    Some(Secret { code: 5 })
                }

                async fn secrets(&self) -> Vec<Secret> {
                    Vec::new()
                }

                async fn kinds(&self) -> Option<Vec<Vec<SecretKind>>> {
                    None
                }
            }

            Schema::build(Query, EmptyMutation, EmptySubscription)
                .directive(marked)
                .finish()
                .unwrap()
                .into_any()
        }};
    }

    const EVERYTHING: &str = "{ __schema {
        types { name
            fields { name args { ...A } type { ...T } }
            inputFields { ...A }
            enumValues { name }
            possibleTypes { name }
            interfaces { name }
        }
        directives { name args { ...A } }
    } }
    fragment A on __InputValue { name type { ...T } }
    fragment T on __Type { name fields { name } inputFields { name } enumValues { name }
        ofType { name fields { name } inputFields { name } enumValues { name }
            ofType { name fields { name } inputFields { name } enumValues { name }
                ofType { name fields { name } ofType { name enumValues { name } } } } } }";

    async fn data(schema: &AnyExecutor, query: &str, admin: bool) -> serde_json::Value {
        let request = Request::new(query).data(IsAdmin(admin));
        let response = schema.execute(request).await;
        serde_json::to_value(response.into_result().unwrap().data).unwrap()
    }

    fn names(list: &serde_json::Value) -> Vec<&str> {
        let list = list.as_array().unwrap().iter();
        list.map(|it| it["name"].as_str().unwrap()).collect()
    }

    async fn is_hidden(schema: &AnyExecutor) {
        let text = data(schema, EVERYTHING, false).await.to_string();
        assert!(!text.contains("Secret"), "{text}");
        assert!(!text.contains("secret"), "{text}");
        assert!(!text.contains("code"), "{text}");

        let query = "{
            query: __type(name: \"Query\") { fields { name args { name } } }
            plain: __type(name: \"Plain\") { fields { name } }
            any: __type(name: \"Any\") { fields { name } }
            open: __type(name: \"Open\") { inputFields { name } }
            __schema { directives { name args { name } } }
        }";
        let data = data(schema, query, false).await;
        assert_eq!(names(&data["query"]["fields"]), ["plain", "any"]);
        assert_eq!(names(&data["query"]["fields"][0]["args"]), ["open"]);
        assert_eq!(names(&data["plain"]["fields"]), ["value"]);
        assert_eq!(names(&data["any"]["fields"]), ["value"]);
        assert_eq!(names(&data["open"]["inputFields"]), ["value"]);
        let directives = data["__schema"]["directives"].as_array().unwrap();
        let marked = directives.iter().find(|it| it["name"] == "marked").unwrap();
        assert_eq!(names(&marked["args"]), ["by"]);
    }

    #[tokio::test]
    async fn a_type_that_is_always_hidden() {
        let schema = schema!(false);
        for _ in 0..2 {
            is_hidden(&schema).await;
        }
    }

    #[tokio::test]
    async fn a_type_that_a_function_hides() {
        is_hidden(&schema!("never")).await;
        let schema = schema!("is_admin");
        for _ in 0..2 {
            is_hidden(&schema).await;
            let query = "{ __type(name: \"Query\") {
                fields { name args { name } type { name ofType { name } } } } }";
            let data = data(&schema, query, true).await;
            let fields = &data["__type"]["fields"];
            assert_eq!(
                names(fields),
                ["plain", "any", "secret", "secrets", "kinds"]
            );
            assert_eq!(names(&fields[0]["args"]), ["open", "kind"]);
            assert_eq!(fields[2]["type"]["name"], "Secret");
        }
    }

    /// Being hidden is not a guard. Whoever knows the name can use it.
    #[tokio::test]
    async fn a_hidden_type_can_still_be_asked_for() {
        let data = data(&schema!(false), "{ secret { code } }", false).await;
        assert_eq!(data, serde_json::json!({ "secret": { "code": 5 } }));
    }
}
