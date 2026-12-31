---
title: 订阅
---

订阅 Resolver 返回一个 [`Stream`](https://docs.rs/futures-core/0.3/futures_core/stream/trait.Stream.html) 或包含流的 `Result`。流中的每一项都按客户端的选择生成一个响应。用参数指定订阅哪些事件。

首次计时立即触发，之后每秒触发一次。每次给计数器加上 `step`。结果超出 `i32` 范围时停在相应的边界值。

```rust
# extern crate graphql_turbo;
use std::time::Duration;
use graphql_turbo::futures_util::{Stream, StreamExt};
# extern crate tokio_stream;
# extern crate tokio;
use graphql_turbo::*;

struct Subscription;

#[Subscription]
impl Subscription {
    async fn integers(&self, #[graphql(default = 1)] step: i32) -> impl Stream<Item = i32> {
        let mut value = 0_i32;
        tokio_stream::wrappers::IntervalStream::new(tokio::time::interval(Duration::from_secs(1)))
            .map(move |_| {
                value = value.saturating_add(step);
                value
            })
    }
}
```

## 错误

解析函数本身返回 `Err` 时没有流，该错误就是唯一的响应。[源流](https://spec.graphql.org/September2026/#sec-Source-Stream)产生 `Err` 时，服务端发送一次错误响应并结束订阅。若在解析某个事件的字段时出错，只有这次响应包含错误，后续事件仍可到达。

对于不应结束订阅的失败，请返回以值的形式包含它的类型，例如联合：

```rust
# extern crate graphql_turbo;
# extern crate tokio;
use graphql_turbo::{
    futures_util::stream::{self, Stream, StreamExt},
    *,
};

#[derive(SimpleObject)]
struct Reading {
    celsius: f64,
}

#[derive(SimpleObject)]
struct SensorFailure {
    message: String,
}

#[derive(Union)]
enum Measurement {
    Reading(Reading),
    Failure(SensorFailure),
}

struct Subscription;

#[Subscription]
impl Subscription {
    async fn measurements(&self) -> impl Stream<Item = Result<Measurement>> {
        stream::iter([
            Ok(Measurement::Failure(SensorFailure { message: "no signal".into() })),
            Ok(Measurement::Reading(Reading { celsius: 21.5 })),
            Err("the sensor is gone".into()),
            Ok(Measurement::Reading(Reading { celsius: 0.0 })),
        ])
    }
}

# struct Query;
# #[Object]
# impl Query { async fn version(&self) -> &str { "1.0" } }
# #[tokio::main]
# async fn main() {
# let schema = Schema::new(Query, EmptyMutation, Subscription).unwrap();
let query = "subscription { measurements { ... on Reading { celsius } ... on SensorFailure { message } } }";
let responses: Vec<_> = schema.execute_stream(query).collect().await;
assert_eq!(responses.len(), 3);
assert_eq!(responses[0].data, value!({ "measurements": { "message": "no signal" } }));
assert_eq!(responses[1].data, value!({ "measurements": { "celsius": 21.5 } }));
assert_eq!(responses[2].errors[0].message, "the sensor is gone");
# }
```

## 同时解析多个事件

默认情况下，解析完一个事件并发送其响应之后，才从流中取下一个事件。如果事件的字段要等待数据库，而事件到来得更快，可以让服务端同时解析多个事件：

```rust
# extern crate graphql_turbo;
# extern crate tokio;
use graphql_turbo::{futures_util::stream::{self, Stream, StreamExt}, *};

struct Order(i32);

#[Object]
impl Order {
    async fn total(&self) -> i32 {
        // 这里会查询数据库。
        self.0 * 10
    }
}

struct Subscription;

#[Subscription]
impl Subscription {
    async fn orders(&self) -> impl Stream<Item = Order> {
        stream::iter([Order(1), Order(2), Order(3)])
    }
}

# struct Query;
# #[Object]
# impl Query { async fn version(&self) -> &str { "1.0" } }
# #[tokio::main]
# async fn main() {
let schema = Schema::build(Query, EmptyMutation, Subscription)
    .subscription_events_at_once(16)
    .finish()
    .unwrap();

let responses: Vec<_> = schema.execute_stream("subscription { orders { total } }").collect().await;
assert_eq!(responses[0].data, value!({ "orders": { "total": 10 } }));
assert_eq!(responses[2].data, value!({ "orders": { "total": 30 } }));
# }
```

响应按流的顺序到达，因此耗时长的事件会让其后的事件等待。流产生的 `Err` 仍是最后一个响应。在客户端取得第一个响应之前，服务端取出的事件不会超过这个数量。服务端可能为每个事件保存整个响应，而[限制](limits.md)针对单个事件，所以这个数量也是一个订阅所占内存的倍数。它最大为 256；更大或为 0 时，`finish` 返回错误。

[扩展](extensions.md)的钩子对每个事件运行，使用此设置时，多个事件的钩子会同时运行。动态模式有相同的设置。它对[共享的字段](#一个事件多个订阅者)没有作用，这些字段的事件本来就只解析一次。

## 一个事件，多个订阅者

> **共享的内容对所有共享者可见。** 只有当同一作用域内每个可能请求该字段的客户端看到的值都相同时，才共享它。看到不同内容的客户端应有自己的作用域，或者用 `#[graphql(shared = false)]` 标记该字段。

通常每个订阅者都有自己的流，每个事件单独为它解析。如果一个订阅有 5,000 个客户端，就要解析 5,000 次。启用 `shared-subscriptions` 特性后，对所有请求相同内容的订阅者，一个事件只解析并写成 JSON 一次。事件发送到 `shared_subscriptions` 模块的 hub：`SharedEvents` 只有一个主题，`SharedTopics` 为每个键提供一个主题。字段带有 `#[graphql(shared)]`，并返回 hub 的 `SharedStream`：

```rust
# extern crate graphql_turbo;
# extern crate tokio;
use graphql_turbo::{futures_util::StreamExt, shared_subscriptions::*, *};

#[derive(SimpleObject)]
struct Progress {
    percent: u8,
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct Tenant(u32);

struct Subscription {
    jobs: SharedTopics<u32, Progress>,
}

#[Subscription]
impl Subscription {
    #[graphql(shared)]
    async fn job_progress(&self, ctx: &Context<'_>, id: u32) -> Result<SharedStream<Progress>> {
        let tenant = ctx.data::<Tenant>()?.clone();
        Ok(self.jobs.subscribe_scoped(&id, tenant))
    }
}

# struct Query;
# #[Object]
# impl Query { async fn version(&self) -> &str { "1.0" } }
# #[tokio::main]
# async fn main() {
let jobs = SharedTopics::new(SharedOptions::new(32, Lag::Skip));
let subscription = Subscription { jobs: jobs.clone() };
let schema = Schema::new(Query, EmptyMutation, subscription).unwrap();
let query = "subscription { jobProgress(id: 7) { percent } }";

// 如果有人在查询中添加了不能共享的字段，这里会失败。
schema.check_shared_subscription(query).await.unwrap();

let mut responses = schema.execute_stream(Request::new(query).data(Tenant(1))).boxed();
# assert!(futures_util::FutureExt::now_or_never(responses.next()).is_none());
// 如果没有订阅者订阅这个键，事件只会被丢弃。
jobs.send(&7, Progress { percent: 40 });
let response = responses.next().await.unwrap();
assert_eq!(response.data, value!({ "jobProgress": { "percent": 40 } }));
# }
```

同一主题的订阅者，如果发送的文本、操作名和变量相同，并且作用域相同，就共享事件。`subscribe` 对所有人使用一个作用域，`subscribe_scoped` 接受一个值，例如租户或角色。

该字段之下的 resolver 可以看到模式的数据和作用域，例如 `ctx.data::<Tenant>()`。它们永远看不到请求或连接的数据：访问这些数据会得到数据不存在时的通常错误。`SharedOptions::data` 为每次解析创建数据，例如 `DataLoader`。订阅字段本身，包括它的守卫、参数以及参数的守卫，对每个订阅者分别运行，并且可以使用该订阅者的数据。

在以下情况下，订阅者自己解析事件，得到的结果与不共享时相同：

- 其选择包含带有[守卫](field_guard.md)的字段、可以接受[带守卫的输入](field_guard.md#输入对象的字段)的字段，或者带有 `shared = false` 的字段或类型，在接口之后也一样；
- 其选择包含[自定义指令](custom_directive.md)；
- 主题的组数超过 `SharedOptions::max_groups` 允许的数量，默认为 64；
- 请求带有文件，或者[扩展](extensions.md)替换了它的文档。

`Schema::check_shared_subscription` 说明是其中哪一种情况，组的数量除外。请在应用的测试中使用它，因为没有其他方式能得知某个查询不再共享。

hub 保存仍有订阅者尚未取走的事件，数量不超过 `SharedOptions` 中的容量。`send` 不等待任何人。`Lag` 决定落后更多的订阅者会怎样：使用 `Lag::Skip` 时，它从仍保存的最早事件继续；使用 `Lag::End` 时，它的订阅以错误 `SUBSCRIPTION_LAGGED` 结束。`SharedTopics` 只在有人订阅某个键时才保留它的主题，最多 `max_topics` 个。超出的订阅以 `TOO_MANY_SUBSCRIPTION_TOPICS` 被拒绝。

- 有副作用的 resolver 对所有共享该事件的订阅者只运行一次。
- [扩展](extensions.md)的 `execute` 对每个订阅者调用，包围共享的响应。共享的事件不会调用它的 `resolve`，因此不要共享由扩展在那里保护的字段。
- 响应消耗的[限制](limits.md)对每个订阅者计算，如同它自己解析了该事件。
- `subscription_events_at_once` 对带有 `shared` 的字段没有作用。事件按 hub 的顺序解析和发送。
- 在动态模式中，`SubscriptionField::shared` 是这样的字段，`Field::not_shared` 标记对不同订阅者有所不同的字段。

## 提供订阅

客户端通过 [WebSocket](websockets.md) 订阅，或者通过 HTTP 以多个部分的流订阅，[axum](integrations_to_axum.md) 和 [actix-web](integrations_to_actix_web.md) 都支持两者。在程序中，`Schema::execute_stream` 返回各个响应。
