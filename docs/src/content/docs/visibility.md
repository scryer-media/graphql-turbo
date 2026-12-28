---
title: Hide content in introspection
---

Set `visible = false` to hide a type, field or enum value from introspection. Use a function when visibility depends on the current request. This changes what clients discover in tools such as [GraphiQL](graphiql.md).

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

A field, an argument or an input field whose type is hidden is left out as well, so that nothing in introspection leads to the type.

**This only hides.** A client that knows the name of a hidden field gets its value, and the SDL of `Schema::sdl` has the field. To refuse it, use a [guard](field_guard.md).

## No introspection at all

`SchemaBuilder::disable_introspection` turns it off for the schema, and `Request::disable_introspection` for one request. `__schema` and `__type` are errors with the code `INTROSPECTION_DISABLED` then, and `__typename` still works.
