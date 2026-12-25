---
title: OneofObject
---

`OneofObject` 是一种特殊的 `InputObject`：它的字段中必须恰好设置一个，并且该字段不能为空。
当您希望用户在几种可能的输入类型中选择一种时，它特别有用。

该功能仍是一个 [RFC](https://github.com/graphql/graphql-spec/pull/825)，因此还不是 GraphQL 规范的正式内容，但 `Async-graphql` 已经支持它！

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

如您所见，`OneofObject` 用一个 `enum` 表示，每个成员包含另一个 `InputType`。这意味着成员也可以使用 [`InputObject`](define_input_object.md)。
