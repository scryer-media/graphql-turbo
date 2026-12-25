---
title: 类型系统
---

GraphQL 的每种类型都有一个宏，由 Rust 类型生成它：

| GraphQL | Rust |
| --- | --- |
| 对象 | 带有 [`SimpleObject`](define_simple_object.md) 的结构体，其字段就是对象的字段；或者带有 [`Object`](define_complex_object.md) 的任意类型，其方法就是对象的字段 |
| 枚举 | 带有 [`Enum`](define_enum.md) 的枚举 |
| 接口 | 由实现它的对象组成的枚举，带有 [`Interface`](define_interface.md) |
| 联合 | 由其对象组成的枚举，带有 [`Union`](define_union.md) |
| 输入对象 | 带有 [`InputObject`](define_input_object.md) 的结构体 |
| 只设置一个字段的输入对象 | 带有 [`OneofObject`](define_one_of_object.md) 的枚举 |
| 标量 | [许多类型](scalars.md)，以及带有 [`Scalar`](custom_scalars.md) 的自定义类型 |
| 列表 | `Vec<T>`、切片、数组和标准库的集合 |

除非是 `Option<T>`，否则类型都是非空的，即 `T!`。

名称遵循两种语言各自的习惯：Rust 中的字段 `first_name` 在 GraphQL 中是 `firstName`，枚举值 `NewHope` 是 `NEW_HOPE`。`#[graphql(name = "…")]` 设置一个名称，`rename_fields` 或 `rename_args` 设置整个类型的命名规则。`///` 注释就是描述。
