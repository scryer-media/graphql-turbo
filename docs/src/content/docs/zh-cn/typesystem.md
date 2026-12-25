---
title: 类型系统
---

按客户端如何使用数据来选择类型。对象字段提供输出，参数接收输入。标量和枚举两者都适用。

| GraphQL | Rust |
| --- | --- |
| 对象 | 用 [`SimpleObject`](define_simple_object.md) 暴露结构体字段，或在 `impl` 上使用 [`Object`](define_complex_object.md)，用方法计算字段值。 |
| 枚举 | 带有 [`Enum`](define_enum.md) 的枚举 |
| 接口 | 由实现它的对象组成的枚举，带有 [`Interface`](define_interface.md) |
| 联合 | 由其对象组成的枚举，带有 [`Union`](define_union.md) |
| 输入对象 | 带有 [`InputObject`](define_input_object.md) 的结构体 |
| 只设置一个字段的输入对象 | 带有 [`OneofObject`](define_one_of_object.md) 的枚举 |
| 标量 | [许多类型](scalars.md)，以及带有 [`Scalar`](custom_scalars.md) 的自定义类型 |
| 列表 | `Vec<T>`、切片、数组和标准库的集合 |

从内向外读列表类型。`!` 表示这一层的值不能为 `null`。可以在元素、列表或两者外面加上 `Option` 来允许空值。四种类型都允许空列表 `[]`。

| Rust | GraphQL | 列表可为空值 | 元素可为空值 |
| --- | --- | --- | --- |
| `Vec<i32>` | `[Int!]!` | 否 | 否 |
| `Vec<Option<i32>>` | `[Int]!` | 否 | 是 |
| `Option<Vec<i32>>` | `[Int!]` | 是 | 否 |
| `Option<Vec<Option<i32>>>` | `[Int]` | 是 | 是 |

字段解析失败时，这些边界也决定了[响应的哪一部分变为 null](error_handling.md)。

名称遵循两种语言各自的习惯：Rust 中的字段 `first_name` 在 GraphQL 中是 `firstName`，枚举值 `NewHope` 是 `NEW_HOPE`。`#[graphql(name = "…")]` 设置一个名称，`rename_fields` 或 `rename_args` 设置整个类型的命名规则。`///` 注释就是描述。
