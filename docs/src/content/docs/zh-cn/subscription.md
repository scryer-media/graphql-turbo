---
title: 订阅
---

订阅根对象和其它根对象定义稍有不同，它的 Resolver 函数总是返回一个 [Stream](https://docs.rs/futures-core/~0.3/futures_core/stream/trait.Stream.html) 或者`Result<Stream>`，而字段参数通常作为数据的筛选条件。

下面的例子订阅一个整数流，它每秒产生一个整数，参数`step`指定了整数的步长，默认为 1。

```rust
# extern crate graphql_turbo;
# use std::time::Duration;
# use graphql_turbo::futures_util::stream::Stream;
# use graphql_turbo::futures_util::StreamExt;
# extern crate tokio_stream;
# extern crate tokio;
use graphql_turbo::*;

struct Subscription;

#[Subscription]
impl Subscription {
    async fn integers(&self, #[graphql(default = 1)] step: i32) -> impl Stream<Item = i32> {
        let mut value = 0;
        tokio_stream::wrappers::IntervalStream::new(tokio::time::interval(Duration::from_secs(1)))
            .map(move |_| {
                value += step;
                value
            })
    }
}
```

## 错误

流中的`Err`元素会结束订阅，这是[规范](https://spec.graphql.org/September2025/#sec-Source-Stream)的规定：客户端收到带有该错误的响应，之后不再有响应。事件的某个字段出错时，错误只属于该事件，其后的事件照常发送。

如果某种失败不应该结束订阅，请返回一个以值的形式包含它的类型，例如联合：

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
