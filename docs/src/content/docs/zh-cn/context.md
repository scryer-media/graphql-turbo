---
title: 查询上下文 (Context)
---

`Context`的主要目标是获取附加到`Schema`的全局数据或者与正在处理的实际查询相关的数据。

## 存储数据

在`Context`中你可以存放全局数据，例如环境变量、数据库连接池，以及你在每个查询中可能需要的任何内容。

数据必须实现`Send`和`Sync`。

你可以通过调用`ctx.data::<TypeOfYourData>()`来获取查询中的数据。

**主意：如果 Resolver 函数的返回值是从`Context`中借用的，则需要明确说明参数的生命周期。**

下面的例子展示了如何从`Context`中借用数据。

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

### Schema 数据

你可以在创建`Schema`时将数据放入上下文中，这对于不会更改的数据非常有用，例如连接池。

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

### 请求数据

你可以在执行请求时将数据放入上下文中，它对于身份验证数据很有用。

一个使用`axum`的小例子：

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

## HTTP 头

使用`Context`你还可以插入或添加 HTTP 头。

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

有时你想知道子查询中请求了哪些字段用于优化数据处理，则可以使用`ctx.field()`读取查询中的字段，它将提供一个`SelectionField`，允许你在当前字段和子字段之间导航。

如果要跨查询或子查询执行搜索，则不必使用 `SelectionField` 手动执行此操作，可以使用 `ctx.look_ahead()` 来执行选择。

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

### 接口和联合

返回接口或联合的字段可以包含只针对某一个类型的片段。`look_ahead()` 和 `field()` 对所有类型一起回答：只要字段对其中任何一个类型被选择，就算被选择。用 `on::<T>()` 或 `for_type("Name")` 询问某一个类型，后者也适用于动态模式：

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

该类型只针对直接下一级的字段。`SelectionField::for_type` 对 `selection_set()` 起同样的作用。

`Lookahead::type_conditions()` 列出各片段所针对的类型，包括嵌套在其他片段中的片段。`SelectionField::selections()` 逐个给出片段，而 `selection_set()` 只给出其中的字段：每一项是 `Selected::Field` 或 `Selected::Fragment`，后者有自己的 `type_condition()` 和 `selections()`。
