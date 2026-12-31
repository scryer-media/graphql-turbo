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

## 提供订阅

客户端通过 [WebSocket](websockets.md) 订阅，或者通过 HTTP 以多个部分的流订阅，[axum](integrations_to_axum.md) 和 [actix-web](integrations_to_actix_web.md) 都支持两者。在程序中，`Schema::execute_stream` 返回各个响应。
