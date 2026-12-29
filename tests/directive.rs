// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

#![cfg(feature = "resolvers")]

use graphql_turbo::*;
use serde::{Deserialize, Serialize};

#[tokio::test]
pub async fn test_directive_skip() {
    struct Query;

    #[Object]
    impl Query {
        pub async fn value(&self) -> i32 {
            10
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let data = schema
        .execute(
            r#"
            fragment A on Query {
                value5: value @skip(if: true)
                value6: value @skip(if: false)
            }

            query {
                value1: value @skip(if: true)
                value2: value @skip(if: false)
                ... @skip(if: true) {
                    value3: value
                }
                ... @skip(if: false) {
                    value4: value
                }
                ... A
            }
        "#,
        )
        .await
        .into_result()
        .unwrap()
        .data;
    assert_eq!(
        data,
        value!({
            "value2": 10,
            "value4": 10,
            "value6": 10,
        })
    );
}

#[tokio::test]
pub async fn test_directive_include() {
    struct Query;

    #[Object]
    impl Query {
        pub async fn value(&self) -> i32 {
            10
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let resp = schema
        .execute(
            r#"
            {
                value1: value @include(if: true)
                value2: value @include(if: false)
            }
        "#,
        )
        .await;
    assert_eq!(
        resp.data,
        value!({
            "value1": 10,
        })
    );
}

#[tokio::test]
pub async fn test_directive_skip_and_include() {
    struct Query;

    #[Object]
    impl Query {
        pub async fn value(&self) -> i32 {
            10
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let data = schema
        .execute(
            r#"
            fragment A on Query {
                value5: value @skip(if: false) @include(if: true)
                value6: value @skip(if: true) @include(if: true)
                value7: value @skip(if: false) @include(if: false)
                value8: value @skip(if: true) @include(if: false)
            }

            query {
                value1: value @skip(if: false) @include(if: true)
                value2: value @skip(if: true) @include(if: true)
                value3: value @skip(if: false) @include(if: false)
                value4: value @skip(if: true) @include(if: false)
                ... @skip(if: false) @include(if: true) {
                    value9: value
                }
                ... @skip(if: true) @include(if: true) {
                    value10: value
                }
                ... @skip(if: false) @include(if: false) {
                    value11: value
                }
                ... @skip(if: true) @include(if: false) {
                    value12: value
                }
                ... A
            }
        "#,
        )
        .await
        .into_result()
        .unwrap()
        .data;
    assert_eq!(
        data,
        value!({
            "value1": 10,
            "value5": 10,
            "value9": 10,
        })
    );
}

#[tokio::test]
pub async fn test_directive_skip_and_include_with_variable_defaults() {
    struct Query;

    #[Object]
    impl Query {
        pub async fn value(&self) -> i32 {
            10
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let data = schema
        .execute(Request::new(
            r#"
            query($skip: Boolean = false, $include: Boolean = true) {
                value1: value @skip(if: $skip) @include(if: $include)
                value2: value @skip(if: true) @include(if: $include)
                value3: value @skip(if: $skip) @include(if: false)
                ... @skip(if: $skip) @include(if: $include) {
                    value4: value
                }
                ... @skip(if: true) @include(if: $include) {
                    value5: value
                }
                ... @skip(if: $skip) @include(if: false) {
                    value6: value
                }
            }
        "#,
        ))
        .await
        .into_result()
        .unwrap()
        .data;
    assert_eq!(
        data,
        value!({
            "value1": 10,
            "value4": 10,
        })
    );
}

#[tokio::test]
pub async fn test_custom_directive() {
    struct Concat {
        prefix: String,
        suffix: String,
    }

    impl CustomDirective for Concat {
        fn resolve_field<'a>(
            &'a self,
            _ctx: &'a Context<'_>,
            resolve: ResolveFut<'a>,
        ) -> BoxFuture<'a, ServerResult<Option<Value>>> {
            Box::pin(async move {
                resolve.await.map(|value| {
                    value.map(|value| match value {
                        Value::String(str) => {
                            Value::String(self.prefix.clone() + &str + &self.suffix)
                        }
                        _ => value,
                    })
                })
            })
        }
    }

    #[Directive(location = "Field")]
    fn concat(prefix: String, suffix: String) -> impl CustomDirective {
        Concat { prefix, suffix }
    }

    struct Query;

    #[Object]
    impl Query {
        pub async fn value(&self) -> &'static str {
            "abc"
        }
    }

    let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
        .directive(concat)
        .finish()
        .unwrap();
    assert_eq!(
        schema
            .execute(r#"{ value @concat(prefix: "&", suffix: "*") }"#)
            .await
            .into_result()
            .unwrap()
            .data,
        value!({ "value": "&abc*" })
    );
}

#[tokio::test]
pub async fn an_argument_of_a_directive_is_processed_and_checked() {
    struct Suffix(String);

    impl CustomDirective for Suffix {
        fn resolve_field<'a>(
            &'a self,
            _ctx: &'a Context<'_>,
            resolve: ResolveFut<'a>,
        ) -> BoxFuture<'a, ServerResult<Option<Value>>> {
            Box::pin(async move {
                Ok(resolve.await?.map(|value| match value {
                    Value::String(text) => Value::String(text + &self.0),
                    value => value,
                }))
            })
        }
    }

    fn trim(text: &mut String) {
        *text = text.trim().to_owned();
    }

    #[Directive(location = "Field")]
    fn suffix(
        #[graphql(default = " d", process_with = "trim", validator(max_length = 2))] text: String,
    ) -> impl CustomDirective {
        Suffix(text)
    }

    struct Query;

    #[Object]
    impl Query {
        async fn value(&self) -> &'static str {
            "a"
        }
    }

    let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
        .directive(suffix)
        .finish()
        .unwrap();
    let response = schema.execute(r#"{ value @suffix(text: " bc ") }"#).await;
    assert_eq!(
        response.into_result().unwrap().data,
        value!({ "value": "abc" })
    );
    // A default is not processed.
    let response = schema.execute("{ value @suffix }").await;
    assert_eq!(
        response.into_result().unwrap().data,
        value!({ "value": "a d" })
    );
    let errors = schema
        .execute(r#"{ value @suffix(text: " bcd") }"#)
        .await
        .errors;
    assert_eq!(errors[0].code, Some(ErrorCode::ValueTooLong));
}

#[tokio::test]
pub async fn test_no_unused_directives() {
    struct Query;

    #[Object]
    impl Query {
        pub async fn a(&self) -> String {
            "a".into()
        }
    }

    let sdl = Schema::new(Query, EmptyMutation, EmptySubscription)
        .unwrap()
        .sdl();

    assert!(!sdl.contains("directive @deprecated"));
    assert!(!sdl.contains("directive @specifiedBy"));
    assert!(!sdl.contains("directive @oneOf"));
}

#[tokio::test]
pub async fn test_includes_deprecated_directive() {
    #[derive(SimpleObject)]
    struct A {
        #[graphql(deprecation = "Use `Foo` instead")]
        a: String,
    }

    struct Query;

    #[Object]
    impl Query {
        pub async fn a(&self) -> A {
            A { a: "a".into() }
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();

    assert!(sdl(&schema).contains(
        r#"
"""
Marks an element of a GraphQL schema as no longer supported.
"""
directive @deprecated(
	"""
	A reason for why it is deprecated, formatted using Markdown syntax
	"""
	reason: String! = "No longer supported"
) on FIELD_DEFINITION | ARGUMENT_DEFINITION | INPUT_FIELD_DEFINITION | ENUM_VALUE | DIRECTIVE_DEFINITION"#,
    ))
}

#[tokio::test]
pub async fn test_includes_specified_by_directive() {
    #[derive(Serialize, Deserialize)]
    struct A {
        a: String,
    }

    scalar!(
        A,
        "A",
        "This is A",
        "https://www.youtube.com/watch?v=dQw4w9WgXcQ"
    );

    struct Query;

    #[Object]
    impl Query {
        pub async fn a(&self) -> A {
            A { a: "a".into() }
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();

    assert!(sdl(&schema).contains(
        r#"directive @specifiedBy(
	"""
	URL that specifies the behavior of this scalar.
	"""
	url: String!
) on SCALAR"#
    ))
}

#[tokio::test]
pub async fn test_includes_one_of_directive() {
    #[derive(OneofObject)]
    enum AB {
        A(String),
        B(i64),
    }

    struct Query;

    #[Object]
    impl Query {
        pub async fn ab(&self, _input: AB) -> bool {
            true
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();

    assert!(sdl(&schema).contains(r#"directive @oneOf on INPUT_OBJECT"#))
}

/// With the directives that every schema has, which are not in the SDL otherwise.
fn sdl(schema: &Schema<impl ObjectType + 'static, EmptyMutation, EmptySubscription>) -> String {
    let without = schema.sdl();
    for name in ["skip", "include", "deprecated", "specifiedBy", "oneOf"] {
        assert!(!without.contains(&format!("directive @{name}")), "{name}");
    }
    let with = schema.sdl_with_options(SDLExportOptions::new().include_builtin_directives());
    for name in ["skip", "include", "deprecated", "specifiedBy", "oneOf"] {
        assert!(with.contains(&format!("directive @{name}")), "{name}");
    }
    with
}

/// The resolver is polled inside of the directive, so it finds what that has set for the
/// time of the poll, as the span of a trace.
#[tokio::test]
pub async fn a_resolver_runs_in_the_scope_of_a_directive() {
    tokio::task_local! {
        static TENANT: i32;
    }

    struct Tenant(i32);

    impl CustomDirective for Tenant {
        fn resolve_field<'a>(
            &'a self,
            _ctx: &'a Context<'_>,
            resolve: ResolveFut<'a>,
        ) -> BoxFuture<'a, ServerResult<Option<Value>>> {
            Box::pin(TENANT.scope(self.0, resolve))
        }
    }

    #[Directive(location = "Field")]
    fn tenant(id: i32) -> impl CustomDirective {
        Tenant(id)
    }

    struct Query;

    #[Object]
    impl Query {
        async fn tenant(&self) -> i32 {
            tokio::task::yield_now().await;
            TENANT.get()
        }

        async fn inner(&self) -> Query {
            Query
        }
    }

    let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
        .directive(tenant)
        .finish()
        .unwrap();
    let query = "{ inner @tenant(id: 1) { tenant other: tenant @tenant(id: 2) } }";
    assert_eq!(
        schema.execute(query).await.into_result().unwrap().data,
        value!({ "inner": { "tenant": 1, "other": 2 } })
    );
}

#[cfg(not(feature = "incremental-delivery"))]
#[tokio::test]
pub async fn there_are_no_incremental_directives() {
    struct Query;

    #[Object]
    impl Query {
        async fn values(&self) -> Vec<i32> {
            vec![1]
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    for (query, name) in [
        ("{ values @stream }", "stream"),
        ("{ ... @defer { values } }", "defer"),
    ] {
        let errors = schema.execute(query).await.into_result().unwrap_err();
        assert_eq!(errors[0].message, format!("Unknown directive \"{name}\""));
    }
    let response = schema.execute("{ __schema { directives { name } } }").await;
    let text = response.data.to_string();
    assert!(text.contains("\"skip\""));
    assert!(
        !text.contains("defer") && !text.contains("stream"),
        "{text}"
    );
}
