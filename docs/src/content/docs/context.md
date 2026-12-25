---
title: Context
---

The main goal of `Context` is to acquire global data attached to Schema and also data related to the actual query being processed.

## Store Data

Inside the `Context` you can put global data, like environment variables, db connection pool, whatever you may need in every query.

The data must implement `Send` and `Sync`.

You can request the data inside a query by just calling `ctx.data::<TypeOfYourData>()`.

**Note that if the return value of resolver function is borrowed from `Context`, you will need to explicitly state the lifetime of the argument.**

The following example shows how to borrow data in `Context`.

```rust
# extern crate graphql_turbo;
use graphql_turbo::*;

struct Query;

#[Object]
impl Query {
    async fn borrow_from_context_data<'ctx>(
        &self,
        ctx: &Context<'ctx>
    ) -> Result<&'ctx String> {
        ctx.data::<String>()
    }
}
```

### Schema data

You can put data inside the context at the creation of the schema, it's useful for data that do not change, like a connection pool.

An instance of how it would be written inside an application:

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# #[derive(Default,SimpleObject)]
# struct Query { version: i32}
# struct EnvStruct;
# let env_struct = EnvStruct;
# struct S3Object;
# let s3_storage = S3Object;
# struct DBConnection;
# let db_core = DBConnection;
let schema = Schema::build(Query::default(), EmptyMutation, EmptySubscription)
    .data(env_struct)
    .data(s3_storage)
    .data(db_core)
    .finish().unwrap();
```

### Request data

You can put data inside the context at the execution of the request, it's useful for authentication data for instance.

A little example with an `axum` route:

```rust
# extern crate graphql_turbo;
# extern crate graphql_turbo_axum;
# extern crate axum;
# use graphql_turbo::*;
# #[derive(Default, SimpleObject)]
# struct Query { name: String }
# struct AuthInfo { pub token: Option<String> }
# let schema = Schema::build(Query::default(), EmptyMutation, EmptySubscription).finish().unwrap();
use graphql_turbo_axum::{GraphQLRequest, GraphQLResponse};
use axum::{Router, extract::State, http::HeaderMap, routing::post};

async fn graphql(
    State(schema): State<Schema<Query, EmptyMutation, EmptySubscription>>,
    headers: HeaderMap,
    request: GraphQLRequest,
) -> GraphQLResponse {
    // Do something to get auth data from the header
    let token = headers
        .get("Authorization")
        .and_then(|value| value.to_str().ok())
        .map(|value| value.to_string());
    let your_auth_data = AuthInfo { token };

    schema
        .execute(request.into_inner().data(your_auth_data))
        .await
        .into()
}

let app: Router = Router::new()
    .route("/graphql", post(graphql))
    .with_state(schema);
```

## Headers

With the Context you can also insert and appends headers.

```rust
# extern crate graphql_turbo;
# extern crate http;
# use ::http::header::ACCESS_CONTROL_ALLOW_ORIGIN;
# use graphql_turbo::*;
# struct Query;
#[Object]
impl Query {
    async fn greet(&self, ctx: &Context<'_>) -> String {
        // Headers can be inserted using the `http` constants
        let was_in_headers = ctx.insert_http_header(ACCESS_CONTROL_ALLOW_ORIGIN, "*");

        // They can also be inserted using &str
        let was_in_headers = ctx.insert_http_header("Custom-Header", "1234");

        // If multiple headers with the same key are `inserted` then the most recent
        // one overwrites the previous. If you want multiple headers for the same key, use
        // `append_http_header` for subsequent headers
        let was_in_headers = ctx.append_http_header("Custom-Header", "Hello World");

        String::from("Hello world")
    }
}
```

## Selection / LookAhead

Sometimes you want to know what fields are requested in the subquery to optimize the processing of data. You can read fields across the query with `ctx.field()` which will give you a `SelectionField` which will allow you to navigate across the fields and subfields.

If you want to perform a search across the query or the subqueries, you do not have to do this by hand with the `SelectionField`, you can use the `ctx.look_ahead()` to perform a selection

```rust
# extern crate graphql_turbo;
use graphql_turbo::*;

#[derive(SimpleObject)]
struct Detail {
    c: i32,
    d: i32,
}

#[derive(SimpleObject)]
struct MyObj {
    a: i32,
    b: i32,
    detail: Detail,
}

struct Query;

#[Object]
impl Query {
    async fn obj(&self, ctx: &Context<'_>) -> MyObj {
        if ctx.look_ahead().field("a").exists() {
            // This is a query like `obj { a }`
        } else if ctx.look_ahead().field("detail").field("c").exists() {
            // This is a query like `obj { detail { c } }`
        } else {
            // This query doesn't have `a`
        }
        unimplemented!()
    }
}
```

### Interfaces and unions

A field that returns an interface or a union can have fragments for one type only. `look_ahead()` and `field()` answer for all types together: a field is selected if it is selected for any of them. Ask for one type with `on::<T>()`, or with `for_type("Name")`, which also works for a dynamic schema:

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# #[derive(SimpleObject)]
# #[graphql(getters)]
# struct Movie { title: String, credits: Vec<String> }
# #[derive(SimpleObject)]
# #[graphql(getters)]
# struct Series { title: String, credits: Vec<String> }
#[derive(Interface)]
#[graphql(
    field(name = "title", ty = "&String"),
    field(name = "credits", ty = "&Vec<String>")
)]
enum Title {
    Movie(Movie),
    Series(Series),
}

struct Query;

#[Object]
impl Query {
    async fn titles(&self, ctx: &Context<'_>) -> Vec<Title> {
        // For a query like `titles { title ... on Movie { credits } }`
        let selected = ctx.look_ahead();
        let any = selected.field("credits").exists(); // true
        let movies = selected.on::<Movie>().field("credits").exists(); // true
        let series = selected.for_type("Series").field("credits").exists(); // false
        # let _ = (any, movies, series);
        # vec![]
        // ...
    }
}
```

The type is that of the fields directly below. `SelectionField::for_type` does the same for `selection_set()`.

`Lookahead::type_conditions()` lists the types that the fragments are on, also of a fragment in another one. `SelectionField::selections()` has the fragments one by one, where `selection_set()` has only the fields in them: each item is a `Selected::Field` or a `Selected::Fragment`, and the latter has its `type_condition()` and its own `selections()`.
