---
title: 自定义标量
---

先检查[内置标量](scalars.md)。如果需要新的表示方式，请在 `ScalarType` 实现上添加 `#[Scalar]`。`parse` 将客户端输入转换为 Rust 值，`to_value` 将 Rust 值转换为 GraphQL 输出。

`IntegerText` 在 Rust 中存储 `i64`，输入和输出都使用字符串。例如客户端应发送 `"42"`。JSON 数字 `42` 无法通过类型检查。

```rust
# extern crate graphql_turbo;
use graphql_turbo::*;

struct IntegerText(i64);

#[Scalar]
impl ScalarType for IntegerText {
    fn parse(value: Value) -> InputValueResult<Self> {
        if let Value::String(value) = &value {
            Ok(value.parse().map(IntegerText)?)
        } else {
            Err(InputValueError::expected_type(value))
        }
    }

    fn to_value(&self) -> Value {
        Value::String(self.0.to_string())
    }
}
```

如果 `parse` 拒绝某个值，整个请求都不会执行，错误会说明 `parse` 拒绝该值的原因。检查请求时会调用一次 `parse`，执行 Resolver 前还会再调用一次。

如果解析很耗时，可以同时实现`ScalarType::check`。它拿到的是值的引用，返回该值不属于此标量的原因。它没有发现的问题由`parse`发现，那时是字段的错误。

变量的值保留在请求中，`parse`拿到的是它的副本。如果只需查看该值，或者只保留其中一部分，可以同时实现`ScalarType::parse_ref`：它对`&Value`做与`parse`相同的事，不需要复制。有自己名称的`NewType`用`parse_long_ref`读取其中的标量，因此如果有这样的类型，也请实现它：它可以直接调用`parse_ref`。

写在查询中的值可以是包含变量的对象或列表，例如接受任意 JSON 的标量的`{ from: $start }`。它按变量在本次请求中的值检查，所以同一个查询可能在一次请求中被拒绝，而在另一次请求中被接受。如果其中一个变量没有值，请求执行之前就不检查。对象中不包含该键，其余部分的错误是字段的错误。

## 日期和时间

`DateTime`是带有 UTC 偏移量的时间点，输入输出都是 RFC 3339 格式的字符串。使用它不需要启用任何特性：

```rust
# extern crate graphql_turbo;
use graphql_turbo::*;
use std::time::SystemTime;

struct Query;

#[Object]
impl Query {
    async fn now(&self) -> Result<DateTime> {
        Ok(DateTime::try_from(SystemTime::now())?)
    }

    async fn in_utc(&self, at: DateTime) -> Result<DateTime> {
        Ok(at.with_offset(0)?)
    }
}

# #[tokio::main]
# async fn main() {
# let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
let response = schema.execute(r#"{ inUtc(at: "2024-02-29T12:30:00.5+01:00") }"#).await;
assert_eq!(response.data, value!({ "inUtc": "2024-02-29T11:30:00.500Z" }));
# }
```

参数必须带有偏移量，即`Z`或`+01:00`这样的形式，小数点后最多九位。响应中小数部分为零、三、六或九位，偏移量为零时写作`Z`。两个日期表示同一时间点时相等。

启用特性`time`和`jiff`后，`OffsetDateTime`、`UtcDateTime`以及两者的`Timestamp`是同一个标量，启用`chrono`后它的`DateTime`也是，可以在一个模式中同时使用，并通过`TryFrom`与`DateTime`互相转换。

`Date`（如`"2024-02-29"`）和`LocalTime`（如`"12:30:00.500"`）是单独的两部分，不带偏移量。由`DateTime`得到的`Date`是 UTC 日期：

```rust
# extern crate graphql_turbo;
use graphql_turbo::*;

# fn main() -> Result<()> {
let at = DateTime::parse("2023-12-24T23:00:00-05:00")?;
assert_eq!(Date::try_from(at)?, Date::new(2023, 12, 25)?);
assert_eq!(LocalTime::parse("09:30:00")?.hour(), 9);
# Ok(())
# }
```

`time`和`jiff`的`Date`是标量`Date`，它们的`Time`是标量`LocalTime`。这些 crate 以及`chrono`的所有类型见[标量](scalars.md#其他-crate-的日期和时间)。

在动态模式中使用`TypeRef::DATE_TIME`、`TypeRef::DATE`和`TypeRef::LOCAL_TIME`，无需注册标量。

## 时长

`Duration`是 ISO 8601 格式的时长文本。`std::time::Duration`是同一个标量，解析器可以直接使用它：

```rust
# extern crate graphql_turbo;
use graphql_turbo::*;
use std::time::Duration;

struct Query;

#[Object]
impl Query {
    async fn twice(&self, wait: Duration) -> Duration {
        wait.saturating_mul(2)
    }
}

# #[tokio::main]
# async fn main() {
# let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
let response = schema.execute(r#"{ twice(wait: "PT45M0.5S") }"#).await;
assert_eq!(response.data, value!({ "twice": "PT1H30M1S" }));
# }
```

参数由 24 小时的天、小时、分钟和秒组成，如`P1DT2H30M`，或者只有周，如`P2W`。只有秒可以带小数，最多九位。年和月的长度不固定，因此会被拒绝，负的时长也会被拒绝。

`time`的`Duration`和`jiff`的`SignedDuration`是同一个标量，启用`chrono-duration`特性后，`chrono`的`Duration`也是。负值是其字段的错误。`jiff`的`Span`可以包含年和月，也可以为负，是单独的标量`Span`：`P1Y2M10DT2H30M`。在动态模式中使用`TypeRef::DURATION`。

## UUID

`Uuid`（标量`UUID`）包含 16 个字节，不需要启用任何特性。启用`uuid`特性后，`uuid` crate 的类型是同一个标量，两者之间用`From`转换：

```rust
# extern crate graphql_turbo;
use graphql_turbo::*;

struct Query;

#[Object]
impl Query {
    async fn same(&self, id: Uuid) -> Uuid {
        id
    }
}

# #[tokio::main]
# async fn main() {
# let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
let response = schema
    .execute(r#"{ same(id: "F81D4FAE-7DEC-11D0-A765-00A0C91E6BF6") }"#)
    .await;
assert_eq!(response.data, value!({ "same": "f81d4fae-7dec-11d0-a765-00a0c91e6bf6" }));
# }
```

参数必须是带连字符的 36 个字符。在动态模式中使用`TypeRef::UUID`。

## 任意大小的数字

启用特性`big-numbers`后可以使用`BigInt`和`BigDecimal`，它们是精确的。大多数客户端把 JSON 数字读作浮点数，因此它们在响应中是字符串：

```rust
# extern crate graphql_turbo;
use graphql_turbo::*;

struct Query;

#[Object]
impl Query {
    async fn price(&self) -> Result<BigDecimal> {
        Ok(BigDecimal::parse("19.90")?)
    }

    async fn is_big(&self, value: BigInt) -> bool {
        value > BigInt::from(i64::MAX)
    }
}

# #[tokio::main]
# async fn main() {
let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
    .limit_big_number_digits(100)
    .finish()
    .unwrap();
let response = schema.execute(r#"{ price isBig(value: "9223372036854775808") }"#).await;
assert_eq!(response.data, value!({ "price": "19.90", "isBig": true }));
# }
```

参数也是字符串。64 位以内的整数也可以写成数字：`42`可以，但`1.5`和`1e3`必须写成`"1.5"`和`"1e3"`。带小数点的数字在到达标量之前已经是浮点数，因此会被拒绝，而不是被舍入。

变量中的零是例外。JSON 库把整数`-0`读作浮点数，与`0.0`相同，因此整数标量（也包括`Int`、`Long`和`ID`）在变量中把`-0`、`-0.0`和`0.0`都当作 0。在查询中它们接受`-0`，但不接受带小数点的零。

`BigDecimal`保留末尾的零：`1.50`仍然是`1.50`，并且等于`1.5`。指数会被展开，因此`"1.50e3"`变成`1500`。

参数最多有 4,096 位数字，可以用`limit_big_number_digits`修改。指数按它所代表的位数计算。

这两个类型不做运算。它们可以与 Rust 的整数互相转换，`as_str`返回的文本可以交给能够运算的库。在动态模式中使用`TypeRef::BIG_INT`和`TypeRef::BIG_DECIMAL`。

## 超过 32 位的整数

`Int`是 32 位有符号整数，即使 Rust 类型是`i64`或`u64`也是如此，除非模式设置了[`int_width`](define_schema.md#整数)。`Long`是 64 位的，和`Int`一样是 JSON 数字。其他类型可以用带名称的`NewType`，它是独立的标量，可以承载内部类型的所有值：

```rust
# extern crate graphql_turbo;
use graphql_turbo::*;

#[derive(NewType)]
#[graphql(name = "UnsignedLong")]
struct UnsignedLong(u64);

struct Query;

#[Object]
impl Query {
    async fn free_space(&self) -> Long {
        Long(3_000_000_000)
    }

    async fn id(&self) -> UnsignedLong {
        UnsignedLong(u64::MAX)
    }
}
```

JavaScript 只能精确表示不超过 9,007,199,254,740,991 的整数。更大且必须精确的整数请使用`BigInt`。在动态模式中使用`TypeRef::LONG`。

## 字节

`Bytes`是以 base64 文本表示的任意字节。`bytes` crate 的`Bytes`是同一个标量：

```rust
# extern crate graphql_turbo;
use graphql_turbo::*;

struct Query;

#[Object]
impl Query {
    async fn reversed(&self, mut data: Bytes) -> Bytes {
        data.0.reverse();
        data
    }
}

# #[tokio::main]
# async fn main() {
let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
    .limit_decoded_bytes(1024)
    .finish()
    .unwrap();
let response = schema.execute(r#"{ reversed(data: "-_8") }"#).await;
assert_eq!(response.data, value!({ "reversed": "//s=" }));
# }
```

响应中的文本使用标准字母表并带填充。参数也可以使用 URL 安全的字母表，或不带填充。参数解码后最多 16 MiB，可以用`limit_decoded_bytes`修改。

base64 文本比原始字节长三分之一，并且全部保存在内存中。文件请使用`Upload`。在动态模式中使用`TypeRef::BYTES`。

## 任意 JSON

`Json<T>`（标量`JSON`）是模式不描述其内容的值：`T`是实现了`serde` trait 的类型，或者是可以为任意内容的`Value`。启用`serde_json`特性后，`serde_json::Value`是同一个标量。

```rust
# extern crate graphql_turbo;
use graphql_turbo::*;

struct Query;

#[Object]
impl Query {
    async fn settings(&self) -> Json<Value> {
        Json(value!({ "theme": "dark", "sizes": [1, 2] }))
    }
}
```

它在模式中的类型是`JSON!`，因此整个值为`null`时，该字段会报错。可能为`null`时请返回`Option<Json<T>>`。对象或列表内部的`null`是普通的值。

客户端不能选择其中的字段，内容的变化在模式中也看不到，因此字段已知时请使用对象。在动态模式中使用`TypeRef::JSON`。

## 由带有`serde`的类型定义标量

`scalar!`把任何实现了`Serialize`和`Deserialize`的类型变成标量。它也接受名称和描述：

```rust
# extern crate graphql_turbo;
# extern crate serde;
# use graphql_turbo::*;
# use serde::{Serialize, Deserialize};
# use std::collections::HashMap;
#[derive(Serialize, Deserialize)]
struct MyValue {
    a: i32,
    b: HashMap<String, i32>,
}

scalar!(MyValue, "MV", "This is my value");

// With the name of the type and no description:
// scalar!(MyValue);
```
