---
title: 查询的深度和复杂度
---

深度衡量字段嵌套的层数，复杂度估算查询的工作量。在模式上设置这两项限制，就能在运行任何 Resolver 之前拒绝代价过高的操作。这两项默认都不设上限。递归深度和选择项数量另有[限制](limits.md)。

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

如果每个列表都返回 100 篇文章，这个查询就会取回一亿个标题。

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

<figure class="diagram">
<figcaption>四层列表，每个列表有 100 项</figcaption>
<div class="growth">
<samp>posts</samp><i style="--level: 1"></i><strong>100</strong>
<samp>related</samp><i style="--level: 2"></i><strong>10,000</strong>
<samp>related</samp><i style="--level: 3"></i><strong>1,000,000</strong>
<samp>related</samp><i style="--level: 4"></i><strong>100,000,000</strong>
</div>
</figure>

图中条形每增加一格，文章总数就变成原来的 100 倍。算上 `title`，查询深度为 5。无论 `count` 是多少，默认复杂度都是 5。要计入列表的开销，请让字段的复杂度公式使用 `count`。

## 限制深度

从根开始，沿最长路径统计字段数。这里 `a → b → c` 的深度为 3。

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

## 内省

GraphiQL 发送的内省查询深度为 15，复杂度为 220，因此更低的限制会拒绝它。`exempt_introspection` 让它不受这两项限制：

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# struct Query;
# #[Object]
# impl Query { async fn version(&self) -> &str { "1.0" } }
let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
    .limit_depth(5)
    .limit_complexity(50)
    .exempt_introspection()
    .finish().unwrap();
```

此时 `__schema` 和 `__type` 各计 1，无论其中选择了什么。操作的其他字段仍然全部计入；这两个字段不在根上时也是如此。对于任何可以发送内省查询的人，这会削弱这两项限制，但 `limit_introspection_depth`、`limit_selections` 和 `limit_response_bytes` 仍然约束这类查询。

## 字段的复杂度

`complexity` 可以是固定值，也可以是返回 `usize` 的表达式。自定义公式会替换整个字段的默认开销。要计入所选子字段的开销，请在公式中使用 `child_complexity`。

这里 `posts` 本身计 1，再按请求的文章数累加子字段的开销。如果只选 `title`，两篇文章的复杂度为 3，三篇为 4。因此第一个查询通过，第二个被拒绝。

```rust
# extern crate graphql_turbo;
use graphql_turbo::*;

#[derive(SimpleObject)]
struct Post {
    title: String,
}

struct Query;

#[Object]
impl Query {
    #[graphql(complexity = 5)]
    async fn value(&self) -> i32 {
        42
    }

    #[graphql(complexity = "1usize.saturating_add(count.saturating_mul(child_complexity))")]
    async fn posts(&self, count: usize) -> Vec<Post> {
        ["A", "B", "C"].into_iter().take(count)
            .map(|title| Post { title: title.into() })
            .collect()
    }
}

# #[tokio::main]
# async fn main() {
let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
    .limit_complexity(3)
    .finish().unwrap();

let ok = schema.execute("{ posts(count: 2) { title } }").await;
assert_eq!(ok.data, value!({ "posts": [{ "title": "A" }, { "title": "B" }] }));
let over = schema.execute("{ posts(count: 3) { title } }").await;
assert_eq!(over.errors[0].sent_code().as_deref(), Some("QUERY_TOO_COMPLEX"));
# }
```

在接口上选择的字段，其复杂度是该字段在实现该接口的各个对象上的最大值。

使用饱和运算，避免过大的参数导致开销溢出后变小。标量列表没有子字段，应直接按 `count` 计费。
