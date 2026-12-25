---
title: 查询的深度和复杂度
---

很短的查询也可能请求很多内容。对深度和复杂度的限制可以在执行任何内容之前拒绝这样的查询。两者默认都没有设置，因为合适的数字取决于模式。其他限制见[限制](limits.md)，其中大多数默认启用。

## 代价很高的查询

在这个模式中，每篇博客文章都与其他文章相关：

```graphql
type Query {
	posts(count: Int = 10): [Post!]!
}

type Post {
	title: String!
	text: String!
	related(count: Int = 10): [Post!]!
}
```

因此这个查询会请求一亿个标题：

```graphql
{
    posts(count: 100) {
        related(count: 100) {
            related(count: 100) {
                related(count: 100) {
                    title
                }
            }
        }
    }
}
```

## 限制深度

深度是字段嵌套的层数。这里是 `3`：

```graphql
{
    a {
        b {
            c
        }
    }
}
```

`limit_depth` 拒绝更深的查询，错误码是 `QUERY_TOO_DEEP`：

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# struct Query;
# #[Object]
# impl Query { async fn version(&self) -> &str { "1.0" } }
let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
    .limit_depth(5)
    .finish().unwrap();
```

## 限制复杂度

复杂度是所有字段之和，除非另有设置，每个字段计为 `1`。这里是 `6`：

```graphql
{
    a b c {
        d {
            e f
        }
    }
}
```

`limit_complexity` 拒绝更大的查询，错误码是 `QUERY_TOO_COMPLEX`：

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# struct Query;
# #[Object]
# impl Query { async fn version(&self) -> &str { "1.0" } }
let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
    .limit_complexity(5)
    .finish().unwrap();
```

## 字段的复杂度

`complexity` 设置字段的复杂度：一个数字，或者返回 `usize` 的表达式。表达式可以使用字段的参数和 `child_complexity`，后者是其中所选内容的总和。

返回列表的字段应当为每一项计数，如这里的 `values`：

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
struct Query;

#[Object]
impl Query {
    #[graphql(complexity = 5)]
    async fn value(&self) -> i32 {
        todo!()
    }

    #[graphql(complexity = "count.saturating_mul(child_complexity)")]
    async fn values(&self, count: usize) -> i32 {
        todo!()
    }
}
```

它在检查查询时计算，所以超过限制的查询不会执行任何内容。
