---
title: Testing
---

There are two ways to test: call what you wrote with a `Context`, or run a request.

## Call a resolver, a guard or a loader

`Schema::with_context` calls a function with the `Context` that the first field of a request has. Nothing is resolved, so you call what you want to test:

```rust
# extern crate graphql_turbo;
use graphql_turbo::*;

struct IsAdmin;

struct Admin(bool);

impl Guard for IsAdmin {
    async fn check(&self, ctx: &Context<'_>) -> Result<()> {
        match ctx.data::<Admin>()?.0 {
            true => Ok(()),
            false => Err(Error::coded(ErrorCode::Forbidden, "Forbidden")),
        }
    }
}

struct Query;

#[Object]
impl Query {
    async fn greeting(&self, ctx: &Context<'_>, name: String) -> Result<String> {
        let word = ctx.data::<&'static str>()?;
        Ok(format!("{word} {name}"))
    }

    async fn sum(&self, a: i32, b: i32) -> i32 {
        a + b
    }
}

# #[tokio::main]
# async fn main() {
let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();

let request = Request::new("{ __typename }").data("Hello").data(Admin(false));
schema
    .with_context(request, async |ctx| {
        assert_eq!(Query.greeting(ctx, "Ada".into()).await.unwrap(), "Hello Ada");
        assert!(IsAdmin.check(ctx).await.is_err());
        // Every resolver takes a context as the first argument, also one written without.
        assert_eq!(Query.sum(ctx, 1, 2).await, 3);
    })
    .await
    .unwrap();
# }
```

The method takes a request and not data alone, as a `Context` is always that of a field. `{ __typename }` does for code that only takes data. Code that looks at the field, its arguments or what is selected in it needs a query with that field. `with_context_at` names one inside others by their response keys:

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# struct Query;
# #[derive(SimpleObject)]
# struct Author { name: String }
# #[derive(SimpleObject)]
# struct Book { author: Author }
# #[Object]
# impl Query { async fn book(&self) -> Book { Book { author: Author { name: "Ada".into() } } } }
fn wants_name(ctx: &Context<'_>) -> bool {
    ctx.look_ahead().field("name").exists()
}

# #[tokio::main]
# async fn main() {
let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
let query = "{ book { author { name } } }";
let wants = schema
    .with_context_at(query, &["book", "author"], async |ctx| wants_name(ctx))
    .await;
assert!(wants.unwrap());
# }
```

The request is parsed and validated, and one that would not run is the error of the call. What goes on around a field is not part of this: its guard, its validators, the extensions, and the errors from `ctx.add_error`. Run a request to test these. A dynamic schema has the same two methods.

## Run a request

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
