---
title: Testing
---

Call `schema.execute` directly to test a resolver without an HTTP server. Here the first request supplies both a variable and request data. The second omits the required `name` argument and fails validation.

```rust
# extern crate graphql_turbo;
use graphql_turbo::*;

struct Query;

#[Object]
impl Query {
    async fn greeting(&self, ctx: &Context<'_>, name: String) -> Result<String> {
        let word = ctx.data::<&'static str>()?;
        Ok(format!("{word} {name}"))
    }
}

# #[tokio::main]
# async fn main() {
let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();

let request = Request::new("query Greet($name: String!) { greeting(name: $name) }")
    .variables(Variables::from_value(value!({ "name": "Ada" })))
    .data("Hello");
let response = schema.execute(request).await;
assert_eq!(response.errors, []);
assert_eq!(response.data, value!({ "greeting": "Hello Ada" }));

let response = schema.execute("{ greeting }").await;
assert_eq!(response.errors[0].code, Some(ErrorCode::ValidationFailed));
# }
```

For a success case, `response.into_result().unwrap()` fails the test on any GraphQL error. When testing partial results, assert `response.data` and `response.errors` separately.

Also test schema construction. `SchemaBuilder::finish` and `Schema::new` report errors such as duplicate type names before any request runs.

## Subscriptions

`Schema::execute_stream` gives a stream of responses:

```rust
# extern crate graphql_turbo;
use graphql_turbo::{
    futures_util::stream::{self, Stream, StreamExt},
    *,
};

# struct Query;
# #[Object]
# impl Query { async fn version(&self) -> &str { "1.0" } }
struct Subscription;

#[Subscription]
impl Subscription {
    async fn count(&self, to: i32) -> impl Stream<Item = i32> {
        stream::iter(1..=to)
    }
}

# #[tokio::main]
# async fn main() {
let schema = Schema::new(Query, EmptyMutation, Subscription).unwrap();
let responses: Vec<_> = schema.execute_stream("subscription { count(to: 2) }").collect().await;
assert_eq!(responses.len(), 2);
assert_eq!(responses[1].data, value!({ "count": 2 }));
# }
```

## The schema in a file

Keep the [SDL](sdl_export.md) of the schema in the repository, and compare it in a test. A change that breaks clients is then seen in the review:

```rust,no_run
# extern crate graphql_turbo;
# use graphql_turbo::*;
# struct Query;
# #[Object]
# impl Query { async fn version(&self) -> &str { "1.0" } }
let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
let expected = std::fs::read_to_string("schema.graphql").unwrap();
assert_eq!(schema.sdl(), expected);
```
