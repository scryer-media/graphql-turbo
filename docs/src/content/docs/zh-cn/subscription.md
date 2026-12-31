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

[扩展](extensions.md)的钩子对每个事件运行，使用此设置时，多个事件的钩子会同时运行。动态模式有相同的设置。

## 提供订阅

客户端通过 [WebSocket](websockets.md) 订阅，或者通过 HTTP 以多个部分的流订阅，[axum](integrations_to_axum.md) 和 [actix-web](integrations_to_actix_web.md) 都支持两者。在程序中，`Schema::execute_stream` 返回各个响应。
