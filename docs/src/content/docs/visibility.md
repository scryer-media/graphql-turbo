---
title: Hide content in introspection
---

`visible` decides whether introspection shows a type, a field or an enum value. It is `false`, or a function that looks at the request.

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

**This only hides.** A client that knows the name of a hidden field gets its value, and the SDL of `Schema::sdl` has the field. To refuse it, use a [guard](field_guard.md).

## No introspection at all

`SchemaBuilder::disable_introspection` turns it off for the schema, and `Request::disable_introspection` for one request. `__schema` and `__type` are errors with the code `INTROSPECTION_DISABLED` then, and `__typename` still works.
