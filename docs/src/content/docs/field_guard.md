---
title: Field Guard
---

Use a guard to decide whether a resolver may run. If the guard returns an error, the resolver never runs and GraphQL applies the usual [null propagation rules](error_handling.md). Hiding a field from [introspection](visibility.md) alone still allows clients to query it.

`guard` works on the fields of `Object`, `SimpleObject`, `ComplexObject` and `Subscription`, and on such a type as a whole, where it is for each of its fields. A field with a guard of its own has that one instead.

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

`guard` takes an expression that makes the guard. `and` and `or` combine two of them; if both sides of an `or` refuse, the error is that of the second:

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

## With the arguments

The expression can use the arguments of the field:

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

## A function as a guard

A function that takes a `&Context` and returns a `Result<()>` is a guard as well:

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

A guard does not hide the field in the schema. [Visibility](visibility.md) does that.
