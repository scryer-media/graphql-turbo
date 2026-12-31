---
title: 测试
---

测试有两种方式：用 `Context` 调用你写的代码，或者执行一个请求。

## 调用 Resolver、守卫或加载器

`Schema::with_context` 用请求中第一个字段的 `Context` 调用一个函数。它不会解析任何字段，由你来调用要测试的代码：

```rust
# extern crate graphql_turbo;
use graphql_turbo::*;

struct IsAdmin;

struct Admin(bool);

impl Guard for IsAdmin {
    async fn check(&self, ctx: &Context<'_>) -> Result<()> {
        match ctx.data::<Admin>()?.0 {
            true => Ok(()),
            false => Err("Forbidden".into()),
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

参数是请求而不只是数据，因为 `Context` 总是某个字段的上下文。只读取数据的代码用 `{ __typename }` 即可。需要查看字段、它的参数或其中选择了什么的代码，则需要包含该字段的查询。`with_context_at` 用响应键指明嵌套在其他字段中的字段：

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

请求会经过解析和校验，不能执行的请求就是这次调用的错误。字段周围的处理不包括在内：它的守卫、校验器、扩展以及 `ctx.add_error` 报告的错误。要测试这些，请执行一个请求。动态 schema 也有这两个方法。

## 执行请求

用 `schema.execute` 直接测试 Resolver，无需启动 HTTP 服务器。第一个请求同时提供变量和请求数据。第二个请求省略了必填参数 `name`，因此校验失败。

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

验证成功场景时，`response.into_result().unwrap()` 会在出现任何 GraphQL 错误时使测试失败。测试部分成功的响应时，请分别断言 `response.data` 和 `response.errors`。

也应测试模式构建。`SchemaBuilder::finish` 和 `Schema::new` 会在执行请求前报告类型重名等错误。

## 订阅

`Schema::execute_stream` 返回响应的流：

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

## 文件中的模式

把模式的 [SDL](sdl_export.md) 保存在仓库中，并在测试中与它比较。这样，会影响客户端的改动在审查时就能看到：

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
