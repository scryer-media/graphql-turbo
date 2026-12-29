---
title: 派生字段
---

派生字段可以用第二种格式提供同一项计算。生成的字段会调用原 Resolver，再转换返回值。如果查询同时选择两个字段，应考虑 Resolver 会分别执行。

这里的 `date_rfc3339` 派生自 `date_rfc2822`，两个类型之间有 `From`：

```rust
# extern crate jiff;
# use jiff::Timestamp;
# extern crate graphql_turbo;
# use graphql_turbo::*;
struct DateRFC3339(Timestamp);
struct DateRFC2822(Timestamp);

#[Scalar]
impl ScalarType for DateRFC3339 {
  fn parse(value: Value) -> InputValueResult<Self> { todo!() } 

  fn to_value(&self) -> Value {
    Value::String(self.0.to_string())
  }
}

#[Scalar]
impl ScalarType for DateRFC2822 {
  fn parse(value: Value) -> InputValueResult<Self> { todo!() } 

  fn to_value(&self) -> Value {
    Value::String(self.0.strftime("%a, %d %b %Y %T %z").to_string())
  }
}

impl From<DateRFC2822> for DateRFC3339 {
    fn from(value: DateRFC2822) -> Self {
      DateRFC3339(value.0)
    }
}

struct Query;

#[Object]
impl Query {
    #[graphql(derived(name = "date_rfc3339", into = "DateRFC3339"))]
    async fn date_rfc2822(&self, arg: String) -> DateRFC2822 {
        todo!()
    }
}
```

模式中两者都有，参数相同：

```graphql
type Query {
	dateRfc2822(arg: String!): DateRFC2822!
	dateRfc3339(arg: String!): DateRFC3339!
}
```

## 包装类型

Rust 不允许你的 crate 为标准库的两个类型编写 `From`，例如 `Vec<T>` 和 `Vec<U>`。这时用 `with` 指定转换该值的函数：

```rust
# extern crate serde;
# use serde::{Serialize, Deserialize};
# extern crate graphql_turbo;
# use graphql_turbo::*;
#[derive(Serialize, Deserialize, Clone)]
struct ValueDerived(String);

#[derive(Serialize, Deserialize, Clone)]
struct ValueDerived2(String);

scalar!(ValueDerived);
scalar!(ValueDerived2);

impl From<ValueDerived> for ValueDerived2 {
    fn from(value: ValueDerived) -> Self {
        ValueDerived2(value.0)
    }
}

fn option_to_option<T, U: From<T>>(value: Option<T>) -> Option<U> {
    value.map(|x| x.into())
}

#[derive(SimpleObject)]
struct TestObj {
    #[graphql(derived(owned, name = "value2", into = "Option<ValueDerived2>", with = "option_to_option"))]
    pub value1: Option<ValueDerived>,
}
```
