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
# #[tokio::main]
# async fn main() {
# let schema = Schema::new(Query {}, EmptyMutation, EmptySubscription).unwrap();
# for input in ["{}", "{ registrationNumber: null }", r#"{ email: "x", registrationNumber: 7 }"#] {
#     let query = format!("{{ searchUsers(by: [{input}]) {{ a }} }}");
#     let response = schema.execute(query).await;
#     assert_eq!(response.errors[0].code, Some(ErrorCode::BadUserInput), "{input}");
# }
# }
```

Each enum variant becomes a field. `address` accepts a nested [input object](define_input_object.md). The rule applies to each element of `by`, so `[{ registrationNumber: 7 }, { registrationNumber: 9 }]` supplies two valid search criteria. `{}`, `{ registrationNumber: null }` and an object containing both `email` and `address` are invalid. The server rejects these inputs with `BAD_USER_INPUT`.
