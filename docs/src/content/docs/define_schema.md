---
title: Schema
---

Build the schema once at startup. Pass the root objects to `Schema::build`, configure the builder and call `finish()`. Use `EmptyMutation` and `EmptySubscription` for roots you don't expose. Invalid schemas, such as two types with the same name or an incomplete interface implementation, return `SchemaError`.

```rust
# extern crate graphql_turbo;
use graphql_turbo::*;

struct Query;

#[Object]
impl Query {
    async fn version(&self) -> &str {
        "1.0"
    }
}

let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
    .limit_depth(12)
    .finish()
    .unwrap();
```

Use `Schema::new` for the default settings. Cloning the schema shares the built schema across handlers.

## Which types are in it

The builder follows type references from the operation roots. For example, returning a concrete object doesn't automatically register every interface it implements. Use `register_output_type` or `register_input_type` for otherwise unreachable types. See [registering an interface](define_interface.md#register-the-interface-manually).

## Integers

Every integer type of Rust is an `Int`, and an `Int` has 32 bits in GraphQL. A larger value in a response is an error of its field. Use [`Long`](custom_scalars.md#integers-that-need-more-than-32-bits) for a field that needs 64.

`int_width(IntWidth::Bits64)` lets each `Int` accept the range of its underlying Rust type. The SDL and introspection still say `Int`. Only use this setting if all clients can represent those values. For example, a generated client with 32-bit storage cannot represent the result below.

```rust
# extern crate graphql_turbo;
use graphql_turbo::*;

struct Query;

#[Object]
impl Query {
    async fn bytes(&self) -> i64 {
        3_000_000_000
    }
}

# #[tokio::main]
# async fn main() {
let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
let response = schema.execute("{ bytes }").await;
assert!(response.is_err());

let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
    .int_width(IntWidth::Bits64)
    .finish()
    .unwrap();
let response = schema.execute("{ bytes }").await;
assert_eq!(response.data, value!({ "bytes": 3_000_000_000_i64 }));
# }
```
