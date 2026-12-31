// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What goes into a response is known to fit before it is made, whatever it is: a scalar, an
//! error, or the rows of a list. What is as deep as the schema says does not end the stack.

#![cfg(feature = "resolvers")]

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use graphql_turbo::{
    connection::{Connection, Edge, OpaqueCursor},
    *,
};
use serde::{Deserialize, Serialize, Serializer};

const TOO_LARGE: Option<ErrorCode> = Some(ErrorCode::ResponseTooLarge);

/// A list with more items than there is memory for, which takes none itself.
#[derive(Clone, Copy)]
struct Endless;

impl Serialize for Endless {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(0..u64::MAX)
    }
}

impl<'de> Deserialize<'de> for Endless {
    fn deserialize<D: serde::Deserializer<'de>>(_: D) -> Result<Self, D::Error> {
        Ok(Self)
    }
}

scalar!(Endless);

struct Large {
    bytes: Bytes,
    json: Json<Endless>,
}

#[derive(SimpleObject)]
#[graphql(complex)]
struct Item {
    id: i32,
}

#[ComplexObject]
impl Item {
    #[graphql(batch)]
    async fn value(items: &[&Self], ctx: &Context<'_>) -> Vec<i32> {
        ctx.data_unchecked::<Arc<AtomicUsize>>()
            .fetch_add(1, Ordering::Relaxed);
        vec![1; items.len()]
    }
}

#[Object]
impl Large {
    async fn lent_bytes(&self) -> &Bytes {
        &self.bytes
    }

    async fn given_bytes(&self) -> Bytes {
        self.bytes.clone()
    }

    async fn maybe_bytes(&self) -> Option<&Bytes> {
        Some(&self.bytes)
    }

    async fn many_bytes(&self) -> Vec<&Bytes> {
        vec![&self.bytes]
    }

    async fn lent_json(&self) -> &Json<Endless> {
        &self.json
    }

    fn quick_json(&self) -> Json<Endless> {
        Json(Endless)
    }

    async fn late_json(&self) -> Option<Json<Endless>> {
        std::future::ready(()).await;
        Some(Json(Endless))
    }

    async fn scalar(&self) -> Endless {
        Endless
    }

    async fn page(&self) -> Connection<OpaqueCursor<Endless>, i32> {
        let mut page = Connection::new(false, false);
        page.edges.push(Edge::new(OpaqueCursor(Endless), 1));
        page
    }

    async fn items(&self, count: usize) -> Vec<Item> {
        (0..count).map(|_| Item { id: 0 }).collect()
    }

    async fn fails(&self, len: usize) -> Result<i32> {
        Err("x".repeat(len).into())
    }

    async fn is_there(&self) -> bool {
        true
    }
}

fn build() -> SchemaBuilder<Large, EmptyMutation, EmptySubscription> {
    let large = Large {
        bytes: Bytes(vec![0; 100_000]),
        json: Json(Endless),
    };
    Schema::build(large, EmptyMutation, EmptySubscription)
}

fn code(response: &Response) -> Option<ErrorCode> {
    response.errors.first().and_then(|err| err.code)
}

#[tokio::test]
async fn a_scalar_is_not_made_if_it_is_longer_than_the_response() {
    let schema = build().limit_response_bytes(100_000).finish().unwrap();
    for query in [
        "{ lentBytes }",
        "{ givenBytes }",
        "{ maybeBytes }",
        "{ manyBytes }",
        "{ lentJson }",
        "{ quickJson }",
        "{ lateJson }",
        "{ scalar }",
        "{ isThere lentJson }",
        "{ a: lentJson b: lentJson }",
        "{ page { edges { cursor } } }",
    ] {
        let response = schema.execute(query).await;
        assert_eq!(code(&response), TOO_LARGE, "{query}");
        assert_eq!(response.data, Value::Null, "{query}");
    }
    // The text of the bytes and its quotes.
    let schema = build().limit_response_bytes(133_500).finish().unwrap();
    let response = schema.execute("{ lentBytes }").await;
    assert_eq!(response.errors, []);
}

/// The ends of a page are found where nothing is known of the request.
#[tokio::test]
async fn a_cursor_of_a_page_has_a_bound_of_its_own() {
    let schema = build().finish().unwrap();
    let response = schema
        .execute("{ page { pageInfo { startCursor } } }")
        .await;
    assert_eq!(code(&response), TOO_LARGE);
}

#[tokio::test]
async fn nothing_is_made_for_rows_that_do_not_fit() {
    let calls = Arc::new(AtomicUsize::new(0));
    let schema = build()
        .data(calls.clone())
        .limit_response_bytes(100)
        .finish()
        .unwrap();
    let response = schema.execute("{ items(count: 1000) { value } }").await;
    assert_eq!(code(&response), TOO_LARGE);
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    let response = schema.execute("{ items(count: 2) { value } }").await;
    assert_eq!(
        response.data,
        value!({ "items": [{ "value": 1 }, { "value": 1 }] })
    );
}

#[tokio::test]
async fn an_error_that_ends_the_response_counts() {
    let schema = build()
        .disable_introspection()
        .limit_response_bytes(1024)
        .finish()
        .unwrap();
    let alias = "a".repeat(4096);
    let query = format!("{{ {alias}: __schema {{ description }} }}");
    assert_eq!(code(&schema.execute(query).await), TOO_LARGE);

    let response = schema.execute("{ fails(len: 2000) }").await;
    assert_eq!(code(&response), TOO_LARGE);
    let response = schema.execute("{ fails(len: 200) }").await;
    assert_eq!(response.errors.len(), 1);
    assert_eq!(response.errors[0].message, "x".repeat(200));
}

#[tokio::test]
async fn errors_of_a_batch_count_together() {
    let run = |schema: Schema<_, _, _>| async move {
        let request = || Request::new("{ fails(len: 100) }");
        let batch = BatchRequest::Batch(vec![request(), request(), request()]);
        let BatchResponse::Batch(responses) = schema.execute_batch(batch).await else {
            panic!("no batch");
        };
        let codes: Vec<_> = responses.iter().map(code).collect();
        codes
            .iter()
            .filter(|code| matches!(code, Some(err) if err.limit_kind().is_some()))
            .count()
    };
    assert_ne!(
        run(build().limit_execution_errors(2).finish().unwrap()).await,
        0
    );
    assert_ne!(
        run(build().limit_response_bytes(400).finish().unwrap()).await,
        0
    );
    assert_eq!(
        run(build().limit_execution_errors(3).finish().unwrap()).await,
        0
    );
}

/// An object that has itself among what is flattened into it.
struct Round;

#[Object]
impl Round {
    async fn ok(&self) -> bool {
        true
    }

    #[graphql(flatten)]
    async fn again(&self) -> &Round {
        self
    }
}

#[tokio::test]
async fn a_flattened_object_in_itself_is_an_error() {
    let schema = Schema::build_with_ignore_name_conflicts(
        Round,
        EmptyMutation,
        EmptySubscription,
        ["Round"],
    )
    .validation_mode(ValidationMode::Fast)
    .finish()
    .unwrap();
    let response = schema.execute("{ ok }").await;
    assert_eq!(response.data, value!({ "ok": true }));
    let response = schema.execute("{ missing }").await;
    assert_eq!(code(&response), Some(ErrorCode::InternalServerError));
}

/// Hidden from everyone.
#[derive(SimpleObject)]
#[graphql(name = "Query", visible = false)]
struct HiddenQuery {
    /// What it is for.
    secret: String,
}

#[tokio::test]
async fn a_hidden_root_is_only_a_name() {
    let query = HiddenQuery {
        secret: String::new(),
    };
    let schema = Schema::new(query, EmptyMutation, EmptySubscription).unwrap();
    let response = schema
        .execute(
            "{ __schema { queryType { kind name description fields { name } \
             interfaces { name } } } }",
        )
        .await;
    assert_eq!(response.errors, []);
    assert_eq!(
        response.data,
        value!({ "__schema": { "queryType": {
            "kind": "OBJECT",
            "name": "Query",
            "description": null,
            "fields": [],
            "interfaces": [],
        } } })
    );
}

#[cfg(feature = "apollo_tracing")]
#[tokio::test]
async fn a_trace_has_so_much_of_the_names() {
    let schema = build()
        .data(Arc::new(AtomicUsize::new(0)))
        .extension(extensions::ApolloTracing)
        .finish()
        .unwrap();
    let alias = "a".repeat(50_000);
    let query = format!("{{ {alias}: items(count: 200) {{ value }} }}");
    let response = schema.execute(query).await;
    assert_eq!(response.errors, []);
    let data = json::to_string(&response.data).unwrap();
    assert_eq!(data.matches("\"value\":1").count(), 200);
    let trace = json::to_string(&response.extensions).unwrap();
    // One for each path, and one more for the field itself.
    let copies = trace.matches(&alias).count();
    assert!(
        (10..=4 * 1024 * 1024 / 50_000).contains(&copies),
        "{copies}"
    );
}

#[cfg(feature = "dynamic-schema")]
mod dynamic {
    use graphql_turbo::dynamic::{Field, FieldFuture, FieldValue, Object, Schema, TypeRef};

    use super::*;

    fn lists(name: &str, count: usize) -> TypeRef {
        (0..count).fold(TypeRef::named(name), |ty, _| TypeRef::List(Box::new(ty)))
    }

    fn nested(count: usize) -> Result<Schema, SchemaError> {
        let fields = |name: &str| {
            Object::new(name)
                .field(Field::new("next", lists("Node", count), move |_| {
                    FieldFuture::new(async move {
                        let node = FieldValue::owned_any(());
                        let node = (0..count).fold(node, |value, _| FieldValue::list([value]));
                        Ok(Some(node))
                    })
                }))
                .field(Field::new("id", TypeRef::named("Int"), |_| {
                    FieldFuture::new(async { Ok(Some(Value::from(1))) })
                }))
        };
        Schema::build("Query", None, None)
            .register(fields("Query"))
            .register(fields("Node"))
            .finish()
    }

    #[test]
    fn a_field_has_only_so_many_lists_in_each_other() {
        assert_eq!(
            nested(9).map(|_| ()).unwrap_err(),
            SchemaError::NestedLists {
                at: "Node.next".to_owned(),
                most: 8,
            }
        );
    }

    #[tokio::test]
    async fn there_is_stack_for_all_the_lists_that_there_can_be() {
        let schema = nested(8).unwrap();
        let query = format!("{{ {} id {} }}", "next {".repeat(31), "}".repeat(31));
        let response = schema.execute(query).await;
        assert_eq!(response.errors, []);
        let json = String::from_utf8(response.to_json()).unwrap();
        assert_eq!(json.matches('[').count(), 31 * 8);
        assert!(json.contains(r#"{"id":1}"#));
    }

    /// Each type has the next one in it.
    #[tokio::test]
    async fn introspection_of_a_long_chain_of_types() {
        const TYPES: usize = 20_000;
        let of = |name: String, next: String| {
            Object::new(name).field(Field::new("next", TypeRef::named(next), |_| {
                FieldFuture::from_value(None)
            }))
        };
        let mut builder =
            Schema::build("Query", None, None).register(of("Query".to_owned(), "T0".to_owned()));
        for at in 0..TYPES {
            let next = if at + 1 < TYPES {
                format!("T{}", at + 1)
            } else {
                "Int".to_owned()
            };
            builder = builder.register(of(format!("T{at}"), next));
        }
        let schema = builder.finish().unwrap();
        let last = format!("T{}", TYPES - 1);
        let query = format!(
            "{{ __type(name: \"{last}\") {{ name }} __schema {{ queryType {{ name }} }} }}"
        );
        let response = schema.execute(query).await;
        assert_eq!(response.errors, []);
        assert_eq!(
            response.data,
            value!({ "__type": { "name": last }, "__schema": { "queryType": { "name": "Query" } } })
        );
    }
}
