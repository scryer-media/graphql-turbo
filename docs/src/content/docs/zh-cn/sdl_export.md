---
title: 导出 SDL
---

`Schema::sdl()` 返回用 GraphQL 模式定义语言（SDL）表示的字符串。可以把它写入文件供客户端代码生成器使用，也可以在[测试](testing.md)中与预期模式比较。

```rust
# extern crate graphql_turbo;
use graphql_turbo::*;

struct Query;

#[Object]
impl Query {
    async fn add(&self, u: i32, v: i32) -> i32 {
        u + v
    }
}

let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
let expected = "type Query {\n\tadd(u: Int!, v: Int!): Int!\n}\n\n";
assert!(schema.sdl().starts_with(expected));
```

启用特性 `incremental-delivery` 后，`@defer` 和 `@stream` 的定义写在类型之后，内省也会列出它们。程序中的每个模式都是如此，无论其客户端是否使用它们。Cargo 只构建每个 crate 一次，并启用构建中任何 crate 所要求的全部特性，因此启用该特性的依赖也会把它们加入你的 SDL。联邦的 SDL 中没有它们。

只有在 `schema { … }` 定义能说明某些内容时才会写出它：有描述，或者操作类型的名称不是 `Query`、`Mutation` 或 `Subscription`。

## 选项

`Schema::sdl_with_options` 接受 `SDLExportOptions`：

| 方法 | |
| --- | --- |
| `sorted_fields`、`sorted_arguments`、`sorted_enum_items` | 按名称排序，这样在 Rust 代码中移动位置不会改变任何内容。 |
| `use_space_ident` | 用空格代替制表符缩进。 |
| `indent_width` | 空格的数量，默认是 2。 |
| `prefer_single_line_descriptions` | 把只有一行的描述写在一行中。 |
| `include_builtin_directives` | 写出每个模式都有的指令的定义，例如 `@skip` 和 `@deprecated`。默认不写出，不认识它们的工具则需要这些定义。 |
| `federation` | 写出[子图](apollo_federation.md)的模式。 |
| `compose_directive` | 为需要的自定义指令写出 `@composeDirective`。 |

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# struct Query;
# #[Object]
# impl Query { async fn version(&self) -> &str { "1.0" } }
# let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
let options = SDLExportOptions::new()
    .sorted_fields()
    .use_space_ident()
    .indent_width(4);
let sdl = schema.sdl_with_options(options);
assert!(sdl.contains("    version: String!"));
```

## 不带 Resolver 的构建

只导出 SDL 的程序可以关闭默认的 `resolvers` 特性。宏会省略 Resolver 实现、守卫、校验器和复杂度计算，同时保留模式的描述和签名。这种构建无法执行操作。

为你的 crate 添加一个同名的特性，并把只有 Resolver 使用的内容放在它之下：

```toml
[features]
default = ["resolvers"]
resolvers = [
    "graphql-turbo/resolvers",
    "graphql-turbo/serde_json",
    "dep:app",
]

[dependencies]
graphql-turbo = { version = "2.0.0", default-features = false }
app = { path = "../app", optional = true }
```

```shell
cargo run --bin export-schema --no-default-features > schema.graphql
```

- 没有函数体的 Resolver 会使许多内容未被使用：`#![cfg_attr(not(feature = "resolvers"), allow(unused))]` 可以关闭这些警告。
- Resolver 的签名、字段或默认值中写到的内容在两种构建中都必须存在。只在函数体中写到的内容则不必。
- 执行请求的一切都不存在：`Schema::execute`、`Request`、`Response`、扩展和模块 `http`。联合和接口的 `From` 实现以及 getter 也不存在。Resolver 之外使用它们的代码需要 `#[cfg(feature = "resolvers")]`。
- 只要构建中有任何 crate 启用了 `resolvers`，它就对所有 crate 启用。集成会启用它，因此导出程序不要包含它们。

[crate 的文档](https://docs.rs/graphql-turbo/latest/graphql_turbo/#writing-the-schema-to-a-file)中有包含以上全部内容的例子。不带这个特性时服务端不能通过编译，因此不会误以这种方式构建服务端。
