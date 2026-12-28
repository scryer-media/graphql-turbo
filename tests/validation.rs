// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

#![cfg(feature = "resolvers")]

use std::fmt::Write;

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
            for pos in error.locations() {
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
    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();

    let query = "{ value }\n".to_string() + &chain(LONG, "");
    let errors = messages(schema.execute(&query).await);
    assert_eq!(errors.len(), 101);
    assert_eq!(errors[0], "2:1 Fragment \"F0\" is never used");
    assert_eq!(errors[1], "3:1 Fragment \"F1\" is never used");
    assert_eq!(
        errors[100],
        "Too many validation errors. The rest of the document was not checked."
    );
}

#[tokio::test]
async fn a_long_chain_of_fragments_that_ends_where_it_began() {
    let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
        .limit_recursive_depth(LONG)
        .finish()
        .unwrap();
    let query = "query A { value } query B { ...F0 }\n".to_string() + &chain(LONG, "...F0");
    let response = schema.execute(Request::new(&query).operation_name("A"));
    assert_eq!(
        messages(response.await),
        ["2:30 Cannot spread fragment \"F0\""]
    );
}

#[tokio::test]
async fn as_many_errors_as_there_may_be() {
    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    for (fields, errors) in [(100, 100), (101, 101)] {
        let query: String = (0..fields).map(|n| format!("a{n} ")).collect();
        let found = messages(schema.execute(format!("{{ {query} }}")).await);
        assert_eq!(found.len(), errors);
        assert_eq!(found[99], "1:389 Unknown field \"a99\" on type \"Query\".");
        assert_eq!(
            found.get(100).map(String::as_str),
            (fields > 100)
                .then_some("Too many validation errors. The rest of the document was not checked.")
        );
    }
}

/// Every operation leads to every fragment, and each of these uses a variable.
/// All of them for each operation is more than there may be steps.
#[tokio::test]
async fn many_operations_that_use_the_same_fragments() {
    const COUNT: usize = 3_000;
    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let build = |count: usize| {
        let mut query = String::new();
        for n in 0..count {
            writeln!(query, "query Q{n}($a: Boolean!) {{ value ...F0 }}").unwrap();
        }
        let spreads: String = (1..count).map(|n| format!("...F{n} ")).collect();
        writeln!(query, "fragment F0 on Query {{ {spreads} }}").unwrap();
        for n in 1..count {
            let field = "value @include(if: $a)";
            writeln!(query, "fragment F{n} on Query {{ {field} }}").unwrap();
        }
        query
    };
    let request = |query| Request::new(query).operation_name("Q0");

    let response = schema.execute(request(build(COUNT))).await;
    // What is allowed grows with the document, so there is no `limit` to tell.
    assert_eq!(
        serde_json::to_value(&response.errors[0]).unwrap()["extensions"],
        serde_json::json!({"code": "TOO_MANY_FRAGMENT_VISITS"})
    );
    assert_eq!(
        messages(response),
        ["Too many operations use the same fragments."]
    );
    let mut request = request(build(20));
    request.variables = Variables::from_value(value!({ "a": true }));
    assert_eq!(messages(schema.execute(request).await), [""; 0]);
}

#[tokio::test]
async fn errors_are_in_the_order_of_the_document() {
    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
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
    let schema = schema
        .document_cache(DocumentCacheOptions {
            entries: 1,
            ..Default::default()
        })
        .finish()
        .unwrap();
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
    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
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
        .finish()
        .unwrap();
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
    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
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

#[derive(OneofObject)]
enum By {
    Id(i32),
    Name(String),
}

#[derive(InputObject)]
struct Filter {
    by: By,
    limit: Option<i32>,
}

struct Search;

#[Object]
impl Search {
    async fn find(&self, by: By) -> String {
        match by {
            By::Id(id) => format!("id {id}"),
            By::Name(name) => format!("name {name}"),
        }
    }

    async fn filter(&self, filters: Vec<Filter>) -> usize {
        filters
            .iter()
            .filter(|filter| matches!(filter.by, By::Id(_)) && filter.limit.is_none())
            .count()
    }
}

async fn search(query: &str, variables: Value) -> Vec<String> {
    let schema = Schema::new(Search, EmptyMutation, EmptySubscription).unwrap();
    let request = Request::new(query).variables(Variables::from_value(variables));
    messages(schema.execute(request).await)
}

#[tokio::test]
async fn a_variable_in_a_one_of_is_not_nullable() {
    let none = || value!({});
    let id = || value!({ "id": 1 });
    let message = |ty: &str| {
        format!(
            "Variable \"id\" of type \"{ty}\" must be non-nullable to be used for OneOf Input Object \"By\""
        )
    };

    let query = "query($id: Int!) { find(by: { id: $id }) }";
    assert!(search(query, id()).await.is_empty());

    // It is refused whether or not it has a value, but not with a default.
    let query = "query($id: Int) { find(by: { id: $id }) }";
    let expected = [format!("1:7 1:19 {}", message("Int"))];
    assert_eq!(search(query, id()).await, expected);
    assert_eq!(search(query, none()).await, expected);
    let query = "query($id: Int = 1) { find(by: { id: $id }) }";
    assert!(search(query, none()).await.is_empty());

    // In a list, in one object that stands for a list, and through a fragment.
    let query = "query($id: Int) { filter(filters: [{ by: { id: $id } }]) }";
    let expected = [format!("1:7 1:19 {}", message("Int"))];
    assert_eq!(search(query, id()).await, expected);
    let query = "query($id: Int) { filter(filters: { by: { id: $id } }) }";
    assert_eq!(search(query, id()).await, expected);
    let query = "query($id: Int) { ...F } fragment F on Search { find(by: { id: $id }) }";
    let expected = [format!("1:7 1:49 {}", message("Int"))];
    assert_eq!(search(query, id()).await, expected);

    // Another type is all that is said about a variable that has it.
    let query = "query($id: String) { find(by: { id: $id }) }";
    assert_eq!(
        search(query, none()).await,
        ["1:7 1:22 Variable \"id\" of type \"String\" used in position expecting type \"Int\""]
    );
}

#[tokio::test]
async fn a_one_of_has_one_field_whatever_the_variables_are() {
    let one = "\"by\", Oneof input objects requires have exactly one field";
    let null = "\"by\", Oneof Input Objects require that exactly one field must be supplied and that field must not be null";

    for (query, message) in [
        ("{ find(by: {}) }", one),
        ("{ find(by: { id: 1, name: \"a\" }) }", one),
        ("{ find(by: { id: 1, name: null }) }", one),
        ("{ find(by: { id: null }) }", null),
    ] {
        let expected = [format!("1:8 Invalid value for argument {message}")];
        assert_eq!(search(query, value!({})).await, expected);
    }

    // The variable is left out, so nothing else is known to be wrong before the
    // operation runs.
    let query = "query($id: Int!) { find(by: { id: $id, name: \"a\" }) }";
    let expected = [format!("1:25 Invalid value for argument {one}")];
    assert_eq!(search(query, value!({})).await, expected);
    assert_eq!(search(query, value!({ "id": 1 })).await, expected);
}

#[tokio::test]
async fn literals_are_checked_around_variables() {
    let query = "query($by: By!) { filter(filters: { by: $by, limit: 1, b: 1, a: 1 }) }";
    let expected =
        ["1:26 Invalid value for argument \"filters\", unknown field \"b\" of type \"Filter\""];
    assert_eq!(search(query, value!({})).await, expected);
    assert_eq!(search(query, value!({ "by": { "id": 1 } })).await, expected);

    let query = "query($by: By!) { filter(filters: { by: $by }) }";
    assert_eq!(
        search(query, value!({ "by": { "id": 1, "name": "a" } })).await,
        [
            "1:7 Invalid value for variable \"by\", Oneof input objects requires have exactly one field"
        ]
    );
}

#[tokio::test]
async fn an_argument_of_an_unknown_field() {
    // The arguments of the field around it say nothing about it.
    let query = "query($by: By!) { find(by: $by) { nothing(other: 1) } }";
    let expected = [
        "1:19 Field \"find\" must not have a selection since type \"String\" has no subfields",
        "1:35 Unknown field \"nothing\" on type \"String\".",
    ];
    assert_eq!(search(query, value!({ "by": { "id": 1 } })).await, expected);
}
