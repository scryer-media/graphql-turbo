---
title: Apollo Federation
---

[Apollo Federation](https://www.apollographql.com/docs/graphos/schema-design/federated-schemas/federation) composes multiple schemas (subgraphs) into one schema (the supergraph). Clients send one operation to a router. The router plans the work across subgraphs and combines their results. This page shows how to implement a subgraph.

## Enabling federation support

A schema with an `#[graphql(entity)]` resolver is a subgraph. For one without entities, `enable_federation` makes it one:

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

The router reads the schema from the field `_service`, and entities from `_entities`. `SDLExportOptions::federation` writes the same schema to a file: it leaves out these two fields, and has the [`@link`](https://www.apollographql.com/docs/graphos/reference/federation/directives#link) for the federation directives, in version 2.5 [or higher](#the-version-of-federation).

## Entities and `@key`

An [entity](https://www.apollographql.com/docs/graphos/schema-design/federated-schemas/entities/intro) is a type to which several subgraphs contribute fields. It has a `@key`, the fields that identify it. A resolver with `#[graphql(entity)]` on the query object finds an entity by its key. It is not a field of the schema, but gives the type its `@key`.

The router asks for many entities at once, and the resolver runs for each of them. Use a [DataLoader](dataloader.md) in it, or [find them in one call](#find-many-entities-at-once).

### Example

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

All three find a `User`:

- `find_user_by_id` has the key `id`.
- `find_user_by_id_with_username` has the key `id` as well, as only that argument is marked with `key`. The router also sends the `username`, for a field that `@requires` it.
- `find_user_by_id_and_username` has the key `id username`.

With the first and the last, the schema has:

```graphql
type User @key(fields: "id") @key(fields: "id username") {
  id: ID!
}
```

### Find many entities at once

With `batch`, one call of the resolver receives all representations that it can take:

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

The schema is the same as with `async fn find_user(&self, id: ID)`.

- Each argument is a `Vec` with one value for each representation, in their order. The name of the argument is that of the key, and a validator checks each value.
- It returns a `Vec`, or a `Result` of one, with exactly one value for each representation. `None` is an entity that was not found.
- A `Vec<Result<T>>` gives single entities an error. If the resolver itself fails, each of its entities has the error.
- A representation with a key that cannot be read is `null` with an error, and the resolver gets the others.
- A guard is asked once for the call. If its expression mentions an argument, that is the `Vec`. If it refuses, each entity of the call has the error.
- The guard of an [input field](field_guard.md#the-fields-of-an-input-object) is asked once for the call as well, if one of its representations gives the field. If it refuses, each of these is `null` with the error, and the resolver gets the others.
- It can be next to resolvers for one entity. The one with the most keys that a representation has is called, as always.

### Defining a compound primary key

A key can have several fields, and fields inside of an object. For the latter, the argument is an `InputObject` with these fields. It is the same for a list of these, or an `Option` of one. Here the key is `key { a b }`:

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

The schema has:

```graphql
type User @key(fields: "key { a b }") {
  key: Key!
}

type Key {
  a: Int!
  b: Int!
}
```

### Entities of another subgraph

A subgraph can refer to an entity of another one without adding a field to it. Here the reviews know the `id` of a product, and nothing else about it. `unresolvable` says so:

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

`Product` has `@key(fields: "id", resolvable: false)`, with all of its fields as the key. For another key, write it out:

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

Nothing checks whether the fields in this text exist.

## `@shareable`

[`@shareable`](https://www.apollographql.com/docs/graphos/reference/federation/directives#shareable) is for a field that several subgraphs can resolve. On a type, it is for all of its fields.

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

The schema has:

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

The schema has:

```graphql
type Position @shareable {
  x: Int!
  y: Int!
}
```

## `@inaccessible`

[`@inaccessible`](https://www.apollographql.com/docs/graphos/reference/federation/directives#inaccessible) keeps something out of the schema that clients see. An example is a new field of a type that is `@shareable`, until all subgraphs have it.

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

The schema has:

```graphql
type Position @shareable {
  x: Int!
  y: Int!
  z: Int! @inaccessible
}
```

## `@override`

[`@override`](https://www.apollographql.com/docs/graphos/reference/federation/directives#override) takes a field over from another subgraph. If a new subgraph takes `inStock` over from the one with the name `Products`, it has:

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

The schema has:

```graphql
type Product {
  id: ID!
  inStock: Boolean! @override(from: "Products")
}
```

`override_label` moves a part of the requests only. The router takes the field from here for the share that the label says, and from `Products` for the rest:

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

The field has `@override(from: "Products", label: "percent(10)")`.

## `@external`

[`@external`](https://www.apollographql.com/docs/graphos/reference/federation/directives#external) marks a field that another subgraph resolves, and that this one needs for a `@requires` or a `@provides`.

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

The schema has:

```graphql
type Product {
  id: ID!
  name: String! @external
  inStock: Boolean!
}
```

## `@provides`

[`@provides`](https://www.apollographql.com/docs/graphos/reference/federation/directives#provides) is on a field whose resolver also knows an `@external` field of what it returns. The router then takes it from there, instead of asking the other subgraph.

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

`provides` takes the name of the field in the schema, and not that in Rust.

The schema has:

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

[`@requires`](https://www.apollographql.com/docs/graphos/reference/federation/directives#requires) is on a field whose resolver needs `@external` fields. Here `shippingEstimate` needs `size` and `weightInPounds`:

```graphql
type Product @key(fields: "id") {
  id: ID!
  size: Int! @external
  weightInPounds: Int! @external
  shippingEstimate: String! @requires(fields: "size weightInPounds")
}
```

In Rust:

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

`requires` takes the names of the schema as well. The entity resolver gets the values of the external fields as arguments:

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

The router sends `size` and `weightInPounds` only if the client asks for a field that requires them. So the arguments for external fields have to be an `Option`, or the resolver fails for all other queries.

`Product` needs some value for its external fields even then. The default is never seen, as nothing asked for it, but a resolver that uses an external field without saying so with `requires` would see it.

### Nested `@requires`

If an `Order` has a `product`, its entity resolver knows nothing of `size` and `weightInPounds`:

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

For `order { product { shippingEstimate } }`, the router needs more than the product ID. It fetches `size` and `weightInPounds` from the subgraph that provides them, then passes them with the key to the product entity resolver through `_entities`. The order resolver only needs to identify the product. The client receives the requested estimate without having to select the two inputs.

## `@tag`

[`@tag`](https://www.apollographql.com/docs/graphos/reference/federation/directives#tag) adds a name to something in the schema, for features of the router such as contracts:

```graphql
type User @tag(name: "team-accounts") {
  id: ID!
  name: String!
}
```

In Rust:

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

## `@authenticated`, `@requiresScopes` and `@policy`

With these, the router refuses to give something to a request:

- [`@authenticated`](https://www.apollographql.com/docs/graphos/reference/federation/directives#authenticated) needs a request that is authenticated.
- [`@requiresScopes`](https://www.apollographql.com/docs/graphos/reference/federation/directives#requiresscopes) needs scopes in its token.
- [`@policy`](https://www.apollographql.com/docs/graphos/reference/federation/directives#policy) needs policies, which a script or a coprocessor of the router evaluates.

Each `requires_scopes` or `policy` is a set of names with spaces between them, and the request needs all names of one of the sets:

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

The schema has:

```graphql
type Account @authenticated {
  id: ID!
  email: String! @requiresScopes(scopes: [["read:email"], ["admin", "read:all"]])
  balance: Int! @policy(policies: [["billing"]])
}
```

They are for an object, an interface, an enum, a scalar and a field. The library writes them to the SDL, and the router enforces them. The subgraph itself does not check them: a request that does not come from the router is not refused. Use a [guard](field_guard.md) for that.

## `@cost` and `@listSize`

The router can count what an operation costs before it runs it. [`@cost`](https://www.apollographql.com/docs/graphos/reference/federation/directives#cost) says what something counts, and [`@listSize`](https://www.apollographql.com/docs/graphos/reference/federation/directives#listsize) how many items a list has:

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

The schema has:

```graphql
type Query {
  products(first: Int, last: Int): [Product!]! @listSize(assumedSize: 20, slicingArguments: ["first", "last"])
  best(near: String @cost(weight: 2)): Product @cost(weight: 5)
}
```

`cost` is for an object, an enum, a scalar, a field, an argument, also one of the field of an interface, and a field of an input object. `list_size` is for a field, and has:

- `assumed_size`: how many items there are if no argument says it.
- `slicing_arguments`: the arguments that say it.
- `sized_fields`: the fields with the items, for a field that returns an object with lists, such as a connection.
- `require_one_slicing_argument`: `false` if a request can have none of the arguments, or several. It has to have exactly one otherwise.

These have no effect on the [limits](limits.md) of the subgraph.

## `@cacheTag`

[`@cacheTag`](https://www.apollographql.com/docs/graphos/reference/federation/directives#cachetag) gives what the router caches a name, with which it can be removed from the cache. It is for an entity and for a field of the query. There can be several:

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

In the text, `{$key.id}` is a field of the key of an entity, and `{$args.first}` an argument of a field. Nothing in the subgraph checks whether these exist.

## `@context` and `@fromContext`

A field can need a value of an object above it. [`@context`](https://www.apollographql.com/docs/graphos/reference/federation/directives#context) names that object, and [`@fromContext`](https://www.apollographql.com/docs/graphos/reference/federation/directives#fromcontext) gives an argument a value from it:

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

The schema has:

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

`from_context` has the name of the context with a `$`, and a selection of one field. `context` is for an object, an interface and a union, and there can be several.

The router fills the argument in, and it is not in the schema that clients of the router see. In the subgraph it is an argument like all others, also in introspection. Composition has rules that nothing in the subgraph checks: the type of the argument has to allow `null`, the selection has no `@skip` and no `@include`, and each way to the field has to go through the context.

## `@composeDirective`

[`@composeDirective`](https://www.apollographql.com/docs/graphos/reference/federation/directives#composedirective) keeps a [directive of your own](custom_directive.md#type-system-directives) in the supergraph, which leaves it out otherwise. Add `composable` with the URL of its specification:

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
#[TypeDirective(
    location = "Object",
    composable = "https://custom.spec.dev/extension/v1.0",
)]
fn custom() {}
```

`SDLExportOptions::new().federation().compose_directive()` writes this in addition to the definition of the directive:

```graphql
extend schema @link(
	url: "https://custom.spec.dev/extension/v1.0"
	import: ["@custom"]
)
	@composeDirective(name: "@custom")
```

## The version of federation

The `@link` is for version 2.5, unless the schema uses a directive that is newer. It then has the first [version](https://www.apollographql.com/docs/graphos/reference/federation/versions) that has all of them, and imports those that it uses:

| Attribute | Version | Router |
|---|---|---|
| `authenticated`, `requires_scopes` | 2.5 | 1.29.1 |
| `policy` | 2.6 | 1.35.0 |
| `override_label` | 2.7 | 1.39.0 |
| `context`, `from_context` | 2.8 | 1.48.0 |
| `cost`, `list_size` | 2.9 | 1.53.0 |
| `cache_tag` | 2.12 | 2.8.0 |

A `MergedObject` has the same attributes of these as other objects. A `NewType` with a name has `authenticated`, `requires_scopes`, `policy` and `cost`. None of them is for a field that is flattened, or for a subscription and its fields.

The router has to be at least the one in the table, and so does the version with which the supergraph is composed.

A schema can have a [directive of its own](custom_directive.md#type-system-directives) with the name of one of these, such as `@cost`. If it uses the attribute with that name too, there would be two, and `finish` returns `SchemaError::Duplicate`.

A higher version can bring rules of its own. From 2.9 on, composition refuses `@authenticated`, `@requiresScopes` and `@policy` on an interface, on a field of one and on an interface object. So a schema with `requires_scopes` on an interface has to move it to the object types before it uses `cost`, `list_size` or `cache_tag`.

`SDLExportOptions::federation_version` asks for a version in what is written to a file. It is higher if a directive needs that. The field `_service` always has the version that the directives need.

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
