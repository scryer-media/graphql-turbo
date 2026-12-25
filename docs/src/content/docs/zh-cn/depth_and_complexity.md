---
title: 查询的深度和复杂度
---

⚠️GraphQL 提供了非常灵活的查询方法，但在客户端上滥用复杂的查询可能造成风险，限制查询语句的深度和复杂度可以减轻这种风险。

## 昂贵的查询

考虑一种允许列出博客文章的架构。每个博客帖子也与其他帖子相关。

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

创建一个会引起很大响应的查询不是很困难：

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

响应的大小随`related`字段的每个其他级别呈指数增长。幸运的是，`Async-graphql`提供了一种防止此类查询的方法。

## 限制查询的深度

查询的深度是字段嵌套的层数，下面是一个深度为`3`的查询。

```graphql
{
    a {
        b {
            c
        }
    }
}
```

在创建`Schema`的时候可以限制深度，如果查询语句超过这个限制，则会出错并且返回`Query is nested too deep.`消息。

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# struct Query;
# #[Object]
# impl Query { async fn version(&self) -> &str { "1.0" } }
let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
    .limit_depth(5) // 限制最大深度为 5
    .finish().unwrap();
```

## 限制查询的复杂度

复杂度是查询语句中字段的数量，每个字段的复杂度默认为`1`，下面是一个复杂度为`6`的查询。

```graphql
{
    a b c {
        d {
            e f
        }
    }
}
```

在创建`Schema`的时候可以限制复杂度，如果查询语句超过这个限制，则会出错并且返回`Query is too complex.`。

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# struct Query;
# #[Object]
# impl Query { async fn version(&self) -> &str { "1.0" } }
let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
    .limit_complexity(5) // 限制复杂度为 5
    .finish().unwrap();
```

## 始终存在的限制

有些限制带有默认值，因为没有它们时一个很短的查询就能请求大量数据：

| 方法 | 默认值 | 错误码 | 计算的内容 |
|---|---|---|---|
| `limit_selections` | 250,000 | `TOO_MANY_SELECTIONS` | 操作（或整个批次的操作）中的字段和片段。片段每展开一次就计算一次。 |
| `limit_directives` | 32 | `DIRECTIVE_LIMIT_EXCEEDED` | 一个位置上的指令：字段、片段、片段展开、变量或操作。 |
| `limit_nested_directives` | 64 | `TOO_MANY_NESTED_DIRECTIVES` | 一个字段、它所在的字段以及更外层字段的自定义指令，不包括 `@include` 和 `@skip`。字段的解析器连同其中的一切都在它的每个指令之内运行，这会占用栈，在调试构建中占用得多得多。 |
| `limit_introspection_depth` | 2 | `INTROSPECTION_TOO_DEEP` | 内省查询中互相嵌套的列表 `fields`、`interfaces`、`possibleTypes` 和 `inputFields`。工具的查询只需要一层，graphql-js 同样允许两层。 |
| `limit_response_bytes` | 256 MiB | `RESPONSE_TOO_LARGE` | 响应（包括其中的错误）的长度，或一个批次的所有响应的总长度。订阅的每个事件单独计算。 |
| `limit_execution_errors` | 100,000 | `TOO_MANY_EXECUTION_ERRORS` | 一个响应或一个批次的所有响应中字段的错误。订阅的每个事件单独计算。 |
| `limit_input_values` | 10,000,000 | `TOO_MANY_INPUT_VALUES` | 请求或批次读取的、超出其自身所含的输入值：变量在每个使用处读取一次，参数为每个带有该字段的对象读取一次。64 字节文本计为一个，输入对象类型的 4 个字段也计为一个。`RequestOptions::max_json_values` 使用相同的错误码，限制请求自身所含的值。 |

当响应超过 `limit_response_bytes`，或错误超过 `limit_execution_errors` 时，操作就此结束：不再解析其他字段，响应只包含这个错误，没有 `data`。变更操作在此之前所做的修改仍然有效。订阅的事件此时的 `data` 为 `null`，后续事件照常到来。

## 自定义字段的复杂度

针对非列表类型和列表类型的字段，有两种自定义复杂度的方法。
下面的代码中，`value`字段的复杂度为`5`。而`values`字段的复杂度为`count * child_complexity`，`child_complexity`是一个特殊的变量，表示子查询的复杂度，
`count`是字段的参数，这个表达式用于计算`values`字段的复杂度，并且返回值的类型必须是`usize`。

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

    #[graphql(complexity = "count * child_complexity")]
    async fn values(&self, count: usize) -> i32 {
        todo!()
    }
}
```

**注意：计算复杂度是在验证阶段完成而不是在执行阶段，所以你不用担心超限的查询语句会导致查询只执行一部分。**
