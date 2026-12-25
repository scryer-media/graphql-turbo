---
title: Schema
---

`Schema::build` takes the query, the mutation and the subscription type. `EmptyMutation` and `EmptySubscription` stand for one that is not there. `finish` returns the schema, or a `SchemaError` if it is not a valid one: two types have the same name, for example, or an interface asks for a field that a type does not have.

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

`Schema::new` is the short form without settings. A clone of a `Schema` is cheap, and shares everything.

## Which types are in it

The schema has the types that can be reached from these three. A type that nothing refers to is not in it. An interface or a type that only an interface knows can be such a one: `register_output_type` and `register_input_type` add a type by hand, as the page of [interfaces](define_interface.md#register-the-interface-manually) shows.

## Integers

Every integer type of Rust is an `Int`, and an `Int` has 32 bits in GraphQL. A larger value in a response is an error of its field. Use [`Long`](custom_scalars.md#integers-that-need-more-than-32-bits) for a field that needs 64.

`int_width(IntWidth::Bits64)` makes every `Int` as wide as the Rust type behind it. Clients cannot see that in the schema, and one that keeps an `Int` in 32 bits may fail or cut off a larger number. So it is for a server whose clients are all your own.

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
