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

路由器从字段 `_service` 读取模式，从 `_entities` 读取实体。`SDLExportOptions::federation` 把同一个模式写入文件：它不包含这两个字段，并带有 Federation 指令 2.5 版[或更高版本](#federation-的版本)的 [`@link`](https://www.apollographql.com/docs/graphos/reference/federation/directives#link)。

## 实体和 `@key`

[实体](https://www.apollographql.com/docs/graphos/schema-design/federated-schemas/entities/intro)是由多个子图提供字段的类型。它有 `@key`，即标识它的字段。查询对象上带有 `#[graphql(entity)]` 的 Resolver 按键查找实体。它不是模式中的字段，而是为类型加上 `@key`。

路由器一次请求许多实体，Resolver 对每一个都会运行。请在其中使用 [DataLoader](dataloader.md)，或者[在一次调用中查找它们](#一次查找多个实体)。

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

### 一次查找多个实体

使用 `batch` 时，Resolver 的一次调用会收到它能接受的所有表示（representation）：

```rust
# extern crate graphql_turbo;
# use std::collections::HashMap;
# use graphql_turbo::*;
# #[derive(SimpleObject, Clone)]
# struct User { id: ID }
# async fn load_users(ids: &[ID]) -> Result<HashMap<ID, User>> { Ok(HashMap::new()) }
struct Query;

#[Object]
impl Query {
    #[graphql(entity, batch)]
    async fn find_users(&self, #[graphql(name = "id")] ids: Vec<ID>) -> Result<Vec<Option<User>>> {
        let users = load_users(&ids).await?;
        Ok(ids.iter().map(|id| users.get(id).cloned()).collect())
    }
}
```

模式与使用 `async fn find_user(&self, id: ID)` 时相同。

- 每个参数都是一个 `Vec`，按顺序为每个表示包含一个值。参数的名称就是键的名称，验证器检查每个值。
- 它返回一个 `Vec` 或其 `Result`，每个表示恰好对应一个值。`None` 表示没有找到该实体。
- `Vec<Result<T>>` 可以为单个实体返回错误。如果 Resolver 本身失败，则它的每个实体都有该错误。
- 如果某个表示的键无法读取，则该实体为 `null` 并带有错误，Resolver 会收到其余的表示。
- 每次调用只询问一次守卫。如果守卫的表达式提到某个参数，那就是这个 `Vec`。如果它拒绝，该次调用的每个实体都有该错误。
- 如果其中任一表示提供了某个[输入字段](field_guard.md#输入对象的字段)，该字段的守卫在每次调用中也只询问一次。如果它拒绝，则提供了该字段的每个实体为 `null` 并带有该错误，Resolver 会收到其余的表示。
- 它可以与查找单个实体的 Resolver 并存。与往常一样，调用的是表示所具有的键最多的那个 Resolver。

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

`override_label` 只迁移一部分请求。对于标签所指定的比例，路由器从这里获取该字段，其余的从 `Products` 获取：

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
#[derive(SimpleObject)]
struct Product {
  id: ID,
  #[graphql(override_from = "Products", override_label = "percent(10)")]
  in_stock: bool,
}
```

该字段带有 `@override(from: "Products", label: "percent(10)")`。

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

## `@authenticated`、`@requiresScopes` 和 `@policy`

使用这些指令时，路由器会拒绝不满足条件的请求：

- [`@authenticated`](https://www.apollographql.com/docs/graphos/reference/federation/directives#authenticated) 要求请求经过身份验证。
- [`@requiresScopes`](https://www.apollographql.com/docs/graphos/reference/federation/directives#requiresscopes) 要求令牌中有相应的 scope。
- [`@policy`](https://www.apollographql.com/docs/graphos/reference/federation/directives#policy) 要求满足策略，由路由器的脚本或协处理器求值。

每个 `requires_scopes` 或 `policy` 是一组用空格分隔的名称，请求需要满足其中一组的全部名称：

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
#[derive(SimpleObject)]
#[graphql(authenticated)]
struct Account {
    id: ID,
    #[graphql(requires_scopes = "read:email", requires_scopes = "admin read:all")]
    email: String,
    #[graphql(policy = "billing")]
    balance: i32,
}
```

模式为：

```graphql
type Account @authenticated {
  id: ID!
  email: String! @requiresScopes(scopes: [["read:email"], ["admin", "read:all"]])
  balance: Int! @policy(policies: [["billing"]])
}
```

它们可用于对象、接口、枚举、标量和字段。子图本身不检查它们：不经过路由器的请求不会被拒绝。为此请使用[守卫](field_guard.md)。

## `@cost` 和 `@listSize`

路由器可以在执行操作之前计算它的成本。[`@cost`](https://www.apollographql.com/docs/graphos/reference/federation/directives#cost) 说明某项计多少，[`@listSize`](https://www.apollographql.com/docs/graphos/reference/federation/directives#listsize) 说明列表有多少项：

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# #[derive(SimpleObject)]
# struct Product { id: ID }
struct Query;

#[Object]
impl Query {
    #[graphql(list_size(assumed_size = 20, slicing_arguments("first", "last")))]
    async fn products(&self, first: Option<i32>, last: Option<i32>) -> Vec<Product> {
        vec![]
    }

    #[graphql(cost = 5)]
    async fn best(&self, #[graphql(cost = 2)] near: Option<String>) -> Option<Product> {
        None
    }
}
```

模式为：

```graphql
type Query {
  products(first: Int, last: Int): [Product!]! @listSize(assumedSize: 20, slicingArguments: ["first", "last"])
  best(near: String @cost(weight: 2)): Product @cost(weight: 5)
}
```

`cost` 可用于对象、枚举、标量、字段、参数（包括接口字段的参数）和输入对象的字段。`list_size` 用于字段，它有：

- `assumed_size`：没有参数说明时的项数。
- `slicing_arguments`：说明项数的参数。
- `sized_fields`：包含各项的字段，用于返回带有列表的对象（例如 connection）的字段。
- `require_one_slicing_argument`：如果请求可以不带这些参数或带多个，则为 `false`。否则必须恰好带一个。

它们不影响子图自身的[限制](limits.md)。

## `@cacheTag`

[`@cacheTag`](https://www.apollographql.com/docs/graphos/reference/federation/directives#cachetag) 为路由器缓存的内容命名，之后可以用这个名称将其从缓存中移除。它用于实体和查询的字段，可以有多个：

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
#[derive(SimpleObject)]
#[graphql(cache_tag = "product", cache_tag = "product-{$key.id}")]
struct Product {
    id: ID,
}

struct Query;

#[Object]
impl Query {
    #[graphql(entity)]
    async fn product(&self, id: ID) -> Product {
        Product { id }
    }

    #[graphql(cache_tag = "top-{$args.first}")]
    async fn top(&self, first: i32) -> Vec<Product> {
        vec![]
    }
}
```

在文本中，`{$key.id}` 是实体的键的字段，`{$args.first}` 是字段的参数。子图不检查它们是否存在。

## `@context` 和 `@fromContext`

字段可能需要其上层对象的值。[`@context`](https://www.apollographql.com/docs/graphos/reference/federation/directives#context) 为该对象命名，[`@fromContext`](https://www.apollographql.com/docs/graphos/reference/federation/directives#fromcontext) 从中为参数取值：

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
#[derive(SimpleObject)]
#[graphql(context = "user")]
struct User {
    id: ID,
    currency: String,
    account: Account,
}

struct Account {
    id: ID,
}

#[Object]
impl Account {
    async fn id(&self) -> &ID {
        &self.id
    }

    async fn balance(
        &self,
        #[graphql(from_context = "$user { currency }")] currency: Option<String>,
    ) -> String {
        currency.unwrap_or_default()
    }
}
```

模式为：

```graphql
type User @context(name: "user") {
  id: ID!
  currency: String!
  account: Account!
}

type Account {
  id: ID!
  balance(currency: String @fromContext(field: "$user { currency }")): String!
}
```

`from_context` 由带 `$` 的上下文名称和选择一个字段的选择集组成。`context` 可用于对象、接口和联合，可以有多个。

参数由路由器填写，路由器的客户端所见的模式中没有它。在子图中，它与其他参数一样，在内省中也是如此。组合有一些子图不检查的规则：参数的类型必须允许 `null`，选择集中不能有 `@skip` 和 `@include`，并且到达该字段的每条路径都必须经过该上下文。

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

## Federation 的版本

`@link` 的版本是 2.5，除非模式使用了更新的指令。这时它是包含所有这些指令的最低[版本](https://www.apollographql.com/docs/graphos/reference/federation/versions)，并导入所用到的指令：

| 属性 | 版本 | 路由器 |
|---|---|---|
| `authenticated`, `requires_scopes` | 2.5 | 1.29.1 |
| `policy` | 2.6 | 1.35.0 |
| `override_label` | 2.7 | 1.39.0 |
| `context`, `from_context` | 2.8 | 1.48.0 |
| `cost`, `list_size` | 2.9 | 1.53.0 |
| `cache_tag` | 2.12 | 2.8.0 |

`MergedObject` 具有与其他对象相同的这些属性。有名称的 `NewType` 具有 `authenticated`、`policy` 和 `cost`。它们都不能用于被展平的字段，也不能用于订阅及其字段。

路由器至少要是表中的版本，组合超图所用的版本也是如此。

模式可以有与其中某个指令同名的[自定义指令](custom_directive.md#类型系统指令)，例如 `@cost`。如果同时使用了同名的属性，就会有两个这样的指令，`finish` 会返回 `SchemaError::Duplicate`。

更高的版本可能带来自己的规则。从 2.9 开始，组合会拒绝接口、接口的字段以及接口对象上的 `@authenticated`、`@requiresScopes` 和 `@policy`。因此，在接口上使用 `requires_scopes` 的模式，要先把它移到对象类型上，才能使用 `cost`、`list_size` 或 `cache_tag`。

`SDLExportOptions::federation_version` 为写入文件的模式指定版本。如果某个指令需要更高的版本，则使用更高的版本。字段 `_service` 总是使用指令所需要的版本。

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# struct Query;
# #[Object]
# impl Query {
#    async fn hello(&self) -> String { "Hello".to_string() }
# }
# let schema = Schema::build(Query, EmptyMutation, EmptySubscription).enable_federation().finish().unwrap();
let options = SDLExportOptions::new()
    .federation()
    .federation_version(FederationVersion::V2_9);
assert!(schema.sdl_with_options(options).contains("https://specs.apollo.dev/federation/v2.9"));
```
