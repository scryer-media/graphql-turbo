---
title: 字段守卫 (Guard)
---

守卫决定是否执行 Resolver。守卫返回错误时，Resolver 不会运行，GraphQL 会按[空值传播规则](error_handling.md)处理。仅从[内省](visibility.md)中隐藏字段，客户端仍可查询它。

`guard` 可以用于 `Object`、`SimpleObject`、`ComplexObject` 和 `Subscription` 的字段，也可以用于整个类型，这时它适用于每个字段。自带守卫的字段只使用自己的守卫。

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
#[derive(Eq, PartialEq, Copy, Clone)]
enum Role {
    Admin,
    Guest,
}

struct RoleGuard {
    role: Role,
}

impl RoleGuard {
    fn new(role: Role) -> Self {
        Self { role }
    }
}

impl Guard for RoleGuard {
    async fn check(&self, ctx: &Context<'_>) -> Result<()> {
        if ctx.data_opt::<Role>() == Some(&self.role) {
            Ok(())
        } else {
            Err("Forbidden".into())
        }
    }
}
```

`guard` 接受创建守卫的表达式。`and` 和 `or` 组合两个守卫；如果 `or` 的两边都拒绝，错误是第二个守卫的错误：

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# #[derive(Eq, PartialEq, Copy, Clone)]
# enum Role { Admin, Guest, }
# struct RoleGuard { role: Role, }
# impl RoleGuard { fn new(role: Role) -> Self { Self { role } } }
# impl Guard for RoleGuard { async fn check(&self, ctx: &Context<'_>) -> Result<()> { todo!() } }
#[derive(SimpleObject)]
struct Query {
    /// Only allow Admin
    #[graphql(guard = "RoleGuard::new(Role::Admin)")]
    value1: i32,
    /// Allow Admin or Guest
    #[graphql(guard = "RoleGuard::new(Role::Admin).or(RoleGuard::new(Role::Guest))")]
    value2: i32,
}
```

## 使用参数

表达式可以使用字段的参数：

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
struct EqGuard {
    expect: i32,
    actual: i32,
}

impl EqGuard {
    fn new(expect: i32, actual: i32) -> Self {
        Self { expect, actual }
    }
}

impl Guard for EqGuard {
    async fn check(&self, _ctx: &Context<'_>) -> Result<()> {
        if self.expect != self.actual {
            Err("Forbidden".into())
        } else {
            Ok(())
        }
    }
}

struct Query;

#[Object]
impl Query {
    #[graphql(guard = "EqGuard::new(100, value)")]
    async fn get(&self, value: i32) -> i32 {
        value
    }
}
```

## 用函数作为守卫

接受 `&Context` 并返回 `Result<()>` 的函数也是守卫：

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
struct User;

fn signed_in(ctx: &Context<'_>) -> Result<()> {
    match ctx.data_opt::<User>() {
        Some(_) => Ok(()),
        None => Err("Sign in first.".into()),
    }
}

struct Query;

#[Object]
impl Query {
    #[graphql(guard = "signed_in")]
    async fn secret(&self) -> Option<i32> {
        Some(42)
    }
}

# #[tokio::main]
# async fn main() {
let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
let response = schema.execute("{ secret }").await;
assert_eq!(response.data, value!({ "secret": null }));
assert_eq!(response.errors[0].message, "Sign in first.");

let response = schema.execute(Request::new("{ secret }").data(User)).await;
assert_eq!(response.data, value!({ "secret": 42 }));
# }
```

守卫不会在模式中隐藏字段，这是[可见性](visibility.md)的作用。
