---
title: 导出 SDL
---

您可以使用 `Schema::sdl()` 方法，以模式定义语言（SDL）导出您的模式。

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

每个模式都有的指令（例如 `@skip` 和 `@deprecated`）的定义不包含在内。如果某个工具不认识这些指令，它就需要这些定义：请使用 `Schema::sdl_with_options` 和 `SDLExportOptions::new().include_builtin_directives()`。
