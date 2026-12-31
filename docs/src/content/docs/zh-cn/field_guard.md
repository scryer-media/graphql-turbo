---
title: 字段守卫 (Guard)
---

守卫决定是否执行 Resolver。守卫返回错误时，Resolver 不会运行，GraphQL 会按[空值传播规则](error_handling.md)处理。仅从[内省](visibility.md)中隐藏字段，客户端仍可查询它。

`guard` 可以用于 `Object`、`SimpleObject`、`ComplexObject` 和 `Subscription` 的字段，也可以用于整个类型，这时它适用于每个字段，并且[与字段自己的守卫一起生效](#类型的守卫和字段的守卫)。它也可以用于[输入对象的字段](#输入对象的字段)。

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

## 类型的守卫和字段的守卫

如果类型有守卫，字段会先执行类型的守卫，再执行自己的守卫，两者都必须通过。错误来自第一个拒绝的守卫，之后的守卫不再执行。字段上的 `skip_object_guard` 会跳过类型的守卫：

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
    /// 已登录的用户
    async fn plan(&self) -> Option<&str> {
        Some("basic")
    }

    /// 已登录的所有者
    #[graphql(guard = "owner")]
    async fn balance(&self) -> Option<i32> {
        Some(5)
    }

    /// 所有人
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

- 带有 `skip_object_guard` 且没有自己守卫的字段，对所有能得到该对象的人开放。
- `#[ComplexObject]` 的字段依次执行结构体的守卫、`#[ComplexObject(guard = "...")]` 的守卫和自己的守卫。`skip_object_guard` 会跳过前两者。
- 通过接口或联合请求的字段，使用实际对象的守卫。
- 在 `MergedObject` 或 `MergedSubscription` 中，某个类型的守卫只适用于该类型的字段。
- 带有 `#[graphql(flatten)]` 的字段与其他字段一样受守卫保护，它返回的对象的字段还有自己类型的守卫。其他字段既不会询问它的守卫，也不会调用它的解析器。
- 带有 `#[graphql(entity)]` 的 Resolver 也会执行类型的守卫，除非它有 `skip_object_guard`。
- 类型的守卫表达式可以使用 `self`，但不能使用字段的参数，因为参数在执行守卫之后才读取。编译器会指出应把这样的守卫放在哪个字段上。这项检查依据名称，因此与某个字段的参数完全同名的 `const` 或 `static` 也会被拒绝。请把它写成路径，例如 `self::LIMIT`。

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

## 输入对象的字段

`InputObject` 的字段和 `OneofObject` 的变体也可以有守卫。如果请求提供了这个字段，守卫会在使用该参数的 Resolver 运行之前执行。守卫拒绝时，错误属于带有该参数的字段：

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
struct Admin;

fn admin(ctx: &Context<'_>) -> Result<()> {
    match ctx.data_opt::<Admin>() {
        Some(_) => Ok(()),
        None => Err("Admins only.".into()),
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

- 输入对象在哪里都一样：在其他输入对象中、在列表中或在变量中。`null` 和变量的默认值也算作提供。省略的字段不会执行守卫，即使它有默认值。
- 这些守卫在类型的守卫之后、字段的守卫之前执行。无论请求提供多少次，每个守卫对一个字段只执行一次。
- 对于自定义指令的参数，它们在指令和字段的所有其他守卫之前执行。对于订阅，它们在订阅开始时执行，而不是每个事件都执行。
- 表达式不能使用该字段的值或其他字段。这种情况请使用[校验器](input_value_validators.md)，或[能使用参数](#使用参数)的字段守卫。
- 在同时有 `SimpleObject` 和 `InputObject` 的结构体上，守卫同时适用于输出字段和输入字段。
- 使用 `flatten` 时，请把守卫放在被展开的输入对象的字段上。
- 在动态模式中使用 `InputValue::guard`。对于接口字段的参数，把它放在每个实现该接口的对象的参数上；放在接口上时，`finish` 返回 `SchemaError::GuardOnInterface`。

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
