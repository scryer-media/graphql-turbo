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
```

每个成员是一个字段，这里是 `email`、`registrationNumber` 和 `address`，其中的值就是该字段的值，它也可以是[输入对象](define_input_object.md)。客户端这样写：`searchUsers(by: [{ email: "a@example.com" }])`。没有字段或有两个字段的对象会被拒绝，错误码是 `BAD_USER_INPUT`。
