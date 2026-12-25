# 自定义指令

`Async-graphql`可以很方便的自定义指令，这可以扩展 GraphQL 的行为。

创建一个自定义指令，需要实现 `CustomDirective` trait，然后用`Directive`宏生成一个工厂函数，该函数接收指令的参数并返回指令的实例。

目前`Async-graphql`仅支持添加`FIELD`位置的指令。

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
struct ConcatDirective {
    value: String,
}

impl CustomDirective for ConcatDirective {
    fn resolve_field<'a>(&'a self, _ctx: &'a Context<'_>, resolve: ResolveFut<'a>) -> BoxFuture<'a, ServerResult<Option<Value>>> {
        Box::pin(async move {
            resolve.await.map(|value| {
                value.map(|value| match value {
                    Value::String(str) => Value::String(str + &self.value),
                    _ => value,
                })
            })
        })
    }
}

#[Directive(location = "Field")]
fn concat(value: String) -> impl CustomDirective {
    ConcatDirective { value }
}
```

创建模式时注册指令：

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# struct Query;
# #[Object]
# impl Query { async fn version(&self) -> &str { "1.0" } }
# struct ConcatDirective { value: String, }
# impl CustomDirective for ConcatDirective {
#   fn resolve_field<'a>(&'a self, _ctx: &'a Context<'_>, resolve: ResolveFut<'a>) -> BoxFuture<'a, ServerResult<Option<Value>>> { todo!() }
# }
# #[Directive(location = "Field")]
# fn concat(value: String) -> impl CustomDirective { ConcatDirective { value } }
let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
    .directive(concat)
    .finish().unwrap();
```
