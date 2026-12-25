use std::{fmt::Write, num::NonZeroUsize};

use graphql_turbo::*;

struct Query;

#[Object]
impl Query {
    async fn value(&self) -> i32 {
        1
    }
}

fn messages(response: Response) -> Vec<String> {
    let errors = response.errors.into_iter();
    errors
        .map(|error| {
            let mut message = String::new();
            for pos in error.locations {
                write!(message, "{}:{} ", pos.line, pos.column).unwrap();
            }
            message + &error.message
        })
        .collect()
}

/// Fragments that spread one another, from `F0` to the last, which has `last`.
fn chain(length: usize, last: &str) -> String {
    let mut fragments = String::new();
    for n in 1..length {
        writeln!(
            fragments,
            "fragment F{} on Query {{ value ...F{n} }}",
            n - 1
        )
        .unwrap();
    }
    fragments + &format!("fragment F{} on Query {{ value {last} }}", length - 1)
}

/// More fragments than there can be calls on the stack.
const LONG: usize = 20_000;

#[tokio::test]
async fn a_long_chain_of_unused_fragments() {
    let schema = Schema::new(Query, EmptyMutation, EmptySubscription);

    let query = "{ value }\n".to_string() + &chain(LONG, "");
    let errors = messages(schema.execute(&query).await);
    assert_eq!(errors.len(), LONG);
    assert_eq!(errors[0], "2:1 Fragment \"F0\" is never used");
    assert_eq!(errors[1], "3:1 Fragment \"F1\" is never used");

    let query = "{ value }\n".to_string() + &chain(LONG, "...F0");
    let errors = messages(schema.execute(&query).await);
    assert_eq!(errors.len(), LONG + 1);
    assert_eq!(errors[LONG], "2:30 Cannot spread fragment \"F0\"");
}

#[tokio::test]
async fn errors_are_in_the_order_of_the_document() {
    let schema = Schema::new(Query, EmptyMutation, EmptySubscription);
    let response = schema
        .execute(
            r#"query Z($c: Int, $b: Int, $a: Int) { value ...F }
query A { value @skip(if: $y) @include(if: $x) ...F }
fragment F on Query { a: value @skip(if: $z) b: value @skip(if: $z) }"#,
        )
        .await;
    assert_eq!(
        messages(response),
        [
            "1:9 Variable \"$c\" is not used by operation \"Z\"",
            "1:18 Variable \"$b\" is not used by operation \"Z\"",
            "1:27 Variable \"$a\" is not used by operation \"Z\"",
            "1:1 3:61 Variable \"$z\" is not defined by operation \"Z\"",
            "2:1 2:23 Variable \"$y\" is not defined by operation \"A\"",
            "2:1 2:40 Variable \"$x\" is not defined by operation \"A\"",
            "2:1 3:61 Variable \"$z\" is not defined by operation \"A\"",
        ]
    );
}

/// Runs each operation of the document, twice, by the name of it.
async fn run<Q: ObjectType + 'static>(
    schema: SchemaBuilder<Q, EmptyMutation, EmptySubscription>,
    query: &str,
    operations: &[&str],
) -> Vec<Result<CacheControl, String>> {
    let schema = schema.document_cache(NonZeroUsize::MIN).finish();
    let mut results = Vec::new();
    for turn in 0..2 {
        for (n, operation) in operations.iter().enumerate() {
            let request = Request::new(query).operation_name(*operation);
            let response = schema.execute(request).await;
            let result = match response.errors.first() {
                Some(err) => Err(err.message.clone()),
                None => Ok(response.cache_control),
            };
            if turn == 0 {
                results.push(result);
            } else {
                assert_eq!(results[n], result);
            }
        }
    }
    results
}

async fn check_limit(
    limit: impl Fn(
        SchemaBuilder<Query, EmptyMutation, EmptySubscription>,
    ) -> SchemaBuilder<Query, EmptyMutation, EmptySubscription>,
    refused: &str,
    message: &str,
) {
    for query in [
        format!("query A {{ value }} query B {refused}"),
        format!("query B {refused} query A {{ value }}"),
    ] {
        let schema = limit(Schema::build(Query, EmptyMutation, EmptySubscription));
        assert_eq!(
            run(schema, &query, &["A", "B"]).await,
            [Ok(CacheControl::default()), Err(message.to_string())]
        );
    }
}

#[tokio::test]
async fn limits_are_for_the_selected_operation() {
    check_limit(
        |schema| schema.limit_recursive_depth(1),
        "{ ... { ... { value } } }",
        "The recursion depth of the query cannot be greater than `1`",
    )
    .await;
    check_limit(
        |schema| schema.limit_directives(1),
        "{ value @skip(if: false) @include(if: true) }",
        "The number of directives on the field `value` cannot be greater than `1`",
    )
    .await;
    check_limit(
        |schema| schema.limit_aliases(1),
        "{ a: value b: value }",
        "The amount of aliases of the query cannot be greater than `1`",
    )
    .await;
    check_limit(
        |schema| schema.limit_complexity(1),
        "{ value x: value }",
        "Query is too complex.",
    )
    .await;
    check_limit(
        |schema| schema.limit_depth(1),
        "{ __schema { queryType { name } } }",
        "Query is nested too deep.",
    )
    .await;
}

#[tokio::test]
async fn an_unselected_operation_is_validated() {
    let schema = Schema::new(Query, EmptyMutation, EmptySubscription);
    let request = Request::new("query A { value } query B { nothing }").operation_name("A");
    assert_eq!(
        messages(schema.execute(request).await),
        ["1:29 Unknown field \"nothing\" on type \"Query\"."]
    );
}

#[tokio::test]
async fn an_operation_that_is_not_there() {
    let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
        .limit_aliases(0)
        .finish();
    let query = "query A { a: value } query B { value }";
    let request = Request::new(query).operation_name("C");
    assert_eq!(
        messages(schema.execute(request).await),
        ["Unknown operation named \"C\""]
    );
    assert_eq!(
        messages(schema.execute(query).await),
        ["Operation name required in request."]
    );
}

#[tokio::test]
async fn a_long_chain_of_an_unselected_operation() {
    let schema = Schema::new(Query, EmptyMutation, EmptySubscription);
    let query = "query A { value }\nquery B { ...F0 }\n".to_string() + &chain(LONG, "");
    let request = Request::new(&query).operation_name("A");
    assert!(messages(schema.execute(request).await).is_empty());
    let request = Request::new(&query).operation_name("B");
    assert_eq!(
        messages(schema.execute(request).await),
        ["35:23 The recursion depth of the query cannot be greater than `32`"]
    );

    // The rule for the root of a subscription follows the chain as well.
    let query = "query A { value }\nsubscription B { ...F0 }\n".to_string() + &chain(LONG, "");
    let request = Request::new(&query).operation_name("A");
    let errors = messages(schema.execute(request).await);
    let expected = "2:1 Schema is not configured for subscriptions.";
    assert!(errors.iter().any(|error| error == expected));
}

struct CachedQuery;

#[derive(SimpleObject)]
#[graphql(getters, cache_control(max_age = 30))]
struct Cached {
    #[graphql(complexity = 7)]
    value: i32,
    #[graphql(cache_control(max_age = 10))]
    short: i32,
}

#[derive(Interface)]
#[graphql(field(name = "value", ty = "&i32"))]
enum Node {
    Cached(Cached),
}

#[Object(cache_control(max_age = 60))]
impl CachedQuery {
    async fn stored(&self) -> i32 {
        1
    }

    #[graphql(cache_control(no_cache))]
    async fn uncached(&self) -> i32 {
        1
    }

    #[graphql(cache_control(max_age = 50))]
    async fn node(&self) -> Node {
        Node::Cached(Cached { value: 1, short: 1 })
    }
}

fn max_age(max_age: i32) -> Result<CacheControl, String> {
    Ok(CacheControl {
        public: true,
        max_age,
    })
}

#[tokio::test]
async fn cache_control_is_that_of_the_selected_operation() {
    let schema = || Schema::build(CachedQuery, EmptyMutation, EmptySubscription);
    let query = "query A { stored } query B { uncached }";
    let expected = [max_age(60), max_age(CacheControl::NO_CACHE)];
    assert_eq!(run(schema(), query, &["A", "B"]).await, expected);
}

/// The fields of an object are its own in a named fragment too, and stay so under
/// the type condition of an interface.
#[tokio::test]
async fn fragments_on_an_object_of_an_interface() {
    let schema = || Schema::build(CachedQuery, EmptyMutation, EmptySubscription);
    let query = "
        query A { node { ... on Cached { short } } }
        query B { node { ...F } }
        query C { node { ... on Cached { ... on Node { value } } } }
        fragment F on Cached { short value }
    ";
    let expected = [max_age(10), max_age(10), max_age(30)];
    assert_eq!(run(schema(), query, &["A", "B", "C"]).await, expected);

    let too_complex = || Err("Query is too complex.".to_string());
    let expected = [max_age(10), too_complex(), too_complex()];
    let schema = schema().limit_complexity(7);
    assert_eq!(run(schema, query, &["A", "B", "C"]).await, expected);
}
