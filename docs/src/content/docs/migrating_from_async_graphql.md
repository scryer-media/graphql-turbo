---
title: Migrating from async-graphql
---

Use this guide to move an axum or actix-web application from async-graphql 7.x or an 8.0.0 release candidate to graphql-turbo 2.0.0. graphql-turbo numbers its own versions from 1.0.0; they do not continue those of async-graphql. Most resolver signatures stay the same. Check both the Rust build and the behavior clients observe.

1. Update [dependencies](#before-you-start) and select [Cargo features](#cargo-features).
2. Match compiler diagnostics to the [compile errors table](#compile-errors). Follow the links for changes to schema construction, scalars, errors, validators and resolvers.
3. Test [changes that compile](#changes-that-compile) even if the build passed. Check integer ranges, document validation, [limits](#limits-on-queries) and HTTP status handling.
4. Review [integrations](#integrations), [parser changes](#the-parser) and [removed APIs](#what-is-gone). Finish with the [checklist](#checklist).

## Before you start

### Crates

| Before | Now |
| --- | --- |
| `async-graphql` | `graphql-turbo` |
| `async-graphql-axum` | `graphql-turbo-axum` |
| `async-graphql-actix-web` | `graphql-turbo-actix-web` |
| `async-graphql-extras` | `graphql-turbo-extras` |
| `async-graphql-parser` | `graphql-turbo-parser` |
| `async-graphql-value` | `graphql-turbo-value` |
| `async-graphql-derive` | `graphql-turbo-derive` |

Rust 1.97 or later is needed. `graphql-turbo-axum` needs `axum` 0.8.9 or later of 0.8, the feature `jiff` is for `jiff` 1, and the feature `time` needs `time` 0.3.55 or later.

You do not have to rename the imports. Cargo can keep the old name for the new package, and the macros find it:

```toml
[dependencies]
async-graphql = { package = "graphql-turbo", version = "2.0.0", features = ["dynamic-schema", "graphiql", "tempfile"] }
async-graphql-axum = { package = "graphql-turbo-axum", version = "2.0.0", features = ["ws"] }
axum = "0.8"
```

`use async_graphql::*;` compiles as before. If an editor shows errors in the macros that the compiler does not have, add `extern crate async_graphql as graphql_turbo;` to the root of the crate.

All crates of a build that share types with your schema have to use the same package. A library that depends on `async-graphql` itself has other traits, and its types do not implement those of `graphql-turbo`.

## Cargo features

### Features

**If you write `default-features = false`, name `resolvers`.** It is new and a default, and without it the macros do not compile your resolvers. Such a build is for a program that [writes the schema to a file](compile_time.md#a-program-that-exports-the-schema): it has the types and `Schema::sdl`, but not introspection, `Schema::execute`, `Request` or anything else that executes a request, and it needs neither JSON library. The integrations with axum and actix-web turn it on.

Only `resolvers`, `serde_json` and `sonic-rs` are on by default. async-graphql also had `dynamic-schema`, `graphiql` and `tempfile` in its defaults.

| You used | Now |
| --- | --- |
| `async_graphql::dynamic` | Turn on `dynamic-schema`, which turns `resolvers` on |
| `http::GraphiQLSource` | Turn on `graphiql` |
| Uploads | Turn on `tempfile` for files on the disk, or only `multipart` for files in memory. **Without either, everything compiles and each upload gets status 415** |
| Subscriptions over WebSockets | Turn on `ws` of `graphql-turbo-axum` or `graphql-turbo-actix-web` |
| The validator `regex` | Turn on `regex`. As before, the pattern is searched for anywhere in the value: [a rule for all of it is `^…$`](input_value_validators.md#regular-expressions) |
| `apollo_persisted_queries` | Turn on `persisted-queries` and see [its chapter](persisted_queries.md) |
| `serve` of axum, `axum::Json` | Turn on `http1`, `tokio` and `json` of `axum`, or keep the default features of `axum`. The integration does not turn them on any more |

These are new:

| Feature | What it does |
| --- | --- |
| `resolvers` | Compiles the resolvers, and all else that executes a request. A default |
| `bytes` | The `Bytes` of the crate `bytes` as a scalar. On with `resolvers` |
| `chrono-local` | The scalar for `chrono::DateTime<Local>`. On with `resolvers` and `chrono` |
| `serde_json` | Reads and writes JSON with serde_json, and converts from and to its types. A default |
| `sonic-rs` | Reads and writes JSON with sonic-rs, also if `serde_json` is on, except on targets with 32 bits. A default |
| `hash-rapidhash` | Hashes with rapidhash in the tables of the library, in place of foldhash |
| `hash-siphash` | Hashes with the hasher of the standard library, also if `hash-rapidhash` is on |
| `incremental-delivery` | `@defer` and `@stream` for queries and mutations, in [responses in parts](http_requests.md#responses-in-parts) |
| `grow-stack` | Requests that are [nested deeper](limits.md#deeper-requests) than the limits allow without it |

With `resolvers`, one of `serde_json` and `sonic-rs` has to be on, so name both if you write `default-features = false`:

```toml
[dependencies]
graphql-turbo = { version = "2.0.0", default-features = false, features = ["resolvers", "sonic-rs", "tempfile"] }
graphql-turbo-axum = { version = "2.0.0", default-features = false, features = ["sonic-rs", "ws"] }
```

`graphql-turbo-extras` and both integrations have the same two features for JSON.

An application with uploads, GraphiQL, dynamic schemas and subscriptions, before:

```toml
[dependencies]
async-graphql = { version = "7", features = ["bigdecimal", "apollo_persisted_queries"] }
async-graphql-axum = "7"
```

Now:

```toml
[dependencies]
graphql-turbo = { version = "2.0.0", features = ["dynamic-schema", "graphiql", "tempfile", "big-numbers", "persisted-queries"] }
graphql-turbo-axum = { version = "2.0.0", features = ["ws"] }
```

### Features of other crates

Some features of other crates were on because async-graphql needed them. A crate of yours that uses one has to turn it on itself:

| You use | Turn on |
| --- | --- |
| `Value::Binary` of `graphql-turbo-value` with `default-features = false` | `bytes` of `graphql-turbo-value`. Without it, the value in `Binary` has a type of that crate and not `bytes::Bytes`. `graphql_turbo_value::Bytes` is the name of either |
| `serde` for the types of a parsed document | `serde` of `graphql-turbo-parser`. `Pos` has it always |
| `bytes::Bytes` with `serde` | `serde` of `bytes` |
| `Sink` and `SinkExt`, or the macros `join!` and `select!`, of `futures-util` or through `async_graphql::futures_util` | `sink`, or `async-await-macro`, of `futures-util` |
| `#[tracing::instrument]` | `attributes` of `tracing`, which is one of its default features |
| `date!`, `datetime!` and other macros of `time` | `macros` of `time` |
| `Uuid::new_v4` | `v4` of `uuid` |
| Time zones by name with `jiff` | The default features of `jiff` |

```toml
[dependencies]
graphql-turbo-parser = { version = "2.0.0", features = ["serde"] }
bytes = { version = "1", features = ["serde"] }
futures-util = { version = "0.3", features = ["sink", "async-await-macro"] }
```

## Compile errors

They are in the order in which a build shows them: first what Cargo and the imports say, then the macros, then the types.

| What the compiler says | See |
| --- | --- |
| ``enable the feature `serde_json` or `sonic-rs` `` | [Features](#features) |
| ``unresolved import `async_graphql::dynamic` ``, or `GraphiQLSource`, `GraphQLSubscription` and others that need a feature | [Features](#features) |
| ``cannot find type `FieldResult` in crate `async_graphql` ``, or `FieldError` | [Exports that are gone](#exports-that-are-gone) |
| ``cannot find `async_trait` in `async_graphql` ``, ``unresolved import `async_graphql::static_assertions_next` `` | [Exports that are gone](#exports-that-are-gone) |
| ``method `resolve` is not a member of trait `OutputType` `` | [Types by hand](#types-by-hand) |
| ``lifetime parameters do not match the trait definition`` (with `#[async_trait]`), ``method `request` has an incompatible type for trait`` (without) | [Extensions and directives](#extensions-and-directives) |
| ``unresolved import `graphql_turbo::futures_util` ``, ``no method named `execute` found for struct `Schema` ``, or no `Request`, `Response` or `extensions` in `graphql_turbo` | `resolvers` is off: [Features](#features) |
| ``no method named `execute` found for enum `Result` `` | [`finish` returns a `Result`](#finish-returns-a-result) |
| ``the `?` operator can only be applied to values that implement `Try` `` | [A resolver that is called directly](#a-resolver-that-is-called-directly), [Uploads](#uploads) |
| ``method `is_valid` is not a member of trait `ScalarType` `` | [Scalars of your own](#scalars-of-your-own) |
| ``no method named `only_introspection` found for struct `Request` `` | `Request::introspection_only`, as `BatchRequest` and `SchemaBuilder` have it |
| ``no function or associated item named `items` found for enum`` | [The items of an enum](#the-items-of-an-enum) |
| ``the validators `minimum`, `maximum` and `multiple_of` check numbers`` | [Numbers of your own](#numbers-of-your-own) |
| ``expected `&Pattern`, found `&str` `` | [Patterns](#patterns) |
| ``expected tuple struct or tuple variant, found enum `SchemaError` `` | [`SchemaError` has variants](#schemaerror-has-variants) |
| ``expected `Result<(), _>`, found `bool` `` at `Scalar::validator` | [Values of a dynamic schema](#values-of-a-dynamic-schema) |
| `validator`, `default` or `secret` is refused on a `SimpleObject` | [Attributes for input](#attributes-for-input) |
| `rename_args`, `input_name`, `key`, `getters` or `complex` is refused, or a `derived` needs `name` or `into` | [Attributes for input](#attributes-for-input) |
| ``the trait `graphql_turbo::Output` is not dyn compatible`` | `Output` cannot be a trait object. Use an enum with `Union` or `Interface`, or a trait of yours with `#[Object]` on `impl dyn YourTrait` |
| ``doesn't implement `std::fmt::Display` `` for a `LoadError` | [DataLoader](#dataloader) |
| ``to be a future that resolves to `Result<Vec<Option<..>>, ..>`, but it resolves to `Result<HashMap<..>, ..>` `` | [DataLoader values](#dataloader-values) |
| ``method `encode_cursor` has an incompatible type for trait`` | [Connections](#connections) |
| ``method `to_value` has an incompatible type for trait`` | [Types by hand](#types-by-hand) |
| ``the trait bound `Value: From<f64>` is not satisfied`` | [Errors in nullable fields](#errors-in-nullable-fields), [Values of a dynamic schema](#values-of-a-dynamic-schema) |
| ``missing field `code` in initializer`` | [Errors with a code](#errors-with-a-code) |
| ``attempted to take value of method `extensions` on type `ServerError` ``, or `locations`, `path`, `source`, and also on `Error` | [Errors with a code](#errors-with-a-code) |
| ``type annotations needed`` at `.layer(..)` | [What a real port ran into](#what-a-real-port-ran-into) |
| ``struct takes 0 generic arguments but 1 generic argument was supplied`` at `GraphQL` or `GraphQLSubscription` | [The options of requests](#the-options-of-requests) |
| ``unresolved imports `graphql_turbo_axum::GraphQLProtocol`, `graphql_turbo_axum::GraphQLWebSocket` ``, or `http::WebSocket` and `http::ClientMessage` | [One way to serve a WebSocket](#one-way-to-serve-a-websocket) |
| ``The guard of a whole type cannot use the argument `..` `` | [Guards](#guards) |
| ``no method named `with_data` found for struct `GraphQLSubscription` `` | [What a real port ran into](#what-a-real-port-ran-into) |
| `` `a-b` cannot be the name of .. `` | [The schema is checked](#the-schema-is-checked) |
| ``this function takes 2 arguments but 1 argument was supplied`` at `http::parse_query_string` | [Requests that cannot be read](#requests-that-cannot-be-read) |
| A field of `MultipartOptions` is private | [The options of requests](#the-options-of-requests) |
| A field of `registry::MetaField` or `MetaType` is private, is a method or is not there | [What a real port ran into](#what-a-real-port-ran-into) |
| ``implementation of `FnOnce` is not general enough`` in a resolver | [Streams of futures that borrow](query_and_mutation.md#streams-of-futures-that-borrow). async-graphql has the same limit |
| ``expected `DocumentCacheOptions`, found `NonZero<usize>` `` | [The document cache](#the-document-cache) |
| ``found struct `IndexMap<_, _, RandomState>` `` | [Maps](#maps) |
| ``expected `Value`, found a different `Value` ``, ``expected `Number`, found a different `Number` `` | [JSON types](#json-types) |

Two fields, arguments or items with the same name are an error now, also two arguments of a function with `#[Directive]` or `#[TypeDirective]`, and so is `flatten` on something that is not an object. Both compiled before, and left something out of the schema.

A struct with `SimpleObject` that is larger than 4 GB does not compile. Put what makes it that large in a `Box` or a `Vec`.

Where no macro sees both fields, `finish` returns `SchemaError::Duplicate`, which names the type and the field, such as `Film.title`. That is so for a field of a `SimpleObject` and one of its `ComplexObject`, for fields that `flatten` adds, for those of the members of a `MergedObject` or `MergedSubscription`, and for those added to a `Connection` or an `Edge`. If the one in the `ComplexObject` is to be used, put `#[graphql(skip)]` on the field of the struct.

## Building the schema

### `finish` returns a `Result`

`SchemaBuilder::finish` and `Schema::new` check the schema, and return a `SchemaError` that says what is wrong and where:

Before:

```rust,ignore
let schema = Schema::build(Query, EmptyMutation, EmptySubscription).finish();
```

Now:

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# struct Query;
# #[Object]
# impl Query { async fn value(&self) -> i32 { 1 } }
let schema = Schema::build(Query, EmptyMutation, EmptySubscription).finish()?;
# Ok::<_, SchemaError>(())
```

Return the error from the function that builds the schema, in place of an `expect`: the program that starts the server then says what is wrong with the schema and ends as it does for any other error.

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# struct Query;
# #[Object]
# impl Query { async fn value(&self) -> i32 { 1 } }
type AppSchema = Schema<Query, EmptyMutation, EmptySubscription>;

fn build() -> std::result::Result<AppSchema, SchemaError> {
    Schema::build(Query, EmptyMutation, EmptySubscription).finish()
}
# build().unwrap();
```

`Schema` does not implement `Default`. `dynamic::SchemaError` was a text and is an enum now, which is also `graphql_turbo::SchemaError`. [What `finish` refuses](#the-schema-is-checked) is below.

### `SchemaError` has variants

`dynamic::SchemaError` was a struct with a text. It is an enum with a variant for each cause, and the fields say where in the schema it is. It is `#[non_exhaustive]`, so a `match` needs a `_` arm.

Before:

```rust,ignore
match schema.finish() {
    Err(SchemaError(text)) if text.contains("not found") => eprintln!("A type is missing: {text}"),
    other => { other?; }
}
```

Now:

```rust
# extern crate graphql_turbo;
use graphql_turbo::dynamic::*;

let user = Field::new("user", TypeRef::named("User"), |_| FieldFuture::from_value(None));
let query = Object::new("Query").field(user);
let err = Schema::build("Query", None, None).register(query).finish().unwrap_err();
match &err {
    SchemaError::UnknownType { at, name } => {
        assert_eq!((at.as_str(), name.as_str()), ("Query.user", "User"));
    }
    _ => panic!("{err}"),
}
```

### The schema is checked

These are errors of `finish`:

- Two Rust types with one name in the schema (`DuplicateType`), such as two modules with a `User`, or a generic type without a name for each use. It was a panic, or the last one was used in a dynamic schema.
- A directive with the name of another one, such as `@deprecated` of the library (`Duplicate`). It replaced the other one. Give it another name.
- A query field `__schema` or `__type`, or a type with the name of one of introspection, such as `__Type` (`ReservedName`). Introspection replaced them. Give them another name.
- A scalar of your own with the name of another one in the schema, such as a `Long`, `DateTime`, `Duration`, `UUID`, `Bytes` or `JSON` beside the one of the library. The first of them was used for both. Use the one of the library, or give yours another name with `#[Scalar(name = "..")]`, which clients see. If yours is the same as the one of the library in all that clients can tell, `Schema::build_with_ignore_name_conflicts` takes the names that may be there twice. The type that the schema comes to first gives the description and the check for both.
- A default that is not of its type, or that does not fit into an `Int` (`InvalidDefault`). A number that the Rust type does not have, such as 300 for a `u8`, was replaced with the `Default` of the type, such as 0, without a word. `#[graphql(default)]` on a `Json<Value>` is one: it is `null`, which `JSON!` does not allow. Use `Option<Json<Value>>`.
- A required argument or input field that is deprecated.
- A deprecated field if the field of its interface is not deprecated.
- An object, an input object, an enum or a union with nothing in it.
- An object that does not have a field of its interface, or has it with another type or without an argument.
- A name that is not valid, or begins with `__`. If a macro sees the name, the compiler already reports it there. `finish` does it for a name from `name_type` and for a dynamic schema.
- An argument that a `validator` of a `#[TypeDirective]` refuses, where the directive is applied (`InvalidDirectiveArgument`). The validator was ignored.
- `limit_recursive_depth` above 32, or `limit_nested_selections` above 128 (`LimitTooLarge`). Any number was accepted for the first, and the second is new. Larger ones need the feature [`grow-stack`](limits.md#deeper-requests).
- A type of a dynamic schema with more than 65,535 fields (`TooManyFields`).

Build the schema in a test, so that this does not show at the start of the server:

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# struct Query;
# #[Object]
# impl Query { async fn version(&self) -> &str { "1.0" } }
#[test]
fn schema_is_valid() {
    if let Err(err) = Schema::build(Query, EmptyMutation, EmptySubscription).finish() {
        panic!("{err}");
    }
}
```

Dynamic schemas are also checked while they run: a value that is not of the scalar of its field is an error of the field, and `FieldValue::NULL` is null for an object or a list too. For an object without data, return `FieldValue::owned_any(())`.

Two types with one name, before:

```rust,ignore
mod billing {
    #[derive(SimpleObject)]
    pub struct User { pub iban: String }
}

mod forum {
    #[derive(SimpleObject)]
    pub struct User { pub nick: String }
}
```

Now give one of them a name of its own. Clients see it:

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
mod billing {
    # use graphql_turbo::SimpleObject;
    #[derive(SimpleObject)]
    #[graphql(name = "BillingUser")]
    pub struct User { pub iban: String }
}

mod forum {
    # use graphql_turbo::SimpleObject;
    #[derive(SimpleObject)]
    pub struct User { pub nick: String }
}
# struct Query;
# #[Object]
# impl Query {
#     async fn payer(&self) -> billing::User { billing::User { iban: String::new() } }
#     async fn author(&self) -> forum::User { forum::User { nick: String::new() } }
# }
# Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
```

### Directives of a dynamic schema

`finish` checks each use of a type-system directive against its definition: where it is, which arguments it has, and whether it may be there twice. A directive without a definition was only written to the SDL. It is `SchemaError::UnknownDirective` now, so add the definition with `type_directive`.

Before:

```rust,ignore
let speed = Field::new("speed", TypeRef::named(TypeRef::FLOAT), |_| FieldFuture::from_value(None))
    .directive(Directive::new("unit").argument("name", Value::from("m/s")));
let schema = Schema::build("Query", None, None)
    .register(Object::new("Query").field(speed))
    .finish()?;
```

Now:

```rust
# extern crate graphql_turbo;
# use graphql_turbo::{Value, dynamic::*};
let unit = DirectiveDefinition::new("unit")
    .argument(InputValue::new("name", TypeRef::named_nn(TypeRef::STRING)))
    .location(DirectiveLocation::FIELD_DEFINITION);
let speed = Field::new("speed", TypeRef::named(TypeRef::FLOAT), |_| FieldFuture::from_value(None))
    .directive(Directive::new("unit").argument("name", Value::from("m/s")));
let schema = Schema::build("Query", None, None)
    .register(Object::new("Query").field(speed))
    .type_directive(unit)
    .finish()?;
# Ok::<_, SchemaError>(())
```

With `enable_federation`, or an entity, the directives that the SDL for federation imports need no definition. A directive of your own cannot be named `deprecated`, `specifiedBy` or `oneOf` (`SchemaError::BuiltinDirective`): use `deprecation`, `specified_by_url` and `oneof`.

### Values of a dynamic schema

`FieldValue::NULL` is null for an object and a list too. It was an object whose fields were resolved. For an object without data, return `FieldValue::owned_any(())`. A value for an `Int`, `Float`, `String`, `Boolean` or `ID` has to be one, and a float is given with `try_from`, as it may be no number.

Before:

```rust,ignore
let status = Object::new("Status")
    .field(Field::new("load", TypeRef::named_nn(TypeRef::FLOAT), |_| {
        FieldFuture::from_value(Some(Value::from(0.5)))
    }));
let query = Object::new("Query")
    .field(Field::new("status", TypeRef::named_nn("Status"), |_| {
        FieldFuture::new(async { Ok(Some(FieldValue::NULL)) })
    }));
```

Now:

```rust
# extern crate graphql_turbo;
# extern crate tokio;
# use graphql_turbo::{Value, dynamic::*, value};
# #[tokio::main(flavor = "current_thread")]
# async fn main() {
let status = Object::new("Status")
    .field(Field::new("load", TypeRef::named_nn(TypeRef::FLOAT), |_| {
        FieldFuture::new(async { Ok(Some(Value::try_from(0.5)?)) })
    }));
let query = Object::new("Query")
    .field(Field::new("status", TypeRef::named_nn("Status"), |_| {
        FieldFuture::new(async { Ok(Some(FieldValue::owned_any(()))) })
    }));
# let schema = Schema::build("Query", None, None).register(status).register(query).finish().unwrap();
# let response = schema.execute("{ status { load } }").await.into_result().unwrap();
# assert_eq!(response.data, value!({ "status": { "load": 0.5 } }));
# }
```

The `data` of a response is JSON text, a `Value::Rendered`, and so is that of each event of a subscription. It was a tree. Call `into_tree()` before you match on `Value::Object`:

Before:

```rust,ignore
let Value::Object(data) = response.data else { panic!() };
```

Now:

```rust
# extern crate graphql_turbo;
# extern crate tokio;
use graphql_turbo::{Value, dynamic::*};

# #[tokio::main(flavor = "current_thread")]
# async fn main() {
let version = Field::new("version", TypeRef::named_nn(TypeRef::STRING), |_| {
    FieldFuture::from_value(Some(Value::from("1.0")))
});
let schema = Schema::build("Query", None, None)
    .register(Object::new("Query").field(version))
    .finish()
    .unwrap();
let response = schema.execute("{ version }").await;
let Ok(Value::Object(data)) = response.data.into_tree() else { panic!() };
assert_eq!(data["version"], Value::from("1.0"));
# }
```

With `SchemaBuilder::disable_introspection`, `__schema` and `__type` are [errors of these fields](#codes), and the other fields are answered. The whole request was refused. `Schema::registry` has the types of introspection then too, so leave out names that start with `__` where you go through its types.

With `ValidationMode::Fast`, a field that its object does not have is `null`. It was left out of the response.

The fields of every object run at the same time, as in a static schema. Only those of the query root did. Fields that count on each other's effects have to be one field.

A `Scalar::validator` returns the reason in place of a `bool`:

Before:

```rust,ignore
let even = Scalar::new("Even").validator(|value| {
    matches!(value, Value::Number(number) if number.as_i64().is_some_and(|n| n % 2 == 0))
});
```

Now:

```rust
# extern crate graphql_turbo;
# use graphql_turbo::{Value, dynamic::Scalar};
let even = Scalar::new("Even").validator(|value| match value {
    Value::Number(number) if number.as_i64().is_some_and(|n| n % 2 == 0) => Ok(()),
    _ => Err("only even numbers"),
});
```

`ObjectAccessor::to_index_map` takes the place of `as_index_map` and returns a `Cow`: the arguments of a field are copied into a map for it. `get`, `iter`, `keys` and `values` read them without a copy.

### The document cache

`SchemaBuilder::document_cache` takes `DocumentCacheOptions` in place of a number:

Before:

```rust,ignore
let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
    .document_cache(NonZeroUsize::new(500).unwrap())
    .finish();
```

Now:

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# struct Query;
# #[Object]
# impl Query { async fn value(&self) -> i32 { 1 } }
let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
    .document_cache(DocumentCacheOptions { entries: 500, ..Default::default() })
    .finish()?;
# Ok::<_, SchemaError>(())
```

The other limits are `bytes` (32 MiB), `query_bytes` (128 KiB, longer documents are not kept) and `time_to_live` (none).

### SDL and introspection

An exported schema file changes once. The types and fields are the same, but:

- The definitions of `@skip`, `@include`, `@deprecated`, `@specifiedBy` and `@oneOf` are left out, as `printSchema` of graphql-js does. A comparison with the last file by graphql-js 17 may report once that `@deprecated(reason:)` changed from `String` to `String!`, which is its type in graphql-js 17 and here. A tool that does not know them needs `SDLExportOptions::include_builtin_directives`.
- There is no `schema` block if the root types are `Query`, `Mutation` and `Subscription` and the schema has no description.
- `@specifiedBy` is written for each scalar that has a URL.
- Descriptions that a block string cannot hold are strings with escapes.
- The default of a `Json` is the value it is, `{a: 1}`. It was a string with JSON in it, `"{\"a\":1}"`.

In introspection, `deprecationReason` is `No longer supported` where no reason is given, `possibleTypes` has objects only, those of an interface in the order of their names, and `Int`, `Float` and `ID` are only there if the schema uses them. A field, an argument or an input field whose type is hidden with `visible` is not there either; it named the hidden type. With `introspection_only`, nothing of your application runs: a dynamic schema still called its entity resolver.

In a federated graph, `_entities` answers for each representation on its own: one that is not found, or fails, is `null`, and the others are there. All of them were lost before.

Before:

```rust,ignore
let sdl = schema.sdl_with_options(SDLExportOptions::new().include_specified_by());
```

Now:

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# struct Query;
# #[Object]
# impl Query { async fn day(&self) -> Option<Date> { None } }
# let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
let sdl = schema.sdl();
assert!(sdl.contains("scalar Date @specifiedBy(url:"));
assert!(!sdl.contains("directive @skip"));

// For a tool that does not know `@skip` and the others.
let sdl = schema.sdl_with_options(SDLExportOptions::new().include_builtin_directives());
assert!(sdl.contains("directive @skip"));
```

## Scalars

### Scalars of your own

`ScalarType::check` takes the place of `is_valid`. It says why a value is refused, before anything of the request is executed. It calls `parse` unless you write it, so most scalars only lose their `is_valid`:

Before:

```rust,ignore
#[Scalar]
impl ScalarType for Even {
    fn parse(value: Value) -> InputValueResult<Self> { /* .. */ }

    fn is_valid(value: &Value) -> bool { matches!(value, Value::Number(_)) }

    fn to_value(&self) -> Value { Value::from(self.0) }
}
```

Now:

```rust
# extern crate graphql_turbo;
# extern crate tokio;
# use graphql_turbo::*;
struct Even(i32);

#[Scalar]
impl ScalarType for Even {
    fn parse(value: Value) -> InputValueResult<Self> {
        match &value {
            Value::Number(number) => match number.as_i64().and_then(|n| i32::try_from(n).ok()) {
                Some(n) if n % 2 == 0 => Ok(Even(n)),
                _ => Err("only even numbers".into()),
            },
            _ => Err(InputValueError::expected_type(value)),
        }
    }

    // Only for a scalar that is slow to parse.
    fn check(value: &Value) -> Result<(), InputValueError<Self>> {
        match value {
            Value::Number(number) if number.as_i64().is_some_and(|n| n % 2 == 0) => Ok(()),
            _ => Err("only even numbers".into()),
        }
    }

    fn to_value(&self) -> Value { Value::from(self.0) }
}
# struct Query;
# #[Object]
# impl Query { async fn half(&self, of: Even) -> i32 { of.0 / 2 } }
# #[tokio::main(flavor = "current_thread")]
# async fn main() {
# let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
// The request is refused. It was an error of the field, after others had run.
let response = schema.execute("{ half(of: 3) }").await;
assert!(response.is_request_error());
assert_eq!(response.errors[0].code, Some(ErrorCode::BadUserInput));
# }
```

### `Int` has 32 bits

Every integer type of Rust is an `Int` in the schema, and an `Int` has 32 bits in GraphQL. async-graphql sent and accepted 64 bits for an `i64` or a `u64`. By default this library does not:

- A number in a response that does not fit is an error at its field.
- A number in a document, in the variables or in a default that does not fit is refused.

This concerns `i64`, `u64`, `isize`, `usize`, `u32` and their `NonZero` types. Look for ids, sizes in bytes, counters and times in milliseconds, which may pass 2,147,483,647 only in production.

There are two ways to go on. The first one is the scalar `Long`, which has 64 bits:

```rust
# extern crate graphql_turbo;
use graphql_turbo::*;

struct Query;

#[Object]
impl Query {
    /// The free space of the disk, in bytes.
    async fn free_space(&self, at_least: Long) -> Long {
        Long(at_least.0.max(3_000_000_000))
    }
}

# #[allow(unused)]
let schema = Schema::build(Query, EmptyMutation, EmptySubscription).finish().unwrap();
```

The type of the field changes from `Int` to `Long` in the schema. Clients declare their variables as `$atLeast: Long!`, and clients with generated types map `Long` to a type of 64 bits. For a `u64`, define [a scalar of your own](custom_scalars.md#integers-that-need-more-than-32-bits).

If you have a `Long` of your own, remove it, or import it by its name.

The second one keeps the schema as it is, and sets the width of `Int` for all of it:

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# struct Query;
# #[Object]
# impl Query { async fn free_space(&self) -> i64 { 3_000_000_000 } }
let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
    .int_width(IntWidth::Bits64)
    .finish()
    .unwrap();
```

An `Int` is then any number that its Rust type holds, in responses and in requests, as it was before. Dynamic schemas have the same setting. `IntWidth::Bits32` is the default.

Clients cannot see the setting, as the type is still called `Int` in introspection and in the SDL. A client with generated types stores it in 32 bits, and fails on a larger number or cuts it off. So use it where all clients are your own and expect such numbers, or for the time until they know `Long`. A scalar such as `Long` has all numbers of its Rust type with both settings.

JavaScript holds integers exactly only up to 9,007,199,254,740,991, whatever the type is called.

### Dates have one format

The `DateTime` of `chrono`, `time` and `jiff` is one scalar, which the library has [without any of them](custom_scalars.md#dates-and-times). An argument is a date and time in the format of RFC 3339, with a `T` or a `t` in the middle and an offset. These were accepted by some of the crates and are refused now:

- A space in place of the `T`: `2024-02-29 12:30:00Z`.
- A leap second: `2016-12-31T23:59:60Z`.
- A time zone in brackets: `2024-02-29T12:30:00+01:00[Europe/Vienna]`. `jiff::ZonedDateTime` still takes one.
- More than nine digits after the point, and a year that has not four digits.

A response has one text for an instant, whichever crate the type is of. The digits after the point are in groups of three, an offset of zero is `Z` where `chrono` wrote `+00:00`, and `time::OffsetDateTime` keeps its offset where it was converted to UTC. They are the same instants, and a reader of RFC 3339 takes both. Check how your clients read them: `datetime.fromisoformat` of Python before 3.11 does not read `Z`, and `Instant.parse` of Java before 12 does not read `+00:00`. A date that the scalar has no text for is an error at its field: one in a year before 0 or after 9999, and a leap second. In the SDL, `@specifiedBy` and the description of the scalar are others.

A date and a time on their own have one name and one format each, too. For clients that name them in their variables, that is a change:

| Rust type | Was | Is |
| --- | --- | --- |
| `chrono::NaiveDate` | `NaiveDate` | `Date` |
| `chrono::NaiveTime` | `NaiveTime` | `LocalTime` |
| `chrono::NaiveDateTime` | `NaiveDateTime` | `LocalDateTime` |
| `jiff::civil::Time` | `Time` | `LocalTime` |
| `jiff::Span` | `Duration` | `Span` |

An argument of `Date` has a year of four digits, a month and a day of two. One of `LocalTime` has seconds, at most nine digits after the point, and no leap second. One of `LocalDateTime` is the two with a `T` between them. `time::PrimitiveDateTime` had that name before. Its argument needs no digit after the point any more, and a response has none if they are zero, where it had `.0`.

The types of `jiff` are those of its version 1, where `Zoned` is `ZonedDateTime`, and those of `time` need its version 0.3.55 or later.

A `bytes::Bytes` is base64 text, and no longer a list of numbers. An argument of it can be sent now.

A `chrono::Duration` is written with days, hours and minutes: `PT1H30M` and not `PT5400S`. Years and months in an argument are refused, and a negative one in a response is an error at its field.

A `jiff::Span` keeps its years and months, under the name `Span`. An argument is ISO 8601, such as `P1Y2M`, and no longer text such as `1 year 2 months`. If your spans have no years, months or negative values, return `jiff::SignedDuration`, which is a `Duration`.

`use graphql_turbo::*` now has a `DateTime`, a `Date`, a `LocalTime`, a `Duration`, a `Uuid`, a `Long` and a `Bytes`. One that is imported by its name, as in `use chrono::DateTime`, takes its place. Two glob imports do not decide which is meant, and the compiler says so.

Without a crate for dates, before and now:

```rust,ignore
// features = ["chrono"]
async fn created_at(&self) -> chrono::DateTime<chrono::Utc> { self.created_at }
```

```rust
# extern crate graphql_turbo;
# use std::time::SystemTime;
# use graphql_turbo::*;
# struct Post { created_at: SystemTime }
# #[Object]
# impl Post {
// No feature.
async fn created_at(&self) -> Result<DateTime> { Ok(DateTime::try_from(self.created_at)?) }
# }
```

With `chrono`, the types stay and the names in the documents of clients change, `$day: NaiveDate!` to `$day: Date!`:

```rust
# extern crate graphql_turbo;
# extern crate tokio;
# extern crate chrono;
# use graphql_turbo::*;
// Named imports, as both libraries have a `DateTime`.
use chrono::{DateTime, NaiveDate, Utc};

# struct Query;
#[Object]
impl Query {
    async fn next(&self, day: NaiveDate) -> Option<NaiveDate> { day.succ_opt() }

    async fn at(&self, at: DateTime<Utc>) -> DateTime<Utc> { at }
}
# #[tokio::main(flavor = "current_thread")]
# async fn main() {
# let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
let next = |document: &str| {
    schema.execute(Request::new(document).variables(Variables::from_value(value!({ "day": "2024-02-28" }))))
};
let response = next("query ($day: Date!) { next(day: $day) }").await.into_result().unwrap();
assert_eq!(response.data, value!({ "next": "2024-02-29" }));
assert!(next("query ($day: NaiveDate!) { next(day: $day) }").await.is_err());

let at = |text: &str| schema.execute(format!("{{ at(at: \"{text}\") }}"));
assert!(at("2024-02-29T12:30:00Z").await.is_ok());
assert!(at("2024-02-29 12:30:00Z").await.is_err());
# }
```

### Moving from `chrono`

`chrono` and `chrono-tz` are no longer maintained. Their features stay, and new types are added for `time` and `jiff` only. To move, turn on `time` or `jiff` and change the types in Rust. The names in the schema and the text in responses stay, and as the types are one scalar, a schema can have both while you change one field after the other. [Dates and times of other crates](scalars.md#dates-and-times-of-other-crates) has the type for each, and what a crate cannot hold.

```rust
# extern crate graphql_turbo;
# extern crate jiff;
# extern crate tokio;
# use graphql_turbo::*;
# struct Query;
#[Object]
impl Query {
    // It was `at: chrono::DateTime<Utc>` and `day: chrono::NaiveDate`.
    async fn day(&self, at: jiff::Timestamp) -> jiff::civil::Date {
        at.to_zoned_datetime(jiff::tz::TimeZone::UTC).date()
    }
}
# #[tokio::main(flavor = "current_thread")]
# async fn main() {
# let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
let response = schema.execute(r#"{ day(at: "2024-02-29T23:30:00-05:00") }"#).await;
assert_eq!(response.into_result().unwrap().data, value!({ "day": "2024-03-01" }));
# }
```

- `DateTime<FixedOffset>` and `DateTime<Local>` keep an offset. `time::OffsetDateTime` does too, and a `jiff::Timestamp` is written in UTC.
- A cursor of `chrono::DateTime<Utc>` is read by the types of `time` and `jiff`, so clients can go on from one that they have.
- For `jiff::tz::TimeZone`, depend on `jiff` with its default features, which have the names of the time zones.

### Other scalars with one format

| Rust type | Before | Now |
| --- | --- | --- |
| `uuid::Uuid` | Text in braces, after `urn:uuid:` or without hyphens was read too | 36 characters with hyphens |
| `bytes::Bytes` | A list of numbers | Base64 text, as the scalar `Bytes` |
| `chrono::Duration` | `P1Y` was 365 days, and a negative one was written | Days, hours, minutes and seconds only, and not negative |
| `jiff::Span` | `Duration`, also as `1 year 2 months` | `Span`, in ISO 8601 only |
| `f32`, `f64` | `null` for a number that is infinite or none | An error at the field |

```rust
# extern crate graphql_turbo;
# extern crate tokio;
# use graphql_turbo::*;
# struct Query;
#[Object]
impl Query {
    async fn id(&self, id: Uuid) -> Uuid { id }
    async fn wait(&self, time: Duration) -> Duration { time }
    async fn icon(&self) -> Bytes { Bytes(vec![1, 2]) }
}
# #[tokio::main(flavor = "current_thread")]
# async fn main() {
# let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
let data = schema.execute("{ icon }").await.into_result().unwrap().data;
// It was `[1, 2]` for a `bytes::Bytes`.
assert_eq!(data, value!({ "icon": "AQI=" }));

assert!(schema.execute(r#"{ id(id: "936da01f-9abd-4d9d-80c7-02af85c822a8") }"#).await.is_ok());
assert!(schema.execute(r#"{ id(id: "936da01f9abd4d9d80c702af85c822a8") }"#).await.is_err());
assert!(schema.execute(r#"{ wait(time: "PT5400S") }"#).await.is_ok());
assert!(schema.execute(r#"{ wait(time: "P1Y") }"#).await.is_err());
# }
```

### Defaults

`finish` checks each default against its type. That of a `Json` is the value it is, and `null` is no value of `JSON!`:

Before:

```rust,ignore
#[derive(InputObject)]
struct Filter {
    #[graphql(default)]
    extra: Json<Value>,
}
```

Now:

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
#[derive(InputObject)]
struct Filter {
    extra: Option<Json<Value>>,
    // `{a: 1}` in the SDL. It was the string `"{\"a\":1}"`.
    #[graphql(default_with = "Json(value!({ \"a\": 1 }))")]
    settings: Json<Value>,
}
# struct Query;
# #[Object]
# impl Query { async fn find(&self, filter: Filter) -> bool { true } }
# let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
# assert!(schema.sdl().contains("settings: JSON! = {a: 1}"), "{}", schema.sdl());
```

### Scalars and IDs

`ID` is made from strings, characters, integers and UUIDs, and no longer from everything that implements `Display`: write `ID(value.to_string())` for another type.

An integer literal in `#[graphql(default = ..)]` has to fit the type of its argument.

Before:

```rust,ignore
let id = ID::from(address);
```

Now:

```rust
# extern crate graphql_turbo;
# use std::net::Ipv4Addr;
# use graphql_turbo::ID;
# let address = Ipv4Addr::LOCALHOST;
let id = ID(address.to_string());
assert_eq!(id, "127.0.0.1");
assert_eq!(ID::from(5), "5");
```

## Errors

### Errors with a code

`Error` and `ServerError` have the field `code`, an `Option<ErrorCode>`. Use the constructors.

Before:

```rust,ignore
let err = Error {
    message: "The name is taken.".to_string(),
    source: None,
    extensions: Some(values),
};
let code = err.extensions.as_ref().and_then(|it| it.get("code"));
```

Now:

```rust
# extern crate graphql_turbo;
use graphql_turbo::{Error, ErrorCode};

// A message only, as before.
let err = Error::new("The name is taken.");
assert_eq!(err.code, None);

// With one of the codes of the library.
let err = Error::coded(ErrorCode::BadUserInput, "The name is taken.");
assert_eq!(err.code, Some(ErrorCode::BadUserInput));
```

Codes of your own in `extensions.code` stay as they are. `ErrorCode` is `#[non_exhaustive]`, so a `match` needs a `_` arm.

`message` and `code` are the only fields left of the two errors, which are 40 bytes now. The other fields became methods, so an error cannot be written as a literal:

| Before | Now |
|---|---|
| `err.locations`, `err.path` | `err.locations()`, `err.path()`: slices |
| `err.extensions.as_ref().and_then(\|it\| it.get("a"))` | `err.extensions().get("a")`: no `Option`, but empty if there are none |
| `err.extensions = Some(values)` | `err.with_extensions(values)`, or `err.extensions_mut()` to change them |
| `err.source` of an `Error` | `err.source::<T>()`, and `err.with_source(value)` to set it |
| `ServerError { path, ..err }` | `err.with_path(path)`, and also `with_locations` |
| `err.extensions` read for its `code` | `err.sent_code()`: your code or the one of the library |
| `ServerError::new(err.message, None)` with the other fields of an `Error` | `err.into_server_error_without_position()` |

```rust
# extern crate graphql_turbo;
use graphql_turbo::{Error, ErrorCode, ErrorExtensionValues, PathSegment, Pos};

// Takes the place of a literal.
let err = Error::new("The name is taken.")
    .with_code(ErrorCode::BadUserInput)
    .with_source(std::fmt::Error)
    .with_extensions(ErrorExtensionValues::from_iter([("field", "name")]));
assert!(err.source::<std::fmt::Error>().is_some());

// The same methods are on `ServerError`, and those for the place of the error.
let mut err = err
    .into_server_error(Pos { line: 1, column: 3 })
    .with_path(vec![PathSegment::Field("rename".to_string())]);
err.extensions_mut().set("retry", false);
assert_eq!(err.locations(), [Pos { line: 1, column: 3 }]);
assert_eq!(err.path().len(), 1);
assert!(err.extensions().get("field").is_some());
```

The field `code` has only codes of the library, and `extensions()` only what was set there. `sent_code()` is the one way to read the code that the client gets, and `sent_extensions()` has everything that is sent. A server that passes errors on in a format of its own needs one of these, or it loses the codes of the library:

```rust
# extern crate graphql_turbo;
use graphql_turbo::{Error, ErrorCode, ErrorExtensionValues, Value};

let err = Error::coded(ErrorCode::BadUserInput, "The name is taken.")
    .into_server_error_without_position();
assert!(err.extensions().is_empty());
assert_eq!(err.sent_code(), Some("BAD_USER_INPUT"));
let sent: ErrorExtensionValues = err.sent_extensions();
assert_eq!(sent.get("code"), Some(&Value::from("BAD_USER_INPUT")));
```

A `Response` cannot be written as a literal either: `Response::new`, `Response::from_errors` and `Response::default` make one.

### The text of an error

`Error` does not implement `Display`, as everything that does becomes an `Error` with `?`. Its text is `err.message`. All other errors of the library implement `Display` and `std::error::Error`, except `InputValueError`, for the same reason, and [`LoadError`](#dataloader).

### Codes

Each error that the library makes has a code in `extensions.code`, such as `GRAPHQL_PARSE_FAILED`, `GRAPHQL_VALIDATION_FAILED`, `BAD_USER_INPUT` or `QUERY_TOO_DEEP`. Many messages have other words than before, and values from the request are cut off in them. Match the code and not the message. `ErrorCode` lists all of them. An error of your resolvers keeps the code you gave it, and gets none if it has none.

An error of a validator such as `maximum` has [a code of its own](input_value_validators.md#what-a-client-gets), `VALUE_TOO_LARGE`, with the limit and the value in its extensions. A pattern of `regex` that is not valid, which refused every value, is an error of `finish`.

Fields that ask for the schema are an error with the code `INTROSPECTION_DISABLED` where introspection is turned off. They were `null`, and a dynamic schema refused the whole request.

Before:

```rust,ignore
if response.errors[0].message.contains("greater than") { /* .. */ }
```

Now:

```rust
# extern crate graphql_turbo;
# extern crate tokio;
# use graphql_turbo::*;
# struct Query;
#[Object]
impl Query {
    async fn page(&self, #[graphql(validator(maximum = 100))] size: i32) -> i32 { size }
}
# #[tokio::main(flavor = "current_thread")]
# async fn main() {
# let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
let response = schema.execute("{ page(size: 500) }").await;
let err = &response.errors[0];
assert_eq!(err.code, Some(ErrorCode::ValueTooLarge));
assert_eq!(err.extensions().get("limit"), Some(&Value::from(100)));
assert_eq!(err.extensions().get("actual"), Some(&Value::from(500)));

let response = schema.execute("{ pages }").await;
assert_eq!(response.errors[0].sent_code(), Some("GRAPHQL_VALIDATION_FAILED"));
# }
```

### DataLoader

The errors of `load_one`, `load_many` and `load_each` are in a `LoadError`, as a load can also end without an answer of the loader. `?` in a resolver works as before. Code that names the type or matches on it changes:

Before:

```rust,ignore
match loader.load_one(id).await {
    Ok(name) => Ok(name),
    Err(MyError::Offline) => Ok(None),
    Err(err) => Err(err.into()),
}
```

Now:

```rust
# extern crate graphql_turbo;
# use std::fmt;
# use graphql_turbo::{Result, dataloader::{DataLoader, Loader}};
# #[derive(Debug, Clone)]
# enum MyError { Offline, Broken }
# impl fmt::Display for MyError {
#     fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str("no users") }
# }
# struct UserLoader;
# impl Loader<u64> for UserLoader {
#     type Value = String;
#     type Error = MyError;
#     async fn load(&self, ids: &[u64]) -> Result<Vec<Option<String>>, MyError> { Ok(vec![None; ids.len()]) }
# }
use graphql_turbo::dataloader::LoadError;

async fn name(loader: &DataLoader<UserLoader>, id: u64) -> Result<Option<String>> {
    match loader.load_one(id).await {
        Ok(name) => Ok(name),
        Err(LoadError::Loader(MyError::Offline)) => Ok(None),
        Err(err) => Err(err.into()),
    }
}
```

`LoadError` has no text of its own, so it implements neither `Display` nor `std::error::Error`. A place that writes the error or puts it into a `Box<dyn std::error::Error>` has to match first:

Before:

```rust,ignore
if let Err(err) = loader.load_one(id).await {
    eprintln!("{err}");
}
```

Now:

```rust
# extern crate graphql_turbo;
use graphql_turbo::dataloader::LoadError;

fn text(err: LoadError<std::io::Error>) -> String {
    match err {
        LoadError::Loader(err) => err.to_string(),
        LoadError::NotLoaded => "The load ended without a result".to_string(),
    }
}
```

A function that returns what `load_one` returns needs `Ok` and `?`. The two error types are not the same any more, also where the loader has `graphql_turbo::Error`, and only `?` converts:

Before:

```rust,ignore
async fn user(loader: &DataLoader<UserLoader>, id: u64) -> Result<Option<String>> {
    loader.load_one(id).await
}
```

Now:

```rust
# extern crate graphql_turbo;
# use graphql_turbo::{Error, Result, dataloader::{DataLoader, Loader}};
# struct UserLoader;
# impl Loader<u64> for UserLoader {
#     type Value = String;
#     type Error = Error;
#     async fn load(&self, ids: &[u64]) -> Result<Vec<Option<String>>> { Ok(vec![None; ids.len()]) }
# }
async fn user(loader: &DataLoader<UserLoader>, id: u64) -> Result<Option<String>> {
    Ok(loader.load_one(id).await?)
}
```

From 7.x, `DataLoader::new` also takes a timer, and a spawner in place of a function. Both for tokio come with the feature `tokio`:

```rust
# extern crate graphql_turbo;
# extern crate tokio;
# use std::convert::Infallible;
# use graphql_turbo::dataloader::*;
# struct UserLoader;
# impl Loader<u64> for UserLoader {
#     type Value = String;
#     type Error = Infallible;
#     async fn load(&self, ids: &[u64]) -> Result<Vec<Option<String>>, Infallible> { Ok(vec![None; ids.len()]) }
# }
# #[tokio::main(flavor = "current_thread")]
# async fn main() {
use graphql_turbo::runtime::{TokioSpawner, TokioTimer};

// Before: DataLoader::new(UserLoader, tokio::spawn)
let loader = DataLoader::new(UserLoader, TokioSpawner::current(), TokioTimer::default());
# assert_eq!(loader.load_one(1).await, Ok(None));
# }
```

### DataLoader cache

A `HashMapCache` holds at most 10,000 entries for each type of keys, and then forgets those that nobody asked for in a while. It had no limit. A loader that has to keep more says how many:

Before:

```rust,ignore
let cache = HashMapCache::default();
```

Now:

```rust
# extern crate graphql_turbo;
# use graphql_turbo::dataloader::*;
let cache = HashMapCache::default().max_entries(1_000_000);
```

### DataLoader values

`Loader::load` returns one value for each key, in the order of the keys, and `None` for a key that has none. It returned a map. The library takes each value from its place and searches for none.

A loader that makes a value of each key returns them as they come. One that asks a database or another service gets the rows in an order of their own, and gives them to `in_order` with their keys:

Before:

```rust,ignore
impl Loader<u64> for UserLoader {
    type Value = User;
    type Error = StoreError;

    async fn load(&self, ids: &[u64]) -> Result<HashMap<u64, User>, StoreError> {
        // SELECT id, name FROM users WHERE id = ANY ($1)
        let users = self.store.users(ids).await?;
        Ok(users.into_iter().map(|user| (user.id, user)).collect())
    }
}
```

Now:

```rust
# extern crate graphql_turbo;
# extern crate tokio;
# use graphql_turbo::{dataloader::{DataLoader, Loader}, runtime::{TokioSpawner, TokioTimer}};
# #[derive(Clone, Debug, PartialEq)]
# struct User { id: u64 }
# #[derive(Clone, Debug, PartialEq)]
# struct StoreError;
# struct Store;
# impl Store {
#     async fn users(&self, ids: &[u64]) -> Result<Vec<User>, StoreError> {
#         Ok(ids.iter().rev().filter(|id| **id != 7).map(|id| User { id: *id }).collect())
#     }
# }
# struct UserLoader { store: Store }
use graphql_turbo::dataloader::in_order;

impl Loader<u64> for UserLoader {
    type Value = User;
    type Error = StoreError;

    async fn load(&self, ids: &[u64]) -> Result<Vec<Option<User>>, StoreError> {
        // SELECT id, name FROM users WHERE id = ANY ($1)
        let users = self.store.users(ids).await?;
        Ok(in_order(ids, users.into_iter().map(|user| (user.id, user))))
    }
}
# #[tokio::main(flavor = "current_thread")]
# async fn main() {
# let loader = DataLoader::new(UserLoader { store: Store }, TokioSpawner::current(), TokioTimer::default());
# let users = loader.load_each([3, 7, 1].map(Some)).await;
# assert_eq!(users, Ok(vec![Some(User { id: 3 }), None, Some(User { id: 1 })]));
# }
```

A loader that already has a map passes that: `in_order(keys, map)`. If `load` returns more or fewer values than there are keys, all who wait for it get `LoadError::NotLoaded`, and with the feature `tracing` the log says which loader it was.

A body that makes a map, and leaves with `?` or `return` in several places, can stay as it is in a block of its own. In a macro that writes many loaders this is one change for all of them:

Before:

```rust,ignore
async fn load(&self, ids: &[u64]) -> Result<HashMap<u64, User>, StoreError> {
    let mut users = HashMap::new();
    for page in ids.chunks(1000) {
        users.extend(self.store.users(page).await?);
    }
    Ok(users)
}
```

Now:

```rust
# extern crate graphql_turbo;
# extern crate tokio;
# use std::collections::HashMap;
# use graphql_turbo::{dataloader::{DataLoader, Loader, in_order}, runtime::{TokioSpawner, TokioTimer}};
# #[derive(Clone, Debug, PartialEq)]
# struct User { id: u64 }
# #[derive(Clone, Debug, PartialEq)]
# struct StoreError;
# struct Store;
# impl Store {
#     async fn users(&self, ids: &[u64]) -> Result<Vec<(u64, User)>, StoreError> {
#         Ok(ids.iter().rev().filter(|id| **id != 7).map(|id| (*id, User { id: *id })).collect())
#     }
# }
# struct UserLoader { store: Store }
# impl Loader<u64> for UserLoader {
#     type Value = User;
#     type Error = StoreError;
async fn load(&self, ids: &[u64]) -> Result<Vec<Option<User>>, StoreError> {
    let users: Result<HashMap<u64, User>, StoreError> = async {
        let mut users = HashMap::new();
        for page in ids.chunks(1000) {
            users.extend(self.store.users(page).await?);
        }
        Ok(users)
    }
    .await;
    Ok(in_order(ids, users?))
}
# }
# #[tokio::main(flavor = "current_thread")]
# async fn main() {
# let loader = DataLoader::new(UserLoader { store: Store }, TokioSpawner::current(), TokioTimer::default());
# let users = loader.load_each([3, 7, 1].map(Some)).await;
# assert_eq!(users, Ok(vec![Some(User { id: 3 }), None, Some(User { id: 1 })]));
# }
```

`load_many` and `get_cached_values` return a `graphql_turbo::hash::HashMap`, which is the map of the standard library with the hash function of this library. Code that names the type changes, and code that has to have the one of the standard library collects it again. `load_each` returns the values in the order of the keys, without a map:

Before:

```rust,ignore
let users: std::collections::HashMap<u64, User> = loader.load_many(ids).await?;
```

Now:

```rust
# extern crate graphql_turbo;
# use std::convert::Infallible;
# use graphql_turbo::dataloader::{DataLoader, LoadError, Loader};
# #[derive(Clone)]
# struct User;
# struct UserLoader;
# impl Loader<u64> for UserLoader {
#     type Value = User;
#     type Error = Infallible;
#     async fn load(&self, ids: &[u64]) -> Result<Vec<Option<User>>, Infallible> { Ok(vec![None; ids.len()]) }
# }
# async fn load(loader: &DataLoader<UserLoader>, ids: Vec<u64>) -> Result<(), LoadError<Infallible>> {
let users: graphql_turbo::hash::HashMap<u64, User> = loader.load_many(ids).await?;
# Ok(())
# }
```

### DataLoader delay

In a request, a loader no longer waits for a millisecond. It loads once the resolvers of all fields that are there have asked, so a query of three levels takes three milliseconds less. A resolver that waits for something else before it loads is now in a later batch, also if that takes less than a millisecond, and requests that happen to run at the same time have batches of their own. A resolver must not block its thread until the loader answers, as with a `block_on` in it. The poll of the request then never ends, and nothing is loaded. With a delay and a runtime of several threads it still works. If that makes more batches than before, set the delay that was the default:

Before:

```rust,ignore
let loader = DataLoader::new(UserLoader, tokio::spawn);
```

Now:

```rust
# extern crate graphql_turbo;
# extern crate tokio;
# use std::convert::Infallible;
# use graphql_turbo::{dataloader::*, runtime::{TokioSpawner, TokioTimer}};
# struct UserLoader;
# impl Loader<u64> for UserLoader {
#     type Value = String;
#     type Error = Infallible;
#     async fn load(&self, ids: &[u64]) -> Result<Vec<Option<String>>, Infallible> { Ok(vec![None; ids.len()]) }
# }
# #[tokio::main(flavor = "current_thread")]
# async fn main() {
use std::time::Duration;

let loader = DataLoader::new(UserLoader, TokioSpawner::current(), TokioTimer::default())
    .delay(Duration::from_millis(1));
# assert_eq!(loader.load_one(1).await, Ok(None));
# }
```

Outside of a request, as in a task of its own, the default is still a millisecond.

A loader that already calls `.delay(Duration::from_millis(1))`, which was the default, still waits that long for every batch. Remove the call to load without a wait.

### DataLoader keys

`Loader::load` gets each key once, in the order in which they were asked for. The order was random. A loader that panics gives `LoadError::NotLoaded` to all who wait for it, and the panic does not go on into the resolvers.

A `load` that sorted its keys, or returned rows in the order it expected them in, needs nothing for it:

Before:

```rust,ignore
async fn load(&self, keys: &[u64]) -> Result<HashMap<u64, String>, Infallible> {
    let mut keys = keys.to_vec();
    keys.sort_unstable();
    /* .. */
}
```

Now:

```rust
# extern crate graphql_turbo;
# extern crate tokio;
# use std::{convert::Infallible, sync::{Arc, Mutex}};
# use graphql_turbo::{dataloader::*, runtime::{TokioSpawner, TokioTimer}};
# #[derive(Clone, Default)]
# struct Names(Arc<Mutex<Vec<u64>>>);
impl Loader<u64> for Names {
    type Value = String;
    type Error = Infallible;

    async fn load(&self, keys: &[u64]) -> Result<Vec<Option<String>>, Infallible> {
#         self.0.lock().unwrap().extend(keys);
        Ok(keys.iter().map(|key| Some(format!("user {key}"))).collect())
    }
}
# #[tokio::main(flavor = "current_thread")]
# async fn main() {
# let names = Names::default();
# let loader = DataLoader::new(names.clone(), TokioSpawner::current(), TokioTimer::default());
loader.load_many([3, 1, 3, 2]).await.unwrap();
# let asked = names.0.lock().unwrap().clone();
assert_eq!(asked, [3, 1, 2]);
# }
```

### Requests that cannot be read

`ParseRequestError` and `MultipartError` have a variant for each cause and are `#[non_exhaustive]`.

| Before | Now |
| --- | --- |
| `InvalidMultipart(multer::Error)` | `InvalidMultipart(MultipartError)` |
| `MissingFiles` | `MissingFile(name)` |
| `PayloadTooLarge` for a file | `PayloadTooLarge(limit)` |
| `PayloadTooLarge` for the number of files | `TooManyFiles(limit)` |
| `InvalidRequest` for JSON that is no GraphQL request | `NotARequest` |

The rejection of the axum extractors has the status, the headers and the body of the answer in it. A rejection type of your own is made from that:

Before:

```rust,ignore
impl From<ParseRequestError> for MyRejection {
    fn from(err: ParseRequestError) -> Self {
        MyRejection(StatusCode::BAD_REQUEST, err.to_string())
    }
}

async fn graphql(request: GraphQLRequest<MyRejection>) { /* .. */ }
```

Now:

```rust
# extern crate graphql_turbo;
# extern crate graphql_turbo_axum;
# extern crate axum;
use axum::response::{IntoResponse, Response};
use graphql_turbo::http::RequestRefusal;
use graphql_turbo_axum::{GraphQLRequest, GraphQLResponse};

struct MyRejection(RequestRefusal);

impl From<RequestRefusal> for MyRejection {
    fn from(refusal: RequestRefusal) -> Self {
        MyRejection(refusal)
    }
}

impl IntoResponse for MyRejection {
    fn into_response(self) -> Response {
        // The status, the headers and the code of the refusal are kept.
        GraphQLResponse::from(self.0.to_response()).into_response()
    }
}

async fn graphql(request: GraphQLRequest<MyRejection>) { /* .. */ }
# axum::Router::<()>::new().route("/", axum::routing::post(graphql));
```

`http::RequestRefusal` has the `error`, and `to_response` gives the GraphQL response for it.

An integration of your own calls `http::check_request` for the method and the headers, passes `http::RequestOptions` in place of `http::MultipartOptions` to `http::receive_body` and `http::receive_batch_body`, and asks `http::response_format` for the content type. `http::parse_query_string` takes the `RequestOptions` as its second argument: `parse_query_string(query, &options)`.

Before:

```rust,ignore
let request = receive_batch_body(content_type, body, MultipartOptions::default().max_file_size(1024)).await;
if matches!(request, Err(ParseRequestError::PayloadTooLarge)) { /* .. */ }
```

Now:

```rust
# extern crate graphql_turbo;
# extern crate tokio;
use graphql_turbo::{
    ParseRequestError,
    http::{MultipartOptions, RequestOptions, receive_batch_body},
};
# #[tokio::main(flavor = "current_thread")]
# async fn main() {
let options = RequestOptions::default()
    .max_json_size(1024)
    .multipart(MultipartOptions::default().max_file_size(1024));
let body = format!("{{\"query\":\"{}\"}}", " ".repeat(2000));
let err = receive_batch_body(Some("application/json"), body.as_bytes(), options).await.unwrap_err();
assert!(matches!(err, ParseRequestError::PayloadTooLarge(1024)));
assert_eq!(err.http_status(), 413);
# }
```

## Validators

### What the macro refuses

A validator that refuses nothing or everything is an error: `minimum = 5, maximum = 3`, `multiple_of = 0`, or `list` without a validator for the items. So is one on a type that it cannot check.

Before:

```rust,ignore
async fn page(&self, #[graphql(validator(minimum = 100, maximum = 1))] size: i32) -> i32 { size }
```

Now:

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# struct Query;
# #[Object]
# impl Query {
async fn page(&self, #[graphql(validator(minimum = 1, maximum = 100))] size: i32) -> i32 { size }
# }
```

### Numbers of your own

`minimum`, `maximum` and `multiple_of` take what implements `validators::Number`, and no longer what implements `AsPrimitive` of `num-traits`:

Before:

```rust,ignore
#[derive(NewType, Clone, Copy)]
struct Percent(i32);

impl AsPrimitive<f64> for Percent {
    fn as_(self) -> f64 { self.0.into() }
}
```

Now:

```rust
# extern crate graphql_turbo;
# use std::fmt;
use graphql_turbo::{*, validators::{Num, Number}};

#[derive(NewType)]
struct Percent(i32);

impl fmt::Display for Percent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { write!(f, "{}", self.0) }
}

impl Number for Percent {
    fn number(&self) -> Num<'_> { Num::Int(self.0.into()) }
}

# struct Query;
#[Object]
impl Query {
    async fn fade(&self, #[graphql(validator(maximum = 100))] to: Percent) -> i32 { to.0 }
}
```

### Validators compare numbers as they are

`minimum`, `maximum` and `multiple_of` turned the value into the type of the limit first, and passed some that are not allowed. Now `maximum = 1` refuses `1.9`, `maximum = 10` refuses `18446744073709551615`, and `multiple_of = 2` refuses `4.5`. A number that is not finite is refused by all three.

A rule that let such a number pass by its limit, `maximum = 1` for 1.9, has to say the limit it means:

Before:

```rust,ignore
async fn zoom(&self, #[graphql(validator(maximum = 1))] by: f64) -> f64 { by }
```

Now:

```rust
# extern crate graphql_turbo;
# extern crate tokio;
# use graphql_turbo::*;
# struct Query;
#[Object]
impl Query {
    async fn zoom(&self, #[graphql(validator(maximum = 1))] by: f64) -> f64 { by }
    async fn scale(&self, #[graphql(validator(maximum = 1.9))] by: f64) -> f64 { by }
}
# #[tokio::main(flavor = "current_thread")]
# async fn main() {
# let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
assert!(schema.execute("{ zoom(by: 1.9) }").await.is_err());
assert!(schema.execute("{ scale(by: 1.9) }").await.is_ok());
# }
```

### Patterns

The pattern of `regex` is searched for anywhere in the value, as before. One that is not valid refused every value. It is `SchemaError::InvalidPattern` of `finish` now. The function `validators::regex` takes a `Pattern`, which is compiled once, in place of the text:

Before:

```rust,ignore
fn check(name: &String) -> Result<(), InputValueError<String>> {
    validators::regex(name, "^[a-z]+$")
}
```

Now:

```rust
# extern crate graphql_turbo;
use std::sync::LazyLock;

use graphql_turbo::{InputValueError, validators::{self, Pattern}};

static NAME: LazyLock<Pattern> = LazyLock::new(|| Pattern::compile("^[a-z]+$").unwrap());

fn check(name: &String) -> Result<(), InputValueError<String>> {
    validators::regex(name, &NAME)
}
assert!(check(&"ada".to_string()).is_ok());
assert!(check(&"Ada 1".to_string()).is_err());
```

### Secret strings

A `SecretString` is secret without the attribute `secret`. A `custom` validator on one did not compile. Now it gets the `SecretString` as it is, so a check can move out of the resolver:

Before:

```rust,ignore
async fn login(&self, #[graphql(secret)] password: SecretString) -> Result<bool> {
    if password.expose_secret().len() < 12 {
        return Err("too short".into());
    }
    Ok(true)
}
```

Now:

```rust
# extern crate graphql_turbo;
# extern crate secrecy;
# use graphql_turbo::*;
use secrecy::{ExposeSecret, SecretString};

fn strong(password: &SecretString) -> Result<(), &'static str> {
    if password.expose_secret().len() < 12 { Err("too short") } else { Ok(()) }
}

# struct Query;
#[Object]
impl Query {
    async fn login(&self, #[graphql(validator(custom = "strong"))] password: SecretString) -> bool { true }
}
```

## Enums, input objects and types

### The items of an enum

`EnumType` has the tables `NAMES` and `VALUES`, in one order, in place of `items`:

Before:

```rust,ignore
for item in Episode::items() {
    println!("{} = {:?}", item.name, item.value);
}
```

Now:

```rust
# extern crate graphql_turbo;
use graphql_turbo::{Enum, resolver_utils::EnumType};

#[derive(Enum, Copy, Clone, Eq, PartialEq, Debug)]
enum Episode { NewHope, Empire }

for (name, value) in Episode::NAMES.iter().zip(Episode::VALUES) {
    println!("{name} = {value:?}");
}
assert_eq!(Episode::NAMES, ["NEW_HOPE", "EMPIRE"]);
assert_eq!(EnumType::name(Episode::Empire), "EMPIRE");
```

### Attributes for input

`validator`, `default`, `default_with`, `process_with` and `secret` on a field of a `SimpleObject` did nothing. They are an error, unless the type is an `InputObject` as well:

Before:

```rust,ignore
#[derive(SimpleObject)]
struct User {
    #[graphql(validator(max_length = 40))]
    name: String,
}
```

Now:

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
#[derive(SimpleObject)]
struct User {
    name: String,
}

#[derive(InputObject)]
struct NewUser {
    #[graphql(validator(max_length = 40))]
    name: String,
}
```

They now do what they say on an argument of an entity resolver, `process_with` on one of a directive, and `validator` on one of a `#[TypeDirective]`. They were ignored there.

`process_with` is only called for a value that the request has. For an argument it was called for the default as well, and for an argument or an input field that is left out it was called with `None`. Write a default as the resolver is to have it. A `null` in the request is a value, so a function for an `Option` still gets `None` for it.

These did nothing either and are an error now. Remove them:

- `rename_args` on a `SimpleObject`, which has no arguments.
- `input_name` on a type that is not an input object as well.
- `getters`, `complex` and `shareable` on an `InputObject`, and `skip_output` and `shareable` on its fields, if it is not a `SimpleObject` as well.
- `key` on an argument of a method that is not an `entity`, or of a directive.
- A `derived` without `name` or without `into`.
- What an `entity` resolver has no use for, since it is not in the schema: `name`, `visible`, `deprecation`, `cache_control`, `complexity`, `tag` and the like on the method, and `default`, `desc`, `visible` and the like on its arguments. `guard` on the method works, and so do `key`, `name`, `validator`, `process_with` and `secret` on an argument.

Two others did nothing and work now, so look at them before you upgrade. `cache_control` on a `MergedObject` is part of the `Cache-Control` of a response that has the object, and `input_name` in a `concrete` of a `OneofObject` is the name of the type in the schema.

A `ComplexObject` whose type has no `#[graphql(complex)]` is an error too, since its resolvers were not in the schema: add `complex`, or remove the impl. So is an `Option` in a variant of a `OneofObject`, whose field is never null: write the type without `Option`. A field of an `InputObject` cannot be a reference either, such as `&'static str`, also if you implement `InputType` for that reference: use `String`, `Vec` or the type itself.

### Types by hand

This is only for code that implements the traits of the library itself, without its macros.

`OutputType` is about the type, and what a value is comes from the new trait `Output`.

Before:

```rust,ignore
impl OutputType for Celsius {
    fn type_name() -> Cow<'static, str> { Cow::Borrowed("Float") }

    fn create_type_info(registry: &mut registry::Registry) -> String {
        <f64 as OutputType>::create_type_info(registry)
    }

    async fn resolve(&self, _ctx: &ContextSelectionSet<'_>, _field: &Positioned<Field>) -> ServerResult<Value> {
        Ok(Value::from(self.0))
    }
}
```

Now:

```rust
# extern crate graphql_turbo;
use std::borrow::Cow;

use graphql_turbo::{
    OutputType, registry,
    resolver_utils::{Output, View},
};

struct Celsius(f64);

impl Output for Celsius {
    fn view(&self) -> View<'_> {
        View::float(self.0)
    }
}

impl OutputType for Celsius {
    fn type_name() -> Cow<'static, str> {
        <f64 as OutputType>::type_name()
    }

    fn create_type_info(registry: &mut registry::Registry) -> registry::Text {
        <f64 as OutputType>::create_type_info(registry)
    }
}
```

| Before | Now |
| --- | --- |
| `OutputType::resolve` | `Output::view` |
| `create_type_info` returns a `String` | It returns a `registry::Text` |
| `impl ContainerType` | Use the macros or a [dynamic schema](https://docs.rs/graphql-turbo/2.0.0/graphql_turbo/dynamic/index.html). It cannot be implemented by hand |
| `resolver_utils::resolve_container`, `resolve_container_serial`, `resolve_list`, `resolve_simple_field_value` | Gone. Return a `View` |
| `SubscriptionType::create_field_stream` | `subscribe` |
| `InputType::to_value` returns a `Value` | It returns a `Result<Value>`. `ScalarType::to_value` is as before |
| The `apply` of a function with `#[TypeDirective]` returns the directive | It returns a `Result`, which `#[graphql(directive = ..)]` takes as it is |
| `InputType::federation_fields`, `OutputType::introspection_type_name` | Gone. The library does not need them |

An `InputType` by hand returns a `Result` of `to_value`, and so does the function of a type-system directive when it is called:

Before:

```rust,ignore
let zone: MetaDirectiveInvocation = cost::apply(5);
let value: Value = InputType::to_value(&5);
```

Now:

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
#[TypeDirective(location = "FieldDefinition")]
fn cost(weight: i32) {}

let used = cost::apply(5)?;
let value: Value = InputType::to_value(&5)?;
assert_eq!(value, Value::from(5));
# Ok::<_, Error>(())
```

### Connections

`Connection` and `Edge` have no methods for their fields any more, such as `edges()` and `page_info()`. Read the fields `edges`, `has_previous_page` and `has_next_page` of a `Connection`, and `cursor` and `node` of an `Edge`. `Edge::new`, `Connection::new` and the function `query` take what they took before.

A cursor that cannot be written is an error at its field, so a cursor type of your own returns a `Result`:

Before:

```rust,ignore
impl CursorType for Position {
    type Error = ParseIntError;

    fn decode_cursor(s: &str) -> Result<Self, Self::Error> { s.parse().map(Position) }

    fn encode_cursor(&self) -> String { self.0.to_string() }
}

let first = connection.edges().first().map(|edge| edge.cursor());
```

Now:

```rust
# extern crate graphql_turbo;
# use std::num::ParseIntError;
use graphql_turbo::connection::{Connection, CursorType, Edge};

struct Position(usize);

impl CursorType for Position {
    type Error = ParseIntError;

    fn decode_cursor(s: &str) -> Result<Self, Self::Error> { s.parse().map(Position) }

    fn encode_cursor(&self) -> graphql_turbo::Result<String> { Ok(self.0.to_string()) }
}

let mut connection = Connection::<Position, i32>::new(false, false);
connection.edges.push(Edge::new(Position(5), 1));
let first = connection.edges.first().map(|edge| edge.cursor.0);
assert_eq!(first, Some(5));
```

The type of a connection has a description now, which changes the exported SDL. `ConnectionNameType::description` and `EdgeNameType::description` [set or remove it](cursor_connections.md#names-descriptions-and-fields).

`CursorType::write_cursor` is new and optional. It writes the text into the response, without a `String` for each edge.

### Maps

`Value::Object`, `Extensions` and other maps of the library hash with a type of its own. The aliases are in the module `hash`, and as `new` only exists for the hasher of the standard library, a map is made with `default`:

Before:

```rust,ignore
let mut object = async_graphql::indexmap::IndexMap::new();
object.insert(Name::new("a"), Value::from(1));
let value = Value::Object(object);
```

Now:

```rust
# extern crate graphql_turbo;
# use graphql_turbo::{Name, Value, value};
let mut object = graphql_turbo::hash::IndexMap::default();
object.insert(Name::new("a"), Value::from(1));
let value = Value::Object(object);
assert_eq!(value, value!({ "a": 1 }));
```

`.collect()` and the macro `value!` need no change.

The `fragments` of an `ExecutableDocument` are such a map too, where they were a `HashMap`. They are in the order of the document:

```rust
# extern crate graphql_turbo;
use graphql_turbo::{
    Name, Positioned,
    hash::IndexMap,
    parser::{parse_query, types::FragmentDefinition},
};

fn names(fragments: &IndexMap<Name, Positioned<FragmentDefinition>>) -> Vec<&str> {
    fragments.keys().map(Name::as_str).collect()
}

let document = parse_query("{ ...B ...A } fragment B on Query { b } fragment A on Query { a }").unwrap();
assert_eq!(names(&document.fragments), ["B", "A"]);
```

### JSON types

`Number` is a type of this library and not the one of serde_json, and JSON errors are `graphql_turbo::json::Error`.

| Before | Now |
| --- | --- |
| `serde_json::Value` in `on_connection_init` and `on_ping` | `graphql_turbo::Value`. `from_value` reads it into a type of yours |
| `Variables::from_json(json)` | Needs the feature `serde_json`. Without it, `Variables::from_value(value)` |
| `Value::from_json`, `Value::into_json`, a field of the type `serde_json::Value` | Need the feature `serde_json`. Without it, `Json<Value>` for the field |
| `ConstValue::into_value(value)` of the crate `graphql-turbo-value` | Returns a `Result` |
| `if let Value::Object(map) = &response.data` | The data of an answer is JSON text, `Value::Rendered`. Use `if let Value::Object(map) = response.data.into_tree()?`. Comparing it with `value!` works as before. It equals what its JSON stands for, so it does not equal a `Value::Binary` |
| `ParseRequestError::InvalidRequest` with a `serde_json::Error` | With a `json::Error`, which has a `line` and a `column` and no text of the request |

A callback of a WebSocket:

```rust
# extern crate graphql_turbo;
# extern crate serde;
# use serde::Deserialize;
use graphql_turbo::{Data, Error, Result, Value, from_value};

#[derive(Deserialize)]
struct Payload {
    token: String,
}

async fn on_connection_init(payload: Value) -> Result<Data> {
    let payload: Payload = from_value(payload).map_err(|_| Error::new("A token is required"))?;
    let mut data = Data::default();
    data.insert(payload.token);
    Ok(data)
}
```

Before:

```rust,ignore
async fn on_connection_init(payload: serde_json::Value) -> Result<Data> {
    let payload: Payload = serde_json::from_value(payload)?;
    /* .. */
}

let text = serde_json::to_string(&response)?;
```

Now:

```rust
# extern crate graphql_turbo;
# extern crate tokio;
# use graphql_turbo::*;
# struct Query;
# #[Object]
# impl Query { async fn value(&self) -> i32 { 1 } }
# #[tokio::main(flavor = "current_thread")]
# async fn main() {
# let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
# let response = schema.execute("{ value }").await;
// The engine of the features. A float without a value is an error and not `null`.
let text = json::to_string(&response).unwrap();
assert_eq!(text, r#"{"data":{"value":1}}"#);
assert!(json::to_string(&f64::NAN).is_err());
# }
```

## Arguments, resolvers and extensions

### A resolver that is called directly

`#[Object]` and `#[ComplexObject]` changed an `async fn` that returns `T` into one that returns `Result<T>`, which showed when your own code called it. It keeps the type you wrote:

Before:

```rust,ignore
#[Object]
impl Query {
    async fn total(&self, ctx: &Context<'_>) -> i32 { 3 }

    async fn double(&self, ctx: &Context<'_>) -> Result<i32> {
        Ok(self.total(ctx).await? * 2)
    }
}
```

Now:

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# struct Query;
#[Object]
impl Query {
    async fn total(&self, ctx: &Context<'_>) -> i32 { 3 }

    async fn double(&self, ctx: &Context<'_>) -> Result<i32> {
        Ok(self.total(ctx).await * 2)
    }
}
```

Remove one `?` or `.unwrap()` from such a call. A resolver that returns a `Result` itself is called as before.

A resolver that has nothing to wait for now runs when it is called, and returns a future that is ready. It ran when that future was awaited.

### Uploads

An uploaded file can be read more than once, and by several readers:

Before:

```rust,ignore
async fn add(&self, ctx: &Context<'_>, file: Upload) -> Result<u64> {
    let upload: std::io::Result<UploadValue> = file.value(ctx);
    let upload = upload?;
    let copy = upload.try_clone()?;
    Ok(copy.size()?)
}
```

Now:

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# struct Mutation;
# #[Object]
# impl Mutation {
async fn add(&self, ctx: &Context<'_>, file: Upload) -> Result<Long> {
    let upload: Result<UploadValue, UploadError> = file.value(ctx);
    let upload = upload?;
    let copy = upload.clone();
    Ok(Long(copy.size().try_into()?))
}
# }
```

`UploadError` implements `Display` and `std::error::Error`, and `?` in a resolver keeps its code.

With `tempfile`, `UploadValue::content` is an `UploadFile` in place of a `std::fs::File`. It implements `Read` and `Seek`, and `UploadFile::new` makes one of a `File`. `Request::uploads` holds `Arc<UploadValue>`.

### Extensions and directives

The hooks of `Extension` and `CustomDirective` are plain functions that return a `BoxFuture`. Remove `#[async_trait]`, give the hook the lifetime `'a`, and put the body into `Box::pin(async move { .. })`.

Before:

```rust,ignore
#[async_trait::async_trait]
impl Extension for Timing {
    async fn request(&self, ctx: &ExtensionContext<'_>, next: NextRequest<'_>) -> Response {
        let start = Instant::now();
        let response = next.run(ctx).await;
        println!("{:?}", start.elapsed());
        response
    }
}
```

Now:

```rust
# extern crate graphql_turbo;
# use std::{sync::Arc, time::Instant};
# use graphql_turbo::*;
use graphql_turbo::extensions::*;
# struct Timing;

impl Extension for Timing {
    fn request<'a>(&'a self, ctx: &'a ExtensionContext<'_>, next: NextRequest<'a>) -> BoxFuture<'a, Response> {
        Box::pin(async move {
            let start = Instant::now();
            let response = next.run(ctx).await;
            println!("{:?}", start.elapsed());
            response
        })
    }
}
```

The other hooks:

```rust
# extern crate graphql_turbo;
# use std::sync::Arc;
# use graphql_turbo::*;
# use graphql_turbo::extensions::*;
# use graphql_turbo::parser::types::ExecutableDocument;
# struct MyExtension;
# impl Extension for MyExtension {
fn prepare_request<'a>(
    &'a self,
    ctx: &'a ExtensionContext<'_>,
    request: Request,
    next: NextPrepareRequest<'a>,
) -> BoxFuture<'a, ServerResult<Request>> {
    Box::pin(async move { next.run(ctx, request).await })
}

// The document is in an `Arc`.
fn parse_query<'a>(
    &'a self,
    ctx: &'a ExtensionContext<'_>,
    query: &'a str,
    variables: &'a Variables,
    next: NextParseQuery<'a>,
) -> BoxFuture<'a, ServerResult<Arc<ExecutableDocument>>> {
    Box::pin(async move { next.run(ctx, query, variables).await })
}

fn validation<'a>(
    &'a self,
    ctx: &'a ExtensionContext<'_>,
    next: NextValidation<'a>,
) -> BoxFuture<'a, Result<ValidationResult, Vec<ServerError>>> {
    Box::pin(async move { next.run(ctx).await })
}

fn execute<'a>(
    &'a self,
    ctx: &'a ExtensionContext<'_>,
    operation_name: Option<&'a str>,
    next: NextExecute<'a>,
) -> BoxFuture<'a, Response> {
    Box::pin(async move { next.run(ctx, operation_name).await })
}

fn resolve<'a>(
    &'a self,
    ctx: &'a ExtensionContext<'_>,
    info: ResolveInfo<'a>,
    next: NextResolve<'a>,
) -> BoxFuture<'a, ServerResult<Option<Value>>> {
    Box::pin(async move { next.run(ctx, info).await })
}
# }
```

`subscribe` was not async and is as before. A `CustomDirective` changes in the same way:

Before:

```rust,ignore
#[async_trait::async_trait]
impl CustomDirective for Upper {
    async fn resolve_field(&self, ctx: &Context<'_>, resolve: ResolveFut<'_>) -> ServerResult<Option<Value>> {
        resolve.await
    }
}
```

Now:

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# struct Upper;
impl CustomDirective for Upper {
    fn resolve_field<'a>(&'a self, ctx: &'a Context<'_>, resolve: ResolveFut<'a>) -> BoxFuture<'a, ServerResult<Option<Value>>> {
        Box::pin(async move { resolve.await })
    }
}
```

Two things to check in an extension while you change it:

- The limits on recursion, directives and aliases moved from `parse_query` to `validation`. An extension that answers for `validation` without calling `next` skips them.
- Return a refusal with `ServerError::coded`, as below, so that clients can tell it from others.

## Changes that compile

Nothing warns you about these. "Who" says where the difference shows.

| Change | Who | What to do |
| --- | --- | --- |
| [`Int` has 32 bits](#int-has-32-bits) | Clients, and data with larger numbers | Give larger numbers a scalar such as `Long`, or set the width to 64 |
| [Variables are checked against their type](#variables-are-checked) | Clients that declare `$id: String` for an `ID!` | Correct the documents |
| [Null for `@skip` and `@include` is an error](#null-for-skip-and-include) | Clients that send null for a flag | Leave the variable out, or send `false` |
| [More documents are refused](#more-documents-are-refused) | Clients with documents that were not valid | Run your stored documents against the new server |
| [An error leaves the rest of the object](#errors-in-nullable-fields) | Clients that expect `data: null` | Read `errors` as well as `data` |
| [`null` for a type that is not nullable is an error](#errors-in-nullable-fields) | Fields of `Json` or `serde_json::Value` that may be `null` | Return an `Option<Json<T>>` |
| [`data` is JSON text](#json-types) | Code and tests that match on `Value::Object` in a response | Call `into_tree()` first |
| [Refused requests have no `data`](#requests-that-are-refused-have-no-data) | Clients that compare `data` with `null` | Read `errors` as well |
| [Refused requests have status 400 or 422](#http-statuses-and-content-types) | Clients and monitoring that expect 200 | Read the body for every status, or set `legacy_status` |
| [Uploads and `GET` need a header](#uploads-and-get-need-a-header) | Upload clients, links to `GET` queries | Send `x-graphql-turbo-preflight` |
| [Dates and other scalars have one format](#dates-have-one-format) | Clients that send dates, UUIDs, durations or bytes in another one | Send the format of the scalar |
| [Dates in a response have other text](#dates-have-one-format) | Clients that read `+00:00`, or a fixed number of digits | Read them as RFC 3339 |
| [Dates out of range are errors](#dates-out-of-range) | Dates that stand for "never" | Return `null` |
| [Errors are in the order of the query](#the-order-of-errors) | Tests that compare errors | Nothing |
| [Limits have defaults](#limits) | Uploads over 256 MiB, requests over 16 MiB | Set `RequestOptions` |
| [Encoded bodies are refused](#encoded-bodies) | Clients that compress requests | Put a decompression layer in front |
| [Codes are in every error](#codes) | Clients that match messages | Match `extensions.code` |
| [Persisted queries answer with codes](#persisted-queries) | Clients that send a hash the server does not know | Nothing for clients of Apollo's protocol |
| [WebSockets close with the codes of the protocol](#websockets) | Clients that look at close codes | Send `connection_init` within 3 seconds |
| [A WebSocket checks the origin, and asks whether the client is there](#websockets) | Web pages on another host, clients that do not answer `ping` | Set `origin_policy` and `keepalive_interval` |
| [Each part of a subscription over HTTP has a `payload`](integrations_to_axum.md#subscriptions) | Clients that read `multipart/mixed` themselves | Read the result from `payload` |
| [More guards are asked](#guards) | Types with a guard whose fields have one too, federation and flattened objects | Check these guards, or add `skip_object_guard` |
| [`process_with` is not called for defaults](#attributes-for-input) | Defaults that relied on it | Write the default as the resolver is to have it |
| [Limits count the operation that runs](#limits-on-queries) | Documents with several operations | Nothing |
| [Queries and responses have limits](#limits-on-queries) | Introspection by tools with deep queries, responses over 64 MiB, long lists of input | Set the limits of `SchemaBuilder` |
| [The complexity of a field on an interface is that of its objects](#limits-on-queries) | Schemas with `limit_complexity` and interfaces | Raise the limit if you need to |
| [Loaders wait for no time](#dataloader-delay) | Resolvers that wait before they load, and `block_on` in a resolver | Set a delay |
| [`HashMapCache` has a limit](#dataloader-cache) | Loaders that keep over 10,000 entries | Set `max_entries` |
| [Spans](#the-extension-tracing) and [log lines](#the-extensions-logger-and-apollotracing) have no personal data | Dashboards that read the document or messages of `Tracing`, `OpenTelemetry` or `Logger` | Turn them on, or use the codes |
| [`GraphQL` for actix-web answers batches](#batches-with-actix-web) | Servers that relied on a refusal | `allow_batch(false)` |
| [`Cache-Control` is stricter](#cache-control) | Caches | Give a max age to every field that may be cached |
| [An error in a stream ends it](#subscriptions) | Subscriptions that go on after an `Err` | Return the failure as a value |
| [New cursors have more digits](#cursors) | `DateTime` cursors | Nothing |
| [The schema is checked](#the-schema-is-checked) | The start of the server | Build the schema in a test |
| [The exported SDL differs](#sdl-and-introspection) | Schema files and their checks | Export once and commit |

### Requests that are refused have no data

A request that is refused before it is executed has no `data` in its response. It was `null`, which is now only for an error of a field that takes everything with it. A client that reads `data === null` has to read `errors` as well. `Response::from_request_errors` makes such a response in an extension, and `is_request_error` tells it from others.

Before:

```rust,ignore
let refused = response.data == Value::Null && !response.errors.is_empty();
let response = Response { errors: vec![err], ..Default::default() };
```

Now:

```rust
# extern crate graphql_turbo;
# extern crate tokio;
# use graphql_turbo::*;
# struct Query;
# #[Object]
# impl Query { async fn value(&self) -> i32 { 1 } }
# #[tokio::main(flavor = "current_thread")]
# async fn main() {
# let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
let response = schema.execute("{ nothing }").await;
assert!(response.is_request_error());
assert!(!json::to_string(&response).unwrap().contains("\"data\""));

let err = ServerError::coded(ErrorCode::BadUserInput, "Not now", None);
let response = Response::from_request_errors(vec![err]);
assert!(response.is_request_error());
# }
```

### Variables are checked

Each variable of a request is checked against the type that the operation declares, before anything runs and whether or not the variable is used. The declared type also has to fit the place where the variable is used.

| Document or variables | Now |
| --- | --- |
| `query ($id: String!) { user(id: $id) { name } }` with `user(id: ID!)` | Refused. Declare `$id: ID!` |
| `query ($n: Int) { item(n: $n) { name } }` with `item(n: Int!)` | Refused, unless the argument has a default. Declare `$n: Int!` |
| `query ($ids: [ID!]) { users(ids: $ids) { name } }` with `users(ids: [ID!]!)` | Refused. Declare `[ID!]!` |
| `{"n": "5"}` for `$n: Int!` | Refused |
| `{"on": "2024-02-30"}` for `$on: Date!`, or any value that a scalar refuses | Refused. It was an error of the field that uses it |
| No value for `$n: Int!` | Refused, also if the argument that uses it may be null |
| No value for `$n: Int`, and the argument has a default | The argument gets its default. It was null, or refused |

The code is `GRAPHQL_VALIDATION_FAILED` for a wrong declaration and `BAD_USER_INPUT` for a wrong value. The extensions of an error in a value have the `variable` and the `path` to the wrong part of it.

A value in the document is checked in the same way. In your own scalars, `ScalarType::check` takes the place of `is_valid`. It returns the reason in an `InputValueError`, and calls `parse` unless you write it, so most scalars need no change but to lose their `is_valid`. The function of `dynamic::Scalar::validator` returns a `Result` with the reason as well.

```rust
# extern crate graphql_turbo;
# extern crate tokio;
# use graphql_turbo::*;
# struct Query;
#[Object]
impl Query {
    async fn user(&self, id: ID) -> String { id.0 }
    async fn page(&self, #[graphql(default = 20)] size: i32) -> i32 { size }
}
# #[tokio::main(flavor = "current_thread")]
# async fn main() {
# let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
let run = |document: &str, variables: Value| {
    schema.execute(Request::new(document).variables(Variables::from_value(variables)))
};
assert!(run("query ($id: String!) { user(id: $id) }", value!({ "id": "a" })).await.is_err());
assert!(run("query ($id: ID!) { user(id: $id) }", value!({ "id": "a" })).await.is_ok());

// Without a value for the variable, the argument has its default.
let response = run("query ($n: Int) { page(size: $n) }", value!({})).await.into_result().unwrap();
assert_eq!(response.data, value!({ "page": 20 }));
# }
```

### Null for `@skip` and `@include`

A variable that is null for `@skip` or `@include` is an error of the request. The null counted as `false`. A client leaves the variable out for its default, or sends `false`:

Before:

```rust,ignore
let request = Request::new("query ($brief: Boolean = false) { value @skip(if: $brief) }")
    .variables(Variables::from_value(value!({ "brief": null })));
```

Now:

```rust
# extern crate graphql_turbo;
# extern crate tokio;
# use graphql_turbo::*;
# struct Query;
# #[Object]
# impl Query { async fn value(&self) -> i32 { 1 } }
# #[tokio::main(flavor = "current_thread")]
# async fn main() {
# let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
let run = |variables: Value| {
    let request = Request::new("query ($brief: Boolean = false) { value @skip(if: $brief) }");
    schema.execute(request.variables(Variables::from_value(variables)))
};
assert!(run(value!({ "brief": null })).await.is_err());
assert!(run(value!({})).await.is_ok());
assert!(run(value!({ "brief": false })).await.is_ok());
# }
```

### Negative zero

`-0` in the JSON of a variable is 0 for `Int`, `Long`, `BigInt`, `BigDecimal` and `ID`, as it is in a document. A JSON library hands it over as the float `-0.0`, which was refused. So `0.0` and `-0.0` are 0 as well. A float in a GraphQL value that is `-0.0` is written as `0.0`.

```rust
# extern crate graphql_turbo;
# extern crate tokio;
use graphql_turbo::{*, http::{RequestOptions, receive_body}};

# struct Query;
#[Object]
impl Query { async fn double(&self, n: i32) -> i32 { n * 2 } }
# #[tokio::main(flavor = "current_thread")]
# async fn main() {
# let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
let body = br#"{"query":"query ($n: Int!) { double(n: $n) }","variables":{"n":-0}}"#;
let request = receive_body(Some("application/json"), &body[..], RequestOptions::default()).await.unwrap();
assert_eq!(schema.execute(request).await.into_result().unwrap().data, value!({ "double": 0 }));
# }
```

### Requests without a query

An empty list, a request without a `query`, and a list where one request is expected are refused as `ParseRequestError`. The first was a request without a query, and the second a syntax error of the empty query.

Before:

```rust,ignore
let request = receive_body(content_type, "[]".as_bytes(), MultipartOptions::default()).await?;
assert_eq!(request.query, "");
```

Now:

```rust
# extern crate graphql_turbo;
# extern crate tokio;
use graphql_turbo::http::{RequestOptions, receive_batch_body};
# #[tokio::main(flavor = "current_thread")]
# async fn main() {
for body in ["[]", "{}", r#"{"query":null}"#] {
    let request = receive_batch_body(Some("application/json"), body.as_bytes(), RequestOptions::default());
    assert!(request.await.is_err(), "{body}");
}
# }
```

### More documents are refused

These were accepted, ignored, or an error of one field:

| In a document | Instead |
| --- | --- |
| A string for an enum: `status: "OPEN"` | `status: OPEN`. In the JSON of the variables it is a string as before |
| A value that is not an object for an input object | An object |
| An input object with the same field twice | Each field once |
| A nullable variable in a field of a `@oneOf` input object | `$id: ID!`, or a default |
| Two fields with one response name and different fields, arguments or types, also under different type conditions | Aliases |
| A field that is selected twice under one response name with differing executable directives, `@skip` and `@include` aside | An alias for one of the two |
| A subscription with two fields at its root, or with `@skip` or `@include` there | One operation for each |
| Arguments, unknown directives or a selection at `__typename` | None |
| Directives of a variable before its default, or that are not for variables | `($a: Int = 1 @dir)` |
| `query () { .. }` | `query { .. }` |

`ValidationMode::Fast` checks the values of the variables and the root of a subscription in the same way, and leaves out most of the other rules. With it, a field that is there twice with differing arguments or directives is an error of that field; the first one was resolved for both.

A response has at most 100 validation errors, which `SchemaBuilder::limit_validation_errors` changes. A document whose fields need more than 1,000,000 comparisons for the rule about response names is refused, which `SchemaBuilder::limit_field_comparisons` changes.

A string for an enum, before `{ films(of: "EMPIRE") }`, and two fields of one name:

```rust
# extern crate graphql_turbo;
# extern crate tokio;
# use graphql_turbo::*;
#[derive(Enum, Copy, Clone, Eq, PartialEq)]
enum Episode { NewHope, Empire }

# struct Query;
#[Object]
impl Query { async fn films(&self, of: Episode) -> i32 { 1 } }
# #[tokio::main(flavor = "current_thread")]
# async fn main() {
# let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
assert!(schema.execute(r#"{ films(of: "EMPIRE") }"#).await.is_err());
assert!(schema.execute("{ films(of: EMPIRE) }").await.is_ok());

assert!(schema.execute("{ films(of: EMPIRE) films(of: NEW_HOPE) }").await.is_err());
assert!(schema.execute("{ films(of: EMPIRE) first: films(of: NEW_HOPE) }").await.is_ok());
# }
```

### Errors in nullable fields

An error in a field that may be `null` makes that field `null` and leaves the fields around it. This holds for a resolver that fails, an argument that is not accepted, and an item of a list. An error used to take the object around it as well, often up to `data`.

```graphql
type Query { user: User, version: String! }
```

If the resolver of `user` fails, the response has `{"user": null, "version": "1.0"}` and the error. Return `Result<User>` and not `Result<Option<User>>` for a field without which its object makes no sense.

A float that is infinite or not a number, and a scalar that cannot be serialized, are errors at their field, also inside a `Json`, a map or a type of `scalar!`. They were written as `null`, also in a field of the type `Float!`.

A `null` from a type that is not nullable is an error at its field as well, such as `Json(None)` or `serde_json::Value::Null` for `JSON!`. It was written as `null`. Return an `Option<Json<T>>` where there may be none. A `null` within the value stays as it is.

`Value` is no longer made from an `f64` or an `f32` with `From`, which gave `null` for such a float. Use `Value::try_from(float)?`, or `Value::from_f64(float)`, which returns an `Option`. This is also for a float given to `FieldValue::value`, `InputValue::default_value`, `Error::with_extension` or `ErrorExtensionValues::set`.

Before:

```rust,ignore
let ratio = Value::from(ratio);
```

Now:

```rust
# extern crate graphql_turbo;
# extern crate tokio;
# use graphql_turbo::*;
#[derive(SimpleObject)]
struct User { name: String }

# struct Query;
#[Object]
impl Query {
    async fn user(&self) -> Result<Option<User>> { Err("The database is gone".into()) }
    async fn version(&self) -> &str { "1.0" }
    async fn ratio(&self) -> Option<f64> { Some(f64::INFINITY) }
}
# #[tokio::main(flavor = "current_thread")]
# async fn main() {
# let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
let response = schema.execute("{ user { name } version ratio }").await;
assert_eq!(response.data, value!({ "user": null, "version": "1.0", "ratio": null }));
assert_eq!(response.errors.len(), 2);

assert_eq!(Value::from_f64(f64::INFINITY), None);
assert_eq!(Value::try_from(0.5).unwrap(), value!(0.5));
# }
```

### The order of errors

The errors of a response are in the order of their fields in the query, and of the items of a list. They were in the order in which the fields ended. A test that sorted them, or looked for one with `any`, can read them by position:

Before:

```rust,ignore
let mut paths: Vec<_> = response.errors.iter().map(|err| format!("{:?}", err.path)).collect();
paths.sort();
```

Now:

```rust
# extern crate graphql_turbo;
# extern crate tokio;
# use std::time::Duration;
# use graphql_turbo::{Object, EmptyMutation, EmptySubscription, PathSegment, Result, Schema};
# struct Query;
#[Object]
impl Query {
    async fn slow(&self) -> Result<Option<i32>> {
        tokio::time::sleep(Duration::from_millis(5)).await;
        Err("slow".into())
    }
    async fn fast(&self) -> Result<Option<i32>> { Err("fast".into()) }
}
# #[tokio::main(flavor = "current_thread")]
# async fn main() {
# let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
let response = schema.execute("{ slow fast }").await;
assert_eq!(response.errors[0].path(), [PathSegment::Field("slow".to_string())]);
assert_eq!(response.errors[1].path(), [PathSegment::Field("fast".to_string())]);
# }
```

### Dates out of range

A date before the year 0 or after 9999, and a leap second, are an error at their field. Text such as `+10000-01-01` was written. Where such a date stands for "never", return `null`:

Before:

```rust,ignore
async fn expires(&self) -> NaiveDate { NaiveDate::MAX }
```

Now:

```rust
# extern crate graphql_turbo;
# extern crate tokio;
# extern crate chrono;
# use chrono::NaiveDate;
# use graphql_turbo::*;
# struct Query;
#[Object]
impl Query {
    async fn wrong(&self) -> Option<NaiveDate> { Some(NaiveDate::MAX) }
    async fn expires(&self) -> Option<NaiveDate> { Some(NaiveDate::MAX).filter(|day| *day != NaiveDate::MAX) }
}
# #[tokio::main(flavor = "current_thread")]
# async fn main() {
# let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
assert_eq!(schema.execute("{ wrong }").await.errors.len(), 1);
assert_eq!(schema.execute("{ expires }").await.into_result().unwrap().data, value!({ "expires": null }));
# }
```

### Cursors

The cursors that a client kept can be read. New ones differ in three ways:

- That of a `chrono::DateTime<Utc>` has its nanoseconds. It was cut to microseconds, so items within one microsecond had one cursor.
- A float that is infinite or not a number is refused, as a cursor and in an `OpaqueCursor`. The error of the float cursors is `connection::FloatCursorError` in place of `ParseFloatError`.
- An `OpaqueCursor` writes a float of 1e16 or more as `1e+21`, which was `1e21`. It is read as before.

An `OpaqueCursor` that a client sends is refused if its JSON has more than 10,000 values. There was no limit. Its error is `connection::OpaqueCursorError`, in place of a `Box<dyn Error + Send + Sync>`.

Before:

```rust,ignore
let cursor: String = at.encode_cursor();
let score: Result<f64, ParseFloatError> = f64::decode_cursor(text);
```

Now:

```rust
# extern crate graphql_turbo;
# extern crate chrono;
use chrono::{DateTime, Utc};
use graphql_turbo::connection::{CursorType, FloatCursorError};

let at = DateTime::from_timestamp(0, 123_456_789).unwrap();
assert_eq!(at.encode_cursor()?, "1970-01-01T00:00:00.123456789Z");
// One of async-graphql.
assert!(DateTime::<Utc>::decode_cursor("1970-01-01T00:00:00.123456Z").is_ok());

let score: Result<f64, FloatCursorError> = f64::decode_cursor("NaN");
assert!(score.is_err());
assert!(f64::NAN.encode_cursor().is_err());
# Ok::<_, graphql_turbo::Error>(())
```

### Subscriptions

- An item of a stream that is an `Err` ends the subscription after a response with the error, as the specification has it. The events after it were sent. For a failure after which the subscription goes on, [return it as a value](subscription.md#errors), in a union for example. An error in a field of an event does not end it.
- A resolver that fails, or an argument that is not accepted, refuses the subscription with one response.
- A subscription that is sent to `Schema::execute` is refused.
- Executable directives on the field of a subscription run for each event, as those on a field of a query do. They were ignored.

Before:

```rust,ignore
#[Subscription]
impl Subscription {
    // After an `Err`, the next prices are sent.
    async fn price(&self) -> impl Stream<Item = Result<i32>> { prices() }
}
```

Now:

```rust
# extern crate graphql_turbo;
# extern crate tokio;
# extern crate futures_util;
# use futures_util::{Stream, StreamExt, stream};
# use graphql_turbo::*;
#[derive(SimpleObject)]
struct Price { cents: i32 }

#[derive(SimpleObject)]
struct Unknown { reason: String }

#[derive(Union)]
enum Tick { Price(Price), Unknown(Unknown) }

# struct Query;
# #[Object]
# impl Query { async fn value(&self) -> i32 { 1 } }
# struct Subscription;
#[Subscription]
impl Subscription {
    // The first `Err` is the last event.
    async fn price(&self) -> impl Stream<Item = Result<i32>> {
        stream::iter([Ok(1), Err("closed".into()), Ok(2)])
    }

    // A failure as a value: the stream goes on.
    async fn tick(&self) -> impl Stream<Item = Tick> {
        stream::iter([
            Tick::Unknown(Unknown { reason: "closed".to_string() }),
            Tick::Price(Price { cents: 2 }),
        ])
    }
}
# #[tokio::main(flavor = "current_thread")]
# async fn main() {
# let schema = Schema::new(Query, EmptyMutation, Subscription).unwrap();
# assert_eq!(schema.execute_stream("subscription { price }").count().await, 2);
# assert_eq!(schema.execute_stream("subscription { tick { __typename } }").count().await, 2);
# }
```

A subscription has one field at its root. For two, send two operations:

Before:

```graphql
subscription { price tick { __typename } }
```

Now:

```graphql
subscription Price { price }
subscription Tick { tick { __typename } }
```

### Guards

- A field with its own guard now also needs the guard of its object to pass. The guard of the object is asked first. Its own guard replaced that of the object before. Add `skip_object_guard` to the field to keep the old behaviour:

  ```rust,ignore
  #[Object(guard = "SignedIn")]
  impl Query {
      #[graphql(guard = "HasKey", skip_object_guard)]
      async fn status(&self) -> &str { "ok" }
  }
  ```

- The guard of a struct with `SimpleObject` is for the fields of its `#[ComplexObject]` as well.
- The guard of a whole type cannot use the arguments of a field. Give such a guard to the fields that have the argument.
- The guard of a resolver with `#[graphql(entity)]`, and that of a field with `#[graphql(flatten)]`, are asked. Both were ignored, and so was the guard of the whole object for them.
- A guard is asked before the arguments it does not use are read, so a client that is not allowed to see a field gets the refusal, and not an error in such an argument. This is so for the fields of a `#[Subscription]` too.
- What `GuardExt::and` and `GuardExt::or` return has a name: `guard::And` and `guard::Or`. They are only in the module `guard`, not in the root of the crate.

### Limits on queries

`limit_depth`, `limit_complexity`, `limit_recursive_depth`, `limit_nested_selections`, `limit_directives`, `limit_nested_directives` and `limit_aliases` count the operation that runs, with its fragments. The other operations of the document do not count. These limits are checked first, so a request that passes one has that error only. `limit_directives` is for each place that can have directives: a field, a fragment, a spread of one, a variable and the operation, and not only a field, and is 32 unless you set it. An error about a limit has the `limit` in its extensions.

`limit_recursive_depth` counts fields only. Inline fragments and fragments that are spread do not count, but have a limit together with the fields, `limit_nested_selections`, which is 128 unless you set it. Neither can be more than its default, which is 32 for the fields, without the feature [`grow-stack`](limits.md#deeper-requests).

These have a default now. A request within what async-graphql allowed may be refused, so set the number that your clients need:

| Limit | Before | Default | Setter |
| --- | --- | --- | --- |
| Fields with selections in each other | 32, with each fragment as one more. Any number could be set | 32, which is also the most | `limit_recursive_depth` |
| Nested selection sets, of fields and fragments | 64, in the parser | 128, which is also the most | `limit_nested_selections` |
| Selections of an operation, with its fragments written out | None | 50,000 | `limit_selections` |
| Items of a document: selections, arguments, items of lists and others | None | 50,000 | `limit_document_items`. Or send long lists in the variables, which do not count |
| Input values that resolvers hold at the same time | None | 250,000 | `limit_input_values` |
| Input values that resolvers read in all | None | 10,000,000 | `limit_input_reads` |
| Length of a response | None | 64 MiB | `limit_response_bytes` |
| Errors of fields in a response | None | 10,000 | `limit_execution_errors` |
| Directives in one place | None | 32 | `limit_directives` |
| Custom directives of fields inside of each other | None | 64 | `limit_nested_directives` |
| The lists `fields`, `interfaces`, `possibleTypes` and `inputFields` of introspection in each other | None | 2 | `limit_introspection_depth` |

All of them are methods of `SchemaBuilder`, also for a dynamic schema. [Limits](limits.md) has the codes, and what exactly is counted. [`LimitMode::SafeMax`](limits.md#the-safe-maximum) raises them for a request or a schema that you trust.

- At most 2,048 fields and items of a request wait at once, and the next are begun as these are done. All of them were begun at once. No request is refused for this, but a `DataLoader` that is asked by more gets the keys in several batches. `limit_waiting` sets the number.
- The complexity of a field that is selected on an interface is the greatest that it has for one of the objects that implement it. It was 1 and that of its selections, so an operation that was below your `limit_complexity` may be above it now.
- A `Lookahead` has a field once that is in a fragment which is spread several times. It was there for each spread. After the first 1,048,576 of a request, the selections that resolvers look at with it count towards `limit_response_bytes`.

### Cache-Control

A response is cacheable if every field that needs a max age has one. A field needs one if it returns an object, an interface or a union, or if it is a field of a root object that returns a scalar or an enum. It is that of the field, or that of the type.

- If one has none, the header is `no-store`. Such a field was ignored before, so a response could be cached that should not be.
- `max_age = 0` means that the response is not stored. It was the same as no max age.
- `private` without a max age gives `no-store`.
- A header that a resolver sets takes the place of the one of the library, except for `Vary`, which has both. In a response with errors, `Cache-Control` is always the one of the library.
- `SchemaBuilder::default_max_age` is for the fields that have none.
- A field that is selected on an interface is cached as the strictest of the objects allows that implement it, and so is `__typename` on an interface or a union. Only what the interface said counted, so a response with something private could be sent as public.
- Only the operation that runs counts.
- A schema without any cache control gets no header, as before. A refused request has `no-store`, and so has a response with an error of a field, which had no header.

See [Cache control](cache_control.md).

Before:

```rust,ignore
#[Object]
impl Query {
    #[graphql(cache_control(max_age = 60))]
    async fn news(&self) -> i32 { 1 }

    // Ignored: the response had `max-age=60`.
    async fn weather(&self) -> i32 { 2 }
}
```

Now:

```rust
# extern crate graphql_turbo;
# extern crate tokio;
# use graphql_turbo::*;
# struct Query;
#[Object]
impl Query {
    #[graphql(cache_control(max_age = 60))]
    async fn news(&self) -> i32 { 1 }

    #[graphql(cache_control(max_age = 30))]
    async fn weather(&self) -> i32 { 2 }

    async fn user(&self) -> i32 { 3 }
}
# #[tokio::main(flavor = "current_thread")]
# async fn main() {
# let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
let header = async |document: &str| schema.execute(document).await.cache_control_header();
assert_eq!(header("{ news weather }").await.as_deref(), Some("max-age=30"));
assert_eq!(header("{ news user }").await.as_deref(), Some("no-store"));
# }
```

### The extension Tracing

Its spans and events have no values of a client or a resolver, which can be personal data: no `source` at the span `parse`, and at the event `error` a `code` and a `path` in place of the text. The spans `field` are at the level `DEBUG` in place of `INFO`, so a filter that wants them has `graphql_turbo::graphql=debug`. An error is one event, and not one for each object around it.

Before, with the document and the text of errors:

```rust,ignore
let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
    .extension(Tracing)
    .finish()
    .unwrap();
```

Now, for the same:

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# struct Query;
# #[Object]
# impl Query { async fn version(&self) -> &str { "1.0" } }
use graphql_turbo::extensions::{TellOptions, Tracing};

let options = TellOptions::new().with_document(true).with_error_messages(true);
let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
    .extension(Tracing::with_options(options))
    .finish()
    .unwrap();
```

### The extension OpenTelemetry

Its spans have no values of a client or a resolver either: no `graphql.source` and no `graphql.variables` at the span `parse`, and at the event `error` a `graphql.error.code` in place of the text as `graphql.error`. Each error is an event of the span `request` or `subscribe`, with its `graphql.error.path`, and also of the span of its field if that has one: a scalar has none by default. It is in the crate `graphql-turbo-extras`.

Before, with all of them:

```rust,ignore
OpenTelemetry::new(tracer)
```

Now, for the same:

```rust,ignore
OpenTelemetry::new(tracer).with_options(
    TellOptions::new()
        .with_document(true)
        .with_variables(true)
        .with_error_messages(true),
)
```

### The extensions Logger and ApolloTracing

`Logger` writes no values of a client or a resolver either. `[Execute]` has the type and the name of each operation, where it had the document with its variables, and `[Error]` the `code` and the `path`, where it had the message. It also writes the errors of parsing and validation, and those of a subscription. The target of its lines is `graphql-turbo`, which was `async-graphql`, so change a filter that names it.

Before, with the document and the text of errors:

```rust,ignore
let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
    .extension(Logger)
    .finish();
```

Now, for the same:

```rust,ignore
let options = TellOptions::new().with_document(true).with_error_messages(true);
let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
    .extension(Logger::with_options(options))
    .finish()?;
```

In the result of `ApolloTracing`, `startTime` and `endTime` end in `Z` and not in `+00:00`, and each `duration` is a number that is never `null` or negative.

### Federation

`_entities` answers each representation on its own. One that is not found is `null`, and one that fails is `null` with an error that has its index in the path. One failure left no data before, so a resolver may now say that there is no such entity:

Before:

```rust,ignore
#[graphql(entity)]
async fn user(&self, id: ID) -> Result<User> {
    find(&id).ok_or_else(|| "No such user".into())
}
```

Now:

```rust
# extern crate graphql_turbo;
# extern crate tokio;
# use graphql_turbo::*;
#[derive(SimpleObject)]
struct User { id: ID }

# struct Query;
#[Object]
impl Query {
    #[graphql(entity)]
    async fn user(&self, id: ID) -> Option<User> { (id == "1").then_some(User { id }) }
#     async fn value(&self) -> i32 { 1 }
}
# #[tokio::main(flavor = "current_thread")]
# async fn main() {
# let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
let response = schema.execute(r#"{
    _entities(representations: [{ __typename: "User", id: "1" }, { __typename: "User", id: "2" }]) {
        ... on User { id }
    }
}"#).await;
assert_eq!(response.data, value!({ "_entities": [{ "id": "1" }, null] }));
# }
```

The SDL of a subgraph also differs in its order and in what is escaped. Compose the new one once and look at the difference.

## Integrations

### The options of requests

`http::RequestOptions` has all limits of a request, with the `MultipartOptions` in it. In axum, they are the layer `GraphQLOptions` for the extractors, or `GraphQL::options`:

Before:

```rust,ignore
let app = Router::new()
    .route("/graphql", post(graphql))
    .layer(Extension(MultipartOptions::default().max_num_files(10)));
```

Now:

```rust
# extern crate graphql_turbo;
# extern crate graphql_turbo_axum;
# extern crate axum;
# use axum::{Router, routing::post};
# use graphql_turbo::*;
use graphql_turbo::http::{MultipartOptions, RequestOptions};
use graphql_turbo_axum::{GraphQL, GraphQLOptions, GraphQLRequest};

# struct Query;
# #[Object]
# impl Query { async fn value(&self) -> i32 { 1 } }
# let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
# async fn graphql(_request: GraphQLRequest) {}
let options = RequestOptions::default().multipart(MultipartOptions::default().max_num_files(10));
let app: Router = Router::new()
    .route("/graphql", post(graphql))
    .layer(GraphQLOptions(options.clone()))
    .route_service("/simple", GraphQL::new(schema).options(options));
```

In actix-web, they are in the `app_data`, without `web::Data`. `MultipartOptions` alone are not read there, so put them into the `RequestOptions`:

Before:

```rust,ignore
let app = App::new().app_data(MultipartOptions::default().max_num_files(10));
```

Now:

```rust
# extern crate graphql_turbo;
# extern crate actix_web;
use actix_web::App;
use graphql_turbo::http::{MultipartOptions, RequestOptions};

let options = RequestOptions::default()
    .max_json_size(1024 * 1024)
    .multipart(MultipartOptions::default().max_num_files(10));
let app = App::new().app_data(options);
```

The fields of `MultipartOptions` are private. Each is set with the function of its name: `options.max_num_files = Some(10)` is `options.max_num_files(10)`.

The WebSockets of actix-web use a channel of `tokio` in place of `async-channel`, which changes nothing in your code.

**A handler without the type of the schema.** `GraphQL` and `GraphQLSubscription` have no type parameters. Leave them out where your code names one of these types:

Before:

```rust,ignore
fn endpoint(schema: AppSchema) -> GraphQL<AppSchema> {
    GraphQL::new(schema)
}
```

Now:

```rust
# extern crate graphql_turbo;
# extern crate graphql_turbo_axum;
# use graphql_turbo::*;
use graphql_turbo_axum::GraphQL;

# struct Query;
# #[Object]
# impl Query { async fn value(&self) -> i32 { 1 } }
# type AppSchema = Schema<Query, EmptyMutation, EmptySubscription>;
fn endpoint(schema: AppSchema) -> GraphQL {
    GraphQL::new(schema)
}
```

**A WebSocket for an integration of your own.** Implement `http::WsTransport` for the socket of the server, and serve it with `http::WebSocketConnection`, which has the limits, the timers and the close codes that an integration had to write itself. `http::IncomingRequest` does the same for a request over HTTP. See [a server of your own](http_requests.md#a-server-of-your-own).

`WsMessage::Close` has a `WsCloseCode` in place of a number, whose `code()` is the number, and `into_text` and `into_close` return an `Option` in place of `unwrap_text` and `unwrap_close`. New variants are `Ping`, `Pong` and `Part`, which is one frame of a text of more than 16 KiB.

**The names of the WebSocket protocols.** The variants of `http::WebSocketProtocols` are named as in the header `Sec-WebSocket-Protocol`: `GraphQLWS` is `GraphqlTransportWs`, and `SubscriptionsTransportWS` is `GraphqlWs`. The compiler suggests `GraphqlWs` for `GraphQLWS`, and that is the other protocol. The error of `from_str` is `http::UnknownWebSocketProtocol`.

**`multipart/mixed` in a handler of your own.** `http::create_multipart_mixed_stream` is gone. `http::Exchange`, which `http::IncomingRequest` returns, decides whether the client wants parts and answers with them. `http::is_accept_multipart_mixed(accept)` is `http::accepts_multipart_mixed([accept])`.

**The parts of `multipart/mixed`.** Each part of a [subscription over HTTP](integrations_to_axum.md#subscriptions) has its result as the `payload`, `{"payload":{"data":..}}`, as the protocol says. It was the bare result, so a client that reads the parts itself has to change. The response ends when the client takes nothing of it for 30 seconds, where the server waited without an end. The part `{}`, which keeps the connection, comes when nothing was sent for 30 seconds, and not every 30 seconds. `RequestOptions::multipart_response` sets both times. A client that prefers JSON to `multipart/mixed` in its `Accept` header gets JSON.

**An `Executor` of your own.** The trait has a new method, `limit_mode`. An executor around a schema returns that of the schema. Without it, its WebSocket connections have the limits of `LimitMode::Strict`, whatever the schema says.

### One way to serve a WebSocket

A connection is served by `GraphQLSubscription` in both integrations, and by `http::WebSocketConnection` with another server. A handler that upgraded the connection to give it data of its own starts it with `GraphQLSubscription::start_with_data`.

| Before | Now |
| --- | --- |
| `GraphQLProtocol` of `async-graphql-axum` | Nothing. `GraphQLSubscription` chooses the protocol from the headers itself |
| `GraphQLWebSocket::new(stream, schema, protocol).serve()` in a handler | `subscriptions.start(parts)`, where `subscriptions` is a `GraphQLSubscription` in the state of the router and `parts` the extractor `http::request::Parts` |
| `GraphQLWebSocket::with_data` | `subscriptions.start_with_data(parts, data)`, or `GraphQLSubscription::request_data` if nothing has to be waited for |
| `GraphQLWebSocket::on_connection_init`, `on_ping` and `keepalive_timeout` | `on_connection_init`, `on_ping` and `keepalive_interval` of `http::WebSocketOptions`, which `GraphQLSubscription::options` takes |
| `GraphQLWebSocket::new_with_pair`, for a sink and a stream | `http::MessageTransport`, served with `http::WebSocketConnection` |
| `http::WebSocket::new` and `from_message_stream`, for a stream of messages | `http::WebSocketConnection`, served on a `http::WsTransport`. `http::MessageTransport` makes one of a stream and something that sends |
| `http::ClientMessage` | Nothing. `http::WebSocketConnection` takes the messages as they came |
| `WebSocketUpgrade::max_message_size` and its other settings in the handler | `max_json_size` of the `RequestOptions`, and `max_frame_size` and `read_buffer_size` of the `WebSocketOptions` |

Before:

```rust,ignore
async fn subscribe(
    State(schema): State<AppSchema>,
    headers: HeaderMap,
    protocol: GraphQLProtocol,
    upgrade: WebSocketUpgrade,
) -> Response {
    let mut data = Data::default();
    data.insert(session(&headers).await);
    upgrade
        .protocols(ALL_WEBSOCKET_PROTOCOLS)
        .on_upgrade(move |stream| {
            GraphQLWebSocket::new(stream, schema, protocol)
                .with_data(data)
                .serve()
        })
}

let app = Router::new().route("/ws", get(subscribe)).with_state(schema);
```

Now:

```rust
# extern crate graphql_turbo;
# extern crate graphql_turbo_axum;
# extern crate axum;
# use graphql_turbo::*;
use axum::{
    Router, extract::State,
    http::{HeaderMap, request::Parts},
    response::Response, routing::get,
};
use graphql_turbo_axum::GraphQLSubscription;

# struct Session;
# async fn session(_: &HeaderMap) -> Session { Session }
async fn subscribe(State(subscriptions): State<GraphQLSubscription>, parts: Parts) -> Response {
    let mut data = Data::default();
    data.insert(session(&parts.headers).await);
    subscriptions.start_with_data(parts, data).await
}

# fn app(schema: impl Executor) -> Router {
let app = Router::new()
    .route("/ws", get(subscribe))
    .with_state(GraphQLSubscription::new(schema));
# app
# }
```

With actix-web, `GraphQLSubscription::start_with_data` takes the request, the payload and the data.

### What a real port ran into

**Data of the HTTP request without a handler.** A handler of a query whose only purpose is to pass a header or an extension on still works. `GraphQL::request_data` does that too, and so does `GraphQLSubscription::request_data` for a connection. The services take less to compile, since axum compiles a handler again for its types. See [the chapter on axum](integrations_to_axum.md#services-and-handlers).

Before, and still possible:

```rust,ignore
async fn graphql(
    State(schema): State<AppSchema>,
    headers: HeaderMap,
    request: GraphQLRequest,
) -> GraphQLResponse {
    schema.execute(request.into_inner().data(headers)).await.into()
}

let app = Router::new().route("/graphql", post(graphql)).with_state(schema);
```

Now:

```rust
# extern crate graphql_turbo;
# extern crate graphql_turbo_axum;
# extern crate axum;
# use graphql_turbo::*;
# #[derive(Default, SimpleObject)]
# struct Query { a: i32 }
# let schema = Schema::build(Query::default(), EmptyMutation, EmptySubscription).finish().unwrap();
use axum::{Router, routing::post_service};
use graphql_turbo_axum::GraphQL;

let service = GraphQL::new(schema).request_data(|parts, data| {
    data.insert(parts.headers.clone());
});
let app: Router = Router::new().route("/graphql", post_service(service));
```

**The settings of WebSockets.** They are in `http::WebSocketOptions`, for both integrations, and `GraphQLSubscription::options` takes them: `on_connection_init`, `on_ping`, `keepalive_interval`, which was `keepalive_timeout`, and [all others](websockets.md#limits).

**Callbacks of a subscription in actix-web.** `GraphQLSubscription` serves any number of connections, so it calls `on_connection_init` and `on_ping` more than once: they are `Fn`, and clone what they give to their future. `with_data` is an argument of `start_with_data`. It can also be built once, given to `web::get().to(..)`, and take data from the HTTP request with `request_data`.

Before:

```rust,ignore
GraphQLSubscription::new(schema)
    .with_data(data)
    .on_connection_init(move |payload| async move { connect(pool, payload).await })
    .start(&request, payload)
```

Now:

```rust
# extern crate graphql_turbo_actix_web;
# extern crate graphql_turbo;
# extern crate actix_web;
# use actix_web::{HttpRequest, HttpResponse, web};
# use graphql_turbo::{*, http::WebSocketOptions};
# use graphql_turbo_actix_web::GraphQLSubscription;
# #[derive(Clone)]
# struct Pool;
# async fn connect(_: Pool, _: Value) -> Result<Data> { Ok(Data::default()) }
# fn start(schema: impl Executor, pool: Pool, data: Data, request: HttpRequest, payload: web::Payload) -> actix_web::Result<HttpResponse> {
let options = WebSocketOptions::default();
GraphQLSubscription::new(schema)
    .options(options.on_connection_init(move |payload| connect(pool.clone(), payload)))
    .start_with_data(&request, payload, data)
# }
```

**A layer after another on one route.** With `axum::Extension(options)` as the second `.layer` of a `MethodRouter`, the compiler cannot tell the error type of the first (``type annotations needed``). `GraphQLOptions` of the axum integration needs no type:

```rust
# extern crate graphql_turbo_axum;
# extern crate graphql_turbo;
# extern crate axum;
# use axum::{Router, extract::DefaultBodyLimit, routing::post};
use graphql_turbo::http::RequestOptions;
use graphql_turbo_axum::{GraphQLOptions, GraphQLRequest};

# async fn graphql(_request: GraphQLRequest) {}
let options = RequestOptions::default().max_json_size(64 * 1024 * 1024);
let app: Router = Router::new().route(
    "/graphql",
    post(graphql)
        .layer(DefaultBodyLimit::max(64 * 1024 * 1024))
        .layer(GraphQLOptions(options)),
);
```

**The names of the root types in an extension.** The texts of a `registry::Registry` are a `registry::Text`, which is a `Cow<'static, str>` and has no `as_str`:

Before:

```rust,ignore
let query = registry.query_type.as_str();
```

Now:

```rust
# extern crate graphql_turbo;
use graphql_turbo::registry::Registry;

fn query(registry: &Registry) -> &str {
    &registry.query_type
}
```

**The types of a registry.** `Registry::types` is a `graphql_turbo::hash::IndexMap`. It is read as before, and in a finished schema it is still in the order of the names. Only its type has to be written in another way, and it has no `range`:

Before:

```rust,ignore
fn connections(types: &BTreeMap<String, MetaType>) -> usize {
    let types = types.range("A".to_string().."N".to_string());
    types.filter(|(name, _)| name.ends_with("Connection")).count()
}
```

Now:

```rust
# extern crate graphql_turbo;
use graphql_turbo::{
    hash::IndexMap,
    registry::{MetaType, Text},
};

fn connections(types: &IndexMap<Text, MetaType>) -> usize {
    let types = types.iter().filter(|(name, _)| ("A".."N").contains(&&***name));
    types.filter(|(name, _)| name.ends_with("Connection")).count()
}
```

**The fields of a registry.** `MetaField`, `MetaInputValue` and `MetaEnumValue` have functions in place of public fields. A text is a `&str`, and a list a slice. `new` makes one, and a function whose name starts with `set_` changes a part. The arguments of a field are changed through `args_mut`.

Before:

```rust,ignore
field.deprecation.is_deprecated() && field.name.starts_with("old")
field.description = Some("Its number".to_string());
```

Now:

```rust
# extern crate graphql_turbo;
use graphql_turbo::registry::MetaField;

fn is_old(field: &MetaField) -> bool {
    field.deprecation().is_deprecated() && field.name().starts_with("old")
}

fn describe(field: &mut MetaField) {
    field.set_description(Some("Its number".into()));
}
```

**What a type of a registry has.** A variant of `MetaType` has only what is of its kind, as `fields`, `possible_types`, `enum_values` and `input_fields`. What any type has is read with a function and changed with one whose name starts with `set_`. A type is made with the builder of its kind: `ScalarBuilder`, `ObjectBuilder`, `InterfaceBuilder`, `UnionBuilder`, `EnumBuilder` or `InputObjectBuilder`.

Before:

```rust,ignore
let MetaType::Object { name, keys, directive_invocations, .. } = ty else {
    return;
};
if name == "User" && keys.is_none() {
    directive_invocations.push(shareable);
}
```

Now:

```rust
# extern crate graphql_turbo;
use graphql_turbo::{
    hash::IndexMap,
    registry::{MetaDirectiveInvocation, MetaField, MetaType, ObjectBuilder, Text},
};

fn share(ty: &mut MetaType, shareable: MetaDirectiveInvocation) {
    if matches!(ty, MetaType::Object { .. }) && ty.name() == "User" && ty.keys().is_empty() {
        ty.set_directive_invocations(vec![shareable]);
    }
}

fn object(name: Text, fields: IndexMap<Text, MetaField>) -> MetaType {
    ObjectBuilder::new(name, fields)
        .tags(vec!["internal".into()])
        .build()
}
```

**Uploads as bytes.** A file may be on disk now, so reading `UploadValue::content` blocks the thread. `into_async_read` does not:

```rust
# extern crate graphql_turbo;
use graphql_turbo::{Context, Result, Upload, futures_util::AsyncReadExt};

async fn read(ctx: &Context<'_>, file: Upload) -> Result<Vec<u8>> {
    let upload = file.value(ctx)?;
    if upload.size() > 1024 * 1024 {
        return Err("The file is too large".into());
    }
    let mut bytes = Vec::new();
    upload.into_async_read().read_to_end(&mut bytes).await?;
    Ok(bytes)
}
```

**A payload of a WebSocket without a type.** Code that looks into a `serde_json::Value` can keep doing so, with the feature `serde_json`:

Before:

```rust,ignore
let subscription = GraphQLWebSocket::new(stream, schema, protocol)
    .on_connection_init(|value: serde_json::Value| async move {
        let mut data = Data::default();
        data.insert(value["token"].to_string());
        Ok(data)
    });
```

Now:

```rust
# extern crate graphql_turbo;
# use graphql_turbo::{Data, Result, Value};
async fn on_connection_init(value: Value) -> Result<Data> {
    let value = value.into_json()?;
    let mut data = Data::default();
    data.insert(value["token"].to_string());
    Ok(data)
}
```

### Batches with actix-web

The handler `GraphQL` answers a list of requests with a list of responses, as that of axum does. It refused one, which `allow_batch(false)` still does.

Before, for a server that takes no batches:

```rust,ignore
let app = App::new().service(web::resource("/").to(GraphQL::new(schema)));
```

Now:

```rust
# extern crate graphql_turbo_actix_web;
# extern crate graphql_turbo;
# extern crate actix_web;
# use graphql_turbo::{EmptyMutation, EmptySubscription, Object, Schema};
# struct Query;
# #[Object]
# impl Query { async fn version(&self) -> &str { "1.0" } }
# let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
use actix_web::{App, web};
use graphql_turbo::http::RequestOptions;
use graphql_turbo_actix_web::GraphQL;

let app = App::new()
    .app_data(RequestOptions::default().allow_batch(false))
    .service(web::resource("/").to(GraphQL::new(schema)));
```

### HTTP statuses and content types

A request that was executed has status 200, also with errors in it. One that is refused before has a status of its own, and its response has no `data`; that was `null`:

| Status | When |
| --- | --- |
| 400 | The body is not JSON, the document does not parse, or the header of the next section is missing |
| 422 | The document, the variables or the name of the operation do not fit, a limit is passed, or the JSON is no GraphQL request |
| 405 | A mutation or a subscription with `GET`, or a method other than `GET` and `POST` |
| 406 | The client accepts neither `application/json` nor `application/graphql-response+json` |
| 413 | The JSON or a file is larger than its limit, or there are too many values, files, parts or headers |
| 415 | The content type is not JSON, or `multipart/form-data` without the feature for it, or the body is encoded |

- A `POST` needs the content type `application/json`. Any type, and none, was read as JSON.
- A refusal is sent as `application/graphql-response+json` unless the client only accepts `application/json`. All types have `charset=utf-8`.
- The body is a GraphQL response in each case. The axum integration sent plain text for a request that it could not read.

Some clients take any status but 200 for a failure of the network, and do not show the errors. For these, `RequestOptions::legacy_status(true)` answers every GraphQL request that could be read with status 200 and `application/json`, unless the client prefers `application/graphql-response+json`:

```rust
# extern crate graphql_turbo;
use graphql_turbo::http::RequestOptions;

let options = RequestOptions::default().legacy_status(true);
```

In axum, pass the options with `GraphQL::new(schema).options(options)`, or with the layer `graphql_turbo_axum::GraphQLOptions(options)` for the extractors. In actix-web, use `App::new().app_data(options)`, without `web::Data`.

### Uploads and GET need a header

A web page of anybody can send a multipart request, or a `GET` request, with the cookies of your user. Both need the header `x-graphql-turbo-preflight` or `apollo-require-preflight` with a value such as `1`, which makes the browser ask your server first. Without it, the status is 400 and the code `PREFLIGHT_REQUIRED`.

```text
curl https://example.com/graphql \
  -H 'x-graphql-turbo-preflight: 1' \
  -F operations='{"query":"mutation ($file: Upload!) { add(file: $file) }","variables":{"file":null}}' \
  -F map='{"0":["variables.file"]}' \
  -F 0=@picture.png
```

A `GET` request may have the content type `application/json` instead. The page of `GraphiQLSource` sends `POST` requests and needs nothing. If a page of yours on another origin sends such requests, allow the header in the CORS settings of the server. `RequestOptions::also_preflight_headers` adds other headers, `only_preflight_headers` replaces the two, and `RequestOptions::preflight_check(false)` turns the check off. Do that only if the server does not rely on cookies, on other credentials that a browser adds by itself, or on being in a private network.

### Limits

These had no limit unless you set one:

| Limit | Default | Setter |
| --- | --- | --- |
| JSON of a request, and the `operations` and the `map` of an upload | 16 MiB | `RequestOptions::max_json_size` |
| Values in that JSON | 250,000 | `RequestOptions::max_json_values` |
| Requests in a batch | 1,000 | `RequestOptions::max_batch_size`, `RequestOptions::allow_batch` |
| One uploaded file | 256 MiB | `MultipartOptions::max_file_size` |
| Files of a request | 64 | `MultipartOptions::max_num_files` |
| All files of a request | 1 GiB | `MultipartOptions::max_upload_size` |
| All files of a request without `tempfile`, which are in memory | 64 MiB | `MultipartOptions::max_upload_memory` |

```rust
# extern crate graphql_turbo;
use graphql_turbo::http::{MultipartOptions, RequestOptions};

let options = RequestOptions::default()
    .max_json_size(1024 * 1024)
    .multipart(MultipartOptions::default().max_file_size(2 * 1024 * 1024 * 1024));
```

The `DefaultBodyLimit` of axum does not apply to the handler or the extractors. If you had raised it, set `max_json_size` to the same. `max_num_files` counts files; it was a limit on the size of the whole request. A number or `None` is accepted for the limits on files.

An upload is also refused if it has a file that the `map` does not name, two parts of one name, a `map` that names a file twice, or a `map` with a path that leads to no variable. These parts were dropped, or the last one won. A client has to send the variable of a file, usually as `null`. `Request::set_upload` returns whether there is such a variable.

### Encoded bodies

A body with a `Content-Encoding` that nothing in front of the handler decoded is refused with status 415 and the code `UNSUPPORTED_CONTENT_ENCODING`. It was read as if it were JSON. A part of an upload with a `Content-Transfer-Encoding` such as `base64` is refused with `UPLOAD_ENCODING_NOT_SUPPORTED`. It was stored in its encoded form. The chapters on [axum](integrations_to_axum.md) and [actix-web](integrations_to_actix_web.md) show the order of the layers for compression.

### WebSockets

With the protocol `graphql-transport-ws`:

| Close code | When | Before |
| --- | --- | --- |
| 1009 | A message with more than `max_json_size` bytes or `max_json_values` values | |
| 3008 | Nothing from the client in the time of `keepalive_interval`, 30 seconds by default | It could stay connected |
| 4400 | A message that is not of the protocol, has no `query`, or has an id of more than 1,024 bytes | 1002 |
| 4401 | `subscribe` before the connection is accepted | 1011 |
| 4403 | `on_connection_init` returned an error | 1002 |
| 4408 | No `connection_init` in time | |
| 4409 | An id that is in use | The new operation took its place |
| 4429 | A second `connection_init` | |

- The time for `connection_init` is 3 seconds in both integrations and with both protocols. `WebSocketOptions::connection_init_timeout` changes it.
- An operation that is refused ends with one `error` message, and no longer with a `next` and a `complete`.
- A client that takes nothing of a message for 30 seconds is let go, with all of its operations. `WebSocketOptions::write_timeout` changes this, and `None` turns it off. The server used to wait without an end.
- A connection has at most 200 operations at once, set with `max_operations`, and 10,000 with `LimitMode::SafeMax`. One more ends with an `error` message with the code `TOO_MANY_OPERATIONS`.
- The requests of these operations hold at most about 64 MiB together, set with `max_operations_size`. One more ends in the same way, with the code `OPERATIONS_TOO_LARGE`. For a query, 40 bytes are counted for each of its bytes, as its document stays until the operation ends.
- With `GraphQLSubscription`, a message has at most `max_json_size` of the `RequestOptions`, which is 16 MiB. In axum it was 64 MiB. A message that is sent as one frame has at most 1 MiB, where axum had 16 MiB. [`WebSocketOptions::max_frame_size`](websockets.md#the-size-of-a-message) raises this.
- A web page of another host or port than that of the request is refused with status 403. Set `WebSocketOptions::origin_policy` if [your pages are elsewhere](websockets.md#pages-of-other-sites). There was no check.
- The server asks a client [every 30 seconds](websockets.md#clients-that-are-gone) whether it is there, and closes the connection if no answer comes. A client of `graphql-transport-ws` has to answer `ping` with `pong`, as its protocol says. `keepalive_interval(None)` turns this off. actix-web sent a ping frame every 5 seconds and waited 10 seconds for the answer. With the older protocol `graphql-ws` the server also sends `ka` messages.
- A message of more than 16 KiB is sent in several frames. A client that reads frames itself has to put them together, as the protocol says.
- A client that names both protocols gets `graphql-transport-ws`. With axum it got the one that it named first.

A client that takes longer for `connection_init`, before and now:

```rust,ignore
GraphQLWebSocket::new(stream, schema, protocol).serve()
```

```rust
# extern crate graphql_turbo;
# extern crate graphql_turbo_axum;
# use std::time::Duration;
# use graphql_turbo::Executor;
use graphql_turbo::http::WebSocketOptions;
use graphql_turbo_axum::GraphQLSubscription;

# fn subscriptions(schema: impl Executor) -> GraphQLSubscription {
let options = WebSocketOptions::default().connection_init_timeout(Duration::from_secs(10));
GraphQLSubscription::new(schema).options(options)
# }
```

## The parser

This is for code that uses `graphql-turbo-parser` itself, or `graphql_turbo::parser`, which is the same. `parser::Value` is a value that may have variables, such as `Field::get_argument` returns. `graphql_turbo::Value` is one without them, and `graphql_turbo::ConstValue` is the same type. You need no dependency on `graphql-turbo-value` for these names.

| Before | Now |
| --- | --- |
| `Error::Syntax { message, start, end }` | `Error::Syntax { kind, pos }`. The text is that of `kind` |
| `Error::RecursionLimitExceeded` | It has a `pos`, and is for values and types. Selection sets have `Error::TooManyNestedSelections` |
| `Pos { line: usize, column: usize }` | Both are `u32` |
| A `Vec` for directives, arguments and selections | A `Shared`, which reads like a slice. `Shared::to_mut` gives the `Vec` to change |
| `HashMap` for fragments and operations | An `IndexMap` in the order of the document, see [Maps](#maps) |
| `DirectiveDefinition { .. }`, `SchemaDefinition { .. }` and others as a literal | New fields: `description`, `directives`, `extend` |

Before:

```rust,ignore
match parse_query(source) {
    Err(Error::Syntax { message, start, .. }) => eprintln!("{}: {message}", start.line),
    Err(err) => eprintln!("{err}"),
    Ok(mut document) => {
        if let DocumentOperations::Multiple(operations) = &mut document.operations {
            operations.get_mut("A").unwrap().node.directives.clear();
        }
    }
}
```

Now:

```rust
# extern crate graphql_turbo;
use graphql_turbo::parser::{Error, parse_query, types::DocumentOperations};

let Err(Error::Syntax { kind, pos }) = parse_query("{ a(b: ) }") else { panic!() };
assert_eq!((pos.line, pos.column), (1, 8));
eprintln!("{}: {kind}", pos.line);

let mut document = parse_query("query A @log { a }").unwrap();
if let DocumentOperations::Multiple(operations) = &mut document.operations {
    let operation = &mut operations["A"];
    assert_eq!(operation.node.directives.len(), 1);
    operation.node.directives.to_mut().clear();
}
```

Some documents are read differently. A keyword has to be a whole name, `queryA { a }` is refused; so are `query () { a }`, a fragment named `on`, `[01]`, a field twice in an input object, and directives of a variable before its default. `\u{1F600}` in a string is a character. `\"""` in a block string stands for `"""`.

## What is gone

| Gone | Use |
| --- | --- |
| The integrations for poem, rocket, warp and tide | axum or actix-web, or the functions of `graphql_turbo::http` in an integration of your own |
| WebAssembly as a target | |
| The feature `http2` of the actix-web integration, a default | The feature `http2` of `actix-web` itself, in your own manifest |
| The extension `ApolloPersistedQueries` with `CacheStorage` and `LruCacheStorage` | [`SchemaBuilder::persisted_queries`](persisted_queries.md) |
| The feature `boxed-trait` | Nothing. The hooks of extensions are always boxed |
| The option `SDLExportOptions::include_specified_by` | Nothing. `@specifiedBy` is always written |

From 7.x, these are gone as well. The release candidates of 8.0.0 had already removed them:

| Gone | Use |
| --- | --- |
| The pages of GraphQL Playground and Altair | `http::GraphiQLSource`, with the feature `graphiql` |
| `GraphiQLSource::plugins` | |
| The validators `email`, `url`, `ip`, `uuid` and `min_password_strength` | `EmailAddress` of `graphql-turbo-extras`, `url::Url`, `std::net::IpAddr`, `uuid::Uuid`, or a `custom` validator |
| The feature `bigdecimal` | [`BigDecimal`](custom_scalars.md#numbers-of-any-size) of the feature `big-numbers`, whose text the crate reads. An argument with a point has to be text, `"1.5"` |
| The features `bson`, `cbor`, `hashbrown` and `smol_str` | A [custom scalar](custom_scalars.md) |
| The extension `OpenTelemetry` of the main crate | The one of `graphql-turbo-extras`, with its feature `opentelemetry` |
| The feature `custom-error-conversion` | The trait `ErrorExtensions` |
| The features `tokio-sync`, `tokio-timer` and `unblock` | `tokio` for the timer; `tempfile` uses the threads of tokio |

### Exports that are gone

`async_graphql::async_trait` and `async_graphql::static_assertions_next` are not exported. Nothing in this library needs them. If your own traits do, depend on `async-trait` directly.

Before:

```rust,ignore
#[async_graphql::async_trait::async_trait]
trait Store {
    async fn get(&self, id: u64) -> Option<String>;
}
```

Now:

```rust
# extern crate graphql_turbo;
use graphql_turbo::BoxFuture;

trait Store: Send + Sync {
    fn get(&self, id: u64) -> BoxFuture<'_, Option<String>>;
}
# fn _is_dyn(_: &dyn Store) {}
```

These are gone as well, and only matter to code that named them:

| Gone | Use |
| --- | --- |
| `FieldError`, `FieldResult` | `Error`, `Result` |
| `MergedObject` and `MergedObjectTail`, the types | `#[derive(MergedObject)]` as before |
| `resolver_utils::EnumItem`, `enum_name_of` | [`EnumType::NAMES` and `VALUES`](#the-items-of-an-enum) |
| `RAW_VALUE_TOKEN` | The feature `raw_value`, which turns on `serde_json` |
| `num_traits::AsPrimitive` for validators | [`validators::Number`](#numbers-of-your-own) |
| `ContainerType`, the trait `ComplexObject`, `VisitorContext`, `QueryEnv`, `extensions::Extensions`, `registry::MetaTypeId` and `MetaTypeName` | Nothing. Only the macros used them, and the [changelog](https://github.com/scryer-media/graphql-turbo/blob/main/CHANGELOG.md) has the rest of these names |
| `schema_env`, `query_env`, `with_field`, `with_selection_set`, `set_error_path` and others of a `Context` | Nothing. They were hidden, and for the code of the macros |

### An integration that is gone

From poem, rocket, warp or tide to axum:

Before:

```rust,ignore
let app = Route::new().at("/graphql", get(graphiql).post(async_graphql_poem::GraphQL::new(schema)));
Server::new(TcpListener::bind("0.0.0.0:8000")).run(app).await
```

Now:

```rust,no_run
# extern crate graphql_turbo;
# extern crate graphql_turbo_axum;
# extern crate axum;
# extern crate tokio;
use axum::{Router, response::{Html, IntoResponse}, routing::get, serve::ListenerExt};
use graphql_turbo::{*, http::GraphiQLSource};
use graphql_turbo_axum::GraphQL;

# struct Query;
# #[Object]
# impl Query { async fn value(&self) -> i32 { 1 } }
async fn graphiql() -> impl IntoResponse {
    Html(GraphiQLSource::build().endpoint("/graphql").finish())
}

# #[tokio::main]
# async fn main() -> std::result::Result<(), Box<dyn std::error::Error>> {
let schema = Schema::build(Query, EmptyMutation, EmptySubscription).finish()?;
let app = Router::new().route("/graphql", get(graphiql).post_service(GraphQL::new(schema)));
let listener = tokio::net::TcpListener::bind("0.0.0.0:8000").await?.tap_io(|connection| {
    let _ = connection.set_nodelay(true);
});
axum::serve(listener, app).await?;
# Ok(())
# }
```

### GraphQL Playground

Before:

```rust,ignore
let page = playground_source(GraphQLPlaygroundConfig::new("/graphql").subscription_endpoint("/ws"));
```

Now:

```rust
# extern crate graphql_turbo;
use graphql_turbo::http::GraphiQLSource;

let page = GraphiQLSource::build().endpoint("/graphql").subscription_endpoint("/ws").finish();
```

### The extension for persisted queries

Before:

```rust,ignore
let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
    .extension(ApolloPersistedQueries::new(LruCacheStorage::new(256)))
    .finish();
```

Now:

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
use graphql_turbo::persisted_queries::PersistedQueries;

# struct Query;
# #[Object]
# impl Query { async fn value(&self) -> i32 { 1 } }
let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
    .persisted_queries(PersistedQueries::Automatic { store: None })
    .document_cache(DocumentCacheOptions { entries: 256, ..Default::default() })
    .finish()?;
# Ok::<_, SchemaError>(())
```

### Persisted queries

The protocol of the clients is the same: `extensions.persistedQuery` with a `sha256Hash`. The answers have codes: `PERSISTED_QUERY_NOT_FOUND` and `PERSISTED_QUERY_NOT_SUPPORTED` with status 200, so that a client sends the text, and `PERSISTED_QUERY_HASH_MISMATCH`, `PERSISTED_QUERY_INVALID` or `PERSISTED_QUERY_NOT_IN_LIST` for a refusal. The first two have the messages `PersistedQueryNotFound` and `PersistedQueryNotSupported`, which Apollo's clients look for. A query is registered only after it passed the validation.

An extension that reads the hash finds it in `Request::persisted_query`. It is not in `Request::extensions` any more, which is a `BTreeMap` in place of a `HashMap`.

Before:

```rust,ignore
let hash = request.extensions.get("persistedQuery");
request.extensions = Extensions(HashMap::from([("name".to_string(), value!(1))]));
```

Now:

```rust
# extern crate graphql_turbo;
# use std::collections::BTreeMap;
# use graphql_turbo::*;
# let mut request = Request::new("{ value }");
let hash = request.persisted_query.map(|hash| hash.to_string());
request.extensions = BTreeMap::from([("name".to_string(), value!(1))]).into();
# assert_eq!(hash, None);
```

Without the feature or with `PersistedQueries::Off`, a request that only has a hash gets `PERSISTED_QUERY_NOT_SUPPORTED`. It was a syntax error.

### Validators that are gone

A type says more than a validator, and clients see it in the schema. For the rest, write the check:

Before:

```rust,ignore
async fn allow(
    &self,
    #[graphql(validator(ip))] address: String,
    #[graphql(validator(uuid))] user: String,
    #[graphql(validator(min_password_strength = 3))] password: String,
) -> bool { true }
```

Now:

```rust
# extern crate graphql_turbo;
# use std::net::IpAddr;
# use graphql_turbo::*;
fn strong(password: &String) -> Result<(), &'static str> {
    if password.chars().count() < 12 { Err("at least 12 characters") } else { Ok(()) }
}

# struct Query;
#[Object]
impl Query {
    async fn allow(
        &self,
        address: IpAddr,
        user: Uuid,
        #[graphql(secret, validator(custom = "strong"))] password: String,
    ) -> bool { true }
}
```

### Scalars of other crates

`BigDecimal` of the feature `big-numbers` takes the place of the one of the crate `bigdecimal`. It has no arithmetic: its text is for the crate you calculate with. A client sends `"1.5"`, as a JSON number with a point is not exact.

Before:

```rust,ignore
async fn price(&self, net: bigdecimal::BigDecimal) -> bigdecimal::BigDecimal { net * 2 }
```

Now:

```rust
# extern crate graphql_turbo;
# extern crate tokio;
# use graphql_turbo::*;
# struct Query;
#[Object]
impl Query {
    async fn price(&self, net: BigDecimal) -> BigDecimal { net }
}
# #[tokio::main(flavor = "current_thread")]
# async fn main() {
# let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
assert!(schema.execute(r#"{ price(net: "1.5") }"#).await.is_ok());
assert!(schema.execute("{ price(net: 1.5) }").await.is_err());
# }
```

For a type of `bson`, `smol_str` or another crate, write a scalar around it:

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# struct SmolStr(String);
# impl SmolStr {
#     fn new(text: &str) -> Self { Self(text.to_string()) }
#     fn as_str(&self) -> &str { &self.0 }
# }
struct Text(SmolStr);

#[Scalar]
impl ScalarType for Text {
    fn parse(value: Value) -> InputValueResult<Self> {
        match &value {
            Value::String(text) => Ok(Text(SmolStr::new(text))),
            _ => Err(InputValueError::expected_type(value)),
        }
    }

    fn to_value(&self) -> Value { Value::from(self.0.as_str()) }
}
```

### Errors of another type

The feature `custom-error-conversion` let you write `From<MyError> for Error`. Anything that implements `Display` becomes an `Error` with `?`. For a code, implement `ErrorExtensions` and call `extend`:

Before:

```rust,ignore
impl From<MyError> for Error {
    fn from(err: MyError) -> Self {
        Error::new(err.to_string()).extend_with(|_, e| e.set("code", "OFFLINE"))
    }
}
```

Now:

```rust
# extern crate graphql_turbo;
# use std::fmt;
use graphql_turbo::{Error, ErrorExtensions, Result};

#[derive(Debug)]
struct MyError;

impl fmt::Display for MyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str("offline") }
}

impl ErrorExtensions for MyError {
    fn extend(&self) -> Error {
        Error::new(self.to_string()).extend_with(|_, e| e.set("code", "OFFLINE"))
    }
}

fn load() -> std::result::Result<i32, MyError> { Err(MyError) }

fn resolve() -> Result<i32> { Ok(load().map_err(|err| err.extend())?) }
assert_eq!(resolve().unwrap_err().sent_code(), Some("OFFLINE"));
```

## What stays the same

- The cursors of `OpaqueCursor`: those that a client kept can still be read. New ones have the same text, whichever JSON library is used.
- The request format, batches, the multipart request protocol, and both WebSocket protocols.

## Worth a look

- [`@defer` and `@stream`](http_requests.md#responses-in-parts) for queries and mutations, with the feature `incremental-delivery`.
- [Persisted queries](persisted_queries.md) are part of the schema. `PersistedQueries::Automatic` lets clients register them, and `PersistedQueries::Allowlist` only runs those of a manifest that you load with `Schema::load_persisted_queries`. A known query is not parsed or validated again.
- [Codes for errors](error_handling.md): `Error::coded` gives an error one of the codes, and `SchemaBuilder::map_errors` sees each error once before it is sent, to hide the text of internal ones or to log them.
- `RequestOptions` and `MultipartOptions` have all limits of requests in one place, for [axum](integrations_to_axum.md) and [actix-web](integrations_to_actix_web.md).
- `extensions::LimitReport` adds to a response [how much of each limit](limits.md#what-a-request-uses) its request used, which helps to find the numbers for your own clients.
- `http::Shutdown` [ends WebSockets and subscriptions over HTTP](websockets.md#when-the-server-stops) in order when the server stops.
- `Lookahead::on::<T>()` and `Lookahead::for_type` ask what is selected for one type of an [interface or a union](context.md#interfaces-and-unions). Without them `look_ahead` still answers for any type, so a resolver that loads by it may read more than a request needs.
- [Conditional GET requests](cache_control.md#requests-for-what-has-changed): with `RequestOptions::conditional_get(true)`, a response has an `ETag`, and a client that has it already gets the status 304.
- `Extension::wants` and `Extension::has_resolve` say which fields an [extension](extensions.md) is told of. One that is told of few costs less.
- The feature `sonic-rs`. Responses are written by this library itself with either engine, so the choice is about reading: request bodies, variables, and JSON scalars. It can pay off for a server that reads large ones, and makes little difference for small queries. Measure it with your own requests. `serde_json` is still built if `axum` has its feature `json`, and always with `actix-web`.
- The features `hash-rapidhash` and `hash-siphash`. The default is foldhash, which is fast and has a random seed in each process. Take `hash-siphash` if your policy asks for the hasher of the standard library.

## Checklist

- [ ] The dependencies are renamed, or have an alias, and no crate of the build still depends on `async-graphql`.
- [ ] `resolvers` is on wherever `default-features = false` is written.
- [ ] `multipart` or `tempfile` is on if you take uploads, and `ws` if you serve subscriptions.
- [ ] The build has no errors, and the schema is built in a test.
- [ ] Each `i64`, `u64`, `usize`, `isize` and `u32` in the schema fits into 32 bits, is a scalar such as `Long`, or `int_width` is set.
- [ ] The documents of your clients ran against the new server without a code `GRAPHQL_VALIDATION_FAILED` or `BAD_USER_INPUT`.
- [ ] Clients read the body for statuses other than 200, or `legacy_status` is on.
- [ ] Clients that upload, or use `GET`, send the preflight header, and CORS allows it.
- [ ] The limits for [queries and responses](#limits-on-queries), uploads, JSON and batches fit your use.
- [ ] Web pages on another host that open a WebSocket are in the `origin_policy`, and clients answer `ping`.
- [ ] Clients that read `multipart/mixed` themselves read the `payload`.
- [ ] A decompression layer is in front of the handler if clients compress requests.
- [ ] Clients that matched messages match `extensions.code`.
- [ ] What reads the logs and spans of `Logger`, `Tracing` or `OpenTelemetry` works without documents and messages, or they are turned on.
- [ ] Each field with a guard in a type with a guard may need both, or has `skip_object_guard`.
- [ ] The guards of entities and flattened objects let the right requests pass.
- [ ] Fields that should be cached have a max age.
- [ ] The exported SDL is committed again, and what reads it still works.
