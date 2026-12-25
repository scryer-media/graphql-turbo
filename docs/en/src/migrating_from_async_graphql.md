# Migrating from async-graphql

This chapter is for an application that runs on async-graphql 7.x or a release candidate of 8.0.0, with axum or actix-web, and moves to graphql-turbo 8.0.0.

Most of a schema stays as it is: the macros, their attributes, resolvers, `Context` and guards. The work is in three places:

1. [Dependencies and features](#before-you-start), as almost everything is off by default.
2. [Compile errors](#compile-errors), mostly around the code that starts the server.
3. [Changes that compile](#changes-that-compile). Read this part in any case. `Int` has 32 bits, some documents are refused, and clients get other HTTP statuses.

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

Rust 1.97 or later is needed.

You do not have to rename the imports. Cargo can keep the old name for the new package, and the macros find it:

```toml
[dependencies]
async-graphql = { package = "graphql-turbo", version = "8.0.0", features = ["dynamic-schema", "graphiql", "tempfile"] }
async-graphql-axum = { package = "graphql-turbo-axum", version = "8.0.0", features = ["ws"] }
axum = "0.8"
```

`use async_graphql::*;` compiles as before. If an editor shows errors in the macros that the compiler does not have, add `extern crate async_graphql as graphql_turbo;` to the root of the crate.

All crates of a build that share types with your schema have to use the same package. A library that depends on `async-graphql` itself has other traits, and its types do not implement those of `graphql-turbo`.

### What is gone

| Gone | Use |
| --- | --- |
| The integrations for poem, rocket, warp and tide | axum or actix-web, or the functions of `graphql_turbo::http` in an integration of your own |
| WebAssembly as a target | |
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

### Features

**If you write `default-features = false`, name `resolvers`.** It is new and a default, and without it the macros do not compile your resolvers. Such a build is for a program that [writes the schema to a file](compile_time.md#a-program-that-exports-the-schema): it compiles, and answers every other request with the code `SCHEMA_ONLY`. The integrations with axum and actix-web turn it on.

Only `resolvers` and `serde_json` are on by default. async-graphql also had `dynamic-schema`, `graphiql` and `tempfile` in its defaults.

| You used | Now |
| --- | --- |
| `async_graphql::dynamic` | Turn on `dynamic-schema` |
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
| `serde_json` | Reads and writes JSON with serde_json, and converts from and to its types. A default |
| `sonic-rs` | Reads and writes JSON with sonic-rs, also if `serde_json` is on |
| `hash-rapidhash` | Hashes with rapidhash in the tables of the library, in place of foldhash |
| `hash-siphash` | Hashes with the hasher of the standard library, also if `hash-rapidhash` is on |

One of `serde_json` and `sonic-rs` has to be on, so name one, and `resolvers`, if you write `default-features = false`:

```toml
[dependencies]
graphql-turbo = { version = "8.0.0", default-features = false, features = ["resolvers", "sonic-rs", "tempfile"] }
graphql-turbo-axum = { version = "8.0.0", default-features = false, features = ["sonic-rs", "ws"] }
```

`graphql-turbo-extras` and both integrations have the same two features for JSON.

## Compile errors

They are in the order in which a build shows them: first what Cargo and the imports say, then the macros, then the types.

| What the compiler says | See |
| --- | --- |
| ``enable the feature `serde_json` or `sonic-rs` `` | [Features](#features) |
| ``unresolved import `async_graphql::dynamic` ``, or `GraphiQLSource`, `GraphQLSubscription` and others that need a feature | [Features](#features) |
| ``cannot find `async_trait` in `async_graphql` ``, ``unresolved import `async_graphql::static_assertions_next` `` | [Exports that are gone](#exports-that-are-gone) |
| ``method `resolve` is not a member of trait `OutputType` `` | [Types by hand](#types-by-hand) |
| ``lifetime parameters do not match the trait definition`` (with `#[async_trait]`), ``method `request` has an incompatible type for trait`` (without) | [Extensions and directives](#extensions-and-directives) |
| ``no method named `execute` found for enum `Result` `` | [`finish` returns a `Result`](#finish-returns-a-result) |
| ``the `?` operator can only be applied to values that implement `Try` `` | [A resolver that is called directly](#a-resolver-that-is-called-directly), [Uploads](#uploads) |
| ``method `encode_cursor` has an incompatible type for trait`` | [Connections](#connections) |
| ``method `to_value` has an incompatible type for trait`` | [Types by hand](#types-by-hand) |
| ``the trait bound `Value: From<f64>` is not satisfied`` | [Errors in nullable fields](#errors-in-nullable-fields) |
| ``missing field `code` in initializer`` | [Errors with a code](#errors-with-a-code) |
| ``attempted to take value of method `extensions` on type `ServerError` ``, or `locations`, `path`, `source`, and also on `Error` | [Errors with a code](#errors-with-a-code) |
| ``type annotations needed`` at `.layer(..)` | [What a real port ran into](#what-a-real-port-ran-into) |
| ``expected `DocumentCacheOptions`, found `NonZero<usize>` `` | [The document cache](#the-document-cache) |
| ``found struct `IndexMap<_, _, RandomState>` `` | [Maps](#maps) |
| ``expected `Value`, found a different `Value` ``, ``expected `Number`, found a different `Number` `` | [JSON types](#json-types) |

### Exports that are gone

`async_graphql::async_trait` and `async_graphql::static_assertions_next` are not exported. Nothing in this library needs them. If your own traits do, depend on `async-trait` directly.

### `finish` returns a `Result`

`SchemaBuilder::finish` and `Schema::new` check the schema, and return a `SchemaError` that says what is wrong and where:

```diff
-let schema = Schema::build(Query, EmptyMutation, EmptySubscription).finish();
+let schema = Schema::build(Query, EmptyMutation, EmptySubscription).finish()?;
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

```diff
-async fn resolve_field(&self, ctx: &Context<'_>, resolve: ResolveFut<'_>) -> ServerResult<Option<Value>> {
-    resolve.await
-}
+fn resolve_field<'a>(&'a self, ctx: &'a Context<'_>, resolve: ResolveFut<'a>) -> BoxFuture<'a, ServerResult<Option<Value>>> {
+    Box::pin(async move { resolve.await })
+}
```

Two things to check in an extension while you change it:

- The limits on recursion, directives and aliases moved from `parse_query` to `validation`. An extension that answers for `validation` without calling `next` skips them.
- Return a refusal with `ServerError::coded`, as below, so that clients can tell it from others.

### A resolver that is called directly

`#[Object]` and `#[ComplexObject]` changed an `async fn` that returns `T` into one that returns `Result<T>`, which showed when your own code called it. It keeps the type you wrote:

```diff
 #[Object]
 impl Query {
     async fn total(&self, ctx: &Context<'_>) -> i32 { 3 }

     async fn double(&self, ctx: &Context<'_>) -> Result<i32> {
-        Ok(self.total(ctx).await? * 2)
+        Ok(self.total(ctx).await * 2)
     }
 }
```

Remove one `?` or `.unwrap()` from such a call. A resolver that returns a `Result` itself is called as before.

A resolver that has nothing to wait for now runs when it is called, and returns a future that is ready. It ran when that future was awaited.

### Validators

A validator that refuses nothing or everything is an error: `minimum = 5, maximum = 3`, `multiple_of = 0`, or `list` without a validator for the items. So is one on a type that it cannot check.

`minimum`, `maximum` and `multiple_of` take what implements `validators::Number`, and no longer what implements `AsPrimitive` of `num-traits`. Implement it for a scalar of your own that uses them.

If you call the function `validators::regex` yourself, give it a `validators::Pattern` in place of the text. `Pattern::compile` makes one.

### Errors with a code

`Error` and `ServerError` have the field `code`, an `Option<ErrorCode>`. Use the constructors:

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

### DataLoader

The errors of `load_one`, `load_many` and `load_each` are in a `LoadError`, as a load can also end without an answer of the loader. `?` in a resolver works as before. Code that names the type or matches on it changes:

```diff
+use graphql_turbo::dataloader::LoadError;
+
 match loader.load_one(id).await {
     Ok(user) => Ok(user),
-    Err(MyError::Offline) => Ok(None),
-    Err(err) => Err(err.into()),
+    Err(LoadError::Loader(MyError::Offline)) => Ok(None),
+    Err(err) => Err(err.into()),
 }
```

A function that returns what `load_one` returns needs `Ok` and `?`. The two error types are not the same any more, also where the loader has `graphql_turbo::Error`, and only `?` converts:

```diff
-loaders.user.load_one(id).await
+Ok(loaders.user.load_one(id).await?)
```

From 7.x, `DataLoader::new` also takes a timer, and a spawner in place of a function. Both for tokio come with the feature `tokio`:

```rust
# extern crate graphql_turbo;
# extern crate tokio;
# use std::{collections::HashMap, convert::Infallible};
# use graphql_turbo::dataloader::*;
# struct UserLoader;
# impl Loader<u64> for UserLoader {
#     type Value = String;
#     type Error = Infallible;
#     async fn load(&self, _: &[u64]) -> Result<HashMap<u64, String>, Infallible> { Ok(HashMap::new()) }
# }
# #[tokio::main(flavor = "current_thread")]
# async fn main() {
use graphql_turbo::runtime::{TokioSpawner, TokioTimer};

// Before: DataLoader::new(UserLoader, tokio::spawn)
let loader = DataLoader::new(UserLoader, TokioSpawner::current(), TokioTimer::default());
# assert_eq!(loader.load_one(1).await, Ok(None));
# }
```

### The document cache

`SchemaBuilder::document_cache` takes `DocumentCacheOptions` in place of a number:

```diff
-.document_cache(NonZeroUsize::new(500).unwrap())
+.document_cache(DocumentCacheOptions { entries: 500, ..Default::default() })
```

The other limits are `bytes` (32 MiB), `query_bytes` (128 KiB, longer documents are not kept) and `time_to_live` (none).

### Maps

`Value::Object`, `Extensions` and other maps of the library hash with a type of its own. The aliases are in the module `hash`, and as `new` only exists for the hasher of the standard library, a map is made with `default`:

```diff
-let mut object = async_graphql::indexmap::IndexMap::new();
+let mut object = graphql_turbo::hash::IndexMap::default();
 object.insert(Name::new("a"), Value::from(1));
 let value = Value::Object(object);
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

### Connections

`Connection` and `Edge` have no methods for their fields any more, such as `edges()` and `page_info()`. Read the fields `edges`, `has_previous_page` and `has_next_page` of a `Connection`, and `cursor` and `node` of an `Edge`. `Edge::new`, `Connection::new` and the function `query` take what they took before.

A cursor that cannot be written is an error at its field, so a cursor type of your own returns a `Result`:

```diff
 impl CursorType for Position {
     type Error = ParseIntError;

     fn decode_cursor(s: &str) -> Result<Self, Self::Error> { s.parse().map(Position) }

-    fn encode_cursor(&self) -> String { self.0.to_string() }
+    fn encode_cursor(&self) -> graphql_turbo::Result<String> { Ok(self.0.to_string()) }
 }
```

`CursorType::write_cursor` is new and optional. It writes the text into the response, without a `String` for each edge.

### Uploads

An uploaded file can be read more than once, and by several readers:

```diff
-let upload: std::io::Result<UploadValue> = file.value(ctx);
+let upload: Result<UploadValue, UploadError> = file.value(ctx);
 let upload = upload?;
-let size = upload.size()?;
-let copy = upload.try_clone()?;
+let size = upload.size();
+let copy = upload.clone();
```

`UploadError` implements `Display` and `std::error::Error`, and `?` in a resolver keeps its code.

With `tempfile`, `UploadValue::content` is an `UploadFile` in place of a `std::fs::File`. It implements `Read` and `Seek`, and `UploadFile::new` makes one of a `File`. `Request::uploads` holds `Arc<UploadValue>`.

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

```diff
-impl From<ParseRequestError> for MyRejection {
-    fn from(err: ParseRequestError) -> Self { .. }
+impl From<RequestRefusal> for MyRejection {
+    fn from(refusal: RequestRefusal) -> Self { .. }
 }
```

`http::RequestRefusal` has the `error`, and `to_response` gives the GraphQL response for it.

An integration of your own calls `http::check_request` for the method and the headers, passes `http::RequestOptions` in place of `http::MultipartOptions` to `http::receive_body` and `http::receive_batch_body`, and asks `http::response_format` for the content type.

### Scalars and IDs

`ID` is made from strings, characters, integers and UUIDs, and no longer from everything that implements `Display`: write `ID(value.to_string())` for another type.

An integer literal in `#[graphql(default = ..)]` has to fit the type of its argument.

### Types by hand

This is only for code that implements the traits of the library itself, without its macros.

`OutputType` is about the type, and what a value is comes from the new trait `Output`:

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
| `impl ContainerType` | Use the macros or a [dynamic schema](https://docs.rs/graphql-turbo/8.0.0/graphql_turbo/dynamic/index.html). It cannot be implemented by hand |
| `resolver_utils::resolve_container`, `resolve_container_serial`, `resolve_list`, `resolve_simple_field_value` | Gone. Return a `View` |
| `SubscriptionType::create_field_stream` | `subscribe` |
| `InputType::to_value` returns a `Value` | It returns a `Result<Value>`. `ScalarType::to_value` is as before |
| The `apply` of a function with `#[TypeDirective]` returns the directive | It returns a `Result`, which `#[graphql(directive = ..)]` takes as it is |
| `InputType::federation_fields`, `OutputType::introspection_type_name` | Gone. The library does not need them |

### What a real port ran into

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

```diff
-registry.query_type.as_str()
+&*registry.query_type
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

**The text of an `Error`.** `Error` does not implement `Display`, as everything that does becomes an `Error` with `?`. Its text is `err.message`. All other errors of the library implement `Display` and `std::error::Error`, except `InputValueError`, for the same reason.

**A payload of a WebSocket without a type.** Code that looks into a `serde_json::Value` can keep doing so, with the feature `serde_json`:

```diff
-.on_connection_init(move |value: serde_json::Value| async move {
+.on_connection_init(move |value: graphql_turbo::Value| async move {
+    let value = value.into_json()?;
```

## Changes that compile

Nothing warns you about these. "Who" says where the difference shows.

| Change | Who | What to do |
| --- | --- | --- |
| [`Int` has 32 bits](#int-has-32-bits) | Clients, and data with larger numbers | Give larger numbers a scalar such as `Long`, or set the width to 64 |
| [Variables are checked against their type](#variables-are-checked) | Clients that declare `$id: String` for an `ID!` | Correct the documents |
| [More documents are refused](#more-documents-are-refused) | Clients with documents that were not valid | Run your stored documents against the new server |
| [An error leaves the rest of the object](#errors-in-nullable-fields) | Clients that expect `data: null` | Read `errors` as well as `data` |
| [Refused requests have status 400 or 422](#http-statuses-and-content-types) | Clients and monitoring that expect 200 | Read the body for every status, or set `legacy_status` |
| [Uploads and `GET` need a header](#uploads-and-get-need-a-header) | Upload clients, links to `GET` queries | Send `x-graphql-turbo-preflight` |
| [Limits have defaults](#limits) | Uploads over 256 MiB, requests over 16 MiB | Set `RequestOptions` |
| [Encoded bodies are refused](#encoded-bodies) | Clients that compress requests | Put a decompression layer in front |
| [Codes are in every error](#codes) | Clients that match messages | Match `extensions.code` |
| [Persisted queries answer with codes](#persisted-queries) | Clients that send a hash the server does not know | Nothing for clients of Apollo's protocol |
| [WebSockets close with the codes of the protocol](#websockets) | Clients that look at close codes | Send `connection_init` within 3 seconds |
| [More guards are asked](#guards) | Federation and flattened objects | Check these guards |
| [Limits count the operation that runs](#limits-on-queries) | Documents with several operations | Nothing |
| [`Cache-Control` is stricter](#cache-control) | Caches | Give a max age to every field that may be cached |
| [An error in a stream is one event](#subscriptions) | Subscriptions | Nothing, or end the stream yourself |
| [The schema is checked](#the-schema-is-checked) | The start of the server | Build the schema in a test |
| [The exported SDL differs](#sdl-and-introspection) | Schema files and their checks | Export once and commit |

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
- A time zone in brackets: `2024-02-29T12:30:00+01:00[Europe/Vienna]`. `jiff::Zoned` still takes one.
- More than nine digits after the point, and a year that has not four digits.

What is written has not changed, except that a date the scalar has no text for is an error at its field: one in a year before 0 or after 9999, and a leap second. In the SDL, `@specifiedBy` and the description of the scalar are others.

A date and a time on their own have one name and one format each, too. For clients that name them in their variables, that is a change:

| Rust type | Was | Is |
| --- | --- | --- |
| `chrono::NaiveDate` | `NaiveDate` | `Date` |
| `chrono::NaiveTime` | `NaiveTime` | `LocalTime` |
| `jiff::civil::Time` | `Time` | `LocalTime` |
| `jiff::Span` | `Duration` | `Span` |

An argument of `Date` has a year of four digits, a month and a day of two. One of `LocalTime` has seconds, at most nine digits after the point, and no leap second.

A `bytes::Bytes` is base64 text, and no longer a list of numbers. An argument of it can be sent now.

A `chrono::Duration` is written with days, hours and minutes: `PT1H30M` and not `PT5400S`. Years and months in an argument are refused, and a negative one in a response is an error at its field.

A `jiff::Span` keeps its years and months, under the name `Span`. An argument is ISO 8601, such as `P1Y2M`, and no longer text such as `1 year 2 months`. If your spans have no years, months or negative values, return `jiff::SignedDuration`, which is a `Duration`.

`use graphql_turbo::*` now has a `DateTime`, a `Date`, a `LocalTime`, a `Duration`, a `Uuid`, a `Long` and a `Bytes`. One that is imported by its name, as in `use chrono::DateTime`, takes its place. Two glob imports do not decide which is meant, and the compiler says so.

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

### Validators compare numbers as they are

`minimum`, `maximum` and `multiple_of` turned the value into the type of the limit first, and passed some that are not allowed. Now `maximum = 1` refuses `1.9`, `maximum = 10` refuses `18446744073709551615`, and `multiple_of = 2` refuses `4.5`. A number that is not finite is refused by all three.

### More documents are refused

These were accepted, ignored, or an error of one field:

| In a document | Instead |
| --- | --- |
| A string for an enum: `status: "OPEN"` | `status: OPEN`. In the JSON of the variables it is a string as before |
| A value that is not an object for an input object | An object |
| An input object with the same field twice | Each field once |
| A nullable variable in a field of a `@oneOf` input object | `$id: ID!`, or a default |
| Two fields with one response name and different fields, arguments or types, also under different type conditions | Aliases |
| A subscription with two fields at its root, or with `@skip` or `@include` there | One operation for each |
| Arguments, unknown directives or a selection at `__typename` | None |
| Directives of a variable before its default, or that are not for variables | `($a: Int = 1 @dir)` |
| `query () { .. }` | `query { .. }` |

`ValidationMode::Fast` checks the values of the variables and the root of a subscription in the same way, and leaves out most of the other rules.

A response has at most 100 validation errors, which `SchemaBuilder::limit_validation_errors` changes. A document whose fields need more than 1,000,000 comparisons for the rule about response names is refused, which `SchemaBuilder::limit_field_comparisons` changes.

### Errors in nullable fields

An error in a field that may be `null` makes that field `null` and leaves the fields around it. This holds for a resolver that fails, an argument that is not accepted, and an item of a list. An error used to take the object around it as well, often up to `data`.

```graphql
type Query { user: User, version: String! }
```

If the resolver of `user` fails, the response has `{"user": null, "version": "1.0"}` and the error. Return `Result<User>` and not `Result<Option<User>>` for a field without which its object makes no sense.

A float that is infinite or not a number, and a scalar that cannot be serialized, are errors at their field, also inside a `Json`, a map or a type of `scalar!`. They were written as `null`, also in a field of the type `Float!`.

`Value` is no longer made from an `f64` or an `f32` with `From`, which gave `null` for such a float. Use `Value::try_from(float)?`, or `Value::from_f64(float)`, which returns an `Option`. This is also for a float given to `FieldValue::value`, `InputValue::default_value`, `Error::with_extension` or `ErrorExtensionValues::set`.

### HTTP statuses and content types

A request that was executed has status 200, also with errors in it. One that is refused before has a status of its own, and its response has no `data`; that was `null`:

| Status | When |
| --- | --- |
| 400 | The body is not JSON, the document does not parse, or the header of the next section is missing |
| 422 | The document, the variables or the name of the operation do not fit, a limit is passed, or the JSON is no GraphQL request |
| 405 | A mutation or a subscription with `GET`, or a method other than `GET` and `POST` |
| 406 | The client accepts neither `application/json` nor `application/graphql-response+json` |
| 413 | The JSON or a file is larger than its limit |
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

A `GET` request may have the content type `application/json` instead. The page of `GraphiQLSource` sends `POST` requests and needs nothing. If a page of yours on another origin sends such requests, allow the header in the CORS settings of the server. `RequestOptions::preflight_headers` names other headers, and `RequestOptions::preflight_check(false)` turns the check off. Do that only if the server does not rely on cookies, on other credentials that a browser adds by itself, or on being in a private network.

### Limits

These had no limit unless you set one:

| Limit | Default | Setter |
| --- | --- | --- |
| JSON of a request, and the `operations` and the `map` of an upload | 16 MiB | `RequestOptions::max_json_size` |
| Requests in a batch | 1,000 | `RequestOptions::max_batch_size`, `RequestOptions::allow_batch` |
| One uploaded file | 256 MiB | `MultipartOptions::max_file_size` |
| Files of a request | 64 | `MultipartOptions::max_num_files` |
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

### Codes

Each error that the library makes has a code in `extensions.code`, such as `GRAPHQL_PARSE_FAILED`, `GRAPHQL_VALIDATION_FAILED`, `BAD_USER_INPUT` or `QUERY_TOO_DEEP`. Many messages have other words than before, and values from the request are cut off in them. Match the code and not the message. `ErrorCode` lists all of them. An error of your resolvers keeps the code you gave it, and gets none if it has none.

An error of a validator such as `maximum` has [a code of its own](input_value_validators.md#what-a-client-gets), `VALUE_TOO_LARGE`, with the limit and the value in its extensions. A pattern of `regex` that is not valid, which refused every value, is an error of `finish`.

Fields that ask for the schema are an error with the code `INTROSPECTION_DISABLED` where introspection is turned off. They were `null`.

### Persisted queries

The protocol of the clients is the same: `extensions.persistedQuery` with a `sha256Hash`. The answers have codes: `PERSISTED_QUERY_NOT_FOUND` and `PERSISTED_QUERY_NOT_SUPPORTED` with status 200, so that a client sends the text, and `PERSISTED_QUERY_HASH_MISMATCH`, `PERSISTED_QUERY_INVALID` or `PERSISTED_QUERY_NOT_IN_LIST` for a refusal. The first two have the messages `PersistedQueryNotFound` and `PersistedQueryNotSupported`, which Apollo's clients look for. A query is registered only after it passed the validation.

Without the feature or with `PersistedQueries::Off`, a request that only has a hash gets `PERSISTED_QUERY_NOT_SUPPORTED`. It was a syntax error.

### WebSockets

With the protocol `graphql-transport-ws`:

| Close code | When | Before |
| --- | --- | --- |
| 4400 | A message that is not of the protocol, or has no `query` | 1002 |
| 4401 | `subscribe` before the connection is accepted | 1011 |
| 4403 | `on_connection_init` returned an error | 1002 |
| 4408 | No `connection_init` in time | |
| 4409 | An id that is in use | The new operation took its place |
| 4429 | A second `connection_init` | |

- The time for `connection_init` is 3 seconds in both integrations and with both protocols. `connection_init_timeout` of `GraphQLWebSocket` (axum) or `GraphQLSubscription` (actix-web) changes it.
- An operation that is refused ends with one `error` message, and no longer with a `next` and a `complete`.
- A connection has at most 1,000 operations at once, set with `max_operations`. One more ends with an `error` message with the code `TOO_MANY_OPERATIONS`.
- With `GraphQLSubscription`, a message has at most `max_json_size` of the `RequestOptions`, which is 16 MiB.
- With the older protocol `graphql-ws`, `keepalive_timeout` is the time between two `ka` messages. It closed the connection of a client that sent nothing.

### Guards

- The guard of a resolver with `#[graphql(entity)]`, and that of a field with `#[graphql(flatten)]`, are asked. Both were ignored, and so was the guard of the whole object for them.
- A guard is asked before the arguments it does not use are read, so a client that is not allowed to see a field gets the refusal, and not an error in such an argument.

### Limits on queries

`limit_depth`, `limit_complexity`, `limit_recursive_depth`, `limit_directives` and `limit_aliases` count the operation that runs, with its fragments. The other operations of the document do not count. These limits are checked first, so a request that passes one has that error only. An error about a limit has the `limit` in its extensions.

Some limits have a default now, see [Query complexity and depth](depth_and_complexity.md#limits-that-are-always-there).

### Cache-Control

A response is cacheable if every field that needs a max age has one. A field needs one if it returns an object, an interface or a union, or if it is a field of a root object that returns a scalar or an enum. It is that of the field, or that of the type.

- If one has none, the header is `no-store`. Such a field was ignored before, so a response could be cached that should not be.
- `max_age = 0` means that the response is not stored. It was the same as no max age.
- `private` without a max age gives `no-store`.
- `SchemaBuilder::default_max_age` is for the fields that have none.
- Only the operation that runs counts.
- A schema without any cache control gets no header, as before. A refused request has `no-store`.

See [Cache control](cache_control.md).

### Subscriptions

- An item of a stream that is an `Err` ends the subscription after a response with the error, as the specification has it. The events after it were sent. For a failure after which the subscription goes on, [return it as a value](subscription.md#errors), in a union for example. An error in a field of an event does not end it.
- A resolver that fails, or an argument that is not accepted, refuses the subscription with one response.
- A subscription that is sent to `Schema::execute` is refused.

### DataLoader keys

`Loader::load` gets each key once, in the order in which they were asked for. The order was random. A loader that panics gives `LoadError::NotLoaded` to all who wait for it, and the panic does not go on into the resolvers.

### The schema is checked

These are errors of `finish`:

- Two Rust types with one name in the schema (`DuplicateType`), such as two modules with a `User`, or a generic type without a name for each use. It was a panic, or the last one was used in a dynamic schema.
- A scalar of your own with the name of another one in the schema, such as a `Long`, `DateTime`, `Duration`, `UUID`, `Bytes` or `JSON` beside the one of the library. The first of them was used for both. Use the one of the library, or give yours another name with `#[Scalar(name = "..")]`, which clients see. If yours is the same as the one of the library in all that clients can tell, `Schema::build_with_ignore_name_conflicts` takes the names that may be there twice. The type that the schema comes to first gives the description and the check for both.
- A default that is not of its type, or that does not fit into an `Int`. `#[graphql(default)]` on a `Json<Value>` is one: it is `null`, which `JSON!` does not allow. Use `Option<Json<Value>>`.
- A required argument or input field that is deprecated.
- A deprecated field if the field of its interface is not deprecated.
- An object, an input object, an enum or a union with nothing in it.
- An object that does not have a field of its interface, or has it with another type or without an argument.
- Names that begin with `__`.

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

### SDL and introspection

An exported schema file changes once. The types and fields are the same, but:

- The definitions of `@skip`, `@include`, `@deprecated`, `@specifiedBy` and `@oneOf` are left out, as `printSchema` of graphql-js does. A comparison with the last file by graphql-js 17 may report once that `@deprecated(reason:)` changed from `String` to `String!`, which is its type in graphql-js 17 and here. A tool that does not know them needs `SDLExportOptions::include_builtin_directives`.
- There is no `schema` block if the root types are `Query`, `Mutation` and `Subscription` and the schema has no description.
- `@specifiedBy` is written for each scalar that has a URL.
- Descriptions that a block string cannot hold are strings with escapes.
- The default of a `Json` is the value it is, `{a: 1}`. It was a string with JSON in it, `"{\"a\":1}"`.

In introspection, `deprecationReason` is `No longer supported` where no reason is given, `possibleTypes` has objects only, and `Int`, `Float` and `ID` are only there if the schema uses them.

In a federated graph, `_entities` answers for each representation on its own: one that is not found, or fails, is `null`, and the others are there. All of them were lost before.

### What stays the same

- The cursors of `OpaqueCursor`: those that a client kept can still be read. New ones have the same text, whichever JSON library is used.
- The request format, batches, the multipart request protocol, the multipart subscription protocol, and both WebSocket protocols.

## Worth a look

- [Persisted queries](persisted_queries.md) are part of the schema. `PersistedQueries::Automatic` lets clients register them, and `PersistedQueries::Allowlist` only runs those of a manifest that you load with `Schema::load_persisted_queries`. A known query is not parsed or validated again.
- [Codes for errors](error_handling.md): `Error::coded` gives an error one of the codes, and `SchemaBuilder::map_errors` sees each error once before it is sent, to hide the text of internal ones or to log them.
- `RequestOptions` and `MultipartOptions` have all limits of requests in one place, for [axum](integrations_to_axum.md) and [actix-web](integrations_to_actix_web.md).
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
- [ ] The limits for uploads, JSON and batches fit your use.
- [ ] A decompression layer is in front of the handler if clients compress requests.
- [ ] Clients that matched messages match `extensions.code`.
- [ ] The guards of entities and flattened objects let the right requests pass.
- [ ] Fields that should be cached have a max age.
- [ ] The exported SDL is committed again, and what reads it still works.
