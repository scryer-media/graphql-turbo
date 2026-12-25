---
title: 游标连接 (Cursor Connections)
---

Relay 定义了一套游标连接规范，以提供一致性的分页查询方式，具体的规范文档请参考[GraphQL Cursor Connections Specification](https://facebook.github.io/relay/graphql/connections.htm)。

在`Async-graphql`中定义一个游标连接非常简单，你只需要调用 connection::query 函数，并在闭包中查询数据。

下面是一个简单的获取连续整数的数据源：

```rust
# extern crate graphql_turbo;
use graphql_turbo::*;
use graphql_turbo::types::connection::*;

struct Query;

#[Object]
impl Query {
    async fn numbers(&self,
        after: Option<String>,
        before: Option<String>,
        first: Option<i32>,
        last: Option<i32>,
    ) -> Result<Connection<usize, i32, EmptyFields, EmptyFields>> {
        query(after, before, first, last, |after, before, first, last| async move {
            let mut start = after.map(|after| after + 1).unwrap_or(0);
            let mut end = before.unwrap_or(10000);
            if let Some(first) = first {
                end = (start + first).min(end);
            }
            if let Some(last) = last {
                start = if last > end - start {
                     end
                } else {
                    end - last
                };
            }
            let mut connection = Connection::new(start > 0, end < 10000);
            connection.edges.extend(
                (start..end).into_iter().map(|n|
                    Edge::with_additional_fields(n, n as i32, EmptyFields)
            ));
            Ok::<_, graphql_turbo::Error>(connection)
        }).await
    }
}

```

## 名称、描述和字段

连接有规范要求的字段 `pageInfo` 和 `edges`，以及规范没有要求的 `nodes`。`DisableNodesField` 去掉 `nodes`。trait `ConnectionNameType` 和 `EdgeNameType` 设置这两个类型的名称和描述。用类型别名可以把这些放在一处：

```rust
# extern crate graphql_turbo;
# use std::borrow::Cow;
use graphql_turbo::*;
use graphql_turbo::types::connection::*;

struct Page;

impl ConnectionNameType for Page {
    fn type_name<T: OutputType>() -> String { format!("{}Page", T::type_name()) }

    fn description<T: OutputType>() -> Option<Cow<'static, str>> {
        Some(format!("A page of {}s.", T::type_name()).into())
    }
}

type PageOf<T> = Connection<usize, T, EmptyFields, EmptyFields, Page, DefaultEdgeName, DisableNodesField>;

struct Query;

#[Object]
impl Query {
    async fn numbers(&self) -> PageOf<i32> { Connection::new(false, false) }
}
# let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
# assert!(schema.sdl().contains("A page of Ints."));
# assert!(!schema.sdl().contains("nodes"));
```
