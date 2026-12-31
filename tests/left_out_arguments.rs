// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The default of an argument that a request leaves out takes memory as a value of the request
//! does, and counts as one.

#![cfg(feature = "resolvers")]

use graphql_turbo::*;

/// It has what it was given until the field is done.
struct Holds(String);

impl CustomDirective for Holds {
    fn resolve_field<'a>(
        &'a self,
        _ctx: &'a Context<'_>,
        resolve: ResolveFut<'a>,
    ) -> futures_util::future::BoxFuture<'a, ServerResult<Option<Value>>> {
        Box::pin(async move {
            let value = resolve.await;
            assert_eq!(self.0.len(), 64_000);
            value
        })
    }
}

#[Directive(location = "Field")]
fn hold(#[graphql(default_with = r#""x".repeat(64_000)"#)] text: String) -> impl CustomDirective {
    Holds(text)
}

struct Query;

#[Object]
impl Query {
    async fn list(
        &self,
        #[graphql(default_with = "vec![0; 1000]")] of: Vec<i32>,
        #[graphql(default = 1)] _by: i32,
    ) -> Option<usize> {
        tokio::task::yield_now().await;
        Some(of.len())
    }

    async fn text(
        &self,
        #[graphql(default_with = r#""x".repeat(64_000)"#)] of: String,
    ) -> Option<usize> {
        tokio::task::yield_now().await;
        Some(of.len())
    }

    /// Does not wait.
    fn now(&self, #[graphql(default_with = "vec![0; 1000]")] of: Vec<i32>) -> Option<usize> {
        Some(of.len())
    }

    async fn plain(&self) -> Option<usize> {
        tokio::task::yield_now().await;
        Some(0)
    }
}

/// How many of ten such fields are refused, all of which wait at the same time.
async fn refused(field: &str, limit: usize) -> usize {
    let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
        .directive(hold)
        .limit_input_values(limit)
        .finish()
        .unwrap();
    let fields: String = (0..10).map(|at| format!("a{at}: {field} ")).collect();
    let query = match field.contains('$') {
        true => format!("query($none: [Int!]) {{ {fields} }}"),
        false => format!("{{ {fields} }}"),
    };
    let response = schema.execute(query).await;
    let code = Some(ErrorCode::TooManyInputValues);
    assert!(
        response.errors.iter().all(|err| err.code == code),
        "{:?}",
        response.errors
    );
    response.errors.len()
}

#[tokio::test]
async fn the_default_of_an_argument_counts() {
    // Each counts for 1001 or 1002, and there is room for four of them.
    for field in ["list", "text", "list(of: $none)", "plain @hold"] {
        assert_eq!(refused(field, 4500).await, 6, "{field}");
        assert_eq!(refused(field, 11_000).await, 0, "{field}");
    }
    // Those before it are gone when the next one is made.
    assert_eq!(refused("now", 1500).await, 0);
    assert_eq!(refused("now", 500).await, 10);
    assert_eq!(refused("plain", 0).await, 0);
}

#[cfg(feature = "dynamic-schema")]
#[tokio::test]
async fn the_defaults_of_a_dynamic_field_count() {
    use dynamic::{Field, FieldFuture, InputValue, Object, TypeRef};

    let mut field = Field::new("many", TypeRef::named(TypeRef::INT), |ctx| {
        FieldFuture::new(async move {
            tokio::task::yield_now().await;
            Ok(Some(Value::from(ctx.args.len())))
        })
    });
    for at in 0..100 {
        let argument = InputValue::new(format!("a{at}"), TypeRef::named(TypeRef::INT));
        field = field.argument(argument.default_value(at));
    }
    let schema = dynamic::Schema::build("Query", None, None)
        .register(Object::new("Query").field(field))
        .limit_input_values(450)
        .finish()
        .unwrap();
    let fields: String = (0..10).map(|at| format!("a{at}: many ")).collect();
    let response = schema.execute(format!("{{ {fields} }}")).await;
    assert_eq!(response.errors.len(), 6);
    let code = Some(ErrorCode::TooManyInputValues);
    assert!(response.errors.iter().all(|err| err.code == code));
    let response = schema
        .execute("{ a0: many a1: many a2: many a3: many }")
        .await;
    let all = value!({ "a0": 100, "a1": 100, "a2": 100, "a3": 100 });
    assert_eq!(response.into_result().unwrap().data, all);
}
