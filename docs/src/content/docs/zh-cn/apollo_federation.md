---
title: Apollo Federation 集成
---

[Apollo Federation](https://www.apollographql.com/docs/graphos/schema-design/federated-schemas/federation) 将多个模式（子图）组合成一个模式（超图）。客户端向路由器发送一个操作，路由器将工作分配给各子图并合并结果。本页介绍如何实现子图。

## 启用 Federation 支持

带有 `#[graphql(entity)]` Resolver 的模式就是子图。对于没有实体的模式，`enable_federation` 使它成为子图：

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# struct Query;
# #[Object]
# impl Query {
#    async fn hello(&self) -> String { "Hello".to_string() }
# }
let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
    .enable_federation()
    .finish().unwrap();
let sdl = schema.sdl_with_options(SDLExportOptions::new().federation());
assert!(sdl.contains("https://specs.apollo.dev/federation/v2.5"));
```

路由器从字段 `_service` 读取模式，从 `_entities` 读取实体。`SDLExportOptions::federation` 把同一个模式写入文件：它不包含这两个字段，并带有 Federation 指令 2.5 版的 [`@link`](https://www.apollographql.com/docs/graphos/reference/federation/directives#link)。

## 实体和 `@key`

[实体](https://www.apollographql.com/docs/graphos/schema-design/federated-schemas/entities/intro)是由多个子图提供字段的类型。它有 `@key`，即标识它的字段。查询对象上带有 `#[graphql(entity)]` 的 Resolver 按键查找实体。它不是模式中的字段，而是为类型加上 `@key`。

路由器一次请求许多实体，Resolver 对每一个都会运行。请在其中使用 [DataLoader](dataloader.md)。

### 例子

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# #[derive(SimpleObject)]
# struct User { id: ID }
struct Query;

#[Object]
impl Query {
    #[graphql(entity)]
    async fn find_user_by_id(&self, id: ID) -> User {
        User { id }
    }

    #[graphql(entity)]
    async fn find_user_by_id_with_username(&self, #[graphql(key)] id: ID, username: String) -> User {
        User { id }
    }

    #[graphql(entity)]
    async fn find_user_by_id_and_username(&self, id: ID, username: String) -> User {
        User { id }
    }
}
```

这三个都查找 `User`：

- `find_user_by_id` 的键是 `id`。
- `find_user_by_id_with_username` 的键也是 `id`，因为只有这个参数标记了 `key`。路由器还会为 `@requires` 它的字段发送 `username`。
- `find_user_by_id_and_username` 的键是 `id username`。

有了第一个和最后一个，模式中有：

```graphql
type User @key(fields: "id") @key(fields: "id username") {
  id: ID!
}
```

### 定义复合主键

键可以有多个字段，也可以有对象中的字段。对于后者，参数是带有这些字段的 `InputObject`。这样的对象的列表或 `Option` 也一样。这里的键是 `key { a b }`：

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# #[derive(SimpleObject)]
# struct User { key: Key }
# #[derive(SimpleObject)]
# struct Key { a: i32, b: i32 }
#[derive(InputObject)]
struct NestedKey {
  a: i32,
  b: i32,
}

struct Query;

#[Object]
impl Query {
  #[graphql(entity)]
  async fn find_user_by_key(&self, key: NestedKey) -> User {
    let NestedKey { a, b } = key;
    User { key: Key{a, b} }
  }
}
```

模式中有：

```graphql
type User @key(fields: "key { a b }") {
  key: Key!
}

type Key {
  a: Int!
  b: Int!
}
```

### 另一个子图的实体

子图可以引用另一个子图的实体，而不为它添加字段。这里的评论知道产品的 `id`，除此之外一无所知。`unresolvable` 说明这一点：

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
#[derive(SimpleObject)]
struct Review {
    product: Product,
    score: u64,
}

#[derive(SimpleObject)]
#[graphql(unresolvable)]
struct Product {
    id: u64,
}
```

`Product` 有 `@key(fields: "id", resolvable: false)`，以它的所有字段为键。如果要用别的键，请写出它：

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
#[derive(SimpleObject)]
#[graphql(unresolvable = "id organization { id }")]
struct User {
    id: u64,
    organization: Organization,
}

#[derive(SimpleObject)]
struct Organization {
    id: u64,
}
```

没有任何检查会确认这段文本中的字段是否存在。

## `@shareable`

[`@shareable`](https://www.apollographql.com/docs/graphos/reference/federation/directives#shareable) 用于多个子图都能解析的字段。用于类型时，它适用于该类型的所有字段。

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
#[derive(SimpleObject)]
#[graphql(complex)]
struct Position {
  #[graphql(shareable)]
  x: u64,
}

#[ComplexObject]
impl Position {
  #[graphql(shareable)]
  async fn y(&self) -> u64 {
    0
  }
}
```

模式中有：

```graphql
type Position {
  x: Int! @shareable
  y: Int! @shareable
}
```

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
#[derive(SimpleObject)]
#[graphql(shareable)]
struct Position {
  x: u64,
  y: u64,
}
```

模式中有：

```graphql
type Position @shareable {
  x: Int!
  y: Int!
}
```

## `@inaccessible`

[`@inaccessible`](https://www.apollographql.com/docs/graphos/reference/federation/directives#inaccessible) 使某个内容不出现在客户端看到的模式中。例如 `@shareable` 类型的新字段，直到所有子图都有它为止。

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
#[derive(SimpleObject)]
#[graphql(shareable)]
struct Position {
  x: u32,
  y: u32,
  #[graphql(inaccessible)]
  z: u32,
} 
```

模式中有：

```graphql
type Position @shareable {
  x: Int!
  y: Int!
  z: Int! @inaccessible
}
```

## `@override`

[`@override`](https://www.apollographql.com/docs/graphos/reference/federation/directives#override) 从另一个子图接管字段。如果新的子图从名为 `Products` 的子图接管 `inStock`，它有：

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
#[derive(SimpleObject)]
struct Product {
  id: ID,
  #[graphql(override_from = "Products")]
  in_stock: bool,
}
```

模式中有：

```graphql
type Product {
  id: ID!
  inStock: Boolean! @override(from: "Products")
}
```

## `@external`

[`@external`](https://www.apollographql.com/docs/graphos/reference/federation/directives#external) 标记由另一个子图解析、而这个子图因 `@requires` 或 `@provides` 需要的字段。

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
#[derive(SimpleObject)]
struct Product {
  id: ID,
  #[graphql(external)]
  name: String,
  in_stock: bool,
}
```

模式中有：

```graphql
type Product {
  id: ID!
  name: String! @external
  inStock: Boolean!
}
```

## `@provides`

[`@provides`](https://www.apollographql.com/docs/graphos/reference/federation/directives#provides) 用于这样的字段：它的 Resolver 也知道所返回内容的某个 `@external` 字段。路由器就从这里取得它，而不询问另一个子图。

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
#[derive(SimpleObject)]
struct Product {
    id: ID,
    #[graphql(external)]
    human_name: String,
    in_stock: bool,
}

struct Query;

#[Object]
impl Query {
    /// This operation will provide the `humanName` field on `Product`
    #[graphql(provides = "humanName")]
    async fn out_of_stock_products(&self) -> Vec<Product> {
      vec![Product {
        id: "1".into(),
        human_name: "My Product".to_string(),
        in_stock: false,
      }]
    }
    async fn discontinued_products(&self) -> Vec<Product> {
        vec![Product {
            id: "2".into(),
            human_name: String::new(),  // This is ignored by the router
            in_stock: false,
        }]
    }
    #[graphql(entity)]
    async fn find_product_by_id(&self, id: ID) -> Product {
        Product {
            id,
            human_name: String::new(),  // This is ignored by the router
            in_stock: true,
        }
    }
}
```

`provides` 接受的是字段在模式中的名称，而不是 Rust 中的名称。

模式中有：

```graphql
type Product @key(fields: "id") {
    id: ID!
    humanName: String! @external
    inStock: Boolean!
}

type Query {
    outOfStockProducts: [Product!]! @provides(fields: "humanName")
    discontinuedProducts: [Product!]!
}
```

## `@requires`

[`@requires`](https://www.apollographql.com/docs/graphos/reference/federation/directives#requires) 用于其 Resolver 需要 `@external` 字段的字段。这里的 `shippingEstimate` 需要 `size` 和 `weightInPounds`：

```graphql
type Product @key(fields: "id") {
  id: ID!
  size: Int! @external
  weightInPounds: Int! @external
  shippingEstimate: String! @requires(fields: "size weightInPounds")
}
```

在 Rust 中：

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
#[derive(SimpleObject)]
#[graphql(complex)]
struct Product {
  id: ID,
  #[graphql(external)]
  size: u32,
  #[graphql(external)]
  weight_in_pounds: u32,
}

#[ComplexObject]
impl Product {
  #[graphql(requires = "size weightInPounds")]
  async fn shipping_estimate(&self) -> String {
    let price = self.size * self.weight_in_pounds;
    format!("${}", price)
  }
}
```

`requires` 接受的同样是模式中的名称。实体的 Resolver 以参数的形式得到外部字段的值：

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# #[derive(SimpleObject)]
# struct Product {
#     id: ID,
#     #[graphql(external)]
#     size: u32,
#     #[graphql(external)]
#     weight_in_pounds: u32,
# }
# struct Query;
#[Object]
impl Query {
  #[graphql(entity)]
  async fn find_product_by_id(
    &self, 
    #[graphql(key)] id: ID, 
    size: Option<u32>, 
    weight_in_pounds: Option<u32>
  ) -> Product {
    Product {
      id,
      size: size.unwrap_or_default(),
      weight_in_pounds: weight_in_pounds.unwrap_or_default(),
    }
  }
}
```

只有客户端请求了需要 `size` 和 `weightInPounds` 的字段时，路由器才会发送它们。因此外部字段的参数必须是 `Option`，否则 Resolver 会在其他所有查询中失败。

即使在这种情况下，`Product` 的外部字段也需要某个值。默认值不会被看到，因为没有任何内容请求它；但如果某个 Resolver 使用外部字段却没有用 `requires` 说明，就会看到默认值。

### 嵌套的 `@requires`

如果 `Order` 有 `product`，它的实体 Resolver 对 `size` 和 `weightInPounds` 一无所知：

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# #[derive(SimpleObject)]
# pub struct Order { id: ID }
# struct Query;
#[Object]
impl Query {
  #[graphql(entity)]
  async fn find_order_by_id(&self, id: ID) -> Option<Order> {
      Some(Order { id })
  }
}
```

对于 `order { product { shippingEstimate } }`，路由器除了商品 ID，还需要 `size` 和 `weightInPounds`。它从提供这些字段的子图获取值，再通过 `_entities` 将它们与键一起传给商品实体 Resolver。订单 Resolver 只需标识商品。客户端无需选择这两个输入字段也能得到运费估算。

## `@tag`

[`@tag`](https://www.apollographql.com/docs/graphos/reference/federation/directives#tag) 为模式中的某个内容加上名称，用于路由器的功能，例如 contract：

```graphql
type User @tag(name: "team-accounts") {
  id: ID!
  name: String!
}
```

在 Rust 中：

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
#[derive(SimpleObject)]
#[graphql(tag = "team-accounts")]
struct User {
  id: ID,
  name: String,
}
```

## `@composeDirective`

[`@composeDirective`](https://www.apollographql.com/docs/graphos/reference/federation/directives#composedirective) 把[你自己的指令](custom_directive.md#类型系统指令)保留在超图中，否则超图会去掉它。请加上 `composable` 和其规范的 URL：

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
#[TypeDirective(
    location = "Object",
    composable = "https://custom.spec.dev/extension/v1.0",
)]
fn custom() {}
```

`SDLExportOptions::new().federation().compose_directive()` 除了指令的定义之外还会写出：

```graphql
extend schema @link(
	url: "https://custom.spec.dev/extension/v1.0"
	import: ["@custom"]
)
	@composeDirective(name: "@custom")
```
