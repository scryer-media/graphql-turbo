---
title: SDL Export
---

You can export your schema in Schema Definition Language (SDL) by using the `Schema::sdl()` method.


```rust
# extern crate graphql_turbo;
use graphql_turbo::*;

struct Query;

#[Object]
impl Query {
    async fn add(&self, u: i32, v: i32) -> i32 {
        u + v
    }
}

let schema = Schema::build(Query, EmptyMutation, EmptySubscription).finish().unwrap();
    
// Print the schema in SDL format
println!("{}", &schema.sdl());
```

The definitions of the directives that every schema has, such as `@skip` and `@deprecated`, are left out. A tool that does
not know them needs them: use `Schema::sdl_with_options` with `SDLExportOptions::new().include_builtin_directives()`.
