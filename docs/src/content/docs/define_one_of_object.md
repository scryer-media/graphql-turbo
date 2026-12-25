---
title: OneofObject
---

A `OneofObject` is an input object of which exactly one field is set, and not to `null`. It is for an argument that can be given in one of several ways. In the schema it has the directive `@oneOf` of the [specification](https://spec.graphql.org/September2025/#sec-OneOf-Input-Objects).

```rust
# extern crate graphql_turbo;
# #[derive(SimpleObject)]
# struct User { a: i32 }
use graphql_turbo::*;

#[derive(OneofObject)]
enum UserBy {
    Email(String),
    RegistrationNumber(i64),
    Address(Address)
}

#[derive(InputObject)]
struct Address {
    street: String,
    house_number: String,
    city: String,
    zip: String,
}

struct Query {}

#[Object]
impl Query {
    async fn search_users(&self, by: Vec<UserBy>) -> Vec<User> {
        // ... Searches and returns a list of users ...
#         todo!()
    }
}
```

Each variant is a field, `email`, `registrationNumber` and `address` here, and has the value of that field. It can be an [`InputObject`](define_input_object.md) too. A client writes `searchUsers(by: [{ email: "a@example.com" }])`. An object with no field or with two is refused with the code `BAD_USER_INPUT`.
