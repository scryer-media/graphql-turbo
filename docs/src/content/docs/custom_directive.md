---
title: Custom directive
---

A directive is either executable or of the type system. A client writes the first in its query to change what a field answers, as with `@include` and `@skip`. The second stands in the schema and says something about a type or a field, as `@deprecated` does. You can add both kinds.

## Executable directives

Implement `CustomDirective`, whose `resolve_field` runs in place of the resolver and gets it as a future. The macro `Directive` makes the directive of a function: its arguments are those of the directive, and what it returns is the `CustomDirective`.

The only location is `Field`.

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

Register the directive when building the schema:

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

## Type system directives

To create a custom type system directive, you can use the `#[TypeDirective]` macro on a function:

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
#[TypeDirective(
    location = "FieldDefinition",
    location = "Object",
)]
fn testDirective(scope: String, input: u32, opt: Option<u64>) {}
```

The locations are `ArgumentDefinition`, `Enum`, `EnumValue`, `FieldDefinition`, `InputFieldDefinition`, `InputObject`, `Interface`, `Object`, `Scalar` and `Union`, one or more of them. After declaring the directive, you can apply it to a relevant location (after importing the function) like this:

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

This example produces a schema like this:

```graphql
type SimpleValue @testDirective(scope: "simple object type", input: 1, opt: 3) {
	someData: String! @testDirective(scope: "field and param with \" symbol", input: 2, opt: 3)
}

directive @testDirective(scope: String!, input: Int!, opt: Int) on FIELD_DEFINITION | OBJECT
```

A directive can be on one thing once. With `repeatable` in the macro it can be there
more often; without it the second is an error of `finish()`.

Both macros take `deprecation`, or `deprecation = "the reason"`. The directive has
`@deprecated` in the SDL then, and introspection lists it only for
`directives(includeDeprecated: true)`. The SDL for federation leaves the
`@deprecated` out, as the tools that read it do not know it there.

A dynamic schema gets the definition of a directive with
`dynamic::SchemaBuilder::type_directive(testDirective)`, or with a
`dynamic::DirectiveDefinition` that is made while the program runs. `finish()` checks
every `dynamic::Directive` against its definition: the location, and the names, types
and presence of the arguments. One without a definition is an error. For
`@deprecated`, `@specifiedBy` and `@oneOf` use the methods `deprecation`,
`specified_by_url` and `oneof`.

For `@composeDirective` of Apollo Federation, see [the page about it](apollo_federation.md#composedirective).
