---
title: Custom directive
---

Choose the directive kind based on where it appears. An executable directive appears in an operation and can affect field resolution, as `@include` and `@skip` do. A type system directive appears in the schema and describes a definition, as `@deprecated` does.

## Executable directives

Apply `#[Directive]` to a function whose parameters define the directive arguments. Return an implementation of `CustomDirective`. Its `resolve_field` method receives the next resolver as a future and decides whether to await it.

The only location is `Field`.

A field that an operation selects twice under one response name is resolved once, so its directives have to be the same in both places: the same names and arguments in the same order. Otherwise the operation is refused. `@skip` and `@include` may differ.

On the field of a subscription, a directive runs for each event. The resolver that returns the stream has been called by then, so use a [guard](field_guard.md) to keep a subscription from starting.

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

The builder of a [dynamic schema](dynamic_schema.md) has the same method. For a directive that is only known while the program runs, use `executable_directive` with its definition and a function that makes the `CustomDirective` from the arguments:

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

The function gets the arguments with their defaults, after their validators, and its error is that of the field. The definition needs the location `FIELD`, or `finish` returns `SchemaError::NotOnFields`, and can have more. The directive is allowed and checked there, but only runs on fields.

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

An argument of either macro takes `validator`, `process_with` and `secret`, as that of a [resolver](input_value_validators.md) does. For an executable directive they run for each request. For a type system directive they run where it is applied, and a value that is refused is an error of `finish()`.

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
