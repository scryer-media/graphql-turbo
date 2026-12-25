---
title: 自定义指令
---

GraphQL 中有两种指令：可执行指令和类型系统指令。客户端在操作中使用可执行指令来改变行为（例如内置的`@include`和`@skip`指令）。类型系统指令提供关于类型的附加信息，并可能改变服务器的行为（例如`@deprecated`和`@oneOf`）。`graphql-turbo`允许你声明这两种自定义指令，它们各有不同的限制。

## 可执行指令

创建一个自定义的可执行指令，需要实现`CustomDirective` trait，然后用`Directive`宏生成一个工厂函数，该函数接收指令的参数并返回指令的实例。

目前`graphql-turbo`仅支持`FIELD`位置的自定义可执行指令。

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

## 类型系统指令

创建一个自定义的类型系统指令，可以在函数上使用`#[TypeDirective]`宏：

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
#[TypeDirective(
    location = "FieldDefinition",
    location = "Object",
)]
fn testDirective(scope: String, input: u32, opt: Option<u64>) {}
```

位置可以是`ArgumentDefinition`、`Enum`、`EnumValue`、`FieldDefinition`、`InputFieldDefinition`、`InputObject`、`Interface`、`Object`和`Scalar`中的一个或多个。声明指令之后（并且导入该函数之后），就可以把它应用到相应的位置：

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# #[TypeDirective(
# location = "FieldDefinition",
# location = "Object",
# )]
# fn testDirective(scope: String, input: u32, opt: Option<u64>) {}
#[derive(SimpleObject)]
#[graphql(
    directive = testDirective::apply("simple object type".to_string(), 1, Some(3))
)]
struct SimpleValue {
    #[graphql(
        directive = testDirective::apply("field and param with \" symbol".to_string(), 2, Some(3))
    )]
    some_data: String,
}
```

这个例子生成的模式如下：

```graphql
type SimpleValue @testDirective(scope: "simple object type", input: 1, opt: 3) {
	someData: String! @testDirective(scope: "field and param with \" symbol", input: 2, opt: 3)
}

directive @testDirective(scope: String!, input: Int!, opt: Long) on FIELD_DEFINITION | OBJECT
```

一个指令在同一个位置上只能出现一次。如果宏中有`repeatable`，它就可以出现多次；否则第二个指令会使`finish()`返回错误。

两个宏都接受`deprecation`或`deprecation = "原因"`。此时该指令在 SDL 中带有`@deprecated`，并且只有`directives(includeDeprecated: true)`的内省才会列出它。用于 Federation 的 SDL 不包含这个`@deprecated`，因为读取它的工具不认识这个位置上的`@deprecated`。

动态模式用`dynamic::SchemaBuilder::type_directive(testDirective)`获得指令的定义，或者使用在程序运行时创建的`dynamic::DirectiveDefinition`。`finish()`会根据定义检查每一个`dynamic::Directive`：它的位置，以及参数的名称、类型和是否存在。没有定义的指令是一个错误。对于`@deprecated`、`@specifiedBy`和`@oneOf`，请使用方法`deprecation`、`specified_by_url`和`oneof`。

注意：如果要把类型系统指令用于 Apollo Federation 的`@composeDirective`，请参考[Federation 文档](apollo_federation.md)。
