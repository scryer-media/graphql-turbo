---
title: OneofObject
---

`OneofObject` 是恰好设置一个字段、并且该字段不为 `null` 的输入对象。它用于可以用几种方式之一给出的参数。在模式中它带有[规范](https://spec.graphql.org/September2025/#sec-OneOf-Input-Objects)中的指令 `@oneOf`。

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

每个枚举变体对应一个字段。`address` 可以接收嵌套的[输入对象](define_input_object.md)。`by` 列表的每一项都单独检查，所以 `[{ registrationNumber: 7 }, { registrationNumber: 9 }]` 提供了两个有效条件。`{}`、`{ registrationNumber: null }` 和同时包含 `email` 与 `address` 的对象都无效。服务端会以 `BAD_USER_INPUT` 拒绝这些输入。
