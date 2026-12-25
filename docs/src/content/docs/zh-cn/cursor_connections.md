---
title: 游标连接
---

[Relay 的游标连接](https://relay.dev/graphql/connections.htm)是对列表分页的一种方式：客户端请求某个游标之后（`after`）的前几项（`first`），或者某个游标之前（`before`）的后几项（`last`）。

`connection::query` 读取这四个参数。它拒绝负数和无法解码的游标，并用其余的值调用闭包。闭包创建 `Connection`，并说明之前和之后是否还有一页。

```rust
# extern crate graphql_turbo;
use graphql_turbo::{*, types::connection::*};

struct Query;

#[Object]
impl Query {
    async fn numbers(
        &self,
        after: Option<String>,
        before: Option<String>,
        first: Option<i32>,
        last: Option<i32>,
    ) -> Result<Connection<usize, i32, EmptyFields, EmptyFields>> {
        const COUNT: usize = 10_000;

        query(
            after,
            before,
            first,
            last,
            |after: Option<usize>, before: Option<usize>, first: Option<usize>, last: Option<usize>| async move {
                let mut end = before.unwrap_or(COUNT).min(COUNT);
                let mut start = after.map_or(0, |after| after.saturating_add(1)).min(end);
                if let Some(first) = first {
                    end = start.saturating_add(first).min(end);
                }
                if let Some(last) = last {
                    start = end.saturating_sub(last).max(start);
                }
                let mut connection = Connection::new(start > 0, end < COUNT);
                connection.edges.extend((start..end).map(|n| Edge::new(n, n as i32)));
                Ok::<_, graphql_turbo::Error>(connection)
            },
        )
        .await
    }
}

# #[tokio::main]
# async fn main() {
let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
let query = r#"{ numbers(first: 2, after: "4") { nodes pageInfo { hasNextPage endCursor } } }"#;
assert_eq!(
    schema.execute(query).await.data,
    value!({ "numbers": { "nodes": [5, 6], "pageInfo": { "hasNextPage": true, "endCursor": "6" } } })
);
# for (arguments, nodes) in [
#     (r#"after: "18446744073709551615""#, vec![]),
#     (r#"last: 3, before: "2""#, vec![0, 1]),
#     (r#"first: 2147483647, after: "9997""#, vec![9998, 9999]),
#     (r#"before: "5", after: "7""#, vec![]),
# ] {
#     let response = schema.execute(format!("{{ numbers({arguments}) {{ nodes }} }}")).await;
#     assert_eq!(response.data, value!({ "numbers": { "nodes": nodes } }), "{arguments}");
# }
# }
```

游标来自客户端，所以这个例子注意不让任何数字溢出，并让超出末尾的游标得到空的一页。`first` 和 `last` 本身没有限制，例如 `Some(first.min(100))` 可以让每一页保持较小。

你自己的类型实现 `CursorType` 后就可以作为游标。

## 名称、描述和字段

连接有规范要求的字段 `pageInfo` 和 `edges`，还有规范没有要求的 `nodes`。`DisableNodesField` 去掉 `nodes`。trait `ConnectionNameType` 和 `EdgeNameType` 设置这两个类型的名称和描述。类型别名可以把这些集中在一处：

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
