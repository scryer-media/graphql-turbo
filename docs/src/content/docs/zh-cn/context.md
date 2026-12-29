---
title: 上下文 (Context)
---

Resolver 需要读取共享数据、设置 HTTP 响应头或查看客户端选择集时，在 `&self` 后添加 `ctx: &Context<'_>`。客户端无需传入这个参数。

## 数据

数据按 Rust 类型查找。对满足 `T: Send + Sync + 'static` 的类型，`ctx.data::<T>()` 返回 `Result<&T>`。可选数据用 `data_opt`。如果值不存在，`data_unchecked` 会 panic。

每种类型都以首次匹配的值为准。依次查找 `NextExecute::run_with_data` 提供的数据、`Request::data`、会话数据（例如 WebSocket 初始化数据）和 `SchemaBuilder::data`。

如果需要保存底层类型相同的两个值，请分别用 `ReaderPool` 和 `WriterPool` 等不同类型包装。

要返回它的引用，请写出上下文的生命周期：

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

### 模式的数据

`SchemaBuilder::data` 用于不变的内容，例如连接池：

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

### 请求的数据

`Request::data` 用于属于一个请求的内容，例如用户。它会代替模式中同一类型的数据。在 axum 的处理函数中：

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

[`GraphQL::request_data`](integrations_to_axum.md#http-请求中的数据)不需要处理函数就能做到。WebSocket 也有供它的所有操作使用的数据，由 `on_connection_init` 返回。

## 响应头

`insert_http_header` 和 `append_http_header` 为通过 HTTP 发来的请求设置响应头。它们随[分成多个部分的响应](http_requests.md#分成多个部分的响应)的第一个部分发送，后面的部分不能再添加：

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

## 选择集和 LookAhead

Resolver 可以查看它的字段中选择了什么，并只加载这些内容。`ctx.look_ahead()` 回答关于它的问题，`ctx.field()` 返回 `SelectionField`，用来逐个查看字段。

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

片段中的字段只出现一次，无论有多少个展开指向它。每次调用都会重新遍历字段的选择，因此在为许多对象运行的 Resolver 中，请只查询一次并保留结果。

### 接口和联合

返回接口或联合的字段可以带有只针对一种类型的片段。`look_ahead()` 和 `field()` 对所有类型一起回答：只要有任何一种类型选择了某个字段，它就算被选择。用 `on::<T>()` 询问一种类型，或者用 `for_type("Name")`，后者也适用于动态模式：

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

该类型是紧接在下面的字段的类型。`SelectionField::for_type` 对 `selection_set()` 做同样的事。

`Lookahead::type_conditions()` 列出片段所针对的类型，包括片段中的片段。`SelectionField::selections()` 逐个给出片段，而 `selection_set()` 只有其中的字段：每一项是 `Selected::Field` 或 `Selected::Fragment`，后者有自己的 `type_condition()` 和 `selections()`。
