---
title: 自定义指令
---

根据指令出现的位置选择类型。可执行指令写在操作中，能影响字段解析，例如 `@include` 和 `@skip`。类型系统指令写在模式中，用于描述定义，例如 `@deprecated`。

## 可执行指令

给函数添加 `#[Directive]`，用函数参数定义指令的参数。该函数返回实现 `CustomDirective` 的类型。它的 `resolve_field` 方法接收表示后续解析逻辑的 future，并决定是否等待它。

唯一的位置是 `Field`。

一个操作以同一个响应名称选择两次的字段只解析一次，因此两处的指令必须相同：名称、参数和顺序都相同。否则该操作会被拒绝。`@skip` 和 `@include` 可以不同。

用在订阅字段上时，指令对每个事件各执行一次。此时返回流的 Resolver 已经被调用，因此要阻止订阅启动，请使用[守卫](field_guard.md)。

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

在构建模式时注册指令：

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

[动态模式](dynamic_schema.md)的构建器有同样的方法。如果指令在程序运行时才能确定，请使用 `executable_directive`，传入它的定义和一个根据参数创建 `CustomDirective` 的函数：

```rust
# extern crate graphql_turbo;
# use graphql_turbo::{BoxFuture, Context, CustomDirective, ResolveFut, ServerResult, Value, dynamic::*};
struct Suffix(String);

impl CustomDirective for Suffix {
    fn resolve_field<'a>(&'a self, _ctx: &'a Context<'_>, resolve: ResolveFut<'a>) -> BoxFuture<'a, ServerResult<Option<Value>>> {
        Box::pin(async move {
            Ok(match resolve.await? {
                Some(Value::String(text)) => Some(Value::from(text + &self.0)),
                value => value,
            })
        })
    }
}

# fn main() -> Result<(), SchemaError> {
let version = Field::new("version", TypeRef::named(TypeRef::STRING), |_| {
    FieldFuture::from_value(Some(Value::from("1.0")))
});
let concat = DirectiveDefinition::new("concat")
    .argument(InputValue::new("value", TypeRef::named_nn(TypeRef::STRING)))
    .location(DirectiveLocation::FIELD);
let schema = Schema::build("Query", None, None)
    .register(Object::new("Query").field(version))
    .executable_directive(concat, |arguments| {
        Ok(Suffix(arguments.try_get("value")?.string()?.to_owned()))
    })
    .finish()?;
# let _ = schema;
# Ok(())
# }
```

该函数得到的参数已经填入默认值，并通过了验证器；它返回的错误就是该字段的错误。定义必须有位置 `FIELD`，否则 `finish` 返回 `SchemaError::NotOnFields`；除此之外还可以有其他位置。指令可以写在那些位置并会被检查，但只在字段上运行。

## 类型系统指令

要创建自定义的类型系统指令，可以在函数上使用宏 `#[TypeDirective]`：

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
#[TypeDirective(
    location = "FieldDefinition",
    location = "Object",
)]
fn testDirective(scope: String, input: u32, opt: Option<u64>) {}
```

位置是 `ArgumentDefinition`、`Enum`、`EnumValue`、`FieldDefinition`、`InputFieldDefinition`、`InputObject`、`Interface`、`Object`、`Scalar` 和 `Union` 中的一个或多个。声明指令并导入该函数之后，就可以把它用在相应的位置：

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

directive @testDirective(scope: String!, input: Int!, opt: Int) on FIELD_DEFINITION | OBJECT
```

两个宏的参数都接受 `validator`、`process_with` 和 `secret`，与[解析器](input_value_validators.md)的参数相同。可执行指令在每个请求中运行它们。类型系统指令在应用指令的地方运行它们，被拒绝的值是 `finish()` 的错误。

一个指令在同一处只能出现一次。如果宏中有 `repeatable`，它就可以出现多次；否则第二个指令是 `finish()` 的错误。

两个宏都接受 `deprecation` 或 `deprecation = "原因"`。这时指令在 SDL 中带有 `@deprecated`，并且只有 `directives(includeDeprecated: true)` 的内省才会列出它。用于 Federation 的 SDL 不包含这个 `@deprecated`，因为读取它的工具不认识这个位置上的 `@deprecated`。

动态模式用 `dynamic::SchemaBuilder::type_directive(testDirective)` 获得指令的定义，或者使用在程序运行时创建的 `dynamic::DirectiveDefinition`。`finish()` 会根据定义检查每个 `dynamic::Directive`：它的位置，以及参数的名称、类型和是否存在。没有定义的指令是错误。对于 `@deprecated`、`@specifiedBy` 和 `@oneOf`，请使用方法 `deprecation`、`specified_by_url` 和 `oneof`。

关于 Apollo Federation 的 `@composeDirective`，见[它的页面](apollo_federation.md#composedirective)。
