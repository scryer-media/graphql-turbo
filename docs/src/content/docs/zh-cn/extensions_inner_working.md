---
title: 扩展如何工作
---

实现 `Extension` 就可以在请求的各个阶段执行自定义逻辑。每个钩子都接收 `ExtensionContext` 和 `next`。调用 `next.run` 会把控制权交给后续扩展和底层操作。默认钩子会直接转发调用。

<figure class="diagram">
<figcaption>按 A、B 顺序注册两个请求钩子</figcaption>
<div class="nest"><b>A</b> · 开始计时
<div class="nest"><b>B</b> · 记录请求
<div class="nest"><samp>next.run(ctx).await</samp> · 处理请求</div>
<b>B</b> · 记录响应</div>
<b>A</b> · 结束计时</div>
</figure>

`ExtensionFactory` 为每个请求创建一个扩展，因此扩展可以保存属于该请求的内容：

```rust
# extern crate graphql_turbo;
use graphql_turbo::{*, extensions::*};
use std::{sync::Arc, time::Instant};

struct Slow;

impl ExtensionFactory for Slow {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(SlowRequest)
    }
}

struct SlowRequest;

impl Extension for SlowRequest {
    fn request<'a>(&'a self, ctx: &'a ExtensionContext<'_>, next: NextRequest<'a>) -> BoxFuture<'a, Response> {
        Box::pin(async move {
            let start = Instant::now();
            let response = next.run(ctx).await;
            if start.elapsed().as_millis() > 500 {
                eprintln!("a slow request: {:?}", start.elapsed());
            }
            response
        })
    }

    // This one has no hook for fields.
    fn has_resolve(&self) -> bool {
        false
    }
}

# struct Query;
# #[Object]
# impl Query { async fn version(&self) -> &str { "1.0" } }
let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
    .extension(Slow)
    .finish()
    .unwrap();
```

这些方法返回 `BoxFuture`，因此扩展不需要 `async_trait`。有多个扩展时，最先添加的在最外层。`ExtensionContext::data` 取得请求和模式的数据。

模式在每次请求开始时检查 `ExtensionFactory::is_enabled`。返回 `false` 只会跳过该工厂的扩展，其他已启用的扩展仍会执行。

## 请求的步骤

### request

整个请求，如果它不是订阅。它返回的就是响应。

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# use graphql_turbo::extensions::*;
# struct MyExtension;
# impl Extension for MyExtension {
fn request<'a>(&'a self, ctx: &'a ExtensionContext<'_>, next: NextRequest<'a>) -> BoxFuture<'a, Response> {
    Box::pin(async move {
        next.run(ctx).await
    })
}
# }
```

### prepare_request

它在对 `Request` 做任何处理之前得到它，可以修改或拒绝它。

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# use graphql_turbo::extensions::*;
# struct MyExtension;
# impl Extension for MyExtension {
fn prepare_request<'a>(
    &'a self,
    ctx: &'a ExtensionContext<'_>,
    request: Request,
    next: NextPrepareRequest<'a>,
) -> BoxFuture<'a, ServerResult<Request>> {
    Box::pin(async move {
        next.run(ctx, request).await
    })
}
# }
```

### persisted_query

它得知[持久化查询](persisted_queries.md#计数)的请求结果如何，不改变任何内容。

### parse_query

它由文本生成 `ExecutableDocument`。对于模式[保留](run_time.md#保留文档)的文档也会调用它：这时 `next` 返回保留的那一个。

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# use graphql_turbo::extensions::*;
# use graphql_turbo::parser::types::ExecutableDocument;
# struct MyExtension;
# impl Extension for MyExtension {
/// Called at parse query.
fn parse_query<'a>(
    &'a self,
    ctx: &'a ExtensionContext<'_>,
    // The raw query
    query: &'a str,
    // The variables
    variables: &'a Variables,
    next: NextParseQuery<'a>,
) -> BoxFuture<'a, ServerResult<std::sync::Arc<ExecutableDocument>>> {
    Box::pin(async move {
        next.run(ctx, query, variables).await
    })
}
# }
```

### validation

它按照 `validation_mode` 的规则对照模式检查文档，并检查各项限制。`ValidationResult` 中有复杂度和深度。

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# use graphql_turbo::extensions::*;
# struct MyExtension;
# impl Extension for MyExtension {
/// Called at validation query.
fn validation<'a>(
  &'a self,
  ctx: &'a ExtensionContext<'_>,
  next: NextValidation<'a>,
) -> BoxFuture<'a, Result<ValidationResult, Vec<ServerError>>> {
    Box::pin(async move {
      next.run(ctx).await
    })
}
# }
```

### execute

它执行操作：查询的字段同时执行，变更的字段依次执行。对于订阅，每个事件调用一次。

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# use graphql_turbo::extensions::*;
# struct MyExtension;
# impl Extension for MyExtension {
/// Called at execute query.
fn execute<'a>(
    &'a self,
    ctx: &'a ExtensionContext<'_>,
    operation_name: Option<&'a str>,
    next: NextExecute<'a>,
) -> BoxFuture<'a, Response> {
    Box::pin(async move {
        next.run(ctx, operation_name).await
    })
}
# }
```

### resolve

对每个字段和列表的每一项都会调用它。

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# use graphql_turbo::extensions::*;
# struct MyExtension;
# impl Extension for MyExtension { 
/// Called at resolve field.
fn resolve<'a>(
    &'a self,
    ctx: &'a ExtensionContext<'_>,
    info: ResolveInfo<'a>,
    next: NextResolve<'a>,
) -> BoxFuture<'a, ServerResult<Option<Value>>> {
    Box::pin(async move {
        next.run(ctx, info).await
    })
}
# }
```

告知扩展每个字段需要时间，而大多数字段是标量。扩展用 `has_resolve` 说明它对某个请求不需要任何字段，用 `wants` 说明它需要哪些字段。`wants` 的回答与查询的文档一起保存，因此它可以取决于模式和扩展的设置，但不能取决于请求：

```rust
# extern crate graphql_turbo;
# use graphql_turbo::extensions::*;
# struct MyExtension;
# impl Extension for MyExtension {
/// `resolve` is not called for scalars and enums.
fn wants(&self, field: &FieldInfo<'_>) -> bool {
    !field.is_leaf()
}
# }
```

schema 中的字段是 `field.field`，用函数读取：

```rust
# extern crate graphql_turbo;
# use graphql_turbo::extensions::*;
# struct MyExtension;
# impl Extension for MyExtension {
/// 只对 `User` 中名称以 `secret` 开头的字段调用 `resolve`。
fn wants(&self, field: &FieldInfo<'_>) -> bool {
    field.parent_type == "User" && field.field.name().starts_with("secret")
}
# }
```

### subscribe

对订阅来说，它相当于 `request`，得到的是响应的流。

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# use graphql_turbo::extensions::*;
# use futures_util::stream::BoxStream;
# struct MyExtension;
# impl Extension for MyExtension {
/// Called at subscribe request.
fn subscribe<'s>(
    &self,
    ctx: &ExtensionContext<'_>,
    stream: BoxStream<'s, Response>,
    next: NextSubscribe<'_>,
) -> BoxStream<'s, Response> {
    next.run(ctx, stream)
}
# }
```
