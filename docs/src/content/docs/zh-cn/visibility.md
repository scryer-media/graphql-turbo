---
title: 在内省中隐藏内容
---

`visible` 决定内省是否显示某个类型、字段或枚举值。它是 `false`，或者是查看请求的函数。

```rust
# extern crate graphql_turbo;
use graphql_turbo::*;

#[derive(SimpleObject)]
struct MyObj {
    // This field will be visible in introspection.
    a: i32,

    // This field is always hidden in introspection.
    #[graphql(visible = false)]
    b: i32,

    // This field is visible if `is_admin` returns `true`.
    #[graphql(visible = "is_admin")]
    c: i32,
}

#[derive(Enum, Copy, Clone, Eq, PartialEq)]
enum MyEnum {
    // This item will be visible in introspection.
    A,

    // This item is always hidden in introspection.
    #[graphql(visible = false)]
    B,

    // This item is visible if `is_admin` returns `true`.
    #[graphql(visible = "is_admin")]
    C,
}

struct IsAdmin(bool);

fn is_admin(ctx: &Context<'_>) -> bool {
    ctx.data_opt::<IsAdmin>().is_some_and(|admin| admin.0)
}
```

**这只是隐藏。** 知道隐藏字段名称的客户端仍能得到它的值，`Schema::sdl` 的 SDL 中也有该字段。要拒绝访问，请使用[守卫](field_guard.md)。

## 完全关闭内省

`SchemaBuilder::disable_introspection` 对整个模式关闭内省，`Request::disable_introspection` 对一个请求关闭。这时 `__schema` 和 `__type` 是错误码为 `INTROSPECTION_DISABLED` 的错误，`__typename` 仍然有效。
