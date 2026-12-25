---
title: 测试
---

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
