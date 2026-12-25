# 自定义标量

`Async-graphql`已经内置了绝大部分常用的标量类型，同时你也能自定义标量。

实现`Async-graphql::Scalar`即可自定义一个标量，你只需要实现一个解析函数和输出函数。

下面的例子定义一个 64 位整数标量，但它的输入输出都是字符串。 (`Async-graphql`已经内置了对 64 位整数的支持，正是采用字符串作为输入输出)

```rust
# extern crate graphql_turbo;
use graphql_turbo::*;


struct StringNumber(i64);

#[Scalar]
impl ScalarType for StringNumber {
    fn parse(value: Value) -> InputValueResult<Self> {
        if let Value::String(value) = &value {
            // 解析整数
            Ok(value.parse().map(StringNumber)?)
        } else {
            // 类型不匹配
            Err(InputValueError::expected_type(value))
        }
    }

    fn to_value(&self) -> Value {
        Value::String(self.0.to_string())
    }
}

```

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

启用特性`chrono`、`time`和`jiff`后，`DateTime<Utc>`、`OffsetDateTime`和`Timestamp`是同一个标量，可以在一个模式中同时使用，并通过`TryFrom`与`DateTime`互相转换。

在动态模式中使用`TypeRef::DATE_TIME`，无需注册标量。

## 使用`scalar!`宏定义标量

如果你的类型实现了`serde :: Serialize`和`serde :: Deserialize`，那么可以使用此宏更简单地定义标量。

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

scalar!(MyValue);

// 重命名为 `MV`.
// scalar!(MyValue, "MV");

// 重命名为 `MV` 并且添加描述。
// scalar!(MyValue, "MV", "This is my value");
```
