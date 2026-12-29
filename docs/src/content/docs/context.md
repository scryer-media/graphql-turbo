---
title: Context
---

Add `ctx: &Context<'_>` after `&self` when a resolver needs shared data, HTTP response headers or the client's selection set. Clients never supply `ctx` as a GraphQL argument.

## Data

Data is keyed by Rust type. For `T: Send + Sync + 'static`, `ctx.data::<T>()` returns `Result<&T>`. Use `data_opt` for optional data. `data_unchecked` panics if the value is missing.

For each type, the first match wins. The lookup starts with data supplied by `NextExecute::run_with_data`, then checks `Request::data`, session data (such as WebSocket initialization data) and finally `SchemaBuilder::data`.

If you need two values of the same underlying type, give them distinct wrapper types such as `ReaderPool` and `WriterPool`.

To return a reference to it, name the lifetime of the context:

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

`SchemaBuilder::data` is for what does not change, like a pool of connections:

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

`Request::data` is for what belongs to one request, like the user. It takes the place of data of the schema with the same type. In a handler of axum:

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

[`GraphQL::request_data`](integrations_to_axum.md#data-of-the-http-request) does this without a handler. A WebSocket has data for all of its operations as well, which `on_connection_init` returns.

## Headers

`insert_http_header` and `append_http_header` set headers of the response, for a request over HTTP. They are sent with the first part of a [response in parts](http_requests.md#responses-in-parts), so later ones cannot add any:

```rust
# extern crate graphql_turbo;
# extern crate http;
# use ::http::header::ACCESS_CONTROL_ALLOW_ORIGIN;
# use graphql_turbo::*;
# struct Query;
#[Object]
impl Query {
    async fn greet(&self, ctx: &Context<'_>) -> String {
        // With one of the constants of the crate `http`, or with text.
        ctx.insert_http_header(ACCESS_CONTROL_ALLOW_ORIGIN, "*");
        ctx.insert_http_header("Custom-Header", "1234");

        // A second `insert` takes the place of the first. `append` adds to it.
        ctx.append_http_header("Custom-Header", "Hello World");

        String::from("Hello world")
    }
}
```

## Selection / LookAhead

A resolver can look at what is selected in its field, and load only that. `ctx.look_ahead()` answers questions about it, and `ctx.field()` returns a `SelectionField`, which goes through the fields one by one.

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
        let selected = ctx.look_ahead();
        let detail = if selected.field("detail").exists() {
            // Only now ask the database for it.
            Detail { c: 3, d: 4 }
        } else {
            Detail { c: 0, d: 0 }
        };
        // `obj { detail { c } }` has this one, and `obj { a }` has not.
        let _has_c = selected.field("detail").field("c").exists();
        MyObj { a: 1, b: 2, detail }
    }
}
```

A field in a fragment is there once, however many spreads lead to it. Each call goes over the selections of the field again, so in a resolver that runs for many objects ask once and keep the answer.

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
