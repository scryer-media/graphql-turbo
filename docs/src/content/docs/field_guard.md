---
title: Field Guard
---

Use a guard to decide whether a resolver may run. If the guard returns an error, the resolver never runs and GraphQL applies the usual [null propagation rules](error_handling.md). Hiding a field from [introspection](visibility.md) alone still allows clients to query it.

`guard` works on the fields of `Object`, `SimpleObject`, `ComplexObject` and `Subscription`, and on such a type as a whole, where it is for each of its fields, [in addition to the guard of the field](#the-guard-of-a-type-and-of-its-field). It also works on [the fields of an input object](#the-fields-of-an-input-object).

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
            Err(Error::coded(ErrorCode::Forbidden, "Forbidden"))
        }
    }
}
```

Return `ErrorCode::Unauthenticated` if the server does not know who the client is, and `ErrorCode::Forbidden` if it knows and the client may not. The client reads this as the [code](error_codes.md#guards) of the error.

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
        None => Err(Error::coded(ErrorCode::Unauthenticated, "Sign in first.")),
    }
}

fn owner(ctx: &Context<'_>) -> Result<()> {
    match ctx.data_opt::<Owner>() {
        Some(_) => Ok(()),
        None => Err(Error::coded(ErrorCode::Forbidden, "Owners only.")),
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
assert_eq!(response.errors[0].code, Some(ErrorCode::Unauthenticated));

let response = schema.execute(Request::new("{ balance }").data(User)).await;
assert_eq!(response.errors[0].message, "Owners only.");
assert_eq!(response.errors[0].code, Some(ErrorCode::Forbidden));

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
            Err(Error::coded(ErrorCode::Forbidden, "Forbidden"))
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

## The fields of an input object

A field of an `InputObject` and a variant of a `OneofObject` can have a guard as well. It is asked if the request gives this field, before the resolver that takes the argument runs. If it refuses, that is the error of the field with the argument:

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
struct Admin;

fn admin(ctx: &Context<'_>) -> Result<()> {
    match ctx.data_opt::<Admin>() {
        Some(_) => Ok(()),
        None => Err(Error::coded(ErrorCode::Forbidden, "Admins only.")),
    }
}

#[derive(InputObject)]
struct UserFilter {
    name: Option<String>,
    #[graphql(guard = "admin", default)]
    deleted: bool,
}

struct Query;

#[Object]
impl Query {
    async fn users(&self, filter: UserFilter) -> Option<i32> {
        Some(if filter.deleted { 1 } else { 5 })
    }
}

# #[tokio::main]
# async fn main() {
let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
let response = schema.execute(r#"{ users(filter: { name: "Ada" }) }"#).await;
assert_eq!(response.data, value!({ "users": 5 }));

let query = "{ users(filter: { deleted: true }) }";
let response = schema.execute(query).await;
assert_eq!(response.errors[0].message, "Admins only.");

let response = schema.execute(Request::new(query).data(Admin)).await;
assert_eq!(response.data, value!({ "users": 1 }));
# }
```

- It does not matter where the input object is: inside others, in a list or in a variable. `null` and the default of a variable are given too. A field that is left out asks nothing, also if it has a default.
- These guards are asked after that of the type and before that of the field, each once for a field however often the request gives what it guards.
- For an argument of a custom directive they are asked before the directive and all other guards of the field. For a subscription they are asked when it starts, and not for each event.
- The expression cannot use the value or other fields. For that there are [validators](input_value_validators.md) and the guard of the field, which [has the arguments](#with-the-arguments).
- On a struct with `SimpleObject` and `InputObject`, the guard is for the field of the output and that of the input.
- With `flatten`, put the guard on the fields of the flattened input object.
- In a dynamic schema this is `InputValue::guard`. For an argument of a field of an interface, put it on the argument of each object that implements it. On the interface it is `SchemaError::GuardOnInterface` from `finish`.

## A function as a guard

A function that takes a `&Context` and returns a `Result<()>` is a guard as well:

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
struct User;

fn signed_in(ctx: &Context<'_>) -> Result<()> {
    match ctx.data_opt::<User>() {
        Some(_) => Ok(()),
        None => Err(Error::coded(ErrorCode::Unauthenticated, "Sign in first.")),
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
