use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

use graphql_turbo::{
    extensions::{
        BoxFuture, Extension, ExtensionContext, ExtensionFactory, NextParseQuery, NextValidation,
    },
    parser::{parse_query, types::ExecutableDocument},
    *,
};

struct Query;

#[Object]
impl Query {
    async fn double(&self, n: i32) -> i32 {
        n * 2
    }

    async fn name(&self) -> &str {
        "query"
    }
}

fn schema() -> SchemaBuilder<Query, EmptyMutation, EmptySubscription> {
    Schema::build(Query, EmptyMutation, EmptySubscription).document_cache(DocumentCacheOptions {
        entries: 2,
        ..Default::default()
    })
}

#[tokio::test]
async fn test_repeated_query_uses_new_variables() {
    let schema = schema().finish();
    let query = "query($n: Int!, $skip: Boolean!) { double(n: $n) name @skip(if: $skip) }";
    for (n, skip) in [(1, false), (2, true), (3, false)] {
        let data = schema
            .execute(
                Request::new(query)
                    .variables(Variables::from_value(value!({ "n": n, "skip": skip }))),
            )
            .await
            .into_result()
            .unwrap()
            .data;
        let expected = if skip {
            value!({ "double": n * 2 })
        } else {
            value!({ "double": n * 2, "name": "query" })
        };
        assert_eq!(data, expected);
    }
}

#[tokio::test]
async fn test_repeated_query_still_checks_variables() {
    let schema = schema().finish();
    let query = "query($n: Int!) { double(n: $n) }";
    let run = |n: Value| {
        schema.execute(Request::new(query).variables(Variables::from_value(value!({ "n": n }))))
    };
    assert!(run(value!(1)).await.is_ok());
    let first = schema_without_cache()
        .execute(Request::new(query).variables(Variables::from_value(value!({ "n": "x" }))))
        .await
        .errors;
    assert!(!first.is_empty());
    assert_eq!(run(value!("x")).await.errors, first);
    assert!(run(value!(2)).await.is_ok());
}

fn schema_without_cache() -> Schema<Query, EmptyMutation, EmptySubscription> {
    Schema::new(Query, EmptyMutation, EmptySubscription)
}

#[tokio::test]
async fn test_invalid_query_stays_invalid() {
    let schema = schema().limit_depth(1).finish();
    for query in ["{ missing }", "{ name", "{ __schema { types { name } } }"] {
        let first = schema.execute(query).await.errors;
        assert!(!first.is_empty(), "{query}");
        assert_eq!(schema.execute(query).await.errors, first, "{query}");
    }
}

#[tokio::test]
async fn test_operation_name_picks_from_a_remembered_document() {
    let schema = schema().finish();
    let query = "query A { double(n: 1) } query B { double(n: 2) }";
    for (name, expected) in [("A", 2), ("B", 4), ("A", 2)] {
        let data = schema
            .execute(Request::new(query).operation_name(name))
            .await
            .into_result()
            .unwrap()
            .data;
        assert_eq!(data, value!({ "double": expected }));
    }
}

#[tokio::test]
async fn test_extensions_see_every_document() {
    struct Count(Arc<AtomicUsize>);

    impl ExtensionFactory for Count {
        fn create(&self) -> Arc<dyn Extension> {
            Arc::new(Count(self.0.clone()))
        }
    }

    impl Extension for Count {
        fn parse_query<'a>(
            &'a self,
            ctx: &'a ExtensionContext<'_>,
            query: &'a str,
            variables: &'a Variables,
            next: NextParseQuery<'a>,
        ) -> BoxFuture<'a, ServerResult<Arc<ExecutableDocument>>> {
            Box::pin(async move {
                self.0.fetch_add(1, Ordering::Relaxed);
                next.run(ctx, query, variables).await
            })
        }
    }

    let count = Arc::new(AtomicUsize::new(0));
    let schema = schema().extension(Count(count.clone())).finish();
    for _ in 0..3 {
        assert!(schema.execute("{ name }").await.is_ok());
    }
    assert_eq!(count.load(Ordering::Relaxed), 3);
}

/// Puts another document in the place of the one that was parsed, for as long as
/// there is one.
struct Replace(Arc<Mutex<Option<&'static str>>>);

impl ExtensionFactory for Replace {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(Replace(self.0.clone()))
    }
}

impl Extension for Replace {
    fn parse_query<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        query: &'a str,
        variables: &'a Variables,
        next: NextParseQuery<'a>,
    ) -> BoxFuture<'a, ServerResult<Arc<ExecutableDocument>>> {
        Box::pin(async move {
            let document = next.run(ctx, query, variables).await?;
            let other = *self.0.lock().unwrap();
            Ok(match other {
                Some(other) => Arc::new(parse_query(other)?),
                None => document,
            })
        })
    }
}

#[tokio::test]
async fn test_a_replaced_document_does_not_vouch_for_the_query() {
    let replacement = Arc::new(Mutex::new(Some("{ name }")));
    let schema = schema().extension(Replace(replacement.clone())).finish();
    let query = "{ missing }";
    let replaced = schema.execute(query).await.into_result().unwrap();
    assert_eq!(replaced.data, value!({ "name": "query" }));

    *replacement.lock().unwrap() = None;
    let expected = schema_without_cache().execute(query).await.errors;
    assert!(!expected.is_empty());
    assert_eq!(schema.execute(query).await.errors, expected);
}

#[tokio::test]
async fn test_a_replacement_for_a_remembered_document_is_checked() {
    let replacement = Arc::new(Mutex::new(None));
    let schema = schema().extension(Replace(replacement.clone())).finish();
    assert!(schema.execute("{ name }").await.is_ok());

    let other = "{ missing }";
    *replacement.lock().unwrap() = Some(other);
    let expected = schema_without_cache().execute(other).await.errors;
    assert!(!expected.is_empty());
    assert_eq!(schema.execute("{ name }").await.errors, expected);
}

#[tokio::test]
async fn test_a_document_that_skipped_the_rules_is_not_remembered() {
    /// Answers for the rules, for as long as it is on.
    struct Trust(Arc<AtomicBool>);

    impl ExtensionFactory for Trust {
        fn create(&self) -> Arc<dyn Extension> {
            Arc::new(Trust(self.0.clone()))
        }
    }

    impl Extension for Trust {
        fn validation<'a>(
            &'a self,
            ctx: &'a ExtensionContext<'_>,
            next: NextValidation<'a>,
        ) -> BoxFuture<'a, Result<ValidationResult, Vec<ServerError>>> {
            Box::pin(async move {
                if self.0.load(Ordering::Relaxed) {
                    return Ok(ValidationResult {
                        cache_control: CacheControl::default(),
                        complexity: 0,
                        depth: 0,
                    });
                }
                next.run(ctx).await
            })
        }
    }

    let trust = Arc::new(AtomicBool::new(true));
    let schema = schema().extension(Trust(trust.clone())).finish();
    let query = "{ name missing }";
    schema.execute(query).await;

    trust.store(false, Ordering::Relaxed);
    let expected = schema_without_cache().execute(query).await.errors;
    assert!(!expected.is_empty());
    assert_eq!(schema.execute(query).await.errors, expected);
}

#[tokio::test]
async fn test_repeated_query_uses_variable_defaults() {
    let schema = schema().finish();
    let query = "
        query A($skip: Boolean = true) { double(n: 1) name @skip(if: $skip) }
        query B($skip: Boolean = false) { double(n: 1) name @skip(if: $skip) }
    ";
    let short = value!({ "double": 2 });
    let long = value!({ "double": 2, "name": "query" });
    for (operation, variables, expected) in [
        ("A", value!({}), &short),
        ("B", value!({}), &long),
        ("A", value!({ "skip": false }), &long),
        ("B", value!({ "skip": true }), &short),
        ("A", value!({}), &short),
        ("B", value!({}), &long),
    ] {
        let data = schema
            .execute(
                Request::new(query)
                    .operation_name(operation)
                    .variables(Variables::from_value(variables)),
            )
            .await
            .into_result()
            .unwrap()
            .data;
        assert_eq!(&data, expected);
    }
}

#[cfg(not(feature = "persisted-queries"))]
#[tokio::test]
async fn a_hash_alone_needs_the_feature() {
    let schema = Schema::new(Query, EmptyMutation, EmptySubscription);
    let mut request = Request::new("");
    request.extensions.insert(
        "persistedQuery".to_string(),
        value!({ "version": 1, "sha256Hash": "00" }),
    );
    let response = schema.execute(request).await;
    assert_eq!(response.errors.len(), 1);
    assert_eq!(
        response.errors[0]
            .extensions
            .as_ref()
            .and_then(|extensions| extensions.get("code")),
        Some(&value!("PERSISTED_QUERY_NOT_SUPPORTED"))
    );
}
