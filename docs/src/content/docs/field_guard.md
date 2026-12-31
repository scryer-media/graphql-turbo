---
title: Field Guard
---

Use a guard to decide whether a resolver may run. If the guard returns an error, the resolver never runs and GraphQL applies the usual [null propagation rules](error_handling.md). Hiding a field from [introspection](visibility.md) alone still allows clients to query it.

`guard` works on the fields of `Object`, `SimpleObject`, `ComplexObject` and `Subscription`, and on such a type as a whole, where it is for each of its fields, [in addition to the guard of the field](#the-guard-of-a-type-and-of-its-field).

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

## The guard of a type and of its field

A field of a type with a guard asks the guard of the type first and then its own. Both have to agree. The error is that of the first one that refuses, and the guards after it are not asked. `skip_object_guard` on a field leaves out the guard of the type:

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# struct User;
# struct Owner;
fn signed_in(ctx: &Context<'_>) -> Result<()> {
    match ctx.data_opt::<User>() {
        Some(_) => Ok(()),
        None => Err("Sign in first.".into()),
    }
}

fn owner(ctx: &Context<'_>) -> Result<()> {
    match ctx.data_opt::<Owner>() {
        Some(_) => Ok(()),
        None => Err("Owners only.".into()),
    }
}

struct Account;

#[Object(guard = "signed_in")]
impl Account {
    /// For everyone who is signed in
    async fn plan(&self) -> Option<&str> {
        Some("basic")
    }

    /// For an owner who is signed in
    #[graphql(guard = "owner")]
    async fn balance(&self) -> Option<i32> {
        Some(5)
    }

    /// For everyone
    #[graphql(skip_object_guard)]
    async fn name(&self) -> Option<&str> {
        Some("Ada")
    }
}

# #[tokio::main]
# async fn main() {
let schema = Schema::new(Account, EmptyMutation, EmptySubscription).unwrap();
let response = schema.execute(Request::new("{ balance }").data(Owner)).await;
assert_eq!(response.errors[0].message, "Sign in first.");

let response = schema.execute(Request::new("{ balance }").data(User)).await;
assert_eq!(response.errors[0].message, "Owners only.");

let response = schema.execute("{ name }").await;
assert_eq!(response.data, value!({ "name": "Ada" }));
# }
```

- A field with `skip_object_guard` and no guard of its own is open to everyone who gets the object.
- The fields of a `#[ComplexObject]` ask the guard of the struct, then that of `#[ComplexObject(guard = "...")]`, then their own. `skip_object_guard` leaves out the first two.
- A field that is asked for on an interface or a union has the guards of the object that is there.
- In a `MergedObject` or a `MergedSubscription`, the guard of a type is for the fields of this type only.
- A field with `#[graphql(flatten)]` is guarded like any other. The fields of what it returns have the guards of their own type as well. No other field asks its guard or calls its resolver.
- For a resolver with `#[graphql(entity)]`, the guard of the type is asked too, unless it has `skip_object_guard`.
- The expression for a type can use `self`, but not the arguments of a field: they are read after it is asked. The compiler says which field to put such a guard on. It goes by the name, so a `const` or `static` that is named exactly like an argument of a field is refused as well. Write it as a path, such as `self::LIMIT`.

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
