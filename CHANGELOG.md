# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [2.3.0]

### Changed

- The JSON of a request is read by the library itself: a body, a batch, a WebSocket
  message, the `variables` and `extensions` of a GET request and the `map` of a multipart
  request. It was read through `serde` by `serde_json` or sonic-rs. The limits on values
  and on depth are checked in the same pass, and a text that is refused is refused with the
  error it had. A body of a form with 2,000 items in 331 kB is read in 204 µs on an Intel
  i5-1240P, where it took 412 µs with sonic-rs and 339 µs with `serde_json`; 9,000 input
  objects in 617 kB take 687 µs, and took 1,420 µs and 1,154 µs. On an Apple M1 Max the
  form takes 285 µs, and took 303 µs and 380 µs. The text is searched with NEON, SSE2 or
  AVX2.
- Nothing depends on the crate sonic-rs any more, nor on the 15 crates that only it needed.
  JSON that is no request or response, such as a value of your own type, is read and
  written with `serde_json` in every build.
- A subscriber that waits for an event takes less memory. One of a field with
  `#[graphql(shared)]` took about 1,530 bytes and takes about 750, which is less than one
  that has its events for itself. That one took about 890 bytes and takes about 830. An event
  that is resolved once for a group costs its subscribers what it did.
- An event of a hub that is resolved for a group may be dropped as soon as its answer is
  made. The members of the group that waited for the answer kept it until each had sent it.

### Fixed

- A body whose `variables` are no object is refused with the place of that value. When
  the request ended right after it, the column was one further on.

### Deprecated

- The feature `sonic-rs` of `graphql-turbo`, `graphql-turbo-value`, `graphql-turbo-axum`,
  `graphql-turbo-actix-web` and `graphql-turbo-extras` does nothing but turn `serde_json`
  on. It is still a default feature where it was one, and a build that names it compiles. A
  value of a type that only the serializer of sonic-rs knows, such as its `LazyValue`, is
  written as `serde_json` writes it.

## [2.2.0]

### Changed

- `sonic-rs` is a default feature of `graphql-turbo`, `graphql-turbo-axum`,
  `graphql-turbo-actix-web` and `graphql-turbo-extras`, beside `serde_json`. With the default
  features, JSON is read and written with sonic-rs. Responses are the same with both. The
  build has sonic-rs and what it depends on. To keep `serde_json` as the one that reads and
  writes, set `default-features = false` and name `resolvers` and `serde_json`.
- On a target with 32 bits, `serde_json` reads and writes JSON when both features are on.
  It was sonic-rs there too. With `sonic-rs` alone it is still sonic-rs.
- The variables of a request that comes as JSON are read into one compact form, with
  `serde_json` as with sonic-rs, and the check of the variables and the arguments of
  resolvers read them from there. The values of the library are no longer made of them
  first, which was most of the time that a request with large variables took before its
  resolvers ran. With either library, a form of 331 KB that is sent to a mutation, with
  2,000 input objects in it, took 1.77 ms from its bytes to the argument of the resolver and
  takes 0.84 ms, on an Apple M1 Max. With sonic-rs, 9,000 input objects in 0.9 MB took
  8.7 ms and take 4.0 ms, and 120,000 numbers in 1.2 MB took 4.1 ms and take 3.3 ms.
  Nothing changes for a program: `Request::variables` is the same map, which is made when
  something reads it, as a logger of variables, an input guard that is given the whole value
  and a shared subscription do. A dynamic schema still gets values.
- `Variables` is one pointer, where it was three. One that is not empty has its map in an
  allocation of its own, which its clones share until one of them is changed.

### Fixed

- The feature `sonic-rs` beside `serde_json` compiles for x86 with 32 bits, where sonic-rs
  has no code: `serde_json` reads and writes JSON there. `sonic-rs` alone is refused there
  with a message that says so.

## [2.1.0]

Four things can ask an application on 2.0.0 for a change. If you relied on the guard of one
`#[graphql(flatten)]` field to cover the flattened fields after it, put that guard on those
too, as they are answered without it now: see [Execution](#execution). The names of the new
federation attributes, such as `cost`, are compile errors where they would do nothing and
2.0.0 ignored them: see [Federation directives](#federation-directives). A request whose
resolvers read more than 10,000,000 input values in all has errors for the fields beyond
that, unless the schema raises `limit_input_reads`: see [Limits](#limits). And a program that
reads errors with the types of this library finds `UNAUTHENTICATED` and `FORBIDDEN` in the
`code` of an error, and not in its extensions: see [Macros and tests](#macros-and-tests).

### Fixed

#### Federation

- The `@key` of an entity has the fields of an input object in a list, and of one that may be
  `null`: `key: Vec<Key>` and `key: Option<Key>` write `@key(fields: "key { a b }")`, where it
  was `@key(fields: "key")`, which composition refuses.
- The SDL for federation has no description before `extend type` and `extend interface`. The
  grammar of GraphQL has none there, so a parser refused the text. The description of a type
  with `extends` is still in introspection and in the SDL without `federation`.

#### Execution

- A field that comes from an object with `#[graphql(flatten)]` asks only the guard of the
  resolver that returns this object, and calls only this resolver. With several of them in
  one `#[Object]`, `#[ComplexObject]` or `SimpleObject`, those before it were asked and
  called as well, so a guard that refuses, or an error of a resolver, ended the request for
  a field that it is not for. **Such a field is answered now.** If you relied on the guard
  of one flattened object for the fields of the ones after it, give each of them that guard,
  or give it to the type with `#[Object(guard = "...")]` or `#[ComplexObject(guard = "...")]`.
  The guard of the object that has the field is asked as before, and so is that of the type.
- A resolver of a dynamic schema that reports an error with `ctx.add_error` and returns
  `null` for a field that may not be `null` has one error in the response, its own. The
  library added `internal: non-null types require a return value` for the same place. It
  still does if the resolver reported nothing, or an error without the path of the field.

#### Limits of requests and responses

- A long key of an object and a long enum name in an argument or a variable count by their
  length for `limit_input_values` and `limit_input_reads`, as a text does. Names under 64
  bytes count as before.
- The default of an argument that a request leaves out counts for `limit_input_values`
  before it is made, for resolvers and directives, and in dynamic schemas. A request with a
  lot of fields whose defaults are large can be refused with `TOO_MANY_INPUT_VALUES`.
- An argument of a dynamic schema is read at most 256 lists and objects deep, with the lists
  and defaults that the schema adds around and inside what the request gave. Deeper ones are
  refused with `RECURSION_LIMIT_EXCEEDED`.
- `limit_selections` counts what an earlier request with the same query has planned. A query
  over the limit is refused with `TOO_MANY_SELECTIONS` whether or not it is in the cache.
- What is planned for the events of a subscription is freed with its prepared operation, and
  does not stay with the cached document outside of its byte limit.
- A field that many `@defer` fragments share has its arguments compared once.
- Validating a `BigDecimal` with a large exponent does not write out its digits.
- `DataLoader::load_many` and `load_each` keep to `max_batch_size`. **More keys than that are
  loaded in several batches**, so the loader is called more than once; a key that is there
  twice is loaded once.
- Every error counts for `limit_response_bytes` and `limit_execution_errors`, also the one
  that makes `data` `null` or ends a part or an event, and so in `limits_used`. The size of
  an error, and of the paths and labels of incremental delivery, is counted as it is written,
  so what a response counts differs a little from 2.0.
- A custom scalar, `Json`, `OpaqueCursor` or `Bytes` whose JSON is longer than
  `limit_response_bytes` is refused with `RESPONSE_TOO_LARGE` before it is made. The cursors
  in `pageInfo` have 64 MiB.
- A list of objects with batch resolvers is refused with `RESPONSE_TOO_LARGE` before a
  resolver is called, if its items cannot fit in the response.
- **A field whose type has more than 8 lists in each other is refused when the schema is
  built**, with the new `SchemaError::NestedLists`. Each of them takes stack every time a
  request selects the field inside itself.
- Objects with `#[graphql(flatten)]` can be 32 deep in each other. A field beyond that, as of
  one that returns itself, has an `INTERNAL_SERVER_ERROR`.
- Introspection of a schema with a long chain of types takes no more stack than that of a
  small one.
- Introspection gives the name and the kind of a query root that the request may not see,
  and nothing else: no description, fields or interfaces.

#### Extensions

- The name of an OpenTelemetry span, and `path` in a span of `Tracing`, has the first 512
  bytes of the path of a field at most.
- `ApolloTracing` stops measuring once the names in the paths of a response come to 4 MiB.

### Added

#### GraphQL specification

- A selection set may be empty, as the September 2026 edition of the specification has it.
  `{ human {} }` resolves the object, and the answer is `{"human":{}}`; so do lists,
  interfaces and unions, and `{}` may be what an operation or a fragment has. It was a syntax
  error. A field of a scalar or an enum must still have no selection set, so `name {}` is an
  error, and a field of an object must still have one. A subscription without a root field is
  the error `Subscription "A" must select one root field.`
- `SelectionSet::is_given` and `SelectionSet::empty` of `graphql-turbo-parser` tell `{}` from
  the selection set that a field does not have, and make one. Both have no `items`. With the
  feature `serde` a document with `{}` is written as one with `{ ... {} }`, which means the
  same to a version that does not know it, and is read again as `{}`.
- The documentation refers to the September 2026 edition of the specification throughout.

#### Requests over HTTP and WebSockets

- `RequestOptions::partial_success_status(true)` answers with status `294` where a response
  that is `application/graphql-response+json` has both `data` and `errors`, as the September
  2026 edition of GraphQL over HTTP recommends. Without it, and as `application/json`, the
  status is 200 as before.
- `RequestOptions::persisted_query_status(true)` answers with status 422 for
  `PERSISTED_QUERY_NOT_FOUND` and `PERSISTED_QUERY_NOT_SUPPORTED`, which have 200 without it.
- `RequestOptions::allow_head(true)` takes a request with the method `HEAD` as one with `GET`:
  the same status and headers, and no body. It is refused with 405 without it. The refusal of
  another method, `ParseRequestError::UnsupportedMethodBesidesHead`, then has
  `Allow: GET, HEAD, POST`.
- `http::WebSocketHandle` ends WebSocket connections, for a token that expires or a user who
  logs out. Put one into the data that `on_connection_init` returns, or into that of the HTTP
  request. `close_after` sets the time that the connection has left, again if needed, and
  `close` ends it at once. Its operations end then, and it is closed with the code 4403.
- `GraphiQLSource::assets_url` has the page of GraphiQL load its scripts, styles and workers from
  another server than `https://esm.sh`, and `GraphiQLSource::nonce` sets the nonce that a
  `Content-Security-Policy` asks for. The page is the same as before without them.
- `Response::write_json` and `BatchResponse::write_json` make room for a short response once, in
  memory that the thread keeps for the next one.

#### Limits

- `SchemaBuilder::exempt_introspection`, also of dynamic schemas, lets introspection queries past
  `limit_depth` and `limit_complexity`: what is selected below `__schema` and `__type` at the
  root counts for neither. **This weakens these two limits**, for a schema whose limits are lower
  than the depth of 15 and the complexity of 220 that the query of GraphiQL has. All other fields
  count in full, and `limit_introspection_depth`, `limit_selections` and `limit_response_bytes`
  hold for introspection as before. Without it nothing changes.
- `SchemaBuilder::limit_input_reads`, also of dynamic schemas, is how many input values the
  resolvers of a request, or of a batch, may read in all. `limit_input_values` has only those
  that they hold at once, so a short query could have a list of a variable read again for each
  of a lot of fields or objects. **The default is 10,000,000**, 40 times that of
  `limit_input_values`, and what the request brings itself comes on top. A field beyond it has
  an error with the new code `TOO_MANY_INPUT_READS`. **2.0.0 answered such a request**, for
  example one whose 100 aliases take the same list of 260,000 items, or a field that takes
  1,000 ids and is resolved for more than about 10,000 objects. If your clients need that,
  raise the limit. An argument that is a single value does not count, unless it is a text of
  64 bytes or more. With `LimitMode::SafeMax` it is 400,000,000, or what you set if that is
  more. It is the new `LimitKind::InputReads`, and `INPUT_READS` in the report of the limits.

#### Federation directives

- `authenticated` and `policy = "a b"` for `@authenticated` and `@policy`, in the places that
  `requires_scopes` has: an object, an interface, an enum, a scalar and a field.
- `override_label` beside `override_from`, for `@override(from:, label:)`.
- `cost = 5` for `@cost`, on an object, an enum, a scalar, a field, an argument and a field of
  an input object. `list_size(..)` for `@listSize` on a field, with `assumed_size`,
  `slicing_arguments("first", "last")`, `sized_fields("edges")` and
  `require_one_slicing_argument`.
- `cache_tag = "product-{$key.id}"` for `@cacheTag`, on an object and a field. There can be
  several.
- `context = "user"` for `@context`, on an object, an interface and a union, and
  `from_context = "$user { id }"` for `@fromContext` on an argument.
- `MergedObject` has those of an object, and a `NewType` with a name those of a scalar. Both
  have `requires_scopes` too, which they did not have. The arguments of a field of an
  interface have `cost` and `from_context`. One on something that is not in the schema
  itself, such as a flattened field, is a compile error.
- **These names are refused where 2.0.0 ignored them**, as it did with any name there:
  `authenticated`, `policy`, `override_label`, `cost`, `list_size`, `cache_tag`, `context` and
  `from_context` on a member of a `MergedObject` or a `MergedSubscription`, on a variant of an
  `Interface`, on the type in a variant of an `Interface`, a `Union` or a `OneofObject`, and
  on the field in a `NewType`. They never did anything there, so remove them. Only `cost`
  stays possible on a variant of an `Interface`, which can be a `OneofObject` too.
- The builders of a dynamic schema have setters with the same names, and
  `dynamic::ListSize` for `list_size`.
- The SDL for federation links the first version that has all directives that the schema
  uses, and imports these. It is 2.5, and the same text as before, for a schema that uses
  none of the new ones. `SDLExportOptions::federation_version` asks for a higher one, with
  the new enum `FederationVersion`.
- A schema that has a directive of its own named as one of these is as it was. One that uses
  the attribute of that name too gets `SchemaError::Duplicate` from `finish`.
- `#[graphql(entity, batch)]`: one call of an entity resolver for all representations of a
  request that it can take. Each argument is a `Vec` of keys, and it returns a `Vec` with a
  value for each. An entity that is not found, or that has an error, is `null` on its own.
  Guards are asked once for the call. That of the resolver or its type is for all entities of
  the call, and that of an input field for those whose representations give the field.

#### Subscriptions and dynamic schemas

- `subscription_events_at_once` of both schema builders: up to so many events of a
  subscription are resolved at the same time, and their responses are sent in the order of
  the stream. The default is 1, as it was. It can be 256 at most, and for more, or for 0,
  `finish` returns the new `SchemaError::EventsAtOnce`. The idea is that of upstream pull
  request 1833.
- `executable_directive` of the builder of a dynamic schema: a directive that operations can
  use, with a `DirectiveDefinition` that is made while the program runs and a function that
  makes the `CustomDirective` from its arguments. It is checked, listed in introspection and
  the SDL, and run around the resolvers as one of `#[Directive]` is. A definition without the
  location `FIELD` is refused with the new `SchemaError::NotOnFields`. This is upstream issue
  1740.
- The feature `shared-subscriptions`, off by default: an event of a subscription is resolved
  and written to JSON once for all subscribers that ask for the same. An application sends the
  events to a `SharedEvents`, or to a key of a `SharedTopics`, and a subscription field with
  `#[graphql(shared)]` returns the `SharedStream` of it. Subscribers share an answer if they
  sent the same text, operation name and variables, and have the same scope, a value that the
  field gives to `subscribe_scoped`. **All of them see what is shared**, so share only what is
  the same for all who may ask for it within a scope. `#[graphql(shared = false)]` on an object
  or a field of one says that it is not, and then each subscriber resolves the event itself. So
  it does for a field with a guard, one that takes an input with a guard, or one with a custom
  directive, and for all fields of a schema with an extension that does not say how it takes
  part. The resolvers of each event of the field have the scope and what
  `SharedOptions::data` makes as data. Those of a shared event have no data of a request or a
  connection, so a resolver that reads such data needs `shared = false`. A hub takes a spawner
  and a timer, as a `DataLoader` does. A shared event is resolved on a task of its own. If a
  resolver panics there, each subscriber gets an error for that event, and the next one. The
  number of events that are kept, the bytes of their answers, and the number of groups and of
  topics are bounded, and `Lag` says what becomes of a subscriber that is too far behind. If the
  answers are too long together, the group with the most lets go of its oldest one, and a slow
  subscriber has that event resolved once more. `max_bytes` is for one topic and `max_total_bytes`
  for a hub, where the topic or subscriber with the most loses its oldest answer. A client can be in
  a 32nd of the topics, or in 16 if that is more, and in an eighth of the groups of a topic.
  `SharedStream::for_client` says which client a subscription counts for, as a hub knows only
  WebSocket connections by itself. `send` returns `Sent`, which says how many subscribers an event
  is for, or `NotSent` with the event. `close` ends the streams of a hub, which a hub in a schema
  needs, and `SharedTopics::close_topic` those of one key. `stats` returns how many topics, groups
  and subscribers there are, and how many of these share nothing.
  `Schema::check_shared_subscription` is for tests, and tells why a query is not shared. The new
  error codes are `TOO_MANY_SUBSCRIPTION_TOPICS`, `SUBSCRIPTION_LAGGED`, `SHARED_EVENT_FAILED` and
  `SUBSCRIPTION_CLOSED`.
- Options of `SharedOptions` for events of which only the newest ones matter, all off by
  default. `delivery` takes a `Delivery`: with `Latest` only the newest event waits for a slow
  subscriber, and with `latest_by_key` the newest of each key. `min_interval` sends at most one
  event in a time, or one for each key. `replay` gives a new subscriber the newest events first.
  `distinct` does not send a subscriber the same answer again. With `report_skipped`, the
  `extensions` of an answer have `skippedEvents`, which says how many events the client was not
  sent, and why. `stats` counts these too. With `distinct` or `report_skipped`, a field
  without `#[graphql(shared)]` that returns a stream of the hub has an error with the new code
  `SUBSCRIPTION_NOT_SHARED`.
- `runtime::Timer` has a method `now`, for the clock that the timer waits with. It is that of the
  system unless an implementation has its own, and `TokioTimer` has that of Tokio, which a test
  can pause. The interval of a hub is by this clock.
- `SubscriptionField::shared` and `Field::not_shared` of a dynamic schema, for the same.
- `ExtensionFactory::event_sharing` returns an `EventSharing`: whether subscribers can share
  events in a schema with this extension, and if so, whether its `resolve` is called once for
  a shared event or not at all. The default is `Never`. `Analyzer`, `LimitReport`, `Logger`,
  `Tracing` and `OpenTelemetry` let events be shared, and `ApolloTracing` does not.

#### Macros and tests

- `ErrorCode::Unauthenticated` and `ErrorCode::Forbidden`, sent as `UNAUTHENTICATED` and
  `FORBIDDEN`, for a guard or a resolver that does not know who the client is, or knows and
  refuses it. The names are those of Apollo Server. They change no HTTP status, and an
  application that sets one of these strings as the `code` in the extensions sends the same
  JSON as before. **A program that reads a `Response` or a `ServerError` from JSON** has them
  where every other code of the library is, in `code` and not in the extensions:
  - before: `err.extensions().get("code") == Some(&Value::from("FORBIDDEN"))`
  - after: `err.code == Some(ErrorCode::Forbidden)`

  `err.sent_code() == Some("FORBIDDEN")` is true with both versions.
- `Error::into_std()` makes an `Error` a `StdError`, which implements `std::error::Error`, for
  `Box<dyn std::error::Error + Send + Sync>` and crates that take any such error. It keeps the
  code, the extensions and the source, and `?` makes it the same `Error` again.
  `Error::from_std()` makes an `Error` of a standard error, whose source is then that of the
  `StdError` too. For an error that came from `?`, `StdError::with_source_as` says of which
  type the source is.
- `#[graphql(input_name_suffix = "Input")]` names an input object by its name as an output and a
  suffix, where `input_name` gives the whole name: for `InputObject` and `OneofObject`, also
  with `SimpleObject`, `Union` or `Interface` on the same type, and in a `concrete`. On a
  generic type it is for every `concrete` that says nothing else. Both at once are a compile
  error.
- `#[graphql(flatten)]` on an argument of a resolver makes the fields of its input object
  arguments of the field, each with its own name, default, validators, description,
  deprecation, visibility and directives: for `#[Object]`, `#[ComplexObject]`,
  `#[Subscription]`, `batch` and `derived` fields, and in `arg(..)` of an `Interface`. A
  guard and a `complexity` can use the object. Two arguments of one name are
  `SchemaError::Duplicate`, and a oneof input object is the new `SchemaError::FlattenedOneof`.
- `Schema::with_context` and `dynamic::Schema::with_context` call a function with the
  `Context` of the first field of a request, for unit tests of a resolver, a guard, a loader
  or a helper that takes one. `with_context_at` does so for a field inside others.
- `#[graphql(guard = "...")]` on a field of an `InputObject` or a variant of a `OneofObject`,
  and `dynamic::InputValue::guard`. It is asked if a request gives that field, at any depth
  and through a variable, before the resolver that takes the argument runs. If it refuses,
  that is the error of the field, as with the guard of a field. What is left out or has its
  default asks nothing. A struct with `SimpleObject` and `InputObject` has the guard on both
  sides. On an argument of a field of a dynamic interface it is
  `SchemaError::GuardOnInterface`, as the guard is that of the object that is there.

### Removed

- The Chinese translation of the book. The book is in English.

## [2.0.1]

### Fixed

- An `InputObject` compiles on ARM with 32 bits, such as `armv7-linux-androideabi`. It was
  the compile error `align_of::<T>() <= align_of::<Self>()` in a constant of the library.
- A `DataLoader` with several key types keeps their requests in eight lists on targets with
  32 bits as well. They were all in one.

## [2.0.0]

This is what changed since 1.0.0. An application on async-graphql 7.x or 8.0.0-rc.5 has the
changes of 1.0.0 to make as well. The
[migration guide](docs/src/content/docs/migrating_from_async_graphql.md) has both.

### Changed

#### Schema and macros

- A name that no schema can have is an error of the compiler where a macro sees it: that of
  a type, a field, an argument, a directive or an enum item, given with `name` or made from
  the one in Rust. It was `SchemaError::InvalidName` or `ReservedName` from `finish`, which
  is still so for `name_type` and for a dynamic schema.
- Two arguments of one name, and `key` on an argument, are compile errors for `#[Directive]`
  and `#[TypeDirective]`, as they are for a resolver.
- `process_with` and `validator` on an argument of a `#[TypeDirective]` do what they say, and
  did nothing before. A value that a validator refuses is the error
  `SchemaError::InvalidDirectiveArgument` where the directive is applied, and with `secret`
  the error does not show the value.
- The type of a variant of a `Union` or a `OneofObject` that is no path is an error at that
  type, with the same text as for an `Interface`.
- Two Rust types with one name in the schema are the error `DuplicateType` also when
  their paths are written the same: two types in two functions of a module, or
  types of a path as in `#[Object] impl a::Item`. The first one was used for both.
  Give one of them another name with `#[graphql(name = "..")]`.
- A number in `#[graphql(default = ..)]` that does not fit the type is the error
  `InvalidDefault` of the schema also when the macro cannot tell what the type is,
  as with an alias of `u8` or a scalar that is `TryFrom<i32>`. The default was the
  `Default` of the type, such as 0. Write a number that the type has.
- A field `__schema` or `__type` of the query, and a type with the name of one of
  introspection, such as `__Type`, are the error `ReservedName` in every schema, also if
  only a mutation, a subscription or `register_output_type` has the type, which was
  `DuplicateType`. Introspection replaced the others. Give them a name that does not
  start with `__`.
- A directive with the name of one that is in the schema is the error `Duplicate`:
  one of the library, such as `@deprecated`, `@specifiedBy` or `@oneOf`, and one
  that types have. It replaced the definition of the other one; only `@skip` and
  `@include` were refused. Give it another name.
- A struct larger than 4 GB with fields that it holds no longer compiles as an object. Put
  what makes it that large in a `Box` or a `Vec`.
- A value of a type that is not nullable, such as `JSON!`, is an error if it is `null`: at
  the field, with the code `INTERNAL_SERVER_ERROR`, and the nearest parent that may be null
  is null. `Json(None)`, `Json(Value::Null)` and `serde_json::Value::Null` gave `null`
  without an error. Return an `Option<Json<T>>` where there may be none. A `null` within
  the value stays as it is. The same goes for a `Leaf` or a `scalar!` that writes `null`,
  and for `View::value(Value::Null)` in an `Output` of your own: use `View::null()`, or
  `nullable()`.
- `process_with` is only called for a value that the request has, on an argument as on a
  field of an input object, and in a dynamic schema as in one of Rust types. The default of
  an argument was processed too, and so was the `None` of one that is left out, also in an
  input object. Write a default as the resolver is to have it. Validators still check
  defaults. A `null` that the request has is a value: a function for an `Option` gets
  `None`, as before, and one of `dynamic::InputValue::process_with` is now called with
  `Value::Null`, which it was not.
- Introspection has the `possibleTypes` of an interface in the order of their names, in both
  kinds of schema. They were in the order of the builder in a dynamic schema, and in that of
  the enum for the objects that a `#[derive(Interface)]` has itself. Those of a union are
  still in the order in which it has them.
- `SchemaBuilder::with_sorted_fields` and `with_sorted_enums` sort all types, also those
  that are registered after them.
- An entity enables federation for the check of the schema too, as `enable_federation`
  does: a type that is registered by hand can have a directive that the SDL for federation
  imports, such as `@shareable`, without a definition. It was `UnknownDirective` in a
  schema of Rust types.
- What the code of the macros needs of the crate is in one hidden module, which is no part of
  the API. `registry` and `validators` are in the documentation. These were public or hidden
  and can no longer be named:
  - in the crate: `ContainerType`, `ComplexObject` the trait, `HasComplex`, `VisitorContext`,
    `QueryEnv`, `QueryEnvInner`, `Seldom`, `SharedData` and `assertions`;
  - in `resolver_utils`: everything but `EnumType`, `enum_value`, `parse_enum`, `Output`,
    `View` and `ScalarType`;
  - in `registry`: the descriptors of the macros such as `TypeRef`, `MetaTypeId`,
    `MetaTypeName` and `TypeIndex`. Of the `Registry`: `find_visible_types`,
    `concrete_type_by_parsed_type`, `create_type_by_ref`, `create_fake_input_type`,
    `create_fake_subscription_type`, and the fields `implements`, `introspection_mode`,
    `federation_subscription` and `enable_suggestions`. Of `MetaType`: `is_possible_type`
    and `type_overlap`;
  - in `validators`: the modules `limits` and `borrowed`;
  - of `ContextBase`: `schema_env`, `query_env`, `execute_data`, `with_field`,
    `with_selection_set`, `with_index`, `set_error_path` and `oneof_param_value`. `item` is
    documented and stays;
  - in `extensions`: `Extensions`;
  - in `graphql-turbo-parser`: `types::plan`; in `graphql-turbo-value`: `Key`, `Mark`,
    and `map`, `map_for`, `set` and `seeded` in `hash`.
- `registry::MetaField`, `MetaInputValue` and `MetaEnumValue` are read with functions and
  have no public fields. What an extension reads of a field as `info.field.name` in `wants`,
  and a program from the registry of a dynamic schema, is `info.field.name()` now. `new`
  makes one, and what is not in it is set with a function: `field.tags = tags` is
  `field.set_tags(tags)`, and `field.args.insert(..)` is `field.args_mut().insert(..)`. A
  text is a `&str`, and a list a slice. A custom directive changes the types of the registry
  in `register` as before. The function for the complexity of a field cannot be read any
  more: `compute_complexity` is gone.
- `registry::MetaType` is made with the builder of its kind and read with functions:
  `ScalarBuilder`, `InterfaceBuilder` and `UnionBuilder` are new beside `ObjectBuilder`,
  `EnumBuilder` and `InputObjectBuilder`. A variant still has what is of its kind alone, as
  `fields`, `possible_types`, `enum_values` and `input_fields`. What any type has is no
  longer in it: `MetaType::Object { name, tags, .. }` is `ty.name()` and `ty.tags()`, and
  `directive_invocations.push(..)` is `ty.set_directive_invocations(..)`. The keys of an
  entity are a list, which is empty if there are none, and `ObjectBuilder::keys` takes a
  `Vec`. `MetaType::scalar` is `ScalarBuilder`.
- A field, an argument, an input field and an enum value take less in the registry: 96, 112
  and 64 bytes, from 336, 208 and 136, and a type takes 152. What few of them have takes
  memory only for those.
- `chrono::NaiveDateTime` is the scalar `LocalDateTime`, and was `NaiveDateTime`. A client
  that names it in a variable has to change that. An argument has a year of four digits, no
  leap second and at most nine digits after the point, and a value beyond that is an error
  at its field. `time::PrimitiveDateTime` was `LocalDateTime` already. Its argument needs no
  digit after the point any more, and a response has none if they are zero, where it had
  `.0`. The scalar has the `@specifiedBy`
  <https://scalars.graphql.org/chillicream/local-date-time.html>.
- A `DateTime`, a `LocalTime` and a `LocalDateTime` have one text in a response, whether the
  type is one of this crate, `time`, `jiff` or `chrono`. The digits after the point are in
  groups of three, as many as are needed: `12:30:00.500Z` where `time` and `jiff` had
  `12:30:00.5Z`. An offset of zero is `Z`, where `chrono` had `+00:00`. A
  `time::OffsetDateTime` is written with its offset, and was converted to UTC. These are
  the same instants, and all are text of RFC 3339. Check how your clients read them:
  `datetime.fromisoformat` of Python before 3.11 does not read `Z`, and `Instant.parse` of
  Java before 12 does not read `+00:00`.
- The feature `jiff` is for `jiff` 1, and was for 0.2. Its `Zoned` is now `ZonedDateTime`, as
  the scalar was already.
- The feature `time` needs `time` 0.3.55 or later.
- The scalar `TimeZone` has a description.

#### Guards

- A field with its own guard now also needs its object's guard to pass. The
  guard of the object is asked first, then that of the field. The error is that of the first
  one that refuses, and the other one is not asked. The guard of a field took the place of
  that of the object before. Add `skip_object_guard` to the field to keep the old behaviour:
  `#[graphql(guard = "...", skip_object_guard)]`, or `Field::skip_object_guard` and
  `SubscriptionField::skip_object_guard` in a dynamic schema. This is for the fields of
  `Object`, `SimpleObject`, `ComplexObject` and `Subscription`, for flattened objects and for
  entity resolvers. What is visible does not change.
- The guard of a struct with `SimpleObject` is also for the fields of its
  `#[ComplexObject]`, which had only that of the impl and their own. It is asked before
  these. `skip_object_guard` on a field leaves out both the guard of the struct and that of
  the impl.
- The guard of a whole type cannot use the arguments of a field, as it is
  asked before they are read. Give such a guard to the fields that have the argument.
- A field of a `#[Subscription]` asks its guard before it reads its arguments, as a field of
  an object does: where both fail, the error is that of the guard. Arguments that the guard
  uses are read before it.

#### Limits

- Limits have lower defaults, chosen to keep what the library holds for one request near
  256 MiB. A request that was within the old ones may be refused. Set the old number where
  your clients need it:

  | Limit | Before | Now | To restore it |
  | --- | --- | --- | --- |
  | Length of a response | 256 MiB | 64 MiB | `SchemaBuilder::limit_response_bytes(256 * 1024 * 1024)` |
  | Input values that resolvers hold at once | 10,000,000, of all that a request read | 250,000 | `SchemaBuilder::limit_input_values(10_000_000)` |
  | Selections of an operation | 250,000 | 50,000 | `SchemaBuilder::limit_selections(250_000)` |
  | Errors of fields in a response | 100,000 | 10,000 | `SchemaBuilder::limit_execution_errors(100_000)` |
  | Values in the JSON of a request or a message, and in the `map` of an upload | 1,000,000 | 250,000 | `RequestOptions::max_json_values(1_000_000)` |

  The setters are the same for a dynamic schema. Three limits are new: for nested
  selections, for the items of a document and for what waits at once. They are described
  below.
- `limit_input_values` is for the values that resolvers hold at the same time. What the
  arguments of a field take is there for others again once its resolver is done. It was for
  all that a request ever read, so 10,000 rows with 25 fields that have an argument each
  reached 250,000. Now such a request counts one argument at a time, unless its resolvers
  wait. One that was refused may be answered, and none is refused that was not. A list in a
  variable that is read for each of many rows takes the time for that, and the memory of
  those that are there at once: use `limit_complexity` or `limit_depth` for the work of a
  request. The check of the variables and the validation count for themselves, each up to
  the same number. `LimitUsage::used` and the report of `LimitReport` have the most that
  were held at once.
- What a request may hold beyond `limit_input_values` is one value for each item of its
  document, as `limit_document_items` counts them, and those of its variables once. It was
  one for each byte of the query, so spaces and comments allowed more values, and a request
  with only the hash of its query was allowed fewer. A document that was given to
  `Request::set_parsed_query`, or that an extension gives, is counted for this. The requests
  of a batch may hold what all of them bring, once: it was three times that, and the check
  of their variables and their validation counted together. A text in the query brings one
  value, and counts for one more for each 64 bytes: one of more than about 16 MB is refused
  with the default limit, but not in a variable. With a very low limit, an input object that
  is written in the query may be refused as well: raise the limit, or send it in a variable.
- A document may have 50,000 items: its definitions, selections, variables, arguments and
  directives, the items of lists, the fields of input objects, and the lists of a type. One
  with more is refused while it is parsed, with the code `ErrorCode::TooManyDocumentItems`
  (`TOO_MANY_DOCUMENT_ITEMS`). There was no limit but the size of the body, and a field of
  two bytes takes more than a hundred in memory. `SchemaBuilder::limit_document_items` sets
  another number. A document that `Request::parsed_query` parsed ahead is held to this too.
  Send long lists in the variables, which do not count.
- `parser::parse_query` has the limit for the items of a document, with the error
  `parser::Error::TooManyItems`. `parse_schema` and `parse_const_value` have no limit.
- `limit_recursive_depth` counts fields only: one in a fragment is as deep as with the
  fragment written out. The default is still 32. Fragments counted as a level each, so a
  client with a fragment for each of its components was refused with far fewer fields.
- `limit_nested_selections` of both schema builders is a new limit, for the selection sets
  of fields and of fragments together. It is 128 by default. The code is the new
  `TOO_MANY_NESTED_SELECTIONS`, and `LimitKind::NestedSelections` is in the report of
  `LimitReport`.
- `limit_recursive_depth` can be 32 at most and `limit_nested_selections` 128, or 256 and
  512 with the new feature `grow-stack`. Unlike the other limits, these are refused when
  the schema is built if they are larger: `finish` returns the new
  `SchemaError::LimitTooLarge`. A schema with a `limit_recursive_depth` above 32 needs that
  feature, or a lower number.
- The parser reads selection sets that are nested 128 levels deep in one definition, and
  lists and objects of a value 127 deep, as in JSON. Both were 64. A document that is nested
  deeper has the code `TOO_MANY_NESTED_SELECTIONS`, or `RECURSION_LIMIT_EXCEEDED` for a
  value or a type, and the status 422. The code was `GRAPHQL_PARSE_FAILED`, with 400. In
  `graphql-turbo-parser` the error for selection sets is `Error::TooManyNestedSelections`,
  and `RecursionLimitExceeded` is for values and types.
- No further item of a list, or field of an object, is begun while 2,048 fields and items of
  a request, or of a batch of requests, wait, and one of them is of that list or object. The
  next ones are begun as some of these are done, and all of them were begun at once before.
  No request is refused for this, and the response is the same. A `DataLoader` that is asked
  by more of them than that gets the keys in several batches, also with a larger
  `max_batch_size`. The representations of `_entities` are such a list. Fields with a
  `batch` resolver, and fields beside them, count as well: each is one field for all objects
  of the list. `limit_waiting` of both schema builders sets the number, which is the same
  with either `LimitMode`. A lower one takes less memory for lists whose items wait, and
  gives a `DataLoader` smaller batches.
- The complexity of a field that is selected on an interface is the greatest that it has for
  one of the objects that implement it, with the arguments and the selections that are
  given. It was 1 and that of the selections, whatever `complexity` the objects have. An
  operation that was below your limit may be above it now. Each further object that
  calculates the complexity of such a field takes one step of `limit_field_comparisons`; the
  code is `TOO_MANY_COMPLEXITY_CALCULATIONS` when these are too many.
- The selections that resolvers look at, with a `Lookahead` or a `SelectionField`, count
  towards `limit_response_bytes`: a byte each, after the first 1,048,576 of a request, of a
  batch or of an event. A query that has each of a lot of objects go over a lot of
  selections ends with `TOO_MANY_LOOKAHEAD_SELECTIONS`, or with `RESPONSE_TOO_LARGE` if the
  response is too long without them.
- An `OpaqueCursor` that a client sends is refused if its JSON has more than 10,000 values,
  before it is read. Reading one had no limit but the length of its text. The error is the
  new `connection::OpaqueCursorError`, also for what is not base64, where it was a text.

#### Validation, execution and caching

- An operation is refused if it selects a field twice under one response name with
  differing executable directives: the names, the arguments and the order have to be the
  same, `@skip` and `@include` aside. Such a field is resolved once, and the directives of
  the second place were ignored. With `ValidationMode::Fast` the field is an error with
  the code `GRAPHQL_VALIDATION_FAILED`, and is not resolved. Give one of the two an
  alias.
- With `ValidationMode::Fast`, a field that is selected twice under one response name with
  differing arguments, or two different fields with one response name, is an error with
  the code `GRAPHQL_VALIDATION_FAILED`, and is not resolved. The first one was resolved
  for both. `ValidationMode::Strict` refuses such an operation, as before.
- A mutation or a subscription that an extension lets pass, and that the schema has no root
  for, has the error "Schema is not configured for mutation." or "... for subscription.",
  with the code `OPERATION_NOT_SUPPORTED`. A schema of Rust types answered the mutation
  with an empty object, and a dynamic schema had other messages.
- A field that is selected on an interface is cached as the strictest of the objects
  allows that implement it: `private`, `no_cache` and the lowest `max_age` of the
  objects and of their fields count, as they do in `... on Object`. The same holds for
  `__typename` on an interface or a union. Only what the field said that has the
  interface counted, so a response with something private could be sent as public. Such
  responses may have a stricter `Cache-Control` than before.
- The response of `execute_stream` to a query keeps the cache control that an extension
  gives it in `Extension::execute`, as that of `execute` does and as it did in a dynamic
  schema. A schema of Rust types put that of the operation in its place.
- A `Lookahead` and `SelectionField::selection_set` go into each fragment once, however
  many spreads lead to it. A field in a fragment that is spread several times is there once
  in `selection_fields()` and `selection_set()`, where it was there for each spread.
- `Value::Rendered` equals the value that its JSON stands for, and so does not equal a
  `Value::Binary`, for which JSON has a list of numbers. It equalled both, which are not
  equal to each other. Compare the data of a response with the list.
- Lists of objects that hold many numbers, texts and enums, and lists of numbers, are
  written with fewer instructions. Objects of 16 to 57 integers take 35% to 40% fewer and
  about 30% less time on Apple silicon, objects of 16 long integers, as ids and times are,
  31% fewer and about a third less time, and lists of integers 41% to 56% fewer and 35% to
  50% less time. Not measured on x86-64. The text is the same. An object that holds all of
  the fields it is asked for, four or more, is written up to 16 fields at a time: in a
  request with more than 256 fields the response may get longer than `limit_response_bytes`
  by up to 16 fields before it is refused with `RESPONSE_TOO_LARGE`.

#### HTTP

- `http::parse_query_string` takes the `RequestOptions` as its second argument.
- `RequestOptions::conditional_get`, `Request::conditional` and the settings for headers with
  credentials are there without the feature `persisted-queries`.
- The fields of `http::RequestOptions` and `http::MultipartOptions` are private, as those of
  the other options are. Each has a function of the same name that sets it.
  `credential_headers` and `preflight_headers` are set with `only_credential_headers` and
  `only_preflight_headers`.
- `http::{RequestRefusal, RequestSource, ResponseFormat}` are `#[non_exhaustive]`: a `match`
  needs an arm for the rest, and a `RequestRefusal` is made with
  `RequestRefusal::from(error)`.
- `http::RequestSource::Multipart` has the `boundary` of the body, so `RequestSource` is no
  longer `Copy`. `http::check_request` refuses a multipart request without a boundary, before
  anything of its body is read. The status and the message are the same.
- `http::create_multipart_mixed_stream` and `http::is_accept_multipart_mixed` are gone.
  `http::IncomingRequest` and `http::Exchange` answer with parts, and
  `http::accepts_multipart_mixed` takes the values of the header `Accept`:
  `accepts_multipart_mixed([accept])` for one.
- axum, actix-web: each part of a `multipart/mixed` response has its result as the
  `payload`, as the protocol `subscriptionSpec=1.0` says: `{"payload":{"data":…}}`, and
  not `{"data":…}`. This is so for results with errors and for the one part of a query
  as well. An error of the transport is `{"payload":null,"errors":[…]}`, and the
  last part. A client that read the bare result has to read `payload`.
- axum, actix-web: a `multipart/mixed` response ends, with its operation, when the client
  takes nothing of it for 30 seconds. A slow client that takes some of it stays. The body
  ends without its last boundary then. The server used to wait without an end.
  `RequestOptions::multipart_response` takes the new `http::MultipartResponseOptions`, whose
  `write_timeout` sets the time, and `None` turns it off.
- axum, actix-web: the part with `{}` in a `multipart/mixed` response comes when nothing was
  sent for 30 seconds, and not every 30 seconds. `MultipartResponseOptions` has the
  `keepalive_interval`, and `None` turns it off.
- A `Content-Type` that has other characters than those of ASCII is refused with status 415
  in both integrations.
- actix-web: a `MultipartOptions` in `app_data` is not read. Put it into the
  `RequestOptions` there with `RequestOptions::multipart`.

#### WebSocket

- axum: `GraphQLProtocol` and `GraphQLWebSocket` are removed, and `GraphQLSubscription` is
  the one way to serve a WebSocket. A handler that made a `GraphQLWebSocket` to give it data
  has a `GraphQLSubscription` in the state of the router and the extractor
  `http::request::Parts`, and returns the new
  `subscriptions.start_with_data(parts, data).await`, or `start(parts)` without data. What
  was set on the `GraphQLWebSocket` is set with `GraphQLSubscription::options`, where the
  callbacks are `Fn` and not `FnOnce`. For a sink and a stream, as `new_with_pair` took them,
  use `http::MessageTransport`. The feature `ws` no longer asks for `sink` of `futures-util`
  itself. A build with it still has `sink`, as `ws` of axum turns it on, but a crate that uses
  `Sink` or `SinkExt` should name the feature in its own manifest.
- `http::WebSocket`, a stream of what to send for a stream of messages, is removed, and
  `http::ClientMessage` with it. Use `http::WebSocketConnection` with a `http::WsTransport`,
  which has the limits, the timers and the timeout for a client that takes nothing.
  `WebSocketOptions::accept` checks the request and gives what it is made with.
  `http::MessageTransport` is a `WsTransport` of a stream of messages and a function that
  sends one.
- axum, actix-web: the settings of WebSockets are in `http::WebSocketOptions`, which
  `GraphQLSubscription::options` takes: `on_connection_init`, `on_ping`,
  `connection_init_timeout`, `max_operations` and `max_operations_size` were methods of
  `GraphQLSubscription`, and `keepalive_timeout` is `keepalive_interval`. How many bytes and
  values a message can have is said by the `RequestOptions`, also where a `GraphQLWebSocket`
  had `max_json_values`.
- The variants of `http::WebSocketProtocols` have the names of the protocols in the header
  `Sec-WebSocket-Protocol`. `GraphQLWS` is `GraphqlTransportWs`, and
  `SubscriptionsTransportWS` is `GraphqlWs`. So `GraphqlWs` is the older protocol: do not
  take it for `GraphQLWS`.
- The error of `http::WebSocketProtocols::from_str` is `http::UnknownWebSocketProtocol`, which
  names the protocols there are and does not repeat the text. It was an `Error` with the code
  `BAD_REQUEST`.
- `http::WsMessage::Close` has a `WsCloseCode` in place of a number, and `code()` of it is
  the number. `into_text` and `into_close` return an `Option` and take the place of
  `unwrap_text` and `unwrap_close`, which could panic. New variants are `Ping`, `Pong` and
  `Part`, which is one frame of a text message of more than `http::MAX_PIECE_SIZE`, 16 KiB.
  A `WsTransport` sends each as it is. One whose library only sends whole messages says so
  with `WsTransport::takes_parts`.
- axum, actix-web: `GraphQLSubscription` refuses a connection that a web page of another
  host or port opens, with status 403, before `request_data` is called. If your pages have
  another origin than the server, or a proxy changes `Host`, set the origins with
  `WebSocketOptions::origin_policy(OriginPolicy::listed(["https://example.com"])?)`, or
  `OriginPolicy::any()` for a server that does not go by cookies.
  `OriginPolicy::same_host()` is the default, and `InvalidOrigin::index` says which entry of
  a list is no origin. Clients that send no `Origin` are accepted as before.
- axum: a client that names both WebSocket protocols gets `graphql-transport-ws`, as with
  actix-web. It got the one that it named first.
- axum, actix-web: the server asks the client of a WebSocket every 30 seconds whether it is
  there, and closes the connection with the code 3008 if nothing came until the next time.
  Clients of `graphql-transport-ws` get a `ping` message and have to answer it, and those
  of the older protocol a ping frame and `ka` messages. axum did not ask by default, and
  actix-web sent a ping frame every 5 seconds. `keepalive_interval(None)` turns this off.
  A proxy has to keep a connection for longer than the interval.
- axum, actix-web: a WebSocket connection ends, with all of its operations, when the client
  takes nothing of a message for 30 seconds. A slow client that takes some of it stays. The
  server used to wait without an end. The time holds for the answers to ping frames as well.
  `WebSocketOptions::write_timeout` sets it, and `None` turns it off. No close frame can
  pass the message that waits, so the client sees an end without a code.
- axum, actix-web: a WebSocket message that a client sends as one frame has at most 1 MiB,
  and the connection ends for a larger one. With axum it could have 16 MiB. A message of
  several frames can have `max_json_size`, which is 16 MiB. If your clients send longer
  messages without splitting them, set `WebSocketOptions::max_frame_size`. The code is 1009,
  as for a message that is too long; actix-web ended the connection without one.
- axum, actix-web: a WebSocket message of more than 16 KiB is sent in several frames. A
  client that reads frames itself has to put them together, as the protocol says.
- A WebSocket connection has at most 200 operations at once, and one more is refused with
  `TOO_MANY_OPERATIONS`. It had 10,000, which `WebSocketOptions::max_operations(10_000)`
  gives back. With `LimitMode::SafeMax`, in the data of the connection or else of the
  schema, it has 10,000 or what was set if that is more, and 256 MiB for
  `max_operations_size` in the same way. `Executor` has the method
  `limit_mode` for this: an executor around a schema has to pass it on, and has the
  limits of `Strict` if it does not.
- An operation of a WebSocket connection that `max_operations_size` has no room for is
  refused with `ErrorCode::OperationsTooLarge`, `OPERATIONS_TOO_LARGE`. It had the code
  `TOO_MANY_OPERATIONS` with the extension `unit`, which is gone.
- axum: `graphql-turbo-axum` needs axum 0.8.9 or later of 0.8. With the feature `ws` it
  depends on `hyper` and `tungstenite` in the versions that axum has. No other crate is
  built for this.

#### Dynamic schemas

- Dynamic schemas run on the same executor as schemas of Rust types. What changes for you:
  - `Response::data` is a `Value::Rendered`, the JSON text of the response, as it is for a
    schema of Rust types, and no longer a tree with a `Value::Object`. It equals the same
    values as before, and serializes as before. Call `into_tree()` on it to match on its
    fields.
  - `limit_response_bytes` counts all of the text that is written. The characters that JSON
    escapes counted with fewer bytes than they take, and the keys, `__typename`, enums and
    nulls of the objects of a list were not counted. A response may be refused that was not.
  - What no resolver is called for, such as `__typename`, counts when it is written, and not
    before the fields beside it are called. More resolvers may run before a response that is
    too long is refused; `limit_waiting` says how many at once.
  - With `ValidationMode::Fast`, a field that its object does not have is `null` in the
    response. It was left out.
  - An object, an interface or a subscription with more than 65,535 fields is the new error
    `SchemaError::TooManyFields` of `finish`.
- Dynamic schemas: a subscription runs as in a schema of Rust types.
  - A field that the subscription does not have, in a document that `ValidationMode::Fast`
    or an extension lets pass, is the error `Cannot query field "x" on type
    "Subscription".`, with the code `GRAPHQL_VALIDATION_FAILED`. The stream ended without
    a response.
  - The `data` of an event is text that is JSON already, as that of a query is. Code that
    matches on `Value::Object` calls `Value::into_tree` first.
- Dynamic schemas: an argument is read as a static schema reads it. What a client or a
  resolver sees of it:
  - An error in an item of a list or a field of an input object says which types are
    around it, as in `(occurred while parsing "Filter")`, and has the way to it as the
    `path` in the extensions.
  - Null in a variable for an argument or input field that is not nullable is the error
    `Expected input type "Int", found null.`, with the types around it and the place of the
    value. It was `A value of type "Int!" must not be null.` at the field.
  - A oneof input object whose field is null is the error `Expected input type "Int",
    found null. (occurred while parsing "By")`. It was `Oneof input object "By" needs
    exactly one field, and that must not be null`.
  - The fields of an input object that a resolver gets are in the order of the type, unless
    the object is as the request has it and nothing is filled in.
  - The defaults that are filled in for the fields of an input object count towards
    `limit_input_values` as in a static schema, without the names of these fields. A limit
    that was measured with them allows more.
  - With `ValidationMode::Fast`, which leaves this to the arguments, a value that is not a
    name of its enum and a value that is no object for an input object are errors. They went
    to the resolver. A field that the input object does not have is left out. An argument
    that is missing is `Expected input type "Int", found null.`, and what a scalar refuses
    begins with `Failed to parse "Even": `.
- Dynamic schemas: with `SchemaBuilder::disable_introspection`, `__schema` and `__type` are
  errors of these fields, "Introspection is disabled.", as in a schema of Rust types and
  as with `Request::disable_introspection`. `__type` is null and the other fields of the
  request are answered. The whole request was refused, with "Unknown field". The code is
  `INTROSPECTION_DISABLED` as before. The types of introspection are in
  `Schema::registry` and `Schema::names` then as well.
- Dynamic schemas: the root value of a request, `DynamicRequestExt::root_value`, is the one
  that the resolvers get, also if an extension answers `Extension::prepare_request` with
  another request or with other `data`.
- A member of a union and an interface of a dynamic type are the name of a type. One
  with `!` or in a list, such as `possible_type("Dog!")`, is the error
  `UnknownType`. It was let through and could not be resolved. Give the name alone.

#### Errors and codes

- JSON that cannot be read has the code `INVALID_JSON`, and a body that did not arrive as a
  whole `BODY_NOT_RECEIVED`, both with status 400. `BAD_REQUEST`, which they had, is for JSON
  that is no GraphQL request, with status 422.
- JSON with more values than `max_json_values` has the code `TOO_MANY_JSON_VALUES`, still
  with status 413. `TOO_MANY_INPUT_VALUES` is only for `limit_input_values`.
- `UPLOAD_LIMIT_EXCEEDED` has status 413 in place of 400, as any other body that is larger
  than allowed.
- `MultipartError::NestedRequest` is new, for a part `operations` that is itself a
  multipart request.
- The text of `ParseRequestError::Io`, which is also the message for the client, is "The
  body of the request did not come whole". The `io::Error` is the `source` of the error.
- The errors `ALIAS_LIMIT_EXCEEDED` and `TOO_MANY_NESTED_DIRECTIVES` have `actual` beside
  `limit` in their `extensions`, as those of the depth and the complexity do.
- The validation and the fields say the same about a value that does not fit its type:
  - A number that is no `Int` is `expected type "Int": Only integers from -2147483648 to
    2147483647 are accepted.` or `expected type "Int": Only integers of up to 64 bits are
    accepted.` It was `expected type "Int", which is from -2147483648 to 2147483647`, and no
    more than `expected type "Int"` for a number like 1.5. A field said `Invalid number` for
    that.
  - With `ValidationMode::Fast`, a name that an enum does not have is `Failed to parse "Side":
    enumeration type "Side" does not contain the value "UP"`. A `OneofObject` with none or
    several of its fields is `Failed to parse "By": Oneof input objects require exactly one
    field`, and one with a field that it does not have is `Failed to parse "By": unknown field
    "more" of type "By"`. Neither has the value in it.
  - The other message for a `OneofObject` with none or several of its fields, in validation
    and in a dynamic schema, is "Oneof input objects require exactly one field".

#### Extensions

- The extensions `Logger`, `Tracing` and `OpenTelemetry` have one type for what they tell,
  `extensions::TellOptions`, and take it with `with_options`.
  `Tracing::config().with_document(true).with_trace_scalars(true)` is
  `Tracing::with_options(TellOptions::new().with_document(true).with_scalars(true))`,
  and `TracingConfig` is gone, as are the four setters of `OpenTelemetry`. `Tracing` can
  tell the variables too.
- `Logger` writes no values of a client or a resolver by default: `[Execute]` has the type
  and the name of each operation, and `[Error]` the `code` and the `path`. The document and
  the text of an error are there with `Logger::with_options`.
- `ApolloTracing` measures with a clock that is never set back. `startTime` and `endTime` are
  the time of day as before, and each `duration` is a number, never `null` or negative.
- The feature `apollo_tracing` does not build `chrono` any more. `startTime` and `endTime` of
  `ApolloTracing` end in `Z`, and ended in `+00:00`.

### Fixed

- The first response to a request with `@defer` or `@stream`, and each part, is no longer read
  again to see whether it is `null`. That took about half of the time of a long one.
  `Value::is_null` says it without that, and a `Rendered` is compared with a scalar without
  the tree of its values.
- The error of a validator that refuses the default of an argument is at the field that leaves
  the argument out. It was at line 0 and column 0.
- axum: what waits to be written on one WebSocket connection has a fixed limit, of one frame
  of 16 KiB and the answer to one ping. While the answer to a ping frame waits, nothing more
  is read from the client.
- A WebSocket client that takes a message slowly counts as one that is there. With a
  `keepalive_timeout` it could be closed with the code 3008 before it had any time to answer.
- axum: a client that still sends the body of a request when it is refused gets the answer,
  for example status 413 for a body that is too long, or 415 for a wrong content type. With
  HTTP/1 the connection was closed at once, so the client could see a broken connection
  instead. Now the rest of the body is read and dropped while the answer is sent, and the
  connection can be used again. That ends after 10 seconds, or after as many more bytes as a
  body may have by `max_json_size`, or by `max_upload_size` for a form. The connection is
  closed then.
- A `OneofObject` with a type parameter and no `concrete` compiles.
- With `ValidationMode::Fast`, a string that a query has for an argument is no value of an
  enum, as the specification has it: `side(of: "LEFT")` is an error, and `side(of: LEFT)` is
  right. In the JSON of the variables it is a string as before.
- `RequestOptions::max_json_values` holds for the `variables` and the `extensions` in the URL
  of a `GET` request as well.
- What a macro cannot read is an error at that place, where the macro panicked: a directive
  that is not applied as `name::apply(..)`, and a member of a `Union` with
  `concrete` whose type is written as a macro.
- The error of a validator in a dynamic schema names the type that the schema has, as in one
  of Rust types: `Failed to parse "Range": …`. It named the type that the validator reads, so
  one that takes `Any` said `_Any`.
- A dynamic schema checks the values of a request where it reads them if an extension
  answers for the validation without running it, or if the validation is not `Strict`.
- The function for the complexity of a field in a dynamic schema has the arguments that the
  resolver has: with their defaults, and with a list around a single value.
- `Logger` writes the errors of parsing and validation, and those of a subscription. It wrote
  only those of a field.
- `Analyzer` adds its result to the first response of a subscription. It added none.
- An `Interface` or a `OneofObject` that a `macro_rules!` macro makes can have the type of a
  variant from an argument of that macro, as a `Union` can.
- A `Union` with bounds in a `where` clause compiles if its members need them.
- `multipart/mixed`: the boundary after a part is sent with the part, not with the next one.
  A client that takes a part once it has read that boundary now gets each event of a
  subscription when it is sent, and not with the next event or heartbeat. The body as a
  whole has the same bytes.
- The lists of a dynamic schema take no more memory than their items and the text of the
  response. A list of integers took about 300 bytes for each item beside them.
- `limit_selections` counts the selections on an interface or a union for each type of
  object that the data has there. They are worked out once for each, which was not counted.
  An operation that goes beyond the limit with them ends with `TOO_MANY_SELECTIONS` and has
  no data.
- A fragment that is used in many places, each of which selects nothing else, is worked out
  once for each type and not once for each place. 200,000 fields through such a fragment
  took 46 MB, and take 5 MB.
- The fields that a `MergedObject` holds are written with a sixth fewer instructions. The
  part of it that they are in was looked up for each of them.
- A row of a list that waits takes less memory, also with an extension that is told of the
  fields and of the items of lists. One with a single field that waits takes about 600
  bytes.
- The memory that objects take while they wait is counted for the request. While they have
  128 MiB, no further item of a list or field of an object is begun next to one that
  waits, and those that go on take as little as they can. The response is the same.
- An object with 32 fields or more, of which few have to wait, writes the others into the
  response at once and keeps nothing else for them. A list of 16,000 such objects with 100
  fields took 136 MB while one field of each waited, and takes 32 MB, of which most is the
  response. On a dynamic schema these were 238 MB and 154 MB.
- The keys of an object whose fields all wait count for `limit_response_bytes` before the
  next object begins, if they are long.
- A request for many fields of a type that has many takes time for each field that it asks
  for, and no longer for each of these times those of the type.
- A method or an argument can have more than one `#[graphql(...)]` in `#[Object]`,
  `#[ComplexObject]`, `#[Subscription]` and directives, as fields of the derive macros can.
  Only the first was read, and the second was an attribute that does not exist.
- `finish` of a dynamic schema with `enable_federation`, and without the query object that
  it names, returns `SchemaError::UnknownType`. It was a panic.
- A list whose items have a `batch` field keeps no path for each field of each item, and
  the keys of the fields count for `limit_response_bytes` before their resolvers are
  called: a response that is too long with the keys alone is refused with
  `RESPONSE_TOO_LARGE`, and none of them runs.
- A list whose items have a `batch` field no longer panics when one of its items
  is null because of an error in a field, and another field of that item could not
  be written at once, such as a float that is not a number.
- Validation goes through a fragment once for all subscriptions that spread it,
  instead of once for each. A document where too much would be gone through for
  errors is refused with the code `TOO_MANY_FRAGMENT_VISITS`. It has no `limit`, as what is
  allowed grows with the document. The refusal of a document whose operations all use the
  same fragments had `GRAPHQL_VALIDATION_FAILED`.
- Keys that a `DataLoader` is asked for after a batch was full wait for their own
  `delay`. The timer of the full batch loaded them early, without the keys that came
  later. This is from upstream pull request 1856.
- `Float` has double precision for an `f64`: a number beyond the range of an `f32`
  was refused in every argument, input field and variable. A number that is too
  large for an `f32` argument is an error of the field that has the argument, and no
  longer of the whole request.
- The error of a value that `Json<T>`, a `scalar!` type or a map refuses says of
  which kind the value was, and no longer has the value, which may be secret and of
  any length: `invalid type: string, expected u32`. A message of a type's own
  `Deserialize` is cut after 256 characters, and hidden for a `secret` value.
- `ExtensionContext::stringify_execute_doc`, which the logger, tracing and OpenTelemetry
  extensions record, writes the value of a variable at its first use, and at further ones up
  to 4096 bytes in all. After that it writes `$name`.
- The HTTP response to a batch has every `Set-Cookie`, `Link`, `WWW-Authenticate`,
  `Proxy-Authenticate` and `Warning` of its responses, and every different value of
  `Vary` and `Cache-Control`. It had those of the last response only.
- axum, actix-web: a `multipart/mixed` answer to a GET request has the headers of
  the resolvers, `Cache-Control` and `Vary`, as the JSON answer does. The answer to
  a POST request, whose headers go out before the first response, has
  `Cache-Control: no-store` and `Vary: accept`.
- `multipart/mixed` with `q=0` in `Accept` is not accepted, a malformed weight
  leaves the type out, and several `Accept` headers count as one list.
- `max_operations_size` counts the document of an operation that is sent by the hash of its
  query, as if its text had been sent.
- `subscriptions-transport-ws`: when a `start` with the id of a running operation
  is refused for its size, that operation ends. It went on sending `data` after the
  `error`.
- The SDL for federation has a scalar of the schema that is named `Any`. It was
  left out, while fields still referred to it.
- A carriage return without a line feed ends a line in the positions of errors, as
  the specification says.
- Validation makes no more errors than `limit_validation_errors` keeps. The rules for
  undefined, unused and misplaced variables, unused fragments and fragment cycles made
  one for everything they found, and the calculation of the complexity one for each
  field. In a document with too many errors, an undefined variable may be reported at
  an earlier use than its last one.
- The check for required arguments goes through the arguments of a field or directive
  once, and not again for each argument of the schema.
- The value of a variable is checked once, however often the operation defines the
  variable. With `ValidationMode::Fast`, which does not refuse a repeated definition,
  only the first one counts, for the check of the value as for its use.
- The steps that `limit_field_comparisons` allows include the values of the arguments
  that are compared, one for each, and the way through fragments that spread others.
  Neither was counted. A pair of long arguments is compared once, and the rest of a
  chain of fragments is collected once.
- A complexity that depends on many arguments of a field goes through those that are
  written once, and not again for each.
- What the errors for unknown fields and arguments suggest takes a bounded amount of
  work for each document, and is found once for each name. After that, the errors come
  without suggestions.
- A scalar that is written in a document with variables in it, such as
  `even: { n: $n }`, is checked before anything is executed with the values that the
  field will have: with the default of a variable that is not given, and without one
  that is left out. Such a mutation ran its first fields before the error. The error is
  now one of the request, without `data`.
- The values of variables are only checked in the fragments that the selected operation
  leads to. An operation was refused for a fragment that only another operation of the
  document spreads.
- A response with errors has `Cache-Control: no-store` also if a resolver sets that
  header, and in every case the `Vary` that a response without errors has.
- `MultipartOptions::max_file_size` holds for the parts `operations` and `map` of a
  multipart request too, if it is smaller than `max_json_size`.
- axum: an open WebSocket on which nothing happens takes 6 KB. It took 133 KB, nearly all
  of it for what is read of the client at once, which is 4 KiB now and was 128 KiB. An
  event for one subscription on each of 1,000 connections takes 11,200 instructions, from
  27,000. `WebSocketOptions::read_buffer_size` sets another size.
- axum: a connection of `GraphQLSubscription` gives back what a long message took. It kept
  as much as the longest frame of the client and the longest response until it ended. One
  that got a response of 15 MiB keeps 24 KiB of it in place of 15 MiB. The crate accepts
  the WebSocket itself for this.
- actix-web: a client that sends many messages over a WebSocket at once does not wait up
  to 5 seconds for the server to read on.
- `GET` requests: an empty `variables`, `extensions` or `operationName` is as good as
  none. It was an error.
- A client that wants `application/graphql-response+json`, or any type by a range such as
  `*/*`, more than `multipart/mixed` gets JSON. Only `application/json` was compared.
- `introspection_only`, of a schema as of a request, runs nothing of the application. A
  dynamic schema started subscriptions and called its entity resolver, and a directive
  that answers without the resolver gave its value to the client. Every field but
  `__schema`, `__type` and `__typename` is null, before directives and
  `Extension::resolve` are called. `__typename` of a mutation is the name of the
  schema's type, and no longer `EmptyMutation`.
- Dynamic schemas: `_entities`, `_service`, `__schema` and `__type` go through executable
  directives and `Extension::resolve`, as they do in a schema of types, and the last two
  also where introspection is disabled. Both were left out, so a directive that refuses a
  field did not refuse `_entities`.
- Dynamic schemas: the entity resolver is given `representations` as a list, also if the
  request has one value that is in no list. It was given that value. With
  `ValidationMode::Fast`, a request without the argument has the error of a schema of
  types, and the resolver is not called.
- Dynamic schemas: an error in `__type`, which may be null, makes that field null and
  has its path. The whole `data` was null, and the error had no path.
- `__schema`, `__type`, `_entities` and `_service` are answered in every object of the
  query type, also in one that a field returns. There they were null without an error,
  other than in a dynamic schema.
- Executable directives on the field of a subscription run for each event, in the same
  order as for a field of a query. They were ignored, so one that refuses a field did
  not keep its events back.
- Introspection leaves out the fields, arguments and input fields whose type is hidden,
  also in directives. The hidden type could be read through them.
- A guard of a `batch` field that mentions `self` is asked for each object, and the resolver
  gets those that it lets through. So are the guards after it. It was asked for the first
  object only, whose answer was that of all. A guard that does not mention `self` is asked
  once, as before, and its error is at the path of each object.
- An `Arc` that is in a list more than once has the path of each place, and its errors
  are at each, also if a `batch` field is selected. All places had what was resolved for
  the first. Only the `batch` resolvers are given it once; its other fields are resolved
  for each place.
- The fields of a `serial` object run one after the other in the root of a query, and
  beside a `batch` field. They ran side by side there.
- The `batch` resolvers of a `serial` object are called once for a list. They were called
  for each object.
- `ExtensionContext::stringify_execute_doc`, which the logger, tracing and
  OpenTelemetry extensions record, has `<secret>` for what an entity resolver marks
  with `#[graphql(secret)]`, in the representations of `_entities`. A representation
  without a known `__typename` is `<secret>` as a whole, and so is an argument that is
  no key and whose type is not in the schema.
- The same text has `<secret>` for the value of an argument or an input field that the
  schema does not have, of a field, a directive or a representation, and for the
  arguments of a field that it does not have. It is written before validation refuses the
  request, so a secret under a misspelt name was in it. Logs show less of such requests.
- An argument of an interface is secret if it is marked so for one of the types that
  implement it. Its value was in the errors and in the text that extensions record
  when the field was selected on the interface.
- `#[graphql(flatten, secret)]` on a field of an input object makes every field secret
  that it adds to the object. The mark was ignored for the text that extensions record
  and for the errors of validation.
- `limit_input_values` counts all arguments that the fields read. One that takes less than
  16 values was not counted. A schema that sets a low limit may refuse requests that it did
  not: a number in an argument now counts 1 for each resolver that has it and waits.
- Once a request read as many input values as `limit_input_values` allows, no further list
  or object is looked at for its size. The complexity is not calculated any further either:
  the request is refused with the one error `TOO_MANY_INPUT_VALUES`, which now has the
  location of the argument.
- A text argument that a resolver borrows, as `&str` or `Cow<str>`, counts towards
  `limit_input_values` each time it is read, as a `String` does, and before its validators
  look at it. It was not counted.
- Dynamic schemas: with `ValidationMode::Fast` the scalars check what a query gives for an
  argument, as they do in a static schema: `limit_decoded_bytes`, the digits of a number
  and `Scalar::validator`. A literal went to the resolver as it was, and so did a
  variable of another type. Now the field is an error with the code `BAD_USER_INPUT`.
- A list that is made around a single value counts towards `limit_input_values`, one for
  each list, before it is made. This is so for static and dynamic schemas, and where a
  complexity reads the argument.
- The default of a field of an input object counts towards `limit_input_values` for each
  object that leaves the field out, as the same value would if the request gave it. A
  literal of `#[graphql(default = …)]` counts before it is made. For `default_with` and
  `#[graphql(default)]` the first value counts before, and the rest of it right after. A
  field with `#[graphql(skip)]` counts nothing. Those that a dynamic schema fills in count
  before they are copied, with the defaults inside of defaults, and so does the default of
  an argument that lacks such a field.
- An input object counts towards `limit_input_values` by the memory it takes: one for each
  64 bytes of its Rust type, before there is room for it. This is so for the items of a
  list, for what is in a `Box` or an `Arc`, and for an argument, whether the value is in a
  variable, in the query or a default. A type of up to 64 bytes counts one, as it did. A
  dynamic schema reads the objects where they are, and counts them as before.
- A `BigDecimal` argument with an exponent counts towards `limit_input_values` with the
  digits that it stands for, before they are written out.
- The plans of a request share the long names of its fields with the document. Each place
  that a fragment is used in had a copy of the names in it.
- A list or an object that is read from JSON, or that a `Json` argument keeps, has no room
  for more than it has.
- `limit_response_bytes` counts what a request keeps while other fields are waited for: the
  text of an object up to a field that waits, with the key of that field, and the values
  that are there before those that go first. They were counted once they were a part of the
  response. No further field or item is begun once it is too much.
- An error of `Extension::resolve` for an item of a list has the path of the item, and
  makes only the item null if it may be that. It made the whole list null and had the path
  of the list.
- A request only looks at the `@skip` and `@include` of its own operation and of the
  fragments that it leads to, and does not copy the variables for them. Those of every
  operation in the document were looked at, each with a copy of its variable. What is
  remembered for an operation no longer depends on the conditions of the others either.
- A scalar of the library that only an argument of a directive has is in a dynamic
  schema. The schema was refused with `UnknownType`.
- An `#[graphql(entity)]` method that a `cfg` attribute takes away adds nothing to the
  schema. Its type and keys were still in the SDL of federation, and a type that was
  taken away with it did not compile.
- A method that is not `async` can be the method of an interface field and can have
  `#[graphql(derived(..))]`. Neither compiled.
- A type directive can be on an argument of an executable directive, as in
  `#[graphql(directive = ..)]`. It did not compile.
- An object with the one key `$serde_json::private::Number` is an object with both JSON
  engines, as a variable, in `Json` and in `from_value`. With `serde_json` it became the
  number in its text. For `to_value` it is the name of a struct that makes it a number
  of `serde_json`, and not that of a field.
- `from_value` reads a map whose keys are a newtype of a string.
- The place of an error for an argument of a dynamic schema is that of its value, as in a
  static schema, also if the request reads too many input values. It was the field.
- With `ValidationMode::Fast`, the error for a required argument that is missing has the
  place of the field. It was line 0 and column 0.
- With `ValidationMode::Fast`, the error for a `OneofObject` that does not have exactly one
  field has `<secret>` for the value if a variant is marked `secret`.
- A deep query, and an argument with a deep value, take less of the stack for each level.
- What is in a long string of a JSON request does not count towards what the limits are
  checked for, and a request that is ASCII is not read once more for being UTF-8. A string
  of 16 MiB with sentences took six times the instructions that it takes now. Strings are
  skipped 16 bytes at a time with NEON and SSE2, and 32 with AVX2; those for x86-64 have not
  been measured.

### Added

- `http::Shutdown` ends the WebSocket connections and the subscriptions over HTTP of a
  server that stops. The operations that run have some time to end, and no new connection or
  operation is accepted. Then a WebSocket is closed with the code 1001, and a
  `multipart/mixed` body ends with a last part that has the error `SERVER_SHUTTING_DOWN`.
  Pass it to `WebSocketOptions::shutdown` and to `RequestOptions::shutdown`, and await its
  `close` before the server is stopped. It waits for a WebSocket from when its request was
  accepted, also if the client has no response yet.
- Dynamic schemas: `requires_scopes` of `Object`, `Interface`, `Enum`, `Scalar`, `Field` and
  `InterfaceField`, and `DirectiveDefinition::composable`, which write `@requiresScopes` and
  `@composeDirective` for Apollo Federation as the attributes of the macros do.
- Dynamic schemas: `Object::guard` and `Subscription::guard`, for each field of the type, as
  `guard` on `#[Object]` and `#[Subscription]`. That of the query object
  is asked before the entity resolver as well.
- Dynamic schemas: `InputValue::item_validator`, for each item of a list, as `list` does in
  `validator(...)`. The error has the `index` and the `path` of the item.
- `ServerError::path_text` has the path of an error as text, as in `users.0.name`.
- The feature `grow-stack`, off by default, for requests that are nested deeper than the
  stack of a thread has room for. With it `limit_recursive_depth` can be up to 256 and
  `limit_nested_selections` up to 512, and a request that has little stack left gets more.
  The defaults do not change. It builds the crate `stacker`, which can go to another stack:
  that takes some assembly, so a C compiler has to be there. On WebAssembly it does nothing.
- Dynamic schemas: `SchemaBuilder::enable_subscription_in_federation`,
  `with_sorted_fields` and `with_sorted_enums`, as for a schema of Rust types.
- `Response::take_headers_beside_body`, for an integration that sends a response in
  a body of another type than JSON.
- What an integration of another server needs is in this crate: the integration converts
  requests, responses and frames, and nothing else. `http::IncomingRequest` is made of a
  `http::RequestHead`, the `RequestOptions` and the body, and `respond(executor, set_data)`
  of it reads the request, puts data of the server into it and executes it.
  `http::WebSocketOptions::accept` checks the request for a WebSocket and gives an
  `AcceptedWebSocket`, with which a `http::WebSocketConnection` serves a
  `http::WsTransport`. Both run their tasks and times on a `runtime::Runtime`, which is
  `Runtime::tokio()` or `Runtime::new(spawner, timer)`.
- `GraphQL::options` of the actix-web integration, as for axum.
- `runtime::TokioSpawner` has a default, which spawns on the runtime that it is called in.
- `LimitKind`, an enum of the limits of a schema that a request can go beyond, and
  `ErrorCode::limit_kind`, which says which of them an error is about. The errors are sent
  as before.
- `LimitMode`, an enum of the limits that a request can be held to. With `Strict`, the
  default, they are those of the schema, as before. With `SafeMax` each is the larger of
  what its setter says and a safe maximum: meant as the most that one request can use
  without a panic or a stack overflow, with much more memory than the defaults.
  `SchemaBuilder::limit_mode` of both schema builders sets it for a schema, and
  `Request::limit_mode`, `BatchRequest::limit_mode` or a `LimitMode` in the data of a
  request or its session for a request. One `Strict` request of a batch makes all of it
  `Strict`. The limits of `RequestOptions` and of connections are the same in both.
- `extensions::LimitReport`, an extension that adds to a response how much its request used
  of each limit, and which limits of the schema would have refused it. `ReportLimits` in
  the data of a request or its session turns it on or off for that request.
- `Extension::limits_used` with `extensions::LimitUsage`, for what a request used of each
  limit, and `Extension::wants_limits_used`, which has to say `true` for that.
- `Response::all_errors`, all errors of a response, those in its parts as well.
- `QueryPathSegment` implements `PartialEq`, `Eq` and `Hash`.
- Scalars for `time::UtcDateTime` and `time::Timestamp`, which are a `DateTime`, for
  `time::Time`, a `LocalTime`, and for `time::Duration`, a `Duration`.
- Scalars for `jiff::civil::DateTime`, which is a `LocalDateTime`, and for
  `jiff::tz::TimeZone`, a `TimeZone`. A time zone without a name is an error at its field.
- Cursors that are a `time::OffsetDateTime`, a `time::UtcDateTime` or a `time::Timestamp`.
  They have the text of those of `chrono::DateTime<Utc>`, and read them.
- New scalars and what else is new for dates and times is for `time` and `jiff` only from now
  on. The features `chrono`, `chrono-duration`, `chrono-local` and `chrono-tz` stay and keep
  working, for crates that are no longer maintained. The migration guide has how to
  [move from `chrono`](docs/src/content/docs/migrating_from_async_graphql.md#moving-from-chrono).

#### `@defer` and `@stream`

These need the feature `incremental-delivery`, which is off by default and which
`graphql-turbo-axum` and `graphql-turbo-actix-web` have too. Nothing changes without it.

- Queries and mutations can have `@defer` and `@stream`, after a draft of the specification.
  The answer comes in parts if the request asks for that: over HTTP with its `Accept` header,
  otherwise with `Request::accept_parts` and `Schema::execute_stream`. Every other request
  has all of the answer in one response, as if the directives were not there: that is so for
  `Schema::execute`, `execute_batch`, batches and WebSockets.
- `Response::delivery` says which parts come later and what came of them, in the types of the
  new module `delivery`, and `Response::has_next` whether there is another response. An
  `Executor` that is not a schema makes such responses with `Response::with_delivery` and
  `Response::from_delivery`. `Response::is_ok` is false if a part in the response has an
  error, and `Response::into_result` gives the errors of the parts as well.
- The services `GraphQL` of axum and actix-web, and `http::Exchange::execute` for other
  servers, send the parts as a `multipart/mixed` body to a client that prefers
  `multipart/mixed;incrementalSpec=v0.2` to the types of JSON, as Apollo Client does with
  `GraphQL17Alpha9Handler`. If it names `subscriptionSpec=1.0` as well, a subscription has
  its events in that form. A part is resolved once the one before it is taken. The response
  has `Cache-Control: no-store`, and only the headers that were set up to its first part.
- `http::MultipartResponseOptions` and `RequestOptions::shutdown` hold for these bodies as for
  those of subscriptions. When the server stops, the last part has the error
  `SERVER_SHUTTING_DOWN` for each part that is missing, and a new request is answered in one
  response.
- The rules of the draft are checked, with `ValidationMode::Fast` as well, but for two fields
  with the same `@stream`: neither directive is at the root of a mutation or of a
  subscription, a `label` is a string and there once in the document, `@stream` is only on
  lists, and a streamed field is not merged with another one. An `initialCount` has to be a
  number that is zero or more. A subscription has the directives only with an `if` that is
  false when it runs, and one with `accept_parts` is refused with `OPERATION_NOT_SUPPORTED`.
- A field that several fragments with `@defer` ask for is resolved once, and comes with the
  first of them that has all of its fields. A field with `#[graphql(batch)]` in a deferred
  part is resolved for all objects of a list at once. `@stream` does nothing for `_entities`.
- The limits of a response are for all parts of an answer together, with the path and the
  `label` of each part and 256 bytes for each object or list that is not done. The part that
  goes beyond one is completed with the error alone. Each fragment that asks for a field
  counts for `limit_selections`. `SchemaBuilder::limit_label_bytes` sets how many bytes a
  label may have, 1,024 by default.
- Parts can be 16 deep in each other, and what is deeper comes with the part that it is in.
  While what waits in a request takes 96 MiB, the directives do nothing for the next objects
  and lists. Neither is an error, and the data is the same.
- `Extension::delivered` is called with each response after the first one, and
  `Extension::limits_used_so_far` with what the first one used. `Extension::execute` lasts
  until the first response, and `Extension::limits_used` is called once, when the last part is
  done. `LimitReport` and `ApolloTracing` cover the first response, and `Logger` and `Tracing`
  tell the errors of all.
- Introspection and `Schema::sdl` list the two directives. The SDL for federation leaves them
  out.

## [1.0.0]

> **BREAKING CHANGE.** 1.0.0 is not a drop-in replacement for async-graphql 7.x, nor
> for any release candidate of async-graphql 8.0.0. Moving an application to it is
> real migration work: crates and features are renamed, most features are off by
> default, parts of the API are removed or changed, and some behaviour changes
> without a compile error (`Int` has 32 bits, some documents are refused, clients get
> other HTTP statuses).
>
> **Read the
> [migration guide](docs/src/content/docs/migrating_from_async_graphql.md) before
> you upgrade.** It goes through every change in the order you meet it, with a table
> from compile errors to their sections, and a part on the changes that compile,
> which has to be read in any case.

`graphql-turbo` is a fork of
[async-graphql](https://github.com/async-graphql/async-graphql), taken at its
commit `82cd1f15` (8.0.0-rc.5). This section is the record of how it differs from
that commit. async-graphql's own changelog continues below.

The versions of `graphql-turbo` start again at 1.0.0. They do not continue those of
async-graphql, and a version of one says nothing about a version of the other.

### Removed since 7.x

What an application on async-graphql 7.x will not find, with what the release
candidates of 8.0.0 had removed. The
[migration guide](docs/src/content/docs/migrating_from_async_graphql.md) says what to use.

- The integrations for poem, rocket, warp and tide, and WebAssembly as a target.
- The pages of GraphQL Playground and Altair, and `GraphiQLSource::plugins`.
- The validators `email`, `url`, `ip`, `uuid` and `min_password_strength`,
  with the features `email-validator`, `uuid-validator` and
  `password-strength-validator`.
- The features `bigdecimal`, `bson`, `cbor`, `hashbrown` and `smol_str`, with the
  scalars for the types of these crates.
- The features `playground`, `altair`, `tokio-sync`, `tokio-timer`, `unblock`,
  `boxed-trait` and `custom-error-conversion`.
- The extension `OpenTelemetry`, which is in `graphql-turbo-extras` now.
- The extension `ApolloPersistedQueries` with `CacheStorage` and `LruCacheStorage`,
  and its feature `apollo_persisted_queries`.
- `Schema::default`, `SDLExportOptions::include_specified_by`, `async_trait` and
  `static_assertions_next`.
- `FieldError` and `FieldResult`, which were other names for `Error` and `Result`.

### Taken from upstream pull requests

- Upstream pull request 1720: Extend `FieldValue` type handling for `WithType` variants
- Upstream pull request 1737: Add iterate support for ErrorExtensionValues
- Upstream pull request 1820: Guard on nullable field returns null instead of bubbling up
- Upstream pull request 1827: Fix `@skip`/`@include` handling for defaulted variables
- Upstream pull request 1828: support `directive` on `#[Scalar]` attribute macro
- Upstream pull request 1829: fix dynamic fragment type matching
- Upstream pull request 1830: detect `&Context<'_>` in macro-generated resolvers
- Upstream pull request 1834: Fix numeric GraphQL variables under serde_json's `arbitrary_precision`
- Upstream pull request 1838: an enum value may begin with true, false or null
- Upstream pull request 1841: Merge repeated sub-selections on nested list fields
- Upstream pull request 1848: Limit the nesting depth of values in the parser
- Upstream pull request 1854: Correct dynamic output completion
- Upstream pull request 1855: Satisfy stable Clippy checks
- Upstream pull request 1861: Avoid DataLoader stalls under concurrent list resolution
- Upstream pull request 1864: Pin GraphiQL CDN dependencies to compatible versions

### Taken from the yaaytravel fork

The compile-time and runtime work of
[yaaytravel/async-graphql](https://github.com/yaaytravel/async-graphql) is
merged in full, at its commit `17cd1ae4`, with its authors' history kept. Thanks
to its authors, Yaai and Christian Kjær. It brings:

- A type-erased executor and a query plan, so a crate that defines a schema
  compiles much less code for each of its types.
- Static registry tables in place of code that builds the registry.
- An optional document cache (`SchemaBuilder::document_cache`).
- A fast parser for common queries, which the parser of the fork grew from.
- Responses written straight to JSON text (`JsonWriter`, `Rendered`) instead of
  through a tree of values.
- Batch resolvers, `#[graphql(batch)]`.
- A rewritten `DataLoader`.
- The `boxed-trait` feature is removed.

Changes made to that work since are listed in the sections below.

### Compile time

- A list that is read from a request, a `Vec` that a resolver returns and
  `Context::data_opt` are fewer functions for each type.
- The code generator is a library crate, `graphql-turbo-codegen`, wrapped by
  `graphql-turbo-derive`.
- `registry::TypeRef::new` takes a `&'static TypeRefKind` instead of a raw
  pointer.
- What a schema, a merged object, a connection, a request body, a WebSocket and
  the axum and actix-web integrations do is compiled once, in this library, where
  it does not depend on the types of the crate that uses them.
- `Schema::execute` and `Schema::execute_batch` return a `BoxFuture`.
- `http::receive_body` and `http::receive_batch_body` return a `BoxFuture`, and
  box the body.
- `Executor::into_any` gives an `AnyExecutor`, which is an executor without its
  type. `GraphQL`, `GraphQLSubscription` and `GraphQLWebSocket` of the axum
  integration, and `GraphQL` and `GraphQLSubscription` of the one for actix-web,
  hold one and have no type parameters any more. A crate that serves a schema
  compiles neither them nor the connections of its WebSockets again.
- `http::WebSocket` has one type parameter, the stream. Its callbacks are boxed, and
  the types and functions `DefaultOnConnInitType`, `DefaultOnPingType`,
  `default_on_connection_init` and `default_on_ping` are removed. `stream_mut` gives
  the stream to a transport that sends with the same object.
- `GraphQLWebSocket::new` and `new_with_pair` of the axum integration need a sink and
  a stream that are `Send` and `'static`, and `serve` returns a `BoxFuture`.
- `GraphQL` of the axum integration has `request_data`, which puts data that comes
  from the headers, the URI or the extensions of the HTTP request into each GraphQL
  request. `GraphQLSubscription` has it too, for each connection, and `options`
  for all else of a connection. A server that uses these in place of
  handlers of its own compiles less: the crate of `benches/compile-server` has 80,037
  lines of LLVM IR, and 105,832 with handlers for two of its four routes. rustc 1.97.1
  takes 3.39 billion instructions for it on an Apple M5 Max, and 4.64 with these.
- `Debug` of a `SchemaError` shows its text and not the name of the variant.
- `DataLoader` keeps its batches, running loads and cache without their types, so
  a further loader costs little more than its own `load`.
- What the macros generate for an object is a table of its fields and, for each
  field, a few lines that hand out what the object holds or call the resolver.
  Guards, arguments, `null`, errors, lists and nested objects are left to the
  library, which is compiled once. Input objects and enums are read by the library
  too, with a few lines for each field, and the messages of a subscription are
  answered there. A crate with a large schema compiles much less LLVM IR.
- A resolver that is an `async fn` but never waits, as most are, is compiled as a
  plain function: its body goes into a hidden method that the library calls, and
  the method itself calls that one. The method is no `async fn` any more: it runs
  when it is called and returns a future that is ready. A body that uses a macro which may wait for something, or a method
  with an attribute that may change it, such as `#[instrument]`, stays as it is.
- The future of a resolver that waits is boxed as it is, without another around it,
  and an argument that cannot be read gives a boxed error. Each such resolver
  compiles to less.
- What the library adds to a crate for each argument, resolver and type that is
  returned is fewer and shorter functions. An argument takes fewer instructions
  to read. What a resolver returns
  is kept in memory that the thread uses again, as its future is. `View::list`
  takes the length of the list, which `List` has no method for any more.
- The new feature `resolvers` is on by default. A build without it is for a program
  that writes the SDL to a file: the macros generate no resolvers, guards,
  validators or complexities, and give
  the methods of the program empty bodies. The SDL is the same.
  The LLVM IR of the crate of `benches/compile-schema` goes from 237,279 to 2,384
  lines, and the instructions that rustc 1.97.1 takes for it from 17.9 to 3.6
  billion on an Apple M5 Max. Such a build is not for a server.
  The integrations turn the feature on. A crate that uses `graphql-turbo` with
  `default-features = false` and without them has to name it.
  An enum with `remote` has no conversions then, and the type is not named. Nor
  has a union, an interface or an enum its other `From` impls, an interface its
  methods, a simple object its getters or a `NewType` its `Into`. A crate of 100
  enums, 100 input objects and 200 simple objects of 10 fields takes 3.9 billion
  instructions of rustc 1.97.1 without `resolvers` and 7.3 billion with it.
  What executes a request is not in such a build: `Schema::execute` and the other
  methods for it, `Request`, `Response`, `Executor`, `UploadValue`, the validation,
  introspection, the modules `extensions`, `http` and `persisted_queries`, and the
  re-export `futures_util`. A signature that names `Stream` takes it from the
  crate `futures-core`; `graphql_turbo::BoxStream` is there with and without.
  Neither JSON library has to be activated for it. `base64-simd`, `bytes`,
  `futures-util`, `http`, `lru`, `mime`, `pin-project-lite` and the derive
  macros of `serde` are not built, nor is the clock of `chrono`.
  A first build of the crate of `cargo xtask compile-bench` without `resolvers`, with
  its dependencies, is 105 billion instructions instead of 189.
- The features `bytes` and `chrono-local` are for a build without `resolvers`, which
  has both types anyway: the `Bytes` of the crate `bytes` as a scalar, and
  `chrono::DateTime<Local>`. `graphql-turbo-value` has a feature `bytes`, which is on
  by default. Without it, `ConstValue::Binary` has a type of that crate.
  `graphql_turbo_value::Bytes` is the name of either, which `Vec<u8>` converts into.
- `dynamic-schema` activates `resolvers`.
- The library has one sort by name in place of one for each type, and the names that
  an error suggests are not sorted with one of their own. The library takes 2 percent
  fewer instructions to compile, with and without `resolvers`.
- `Object` and `ComplexObject` make the code that registers a type only when a
  static table cannot describe it.
- Enums are read from tables, and the code for the fields of an input object is
  shorter.
- An argument takes less code in the crate of the schema, above all one with a
  default.
- The macros mark what is rarely called, such as `InputType::to_value` and the
  code that registers a type, as `#[inline]`, so that a debug build compiles it only
  where it is called.
- That the future of a resolver is `Send` is asked for where the resolver is called,
  and no longer again for every use of the trait that the library calls it through.
- That the environments behind a `Context` are `Send` and `Sync` is proved once in the
  library, in place of again for each function of any crate that has bounds of its own
  and a future with a `Context`. The crate of the schema takes 6 percent fewer
  instructions, and the library 3 percent.
- The error for a resolver whose future is not `Send` is at the resolver, in place of
  at `#[Object]`, and each such resolver has one.
- The fields that an object holds and the fields of an input object are in static
  tables: a name, a type, and where the field is in the struct. One function of the
  library reads all input objects, with their defaults, validators and errors, and
  one shows the fields of all objects, where the macros made code for each. `Option`,
  `Vec`, `Box` and `Arc` are followed by the same two functions, so none of them has
  code for every type it is used with. Merged objects, subscriptions, enums and the
  concrete types of a generic object are described by tables too. The crate of 100
  enums, 100 input objects and 200 simple objects above took 20.0 billion
  instructions and 187,890 lines of LLVM IR in a debug build with rustc 1.97.1 on an
  Apple M5, and takes 7.3 billion and 5,314. The requests of `cargo bench --bench
  instructions` take between 5.4% fewer and 2.1% more instructions.
- What is known of a type is one static item, and most of the code around it comes
  from macros of the library in place of the derive macros. Where a field has a type
  that is no output or input type, the error names that type once and points at the
  derive, no longer at the field.
- `ComplexObject::fields` has a default.
- `#[Object]`, `#[ComplexObject]` and `#[Subscription]` do not parse the bodies of the
  methods, which they do not change. Ten blocks of 30 methods with 15 lines each are
  expanded in about 0.09 s, and took 0.45 s.
- What the macros generate compiles in a crate that forbids lints of rustc such as
  `missing_docs`, `non_snake_case`, `unreachable_code` or `unused_variables`: it no
  longer allows any of them.
- An attribute of a derive macro that had no effect is an error where it is:
  `rename_args` on a `SimpleObject`, `input_name` on a type that is no input object
  as well, `validator`, `default` and others on the field of an object, and `key` on a
  method that is no entity. `cache_control` on a `MergedObject` and `input_name` in the
  `concrete` of a `OneofObject` did nothing, and work now.
- What an `entity` resolver has no use for is an error on it and on its arguments, such as
  `name`, `default` and `visible`: it is not in the schema.
- A mistake with a macro has an error at what is wrong, which names the type of the
  application and says what to write: a field that is no GraphQL type, an argument that
  is no input type, a guard, a validator or an error of the wrong type, a subscription
  that returns no stream, and others.
- A `ComplexObject` for a type without `#[graphql(complex)]` does not compile. Its
  resolvers were not in the schema. Nor does an `Option` in a variant of a
  `OneofObject`, whose field is never null.
- A field of an `InputObject` whose type is a reference does not compile, also if the
  application implements `InputType` for that reference.
- `Description` can be derived next to the other macros on a type with arguments of
  theirs in `#[graphql(..)]`.
- An input object can contain itself through `Box`, `Option<Box<_>>` or `Vec<_>`.
- The code of `SimpleObject`, `InputObject`, `Enum` and `Object` does not depend on
  the names that are in scope, such as an `Option` of the crate's own, or on a
  prelude.
- A `Connection` adds less code to the crate that uses it.
- The book has a chapter on compile time.
- The macros are built with `proc-macro2`, `quote` and `syn` 3 alone. `darling`,
  `heck`, `proc-macro-crate`, `strum` and `thiserror`, with everything they need,
  are gone.
- The derive macros keep the parts of a type that they only repeat as they are
  written, where `syn` read all of them. What the macros generate is written as
  text that is compiled once, not as a call for each token. The crate
  `graphql-turbo-codegen` takes 17.0 billion instructions of rustc 1.97.1 to build.
- The macros find the name that a crate has for `graphql-turbo` in the arguments
  of the compiler, no longer in its manifest. A crate that renames the dependency
  has to change nothing. Where a language server runs the macros without these
  arguments, they expect `graphql_turbo`: `extern crate async_graphql as
  graphql_turbo;` in the root of the crate gives a dependency that is called
  `async-graphql` this name as well. `crate = "path"` works as before.
- Errors about the arguments of a macro no longer say which of several nested
  arguments they are in. They point at it.
- `static_assertions_next` is not exported any more.

What a crate that calls its own resolvers has to change:

- An `async fn` of an `Object` or a `ComplexObject` returns what it declares. One
  that returns `T` was changed into one that returns `Result<T>`, so remove a `?`
  or an `unwrap` from a call of it. One that returns a `Result` is as before.

What a crate that implements the traits of the library itself has to change:

- `OutputType` has no `resolve` any more, and is about the type only:
  `type_name`, `qualified_type_name` and `create_type_info`. What a value looks
  like is said by the new trait `resolver_utils::Output`, whose `view` returns a
  `View`: a scalar, a list, an object, or another value. `view` has a default, for
  the types that a table describes. An implementation that leaves it out does not
  compile where it is used. There is no `dyn Output`.
- `ContainerType` cannot be implemented by hand. Use the macros or a dynamic
  schema.
- `type_name` and `create_type_info` of `InputType`, `OutputType` and
  `SubscriptionType` have defaults, for the types that a table describes. An
  implementation that leaves them out does not compile where it is used.
- `InputType::parse`, `to_value` and `as_raw_value` have defaults as well, for the
  types with a table.
- `resolver_utils::List` is not implemented for `Vec`, slices and arrays any more.
  `View::slice` makes the view of a slice.
- `resolver_utils::resolve_container`, `resolve_container_serial`,
  `resolve_list`, `resolve_simple_field_value`, `Fields` and
  `OutputType::introspection_type_name` are removed.
- `InputType::federation_fields` is removed. The key of an entity is made from the
  registered input objects.
- `MergedObject` and `MergedObjectTail` of the library, which the derive macro of
  that name used, are removed.
- `connection::query_with` reads the cursors and the limits when it is called and
  not when its future is polled. An error in them is still what the future returns.
- `Connection` and `Edge` have no methods for their fields any more, such as
  `edges()` and `page_info()`. Read the fields of the structs.
- `SubscriptionType::create_field_stream` is replaced by `subscribe`, which only
  calls the resolver of the field with the number that it is given. The library finds the
  number and makes the responses. `subscribe` is hidden in the documentation: a type that
  has the trait by hand uses `#[Subscription]` or `MergedSubscription` instead.
- `resolver_utils::EnumType` has the tables `NAMES` and `VALUES` in place of
  `items`, and a `name`. `EnumItem` and `enum_name_of` are removed.

### Features and dependencies

- `bytes` is built without its feature `serde`, and `futures-util` without `sink`. A
  crate that needs one of them has to activate it.
- `graphql-turbo-value` does not wait for the derive macros of serde. The types of a
  parsed query implement the traits of serde with the new feature `serde` of
  `graphql-turbo-parser`; `Pos` always does.
- `graphql-turbo` does not wait for the derive macros of serde either: it depends on
  `serde_core`. A `Response`, a `ServerError` and a `PersistedQueryManifest` are read
  from objects only, no longer from arrays of their members.
- `tempfile` needs no `blocking` any more, which brought ten other crates. Files are
  written and read on the threads that tokio has for this. Outside of a tokio
  runtime, `UploadValue::into_async_read` reads in the task that polls it.
- The `regex` validator needs the `regex` feature, which is off by default. It
  builds the crate `regex` without its feature `perf-onepass`, which is for
  capture groups only.
- `num-traits` is only built with the feature `string_number`.
- `dynamic-schema` and `graphiql` are off by default.
- Uploads need the new `multipart` feature, which is off by default. `tempfile`
  turns it on and is off by default as well. Without it a multipart request is
  refused with `ParseRequestError::UnsupportedMultipart`, and the integrations
  answer 415. `Upload` is there without them, so a schema that uses it compiles
  and every upload is refused, with a message that names the feature.
- The macros of `futures-util` are not built.
- The feature `tracing` is built without `tracing-futures`, `futures`, `pin-project`
  and the macros of `tracing`. The spans have the same names, and a future is now
  also dropped in its span. A crate that uses `#[tracing::instrument]` has to
  activate the feature `attributes` of `tracing` itself, unless it uses the default
  features of `tracing`.
- The features `time`, `uuid` and `jiff` no longer activate the feature `macros` of
  `time`, `v4` of `uuid` and the time zone database of `jiff`. A crate that uses one of
  them has to activate it itself. `chrono-tz`, `jiff`, `time`, `url` and `uuid` are
  built without their other default features too, except `std`.
- `askama`, `asynk-strim`, `async-trait`, `castaway`, `serde_urlencoded` and `thiserror` are no
  dependencies of the library any more. A few lines of code took their place.
- The hooks of `Extension` and `CustomDirective` are plain functions that return
  a `BoxFuture`, and `async_trait` is no longer exported. In an implementation,
  drop the attribute, turn `async fn resolve(&self, ctx: &ExtensionContext<'_>,
  info: ResolveInfo<'_>, next: NextResolve<'_>) -> T` into `fn resolve<'a>(&'a
  self, ctx: &'a ExtensionContext<'_>, info: ResolveInfo<'a>, next:
  NextResolve<'a>) -> BoxFuture<'a, T>`, and put the body in `Box::pin(async move
  { .. })`.
- `next.run(..)` returns a `NextFuture`, and the defaults of the hooks pass it on
  as it is, without a future of their own around it.
- The boxed future of `Schema::execute` has 664 bytes in place of 2,960, and without
  extensions it is the only one of a request whose resolvers do not wait. It kept
  the request five times over, and room for each hook of an extension. The request
  with the text of its query is dropped before the operation runs. The hooks before
  the execution have a boxed future each, which a schema without extensions does
  not make. The state that the resolvers share has 208 bytes in place of 272.
- `dynamic::Schema::execute` returns a boxed future, like `Schema::execute`. It has
  568 bytes: a root value is in a box of its own, for a request that has one.
- An `ID` is made from strings, characters, integers and UUIDs. For another type
  that implements `Display`, write `ID(value.to_string())`.
- The hash tables of the library hash with
  [`foldhash`](https://crates.io/crates/foldhash), which `indexmap` needs anyway,
  where most of them used SipHash. The feature `hash-rapidhash` takes
  [`rapidhash`](https://crates.io/crates/rapidhash) in its place, and
  `hash-siphash` the hasher of the standard library, which is used if both are
  enabled. Every process has another random seed with all three.
- The feature `persisted-queries` takes the place of `apollo_persisted_queries`.
  It has `sha2` 0.11, which uses the SHA-256 instructions of AArch64 and x86-64
  processors that have them, and no longer needs `scc`.
- Maps and sets of the library that are part of its interface, such as the one in
  `Value::Object`, are the types of the new module `hash`.
  `IndexMap::new()` and `HashMap::new()` make other ones: write
  `hash::IndexMap::default()`, or collect into it.

### Speed

- The brace that opens an object is part of the key of its first field when a query
  is planned, so no field asks whether it is the first. Lists of objects take 2% to
  3% fewer instructions.
- An argument takes a quarter less: about 290 instructions for an `i32` in place of 380. Its
  value is copied out of the document once, where a list or an object was copied and
  then taken apart. In `benches/versus`, 100 objects with six arguments each take 344,000
  instructions, for a document that is cached, and 69,000 with two arguments each that
  are `&str`.
- `sdl` goes through a description once if it is one line of plain text, and makes room
  for the whole text at the start. A schema of 1,600 types takes half the instructions.
- The texts of a type that the macros describe have their lengths before them, and
  building a schema does not look for where each one ends.
- A schema that is built knows where the type of a field is from when it is registered,
  and does not look for it by name to find the types that are not used.
- A merged object takes the fields of its members, which are copied only for a member that
  something else in the schema leads to.
- The types of a schema are sorted once, with those of introspection among them.
- The maps of a schema have room for what is in them from the start.
- The name of a list of a type is text that the macros write, and not made for each field.
- A dynamic schema has each description, tag and directive of its types once. The builder
  and the schema had one each.
- `cargo xtask run-bench` counts the instructions of requests with the default codegen
  units and with one, and the book has a page on the settings of the release profile.
- Fields whose resolvers do not wait, and fields without a resolver, are written
  one after another straight into the answer of the object they are in. No future
  is made for them, and a query plan says for each which function to call. An
  object with a field that waits keeps a place for it and writes the rest.
- A selection set no longer has a hash of the response keys that lead to it, which
  took time to make and was not used for anything.
- A list that a resolver returns is written into the object around it, up to the
  first item that has to wait. It was resolved on its own and then copied, when its
  items are objects with resolvers. The objects of `benches/static_schema.rs` take
  a fifth fewer instructions.
- An object that a resolver returns is written into the object around it too, when
  nothing in it can have to wait: its resolvers have no `.await` and no guard, and
  the same holds for all types of objects in it. Such an object took a future of
  its own. It takes a quarter of the instructions beside those of its fields. This
  is for objects, unions and interfaces from the macros, with type parameters
  too, merged objects, lists and options of them, and connections, also when a
  field has a complexity or a directive of its own. An object of a hand-written
  `OutputType` has a future of its own, as nothing says what it returns.
- `registry::MetaField` has the hidden function `is_sure`, which says whether that is
  known of a field, and `registry::TypeRefKind` the variants `Object` and `OneOf`.
- What a resolver returns after it waited is written in place.
- The fields of an object that are there at once, or before others in front of
  them, share one text until the object is written. Each had a text of its own.
- An `ID` that a resolver returns is no longer copied, and a selection set of up
  to 16 different fields without fragments is planned without a map. With these,
  the query of a shop in `benches/versus` takes about 1,960 allocations, where
  async-graphql takes 5,032.
- An object with several fields that wait has one piece of memory for what they
  borrow, where each is up to, and their futures, of which it has room for 4 KiB at
  most. What their resolvers return goes straight into the text of the object if the
  fields before it are there, without a `Value` in between.
- The items of a list that wait share memory as well: those after the first one that
  waits are in pieces for 4 items, then 8 and so on, of 32 KiB at most, each of which
  is free when the last item in it is done. A plain value that a resolver returns
  without waiting goes straight into the text also after a field that waited. 100
  objects that each load a value take a fifth fewer instructions, and 100 objects with
  ten fields that wait take 61 allocations in `benches/versus`.
- 64 fields or items that wait share a waker. When they turn out to go on one by one,
  8 of them share one: 100 objects that do so take less than half of the instructions.
- `resolver_utils::View` takes 40 bytes in place of 72, and is what a resolver
  returns, also for a value that is kept in a box.
- `View::value` and `Returned::value` are no longer `const fn`.
- Strings of less than 16 bytes and integers of up to four digits are written with
  fewer instructions: a list of 1,000 numbers takes a seventh fewer.
- An argument sets the width of integers and the limits of its schema for the
  thread only where they are not the default ones, which takes 54 instructions
  less for each argument.
- A document in which no selection set has a fragment or a name twice is not
  compared for fields that cannot be merged, and does not count towards
  `limit_field_comparisons`. A document without `@skip` and `@include` is not
  copied. The smallest query takes a fifth fewer instructions.
- The smallest query takes 25,900 instructions with the axum service in place of
  50,000, and 16 allocations in place of 51. A body that came in one piece is read where it is, in one future
  for the whole request, and the headers of a response are moved. actix-web reads
  its bodies in the same way.
- A `GET` request that names a query by its hash and has no variables takes 20,200
  instructions and 11 allocations with the axum service, for an answer with one
  number.
- A subscription that waits for a message no longer holds the request it came from,
  nor room for the answer to a message: what it needs to go on is 304 bytes, and 312
  for a dynamic schema, besides the stream of its field.
- An event of a subscription takes one allocation, for the message that is sent, in
  place of 12, and less than a third of the instructions, for a field with a number.
  The object around the field is written as text, so the `data` of such a response
  is a `Value::Rendered`, as for a query.
- `Schema::build` and `finish()` take a quarter fewer instructions and allocations
  for a small schema: the names of non-null scalars are not made each time, the
  tables of arguments have the size that they need, and a type that was just asked
  for is not searched for again.
- The extension `Tracing` takes no part in a request if no subscriber takes its
  spans, and is not told about fields if none takes the spans of those. This is
  asked once for a request. A list of 50 objects with two fields takes 77,000
  instructions and 80 allocations, with the extension or without it. With a subscriber
  at the level `INFO` it takes 86,000 and 94, and what that adds does not grow with the
  number of fields.
- The extension `OpenTelemetry` of `graphql-turbo-extras` starts one span for a
  request that is not sampled, or with a tracer that does nothing. It is not told
  about the fields of such a request.
- `ExtensionFactory::is_enabled` says that for an extension of your own, and
  `Extension::has_resolve` whether it wants to be told about fields.
- `Extension::wants` says for a field of the schema whether the extension is told of
  it. `Tracing` and `OpenTelemetry` are no longer told of scalars and enums, unless
  these have spans.
- The span of a field, and any other extension that says which fields it wants, no
  longer slows the fields it does not want. A list of 50 objects with `Tracing`, for a
  subscriber of `TRACE`, takes 190,000 instructions.
- A `DataLoader` finds the requests of a key type without a lock, notes a key that is
  asked for again without one, and gives a value itself to the last one who waits
  for its key: a key that was asked for twice made it copy all values of the batch.
  What it adds to a resolver takes a seventh fewer instructions. One without a cache
  no longer goes through the values that it loaded.
- The values of a `Loader` are not hashed: each is at the place of its key. A
  `load_each` of 100 keys takes 106,000 instructions, and a `load_many` 116,000;
  it was 147,000 and 177,000.
- A `DataLoader` loads once the resolvers of all fields that are there have asked,
  and waits for no time. It waited for a millisecond at every level of a query.
  All fields that wait for a batch go on together, whichever thread it is loaded on, so
  that the next level is one batch too.
- `Response::into_json_text` puts a short answer into memory of its exact size, and
  the buffer of the answer is used for the next one.
- A request whose document is not known yet takes less for the validation and the
  plan. Names of the document are told apart by where they are, and not hashed
  again for each rule. The fields of a small input object are compared and not
  hashed. A list of one selection, a query without fragments and the name of a type
  in a plan need no memory. With `@skip` and `@include`, what no condition is in
  stays shared with the document. The smallest query takes 15,300 instructions in
  place of 20,100 and 10 allocations in place of 16, and a mutation with an input
  object 8% fewer instructions.
- `parser::types::plan::Plan::type_name` is a `Cow<'static, str>`.
- A schema keeps the answer to the last query for `__schema`, and gives it again when
  the same text comes. Every tool sends the same one when it starts. For a schema of
  500 types, where it is 1 MB, that takes 0.6 million instructions in place of 56
  million. It is one answer of at most 8 MiB per schema, made when somebody first
  asks. A schema with a `visible` rule anywhere keeps none. Nor is there one for a
  query with variables or directives, and none is used where an extension has a hook
  for each field.
- The first answer takes a fifth fewer instructions. The types in it need no copies of
  their names, and an object of which some type never comes is not looked through again
  for every object after it. That is for any query.
- A name of up to 16 bytes is compared without a call, which finding an argument or a
  field of an input object does for each. Reading a `&str` argument takes 3.5% fewer
  instructions, together with the rest of its field.
- `parser::types::plan::Plan` and `PlannedField` have a field `settled` of a type of its
  own, `Settled`.
- `cargo bench --bench instructions` counts the instructions of a request on macOS,
  `request_stages` those of each stage, and the bench `service` of
  `graphql-turbo-axum` those of its service.
- `Schema::sdl` runs a quarter of the instructions: it writes into its text, and
  makes no others for indentation, descriptions and names. A schema of 3,000
  types, which is 2.5 MB of SDL, takes 2.3 ms and not 8.5 ms. The text is the same.
- Counting the values of a list for `limit_input_values` looks into its strings, lists
  and objects only. The count is the same.
- A list of integers in an argument is read in one loop, without a call for each number.
  9,900 resolvers that each read a list of 1,000 numbers from the same variable take a
  quarter of the instructions.

### Memory

- The future of `DataLoader::load_one` takes 24 bytes for a number as the key, and
  does not have to be pinned.
- `ApolloTracing` gives each event of a subscription its own resolvers. It kept those of
  all events before, and sent them again with each one. A response has the first 10,000
  resolvers; 100,000 of them took 300 MB.
- `HashMapCache` holds at most 10,000 entries for each type of keys of a
  `DataLoader`, and `max_entries` sets another number. It grew without a limit.
  Once it is full, it forgets entries that nobody asked for in a while, and `clear`
  gives back its memory.
- A program with `codegen-units = 1` takes about as many instructions as one with the
  default, and 3% more at most.
  What is written for each field was not compiled into the function that writes it
  there. Small objects take up to 20% fewer instructions, and lists of numbers 9%.
- A small request takes less. `{ __typename }` with a document cache takes four
  allocations, with the text of the query and of the response, and ten without one. The text around `data` goes into the memory that the
  data is in, the errors and headers of a request take a lock once there is one,
  and the rules of validation keep no lists of fragments for a query without any.
  The parser needs no memory of its own for up to six names.
- A field whose resolver waits takes fewer instructions: 100 objects with ten such
  fields each take 950,000 in `benches/versus`, for a document that is cached. The
  future of a resolver goes straight to the memory that those of its object share, is
  polled there, and moves only if it waits. What it gives goes straight into the text if
  every field before it is there.
- A resolver can take a text argument as `&str`, `Cow<'_, str>` or an `Option` of
  one, and borrows it from the document or the variables: it is not copied. To
  clients it is a `String`, with the same schema, errors, defaults and validators.
  The items of a stream can borrow it too.
  An argument of a directive or an entity resolver cannot be borrowed.
- The value of a variable stays with the request. An argument reads it there, and
  copies only what its type keeps, such as the text of a `String`. Each argument that
  named a variable used to get a copy of its whole value, and each flattened input
  object one of the object that it is in. A list or an object that is written in the
  query is read there too, with the variables in it: an input object of numbers and
  variables allocates nothing. Only a scalar of your own that takes one gets a copy.
- A resolver of a schema of `dynamic` gets the value of a variable, or a default, where
  it is, unless a missing field, a single value for a list, a number for an `ID`, a
  validator or `process_with` makes another one of it. Ten fields that read a list of
  100 strings take 38% of the instructions, and 100 allocations in place of 1,110.
  `ObjectAccessor::to_index_map` takes the place of `as_index_map`, and copies the
  arguments of a field into a map of their own: `get`, `iter` and `values` do not.
- `ScalarType::parse_ref` parses a value that stays where it is. A scalar of your own
  does not have to have it: it copies the value for `parse` then, as before. The
  scalars of this library only look at the value. `check`, unless you write it, calls
  `parse_ref`.
- The memory of a list of up to 1 KiB in an argument is asked for once, and does not
  double from four items on.
- The futures of resolvers no longer take an allocation each. A thread keeps the
  memory of those that are gone for the next ones of about the same size, 128 KiB
  at most, until it ends. A field whose resolver waits takes a third fewer instructions.
- The memory that the futures of one object share is freed with the last of them. Its
  size follows what those of earlier objects of the same selection needed, and is never
  over 4 KiB, besides what the fields themselves need. A request holds at most that for
  each object with fields that wait, besides the futures that have memory of their own.
- The dates and times of `time` and `jiff` that a resolver returns are written
  into the response without a `String` for each, as those of `chrono` are. A
  `jiff::Zoned`, and a `jiff::Span` whose text is longer than 22 bytes, still take
  one when a resolver returns them, and none in a field without a resolver.
- What a query run keeps to run again is stored at its size, and all of it counts
  toward the limit of one document.
- A query that asks for more than 16 fields of a type is planned with an index of the
  fields that it asks for, not of all that the type has.
- What a cached document remembers of the objects before is a hint for how much memory
  the next one gets, and has a limit: 16 KiB for a text and 4 KiB for the futures of an
  object. Of many objects that wait, each that begins leaves the next one half of it,
  down to 512 bytes. A query for large objects made the same query for 1,000 small ones
  reserve gigabytes; those take 1.8 MB now, 1.3 MB of it their own. All objects of a
  request together get 1 MiB for this reason, besides what the response has so far.
- A deep query takes about a third of the stack in a build without optimizations. With
  32 objects in one another, lists of lists of them and an extension with `resolve`,
  that was 2,500 KiB, more than the 2 MiB that a thread most often has, and is 860 KiB.
  Without an extension it was 1,240 KiB, and is 510 KiB.
- An input object is read into its place in the one around it, also with a validator, and
  not returned from level to level, so the size of its struct does not add to the stack
  for each level. In a build without optimizations a level takes 1.8 KiB to read in place
  of 2.6, and 2.4 KiB in place of 3.3 with a list around the objects.
  `resolver_utils::rejected`, which generated code calls, returns the error alone.
- The buffers that the text of objects and lists is written to are used again also
  when the object waited, or was kept beside the text around it. A thread keeps 256
  of them at most, with 512 KiB in all. A string of less than 16 bytes with nothing
  to escape asks for no more room than it takes, and the fields that are written
  before one that waits get as much as those of the last such object took. A query of
  80 fields over nested lists with resolvers that wait takes 19% fewer instructions
  with this, and half the allocations.
- The document cache does not copy the name of an operation for each way to run it. A
  long name took more than the limit of the cache allows.
- The registry borrows the names, types, descriptions and default values that a
  program holds as `&'static str` and no longer copies them. Its fields, maps and
  sets are `registry::Text`, which is `Cow<'static, str>`, and so are the results
  of `create_type_info` and `qualified_type_name`. A type implemented by hand
  returns `registry::Text`, and `MetaField::new` and its like take a `String` or a
  `&'static str`. Building the schema of `benches/compile-schema` takes 1,897
  allocations; it was 9,005.
- `qualified_type_name` of `&Option<T>`, `Box<Option<T>>` and other wrappers no
  longer calls the type non-null.
- A `DateTime`, `Date`, `LocalTime`, `Uuid` or `Duration` that a resolver returns
  is written without a `String` made for it, and so are the types of `std`, `uuid`
  and `chrono` that are these scalars.
- An edge of a connection takes no allocation of its own. A page of 100 edges takes
  28 in all; it was 1,189. The text of a cursor goes straight into the response,
  which `CursorType::write_cursor` does for a cursor type of your own.
- The text of a long list is not made by doubling a short one: the items that are
  written tell how much room the others need, at most 4 KiB at first and then three
  times what there is, as the first item may be the only long one.
- A number, boolean or string of a scalar made with `scalar!` is written into the
  response without a `Value` in between, through the new `JsonWriter::serialize`.
- A concrete type of a generic `SimpleObject` with `complex` no longer copies the
  fields of its `ComplexObject` to register them.
- A response is printed as GraphQL, with `to_string` or `{:?}`, from its text and
  not from a tree of values made for it: 17 allocations for that answer in place of
  45,441.
- A list whose items wait takes less memory. With one small field that waits in each of
  20,000 objects, a response took 11 times its text, and takes about twice that. Nothing is
  kept for an item that is in the text, and what is done before its turn is in one text.
  With a `batch` field it took 24 times its text, and takes 6 times: the values are asked
  for when they are written, and not collected before.

### Guards

- A guard on a resolver that finds an entity (`#[graphql(entity)]`) and on a
  flattened object is asked. Both were ignored, as was the guard of the whole
  object for them.
- A guard is asked before the arguments are read that it does not use, so a
  refusal is reported and not an error in such an argument.
- An error that a resolver without `async` returns keeps its own path.
- A request without data of its own or of its connection, and a schema without
  extensions, take no memory for these.

### Requests

- The limits on recursion depth, directives, aliases, complexity and depth, and
  the cache control of the response, are for the operation that is run and the
  fragments it reaches. Another operation of the document no longer has a request
  refused, or its response not stored. All of the document is still validated.
- One walk of the operation finds all of these, and goes into each fragment once
  for each type it is spread on, however many spreads lead to it. The document
  cache keeps what it found for each operation.
- A field, an argument and an input field know where their type is in the schema once
  that is finished, so that validation does not look for it by its name. The values
  of 100 input objects in variables take a fifth fewer instructions.
  `registry::Registry::types` is an `IndexMap` and not a `BTreeMap`. It is in the
  order of the names of the types as before, and has no `range`.
- Validation takes about a quarter of the time. What a rule needs to know about a
  field, an argument or a directive is looked up once for all of them.
- An argument of a field that does not exist is no longer reported as an unknown
  argument of the field around it.
- The limits on recursion depth, directives, aliases, complexity and depth are
  checked in this order, in one short walk, before the rules of validation and the
  values of the variables. A request that exceeds one has that error and no
  others, and costs little however large it is. A complexity that is computed from
  variables is not checked if these are wrong. All limits are checked in
  `Extension::validation`, where the ones on recursion depth, directives and
  aliases were part of `Extension::parse_query`: an extension that answers for
  validation answers for these too, and a document that an extension puts in the
  place of the parsed one is checked for them.
- `limit_directives` is for each place that has directives: a field, a fragment, a
  spread of one, a variable and the operation. It was for fields only, so elsewhere
  a request with too many had the error of a rule about each repeated one. It is 32
  by default.
- `limit_nested_directives` is new: at most 64 custom directives of fields run inside of
  each other, unless the schema says otherwise. The resolver of a field runs inside of
  each of its custom directives, and there was no limit on what stack that takes. The
  code is `ErrorCode::TooManyNestedDirectives`.
- A query on a dynamic schema takes less than half as much stack for each level that it
  is deep, and lists take fewer instructions. In a build without optimizations a
  query of nested lists 32 levels deep, with an extension that has `resolve`, took 1.5 of
  the 2 MiB of a thread. Such a build makes 7 more allocations for each object in a
  list. With optimizations there are no more than before.
- The complexity and cache control of the fields of an object are its own in a
  named fragment that is spread on an interface or a union, and under the type
  condition of an interface or a union. Those of the interface, or none, were
  taken before.
- The complexity of a query stops at the greatest number instead of wrapping
  around. A complexity expression is given a `child_complexity` of at most
  `u32::MAX`, and of at most 65,535 where a pointer has 32 bits, so that it has as
  much room again to multiply it.
- A long chain of fragments that no operation uses no longer overflows the stack.
- Validation goes through a document in its order, and so do the errors about
  variables and fragments. Theirs was random.
- Multipart requests are read by the library itself, and `multer` is no
  dependency any more, so the `multipart` feature adds no package to a build with
  `axum`. The end of a part is looked for 64 bytes at a time with NEON or
  SSE2.
- `ParseRequestError::InvalidMultipart` carries a `MultipartError`, which has a
  variant for each cause, and says which one it is when it is displayed. A read
  that fails in the middle of a multipart body is `ParseRequestError::Io`.
- `MultipartOptions` limits the number of parts (10,000), the size (64 KiB) and
  the number (64) of the headers of a part, and the length of its name (4 KiB).
  `max_num_files` counts files; it used to be a limit on the size of the whole
  request, and only together with `max_file_size`.
- An uploaded file has at most 256 MiB, and a request at most 64 files; there was
  no limit unless one was set. Without `tempfile`, where files are kept in memory,
  they have at most 64 MiB together, which is the new
  `MultipartOptions::max_upload_memory`. A request that passes one of them has
  status 413 and the `limit`. The setters take a number, or `None` for no limit.
- All files of a request have at most 1 GiB together, also with `tempfile`, where 64
  of them could take 16 GiB on the disk. `MultipartOptions::max_upload_size` changes it.
- With `tempfile`, all files of a request are in one temporary file, which is open
  once however many files there are and however many variables name them. Each
  file used to be opened once, and once more for each variable.
- An uploaded file can be read any number of times, and by several readers. With
  `tempfile`, a file that two variables name was empty for the second reader.
- `UploadValue` is `Clone` in place of `try_clone`, and its `size` returns a
  `u64`, no longer a `Result`. With `tempfile`, its `content` is an `UploadFile`,
  which implements `Read` and `Seek`, in place of a `std::fs::File`;
  `UploadFile::new` makes one from a file.
- A file that the server cannot store in its temporary file is answered with status
  500 and the code `UPLOAD_STORAGE_FAILED`, and is
  `ParseRequestError::UploadStorage`. It had status 400 and the message of the
  operating system, which is now only the source of the error.
- A multipart request is refused with status 400 if it has a second `operations`, a
  second `map` or two files with the same name, or if its `map` names a file twice,
  with the code `UPLOAD_DUPLICATE_PART`; and if it has a file that the `map` does
  not name, with `UPLOAD_UNMAPPED_FILE`. The last `operations` and the last `map`
  used to win, and such files were dropped. The extensions have the name of the
  `part`, and so do those of `UPLOAD_MISSING_FILE`.
- A multipart request whose `map` has a path that leads to no variable is refused
  with status 400 and the code `UPLOAD_MALFORMED`, and is
  `MultipartError::UnknownMapPath`. The file was dropped. `Request::set_upload`
  returns whether there is a variable at the path.
- `MultipartOptions::max_file_size` is for files only. The `operations` and the
  `map` were refused as well if they were larger.
- `ParseRequestError::MissingFile` has the name of the part, in place of
  `MissingFiles`, and `MultipartError::part` is new.
- `Request::uploads` holds `Arc<UploadValue>`, and `Request::set_upload` accepts
  one as well as an `UploadValue`.
- `MultipartOptions` limits the number of files that the `map` part names, and the
  number of paths it has for one of them, 10,000 each.
- In the name of a part and of a file, `%22`, `%0D` and `%0A` are read as the
  quote and the ends of a line for which browsers write them.
- A multipart request is refused if its boundary is longer than 70 characters, if
  a boundary does not stand at the start of a line, if the headers of a part are
  not UTF-8, or if a part has a second `Content-Disposition` or `Content-Type`,
  or a `Content-Disposition` other than `form-data`.
- A request is read in one pass. Whether a body is one request or a batch is seen
  from its first byte, where all of it used to be kept in another form first.
- A field of a request that has no meaning must be valid JSON, but which character
  an escape or which number a literal in it stands for is not looked at.
- A request with the HTTP method `GET` only executes queries. A mutation or a
  subscription is answered with status 405 and `Allow: POST`.
  `parse_query_string` sets the new `Request::queries_only` for this, as the method of
  that name does, and
  `Response::http_status` and `BatchResponse::http_status` have the status.
- A body is only read as a request if its content type is `application/json`,
  `application/graphql-response+json` or, with the feature `multipart`,
  `multipart/form-data`. Any other one, and none, is refused with status 415; it
  used to be read as JSON.
- A multipart request and a `GET` request need the header
  `x-graphql-turbo-preflight` or `apollo-require-preflight`, or are refused with
  status 400, as a web page of anybody could have sent them. For a `GET` request a
  JSON content type does as well. `RequestOptions::also_preflight_headers` adds
  other headers to these two, `only_preflight_headers` replaces them, and
  `preflight_check(false)` turns the check off.
- `http::check_request` decides this for an integration from the method and all
  headers, and `ParseRequestError::http_status` has the status of each refusal.
  `RequestSource` tells a body of JSON from one with parts, as `Json` and `Multipart`
  where it had `Body`, and `http::JsonBody`
  takes the pieces of the former as the server has them.
- The JSON of a request has at most 16 MiB, and so do the `operations` and the `map`
  of a multipart request, each. It had no limit, and that of `axum` or `actix-web`
  did not apply. `RequestOptions::max_json_size` changes it. Reading stops where
  the limit is passed, and the status is 413.
- The JSON of a request has at most 1,000,000 values, and so does the `map` of a
  multipart request. 16 MiB of `[]` took 822 MB to read. The status is 413 and the code
  `TOO_MANY_INPUT_VALUES`, and `RequestOptions::max_json_values` changes the number.
- A body with a `Content-Encoding` that nothing in front of the handler decoded is
  refused with status 415 and the code `UNSUPPORTED_CONTENT_ENCODING`. It was read
  as if it were JSON.
- A body that a layer in front of the handler cannot decompress has the code
  `INVALID_BODY_ENCODING`, and one that passes the limit of such a layer has
  status 413 and `PAYLOAD_TOO_LARGE`. `ParseRequestError` has a variant for each.
- A part of a multipart request with a `Content-Transfer-Encoding` other than
  `binary`, `8bit` or `7bit` is refused with status 400 and the code
  `UPLOAD_ENCODING_NOT_SUPPORTED`, and the extensions have the name of the `part`.
  The file used to have the encoded content. `MultipartError` is not `Copy` any
  more, as it carries this name.
- `http::RequestOptions` is new and has the `MultipartOptions` in it.
  `receive_body`, `receive_batch_body` and `receive_batch_json` take it.
- A batch has at most 1,000 requests, which `RequestOptions::max_batch_size`
  changes, and `RequestOptions::allow_batch` refuses all of them. Reading stops
  where the limit is passed. `receive_body` and `receive_json` stop at the start of
  a list.
- An empty list is refused; it was a request without a query. So is a list of the
  fields of a request.
- A request without a `query` is refused, unless it has `extensions` that an
  extension of the schema may find the query with. It was a syntax error at the
  start of an empty query. A WebSocket is closed with the code 4400 for one.
- JSON that is no GraphQL request is `ParseRequestError::NotARequest` with status
  422, and `ParseRequestError::InvalidRequest` is only for what is not JSON, with
  status 400. A list of requests that is too long, or is not supported, has status
  422 as well.
- A request that is refused before it is executed, for example by the validation,
  has no `data` in its response; it was `null`. `Response::from_request_errors`
  makes such a response, and `Response::is_request_error` tells it from others.
  `data` stays `null` for an error of a field that takes everything with it.
- A `Response` cannot be written as a literal any more, as it has a field that is
  not public. `Response::new` and `Response::default` make one.
- `extensions.code` of an error that the library makes says what it is, as an
  `ErrorCode`: `GRAPHQL_PARSE_FAILED`, `GRAPHQL_VALIDATION_FAILED`,
  `BAD_USER_INPUT`, `OPERATION_RESOLUTION_FAILURE`, `QUERY_TOO_DEEP` and others.
  An error about a limit also has the `limit` and, where it is known, the
  `actual` value. An error of a resolver keeps the code that it has, and gets none.
- An error of a validator of the library has a code that says which limit was not
  met, instead of `BAD_USER_INPUT`: `VALUE_TOO_LARGE`, `VALUE_TOO_SMALL`,
  `VALUE_NOT_MULTIPLE`, `VALUE_TOO_LONG`, `VALUE_TOO_SHORT`, `TOO_MANY_ITEMS`,
  `TOO_FEW_ITEMS` or `VALUE_PATTERN_MISMATCH`. Its extensions have the `limit` and
  the `actual` value, the `unit` of a length, or the `pattern`. That of a `custom`
  validator keeps `BAD_USER_INPUT`.
- An error about a value inside of an argument has the `path` to it in its
  extensions, and that of a `list` validator the `index` of the item.
- The value of a `secret` argument or input field is not in the error of a
  validator, nor in one about reading it or about a variable that is used there:
  the message has `<secret>` in its place, and there is no `actual`.
- `SecretString` and `SecretBox` are secret without the `secret` attribute, also in
  what the extensions `Logger` and `Tracing` write of a document. The validators of
  strings check a `SecretString`, and a `custom` one gets it as a `SecretString`:
  its `RawValueType` is not `str` any longer. `validators::Text` is an `InputType`
  and has no `Input`.
- `validator`, `default`, `default_with`, `process_with` or `secret` on a field of a
  `SimpleObject` that is no input type is an error. Nothing read them there.
- The validators `minimum`, `maximum` and `multiple_of` check a `BigInt` and a
  `BigDecimal`, with nothing rounded. A limit with a fraction is the decimal number
  that is written, and one without may have 128 bits. `validators::Num` has a
  lifetime and the variant `Digits` for them, and `Large` for `u128`. It may get
  more variants.
- A response has at most 100 validation errors, which
  `SchemaBuilder::limit_validation_errors` changes, also for dynamic schemas. The
  validation stops at the next one, and the last error is then
  `TOO_MANY_VALIDATION_ERRORS` with the `limit`. There was one for everything wrong
  in the document.
- `ServerError` and `Error` have the field `code`, and `ServerError::coded` and
  `Error::coded` make one with it.
- `ServerError` and `Error` take 40 bytes. Each resolver returns a type that one of
  them fits in, also when nothing is wrong. Only `message` and `code` are still
  fields, so neither can be written as a literal. `locations()`, `path()`,
  `extensions()`, `extensions_mut()` and `source::<T>()` read the rest, and
  `with_code`, `with_source`, `with_extensions`, `with_extension` and, on a
  `ServerError`, `with_locations` and `with_path` set it. `extensions()` returns an `ErrorExtensionValues`, which is
  empty where there was a `None`. That type can be collected from pairs and has
  `is_empty`.
- `sent_code()` of a `ServerError` or an `Error` is the code that a client gets, and
  `sent_extensions()` has all extensions as they are sent. `extensions()` does not
  have a code of the library.
- `Error::into_server_error_without_position` makes a `ServerError` that is about no
  place in the document.
- Every public error type implements `Display` and `std::error::Error`, now also
  `ServerError`, `http::RequestRefusal`, `parser::SyntaxError` and the
  `GraphQLRejection` of the axum integration. `Error` and `InputValueError` do not:
  they are made of everything that implements `Display`.
- `Upload::value` returns an `UploadError`, which was an `Error`. `?` makes an
  `Error` with the same text and code of it.
- `SchemaBuilder::map_errors` takes a function that is called once for each error
  before it is sent, and can change it. Dynamic schemas have it as well.
- `ErrorCode`, `ParseRequestError` and `MultipartError` are `#[non_exhaustive]`: a
  `match` on one needs an arm for all others.
- The variants of `MultipartError` and `ParseRequestError` for a limit carry the
  limit. `ParseRequestError::TooManyFiles` is new; it was `PayloadTooLarge`.
- `http::response_format` decides from the header `Accept` whether a response is
  `application/graphql-response+json` or `application/json`. An error is only
  sent as `application/json` if the client does not accept the other type.
  `Request::response_format` carries this to `Response::content_type`, and both
  types come with `charset=utf-8`.
- A request that is refused before it is executed has status 400 if its document
  does not parse, and 422 if the document, the variables or the name of the
  operation do not fit. It was 200. `RequestOptions::legacy_status` brings that
  back for responses of the type `application/json`.
- `PERSISTED_QUERY_NOT_FOUND` and `PERSISTED_QUERY_NOT_SUPPORTED` have status 200
  for every client, with `Cache-Control: private, no-cache, must-revalidate`, as
  they ask the client to send the query. Any other request that is refused has
  `Cache-Control: no-store`, and so has a response with an error of a field.
  `Response::cache_control_header` and `BatchResponse::cache_control_header` have
  the value.
- A name or a value from the request has at most 64 characters in the message of
  an error, and the path to a value at most 256, and control characters in it are
  escaped. The extensions have the `variable` and the `path` in full.
- A client that accepts neither type is refused with status 406, before anything
  is executed. `RequestOptions::accept_check` turns this off.
- Each variable of a request is checked against the type that the operation
  declares for it, whether or not it is used, and in both validation modes. A
  request with one that does not fit is refused before it is executed. The
  extensions of the error have the name of the `variable` and the `path` to the
  wrong part of its value. A variable that needs a value has to have one, also if
  the argument that uses it does not need one.
- The validation refuses a value for an input object that is not an object. It was
  an error of the field.
- A subscription that is sent to `Schema::execute` is refused before it is
  executed, so the response has no `data`.
- Persisted queries are a part of the schema, set with
  `SchemaBuilder::persisted_queries`, and no extension any more. A registered
  query runs from its hash without its text being parsed, checked or hashed
  again. `ApolloPersistedQueries`, `CacheStorage` and `LruCacheStorage` are gone:
  use `PersistedQueries::Automatic`, with a `QueryStore` to share the queries
  between servers.
- `PersistedQueries::Allowlist` only runs the queries that
  `Schema::load_persisted_queries` was given, which checks all of them and can
  replace them while the server runs.
- A persisted query is saved only after it passed the validation. Each refusal
  has a code of its own: `PERSISTED_QUERY_NOT_FOUND`,
  `PERSISTED_QUERY_NOT_SUPPORTED`, `PERSISTED_QUERY_HASH_MISMATCH`,
  `PERSISTED_QUERY_NOT_IN_LIST` or `PERSISTED_QUERY_INVALID`. A request that only
  has a hash gets one from a server without the feature as well; it was a syntax
  error.
- The hash of a persisted query is in `Request::persisted_query`, a `QueryHash`,
  and not in `Request::extensions`. It is read where it is in the text of the
  request, also in a query string, which has no text of its own for each parameter
  any more. A program that builds a request sets it with the method of that name. The extension stays in `extensions` if it does not have the right form.
- `Request::only_introspection` is `Request::introspection_only`, the name that it has
  on `BatchRequest` and `SchemaBuilder`.
- `Extensions` of a request is a `BTreeMap` that takes no memory until something is
  in it. It was a `HashMap` in a public field; `From` makes one from the other.
- `PersistedQueryManifest::to_json` and `write_json` write a manifest, sorted by the
  ids, and `PersistedOperation::new` works out an id. Both refuse one that is too long
  to be read again, and `write_json` flushes what it writes to. `into_list` makes a
  `PersistedQueryList`, which finds an operation by its hash.
- `Extension::persisted_query` is told about each hit, miss, registration and
  refusal.
- `document_cache` takes `DocumentCacheOptions` in place of a number: how many
  documents it keeps, how many bytes they take, how long the text of one is, and
  for how long it is kept. Queries sent as text and registered ones share it, and
  neither kind can take the half of the other.
- A dynamic schema without a subscription type executes queries and mutations
  that come over a WebSocket. It refused them.

### WebSockets

With the `graphql-transport-ws` protocol, a connection is closed with the codes
of the protocol:

- 4400 for a message that is not one of the protocol, or has an id of more than
  1,024 bytes. That includes `start`,
  `stop` and `connection_terminate` of the older one. It was 1002, or the message
  was accepted.
- 4401 for a `subscribe` before the connection is accepted. It was 1011.
- 4403 if `on_connection_init` fails. It was 1002.
- 4408 if there is no `connection_init` in time. `connection_init_timeout` is new
  and sets the time, which is 3 seconds in the integrations.
- 4409 for an id that is in use. The new operation used to take the place of the
  old one.
- 4429 for a second `connection_init`, also while the first one is not accepted
  yet.
- 3008 for a client that says nothing in the time of `keepalive_interval`, also if
  the last thing it said had no answer. It stayed connected then.

And with both protocols:

- An operation that is refused before it is executed ends with one `error`
  message. There used to be a response in a `next` or `data` message, and a
  `complete`. The payload is the list of the errors, and the first error with the
  older protocol.
- The operations of a connection take turns. One that always had a response could
  be the only one that got any.
- A connection takes at most 128 messages before its operations get a turn. A client
  that sent without a pause kept them from running.
- A connection asks only those of its operations that were woken. Each response was
  looked for in all of them, so 1,000 quiet subscriptions slowed down one busy one.
- A connection has at most 10,000 operations at once, and `max_operations` changes
  this. One more is answered with an `error` message, which has the code
  `ErrorCode::TooManyOperations`, and the connection stays. There was no limit.
- The requests of the operations of a connection hold at most about 64 MiB together, and
  `max_operations_size` changes this. A subscription keeps its variables and its document
  as long as it runs: a message of 300 KB made 8 MB, and there could be 10,000 of them.
  One more is answered as one too many, with the `unit` `BYTES`. An operation that is
  the only one always runs. A document that several operations share counts once.
- Subscriptions with the same query text share one document and its plans while any of
  them runs, on all connections of a schema and without `document_cache`. One of 25 fields
  that waits for its next event takes 1.4 KB, where it took 17 KB. Nothing is kept once the
  last of them ended. Clients should send what differs between them as variables.
- What the operations of a connection have in memory while they run is bounded for all of
  them together. No more fields and items of theirs wait at once than `limit_waiting` allows
  one request, 2,048, and as many again at most, as each operation may always have some:
  16, or its equal part of the limit if `max_operations` makes that less. Once their
  unfinished responses are as long as one may be with `limit_response_bytes`, 64 MiB, one
  of them goes on alone until its response is there. No operation is refused for either,
  and the responses are the same. Each operation had these limits for itself.
- A message has at most 1,000,000 values, or as many as `max_json_values` says. The
  connection is closed with the code 1009 for more.
- A connection gives back the memory of its operations when most of them have ended.
- The id of an operation has at most 1,024 bytes. The connection is closed for a
  longer one, which would be in each message of its operation.
- `ClientMessage::from_bytes` keeps no copy of a payload while it reads it, and
  leaves out that of a `pong`.
- A message has at most `max_json_size` bytes, 16 MiB, with `GraphQLSubscription`
  of both integrations. It was 64 MiB with axum. With actix-web there was no limit
  for a message in parts, which is now refused with the code 1009, and only 16
  messages wait while a callback runs.
- A `complete` of the client is not answered with another one. The older protocol
  still answers `stop`.
- With the older protocol, a `ka` message is sent directly after the connection is
  accepted and then twice in each `keepalive_interval`.
- A callback `on_ping` that takes long does not hold back the responses.
- A reason to close is cut off where it does not fit into the frame.
- The payload of a WebSocket message `pong` is not kept, as nothing reads it:
  `ClientMessage::Pong` that was read has `None`.
- `ClientMessage` no longer implements `Deserialize`: read it with
  `ClientMessage::from_bytes`. A payload that comes before the type of its message is
  read as one that comes after it, so one with a member twice is refused either way.
  The `id` has to be a valid value, without a lone surrogate or `1e999`, also in a
  message that has no use for it.
- `ClientMessage` has the variants `Subscribe` and `Complete`; they were read as
  `Start` and `Stop`.

### JSON

- The feature `serde_json`, a default one, reads and writes JSON with
  `serde_json`, and brings the conversions from and to its types. The feature
  `sonic-rs` does it with [sonic-rs](https://github.com/cloudwego/sonic-rs), also
  when both are enabled. One of them has to be. The integration crates have the
  same two features.
- With `default-features = false` and `sonic-rs`, nothing depends on
  `serde_json`, except that `actix-web` always does.
- Responses are written straight to JSON text by a writer that comes from the
  [yaaytravel/async-graphql](https://github.com/yaaytravel/async-graphql) fork.
  Strings are escaped with SIMD instructions on x86-64 and AArch64.
- Both libraries read the same: at most 127 lists and objects inside each other
  (`json::MAX_DEPTH`), at most 4 GiB of text, integers beyond 64 bits as the
  nearest float, a negative zero in a GraphQL value as `0.0`, and a number that
  no float can hold as an error.
- `-0` in a variable is accepted by `Int`, `Long`, `BigInt`, `BigDecimal` and `ID`,
  like `-0` in a query. A JSON library hands it over as the float `0.0`, so `-0.0`
  and `0.0` in a variable are accepted as 0 too.
- JSON in a field that nothing reads is refused with `sonic-rs` as well when a
  `\u` in it has something else than four digits after it.
- A body that is not UTF-8 is refused with `serde_json` as well when that is in a
  field that nothing reads.
- Dates, times, time zones, durations, URLs, 64-bit integers, decimals, IP
  addresses and characters are written to a response without making a `Value` or a
  string first.
- The axum and actix-web integrations, `multipart/mixed` answers and WebSockets
  send a long response from the memory that it was written to, without copying it.
- `OpaqueCursor` uses `base64-simd` instead of `base64`, and reads a short cursor
  without memory from the heap. The cursors that async-graphql made can still be
  read, and new ones have the same text with both JSON libraries. The one
  difference is that of newer versions of `serde_json`: a float of 1e16 or more is
  written with a sign in its exponent, `1e+21`.

What a crate that uses the library has to change:

- `Number` is a type of this library, no longer that of `serde_json`.
- JSON errors are `json::Error`, with a kind, a line and a column, and never text
  of what was read. The error inside `ParseRequestError` is one too, and
  `ClientMessage::from_bytes` returns it.
- `into_json`, `from_json`, `Variables::from_json` and the scalar
  `serde_json::Value` need the feature `serde_json`. Without it, use
  `Variables::from_value` and `Json<Value>`.
- The callbacks `on_connection_init` and `on_ping` of WebSockets take and return
  `Value` instead of `serde_json::Value`. `from_value` reads a payload into a
  type.
- The feature `raw_value` enables `serde_json`. `Rendered::from_json` keeps JSON
  text as it is without either. `RAW_VALUE_TOKEN` is not public any more.
- `Rendered::to_value`, `into_tree` and `into_value` of a value, and
  `into_directive` of a constant directive return a `Result`. The conversion from
  a constant value to a `Value` with variables is `TryFrom`.
- A cursor that is not base64 is refused with a text of its own, which does not
  have any part of the cursor. The error is not a `base64::DecodeError`.
- `graphql-turbo-axum` enables only the feature `ws` of axum. An application
  enables the others it needs, such as `http1`, `tokio` and `json`, itself.
- `Rendered::deduplicate`, which wrote repeated objects only once, is removed.

### Scalars

- `DateTime` is a scalar of the library, with no feature and no other crate: an
  instant and the offset from UTC that it is written with, in the format of
  RFC 3339 both ways. It follows
  <https://scalars.graphql.org/chillicream/date-time.html>, which is now the
  `@specifiedBy` of the scalar, in place of the text of RFC 3339. `DateTimeError`
  says why a text is none. It is converted from and to `SystemTime` and the types
  of `chrono`, `time` and `jiff` with `TryFrom`.
- The `DateTime` types of `chrono`, `time` and `jiff` are that scalar too: a schema
  can have all of them, also `DateTime<Utc>` beside `DateTime<FixedOffset>`, with one
  description for all. All read the same text. A space in place of the `T`, a
  leap second, a time zone in brackets and a year of more than four digits, of
  which each crate took some, are refused. The description in the schema is
  another, and the same for all.
- A dynamic schema has the scalar if it refers to it as `TypeRef::DATE_TIME`,
  without registering it. One of that name that is registered is used in place of
  it.
- `Date` and `LocalTime` are scalars of the library too: the date and the time of
  RFC 3339, as <https://scalars.graphql.org/chillicream/date.html> and
  <https://scalars.graphql.org/chillicream/local-time.html> have them. The `Date`
  of a `DateTime` is the one in UTC. A dynamic schema has them as `TypeRef::DATE`
  and `TypeRef::LOCAL_TIME`.
- `chrono::NaiveDate`, which was the scalar `NaiveDate`, and the `Date` types of
  `time` and `jiff` are the scalar `Date`. `chrono::NaiveTime`, which was
  `NaiveTime`, and `jiff::civil::Time`, which was `Time`, are `LocalTime`. An
  argument with a year of more than four digits, with a leap second or without two
  digits for each part is refused.
- A date or time of `chrono`, `time` or `jiff` that these scalars have no text for is
  an error at its field: one in a year before 0 or after 9999, or in a leap second.
  Text such as `+10000-01-01`, `-0044-03-15` and `23:59:60.500` was written, which
  the pages that the scalars cite do not have.
- A `chrono` date whose offset has seconds, as those before there were time zones
  do, is written with the offset without its seconds and the local time that
  belongs to it. The offset was rounded to the minute beside the same local time,
  which is another instant.
- `Uuid` is the scalar `UUID`, with no feature, and the type of the `uuid` crate is
  it too. An argument has 36 characters with hyphens, as
  <https://scalars.graphql.org/chillicream/uuid.html> has it: one in braces, after
  `urn:uuid:` or without hyphens is refused. That page is now its `@specifiedBy`,
  in place of RFC 4122. A dynamic schema has it as `TypeRef::UUID`.
- `Duration` is a scalar of the library: a length of time in days of 24 hours,
  hours, minutes and seconds, as text of ISO 8601 such as `P1DT2H30M`.
  `std::time::Duration` is the same scalar. Weeks on their own are read. Years,
  months and a negative duration are refused, and there is one way to write each.
  A dynamic schema has it as `TypeRef::DURATION`.
- `chrono::Duration`, with the feature `chrono-duration`, is that scalar. Its text
  has days, hours and minutes, and not all of it in seconds. A year or a month in
  an argument, which was 365 or 30 days, is refused. A negative one in a response
  is an error at its field: it was text that could not be read. The crate `iso8601`
  is no dependency any more. `jiff::SignedDuration` is the scalar too.
- `jiff::Span`, which has years and months, is the scalar `Span`, and was
  `Duration`. Its `@specifiedBy` is
  <https://scalars.graphql.org/chillicream/duration.html>, and an argument is ISO
  8601 only: text such as `1 year 2 months` is refused.
- `Long` is a scalar of the library: a whole number of 64 bits, a JSON number both
  ways, as <https://scalars.graphql.org/chillicream/long.html> has it. It has all
  its bits whatever `int_width` is set to. A dynamic schema has it as
  `TypeRef::LONG`.
- `Bytes` is a scalar of the library: base64 text of RFC 4648 with the standard
  alphabet and padding. An argument may also be URL-safe or without padding.
  `SchemaBuilder::limit_decoded_bytes` limits an argument, to 16 MiB by default,
  before it is decoded. A dynamic schema has it as `TypeRef::BYTES`.
- `bytes::Bytes` is that scalar. It was a list of numbers in a response, and an
  argument of it could not be sent as JSON. `Value::Binary` is no value of it.
- `Json` and `serde_json::Value` are one scalar, `JSON`, as they were. A dynamic
  schema has it as `TypeRef::JSON`.
- `BigInt` and `BigDecimal`, with the feature `big-numbers`: exact numbers of any
  size, as text in a response. An argument is text, or an integer of 64 bits. Any
  other number is refused, as it is not exact any more. They have no arithmetic,
  and compare by their value. `SchemaBuilder::limit_big_number_digits` limits the
  digits of an argument, 4,096 by default. A dynamic schema has them as
  `TypeRef::BIG_INT` and `TypeRef::BIG_DECIMAL`.

### Behaviour

- A response still has its headers after `insert_http_header` or
  `append_http_header` panicked about a name that is none, and an extension made
  an error of that. It panicked a second time.
- Two fields, arguments or enum items with the same name in one type are an
  error of the macro. The last one took the place of the first. So is `flatten`
  on something that is not an object, which left the field out.
- Two fields with the same name are the `SchemaError` `Duplicate` where no macro
  sees both: in a `SimpleObject` and its `ComplexObject`, in what is flattened into
  an object or an input object, in the members of a `MergedObject` or a
  `MergedSubscription`, and in the fields added to a `Connection` or an `Edge`. The
  schema had one of the two, and not always the one that was resolved. Rename or
  `skip` one.
- An error about a type that is no input, output, object or guard says what to
  derive. A wrong literal in `default`, a member of an interface without the
  method for a field, and a resolver without a return type are pointed at.
- The type of a `Connection` has a description, "One page of a list."
  `ConnectionNameType::description` and `EdgeNameType::description` set those of
  the connection and the edge, or leave them out.
- Look-ahead can ask about one type. `Lookahead::for_type("Movie")`,
  `Lookahead::on::<Movie>()` and the same two of `SelectionField` leave out the
  selections in fragments on other types. Without a type a field that is selected
  for one implementer of an interface is selected, as before.
- `Lookahead::type_conditions` has the types that the fragments of a selection are on.
  `SelectionField::selections` has the fields and the fragments as they are in the
  document, each with its `type_condition`.
- What the extension `Tracing` tells a subscriber has no values of a client or a
  resolver any more. The span `parse` had the document with its variables as
  `source`, which `Tracing::config().with_document(true)` puts back. The event
  `error` has the `code` and the `path` of an error in place of the text;
  `with_error_messages(true)` adds that as `error`.
- The spans `field` are at the level `DEBUG`. They were at `INFO`. The span
  `execute` has the name of the `operation`.
- Each error of a response is one event, also one that is not of a field. An error
  that made the objects around it `null` was told once for each of them.
- `extensions::TracingConfig` can be named.
- What `OpenTelemetry` of `graphql-turbo-extras` tells a tracer has no values of a
  client or a resolver either. The span `parse` had the document as `graphql.source`
  and the variables as `graphql.variables`, also those for a `secret` argument.
  `with_document(true)` and `with_variables(true)` put them back. The event `error`
  has the code of the error as `graphql.error.code`, and its text as `graphql.error`
  only with `with_error_messages(true)`. Its path is `graphql.error.path`.
- `OpenTelemetry` tells each error of a response at the span of the request, also one
  of parsing or validation, which it did not tell. One of a field that has a span is
  told at that too, and one of a scalar no longer at the span around it.
- A request whose span does not record has no other spans of `OpenTelemetry`. A
  sampler sees the span of a subscription under the name `request`, which becomes
  `subscribe` when it starts.
- With the feature `tracing`, the spans of the methods of `DataLoader` are at the
  level `DEBUG`, and a load is not put into a span that nobody takes. `load_one`
  has no span of its own: the load of the batch has one.
- The macros say what is wrong with an argument that is a reference to something
  other than text, such as `&[u8]`, and with a `&Context` that does not come right
  after `&self`. Both were errors in the generated code.
- What the macros write does not depend on the names around it. An argument may be
  called `ctx`, `err`, `objects`, `params` or `directive`, a type `bool`, `i64`,
  `str` or `Some`, and a macro `vec`. A `derived` field works without an import of
  `Context` and in an impl with type parameters. An attribute such as `guard` has
  no variable `ctx`: `Guard::check` gets the context.
- `#[Directive]` and `#[TypeDirective]` keep the documentation of the function on
  the type they make of it, and a function like `r#final` is the directive
  `@final`.
- Clippy does not object to the signatures of resolvers, nor to a `OneofObject`,
  when a crate has its pedantic lints on.
- An error in a field that may be `null` makes that field `null`, and nothing
  else, as the specification has it: also when the resolver itself fails, an
  argument is not accepted, or an extension or a directive returns the error. The
  type the field has in the schema decides. The object around it used to fail
  with it. The same goes for an item of a list whose Rust type is
  `Result<Option<T>>`.
- A float that is infinite or not a number is an error at its field, as the
  specification has it, also inside a `Json`, a map or a type of `scalar!`. It was
  written as `null`, also where the type does not allow that. `to_value` and
  `value!` fail for one, and `JsonWriter::float` returns a `Result`.
- `Value` and `Number` are made from an `f64` or an `f32` with `TryFrom`, which
  fails for a float that is infinite or not a number. `From` is gone: it gave
  `null` for one. `Value::from_f64` returns an `Option`, and `From<Number>` is new.
  Such a float is also refused when a `Value` is read from a format that has them.
- `CursorType::encode_cursor` and `write_cursor` return a `Result`, and a cursor
  that cannot be written, such as an `OpaqueCursor` of a value that has no JSON, is
  an error at its field. It was an empty cursor. An `OpaqueCursor` with a float in
  it that is infinite or not a number is such an error too. It had `null` for the
  float, which failed when the cursor came back.
- A cursor of a `chrono::DateTime<Utc>` has its nanoseconds if there are any. It was
  cut to microseconds, so items within one microsecond had one cursor. One of six
  digits is written and read as before. A year before 0 or after 9999 is read too,
  as it is written.
- An `f32` or `f64` cursor that is `NaN` or infinite is refused both ways. The
  `Error` of these cursors is `connection::FloatCursorError`, and was
  `ParseFloatError`.
- `json::to_string` and `json::to_vec` fail for a float that is infinite or not a
  number, with `ErrorKind::Unwritable`, as `to_value` does. They wrote `null`.
- `InputType::to_value` returns a `Result`. A default that has no value is
  `SchemaError::InvalidDefault`, and an argument of a directive that has none is
  `SchemaError::InvalidDirectiveArgument`; both were `null`. The `apply` of a
  `TypeDirective` returns a `Result`, which the macros take as it is.
- A default of the type `Json` or `serde_json::Value` is in the schema as the value
  it is, `{a: 1}`, and no longer as a string with JSON in it, `"{\"a\":1}"`. One
  that is `null` is refused, as `JSON!` does not allow it: use an `Option`.
- An error about a value of a `NewType` with a name of its own has that name, and
  no longer that of the type in it.
- `Int` has 32 bits in a response, as the specification has it. An `i64`, `u64`,
  `u32`, `usize`, `isize` or `NonZero` of these that does not fit is an error at
  its field. Return the scalar `Long` for larger numbers.
- `Int` has 32 bits in an argument too. Every integer type of Rust is published as
  `Int`, `u64` and `NonZeroU64` as well, so a field or an argument of these cannot
  carry more than 2147483647: ids, sizes in bytes and counters that may be larger
  need a scalar of their own. A `NewType` with a name of its own accepts and
  returns all numbers of the type in it, through the new
  `ScalarType::parse_long` and `check_long`.
- A schema that a scalar runs while it is parsed has its own `int_width` and limits
  of `Bytes`, `BigInt` and `BigDecimal`. With `ValidationMode::Fast` and the default
  ones it had those of the schema whose scalar it was.
- `SchemaBuilder::int_width`, for static and dynamic schemas, sets how many bits
  an `Int` has: `IntWidth::Bits32`, the default, or `IntWidth::Bits64`. The latter
  accepts and returns all numbers of the Rust type behind an `Int`, up to
  9223372036854775807 for an `i64` and 18446744073709551615 for a `u64`.
  Introspection and the SDL do not show it, so clients that are generated from
  these still take 32 bits, and JavaScript loses precision above 2^53. An `Int` of
  a dynamic schema that does not fit is an error at its field too. It was
  returned.
- Validation refuses what `parse` of an integer type would: a `NonZero` type
  takes no 0 there, an unsigned one no negative number, and `NonZeroU64` takes
  numbers beyond an `i64` where it is not an `Int`. A `NewType` is validated as the
  type in it; it used to accept anything until it was parsed.
- A `Json`, `HashMap`, `BTreeMap`, `serde_json::Value` or type of `scalar!` that
  cannot be serialized is an error at its field, with the reason as the source of
  the error. It was written as `null`, also where the type does not allow that.
  `JsonWriter::serialize` returns a `Result`.
- A `NewType` can be made of another `NewType`.
- `View::int` takes an `i32`. `View::wide_int` and `View::wide_uint` check that a
  number fits, and `View::long` and `View::ulong` are for scalars of 64 bits.
- `EmailAddress` of `graphql-turbo-extras` refuses a name in front of the address,
  as in `Joe <joe@example.com>`.
- `EmailAddress` is specified by RFC 5322, section 3.4.1, in place of an article,
  and has a description. An error of it has a `reason` in its extensions, such as
  `MISSING_SEPARATOR` or `LOCAL_PART_TOO_LONG`.
- The `@specifiedBy` of `Url` is an `https` address.
- A value of the `time` crate that has no text, such as a year before 0 as
  RFC3339, is an error at its field. It used to panic.
- `Decimal` keeps all digits of a whole number in its input.
- The directives of the arguments of a `TypeDirective` are part of the schema, and
  must be for `ARGUMENT_DEFINITION`. They were left out, and any was accepted. A
  directive that is applied to its own argument does not compile, and one that is
  used in its own definition in a longer way is `SchemaError::EndlessDirective`.
- An integer in `#[graphql(default = 3000000000)]` has the type of the argument or
  field it is for. It was read as an `i32`, so a larger one did not compile, even
  where the type is a scalar of 64 bits. One that the type does not hold does not
  compile, or is `SchemaError::InvalidDefault` for an `Int`.
- An item of a subscription that is an error makes the field `null` if it may be,
  and is the last event: see "GraphQL specification". An error of the resolver
  itself, or of its arguments, refuses the subscription: there is one response,
  without `data`.
- In `ValidationMode::Fast` a literal that does not fit into 32 bits is refused
  for an `Int` too, when the argument is read.
- The concrete types of a generic union implement `UnionType`. They implemented
  `ObjectType`.
- A reference to a subscription without fields is left out of the schema, as the
  subscription itself is.
- When a batch resolver or its guard fails, every field that is `null` for it has
  an error with its own path. A guard used to report only the first.
- `requires`, `provides` and `override_from` of a field of an `Interface` are in
  the federation SDL. They were left out.
- The concrete types of a generic object keep its `requires_scopes`.
- The arguments of a `Subscription` field take `inaccessible`, `tag` and
  `directive`, as those of an `Object` do.
- `#[derive(Description)]` reads `#[graphql(crate = "...")]`, which it ignored.
- An argument whose variable the request leaves out takes its default.
- An entity key with a value of the wrong type is an error that says so.
- `cache_control(max_age = 0)` means that the response is not stored. It was the
  same as no max age. In a merged object the max age of one member does not
  cover the fields of the others.
- `DataLoader` returns `LoadError`, which is the loader's own error or
  `NotLoaded`. A load whose task the runtime refuses or drops ends with
  `NotLoaded`; it used to wait forever, along with every later load of the same
  key type. A load whose loader panicked ends with it as well, where it used to
  panic. `?` in a resolver works for each loader whose error it works for: the
  source of the GraphQL error is the error of the loader, and `NotLoaded` has the
  code `DATA_NOT_LOADED`. `LoadError` implements neither `Display` nor
  `std::error::Error`: match on it for the error of the loader.
- `Loader::load` returns a `Vec` with one value for each key, in the order of the
  keys, and `None` for a key without a value. It returned a `HashMap`. The new
  function `dataloader::in_order` makes the one from the other, or from the rows
  of a database with their keys. With more or fewer values than keys the load ends
  with `LoadError::NotLoaded`.
- A `DataLoader` no longer waits for a millisecond in a request. A resolver that
  waits for something else before it loads is in a later batch, with all others that
  go on at the same moment, and requests that run at the same time do not share a
  batch by chance. Those of one batch request do. `DataLoader::delay` puts all of
  these into one batch again, and `without_delay` is for loads outside of a request,
  which have a millisecond as before.
- `DataLoader::load_many` and `get_cached_values` return a `hash::HashMap`, which
  has the hash function of this library.
- `Loader::load` gets each key once, in the order they were first asked for. The
  order was random.
- `qualified_type_name` of a reference, `Box`, `Arc`, `Weak` or `Result` is that of
  the type it holds: `Int` for a `&Option<i32>`, where it was `Int!`.
- The document cache remembers a document only after the validation rules ran on
  it, and never under the text of another query. A document that an extension
  puts in the place of the parsed one is checked in full.
- The key of an entity that is found by an input object names the fields of a
  flattened input object, and those of one in a `Box`.
- An error in a message of one subscription field no longer ends up in the
  response to another field of the same request.
- For a field of a merged subscription, extensions are told the name of the merged
  type as the parent, which is the one in the schema.
- An extension that wraps another one keeps getting its `resolve` calls.
- `LruCache` of the data loader and the document cache reserve no memory for
  their capacity. `LruCache::new(0)` holds nothing; it used to panic.
- The query of a URL may say `operationName`, as other servers expect it. It was
  left out before, and only `operation_name` was read.
- An `Upload` that names a file the request does not have is an error; it used to
  panic. `Upload::value` returns the `Result` of this library, not that of
  `std::io`.
- `__schema` and `__type` are errors with the code `INTROSPECTION_DISABLED` where
  introspection is turned off. They were `null`, or left out by a dynamic schema.
- The GraphiQL page writes its values as the script reads them: an endpoint with
  an `&` in it works, and so does a page with both headers and WebSocket
  connection parameters.
- The errors of a response are in the order of their fields in the query, and
  those in a list in the order of its items. It was the order in which the fields
  were done, which could be another one the second time a cached document ran.
- A `@skip` or `@include` whose variable the request sets to null is an error of the
  request. Such a variable has a default, or it would not be allowed there. The
  null counted as `false`.
- The time that a request takes grows with the number of its variables, and no
  longer with the number of variables times that of their uses.
- `minimum`, `maximum` and `multiple_of` compare a number as it is. It was
  converted to the type of the limit first, so `maximum = 1` let 1.9 and
  `maximum = 10` let 18446744073709551615 pass, and `multiple_of = 2` let 4.5 pass.
  A number that is not finite is refused as well.
- `multiple_of` is exact for an integer beyond 2^53 with a float, and an `f32` is
  compared with a limit that is rounded to one: `maximum = 0.1` refused 0.1, as the
  `f32` of it is above the `f64`.
- A number that is too large for an `f32` argument is refused. It was infinite.
- `multiple_of` accepts 0, which is a multiple of every other number. It was
  refused. `multiple_of = 0` is an error of the macro. A request made it panic.
- A `validator` that can refuse nothing or everything is an error of the macro: an
  empty one, `list` without a validator for the items, and a minimum that is
  greater than its maximum.
- `validator` and `process_with` on an argument of an entity resolver, and
  `process_with` on an argument of a directive, do what they say. They were ignored,
  and any value got to the resolver.
- The pattern of a `regex` validator that is not valid is an error of `finish`,
  `SchemaError::InvalidPattern`, which says where in the pattern it is wrong. Such
  a pattern refused every value.
- The `regex` validator compiles a pattern once, in the check of the schema, and
  takes no lock for a value. `validators::regex` takes a `validators::Pattern`
  in place of a `&'static str`. `Pattern::compile` makes one for a scalar of a
  dynamic schema.
- `validators::minimum`, `maximum` and `multiple_of` take types that implement
  `validators::Number` in place of `num_traits::AsPrimitive`. The integers of
  `NonZero` and `Long` do.
- `ExtensionContext::stringify_execute_doc`, which the logger, tracing and
  OpenTelemetry extensions record, writes a valid document: with directives, with
  the variables of an operation without a name, and with fragments that have one
  closing brace. A variable that the request leaves out is written as its
  default, or not at all. Secret values are hidden in lists, in inline fragments
  without a type, in the arguments of directives and in the defaults of variables
  as well.
- Control characters in a string of a displayed value are escaped with their
  number in hexadecimal. It was in decimal, which stands for another character.
- "Variable of type X used in position expecting type Y" names the two types the
  right way round.
- The types of a dynamic schema have what attributes say in a static one:
  - `InputValue::validator`, with the functions of `validators` and their codes, or
    a function of your own. `InputObject::validator` checks an object as a whole.
  - `InputValue::process_with` and `InputValue::secret`.
  - `guard` and `complexity` of `Field` and `SubscriptionField`.
  - `cache_control` of `Object` and `Field`, and `SchemaBuilder::default_max_age`.
  - `visible` of each type, field, argument, input field, enum value and
    `DirectiveDefinition`.
  - `directive` of `Subscription` and `SubscriptionField`.
  - `SchemaBuilder::directive`, for the directives of queries that `#[Directive]`
    makes.
  - `Schema::names` and `Schema::data`.
- The fields of an object in a dynamic schema run at the same time, as they do in a
  static one. Only those of the query root did, and all others ran one after
  another.
- The fields of a `dynamic::InputObject` have their own `inaccessible` and `tags` in
  the SDL for federation. They had those of the object.
- What is in a public signature has a name in the crate with the signature.
  `parser::Value` is a value with variables, which `Field::get_argument` and
  `Directive::get_argument` of the parser return, and `parser::ConstValue`, also
  `ConstValue`, is `Value`. New are `guard::And` and `guard::Or`, which `GuardExt`
  returns, `BoxStream`, `ParseNumberError`, `http::{Bytes, HeaderMap, HeaderName, HeaderValue,
  HttpResponse, StatusCode}` and `runtime::{FutureObj, Spawn, SpawnError}`. The
  integrations export the crates that they are for: `graphql_turbo_axum::axum` and
  `graphql_turbo_actix_web::actix_web`.

- A function for `validator(custom = ..)` or `process_with` can have the name of the
  field or the argument it is for.
- The documentation of a type or a field that another macro puts in, such as
  `#[doc = $doc]` with an expression, is in the schema. It was left out.
- `MergedObject` and `MergedSubscription` can be on a struct whose fields have names,
  so on one that is a `SimpleObject` or an `InputObject` as well.
- `Description` can be on a type without documentation, whose description is empty
  then. The code it made did not compile.

### GraphQL specification

Where the library and the
[specification](https://spec.graphql.org/September2025/) differed, the library
follows the specification now:

- An argument or input field with a default gets it when the request leaves out
  the variable it is given. It was read as null before, or refused. This holds
  for complexity expressions, and for the arguments and input objects of dynamic
  schemas, whose subscriptions and input objects ignored their defaults.
- A value that a scalar refuses, `"2024-02-30"` for a `Date`, is an error of the
  request, for a variable and in the document: nothing is executed, there is no
  `data`, and the error has the code `BAD_USER_INPUT` and says why. It was an
  error of each field that used the value, after others had run. For this,
  `ScalarType::check`, which returns the reason, takes the place of `is_valid`,
  which returned a `bool` and was `true` unless it was written. It is `parse`
  unless you write it. `dynamic::Scalar::validator` takes a function that returns
  a `Result` with the reason. In `registry::MetaType::Scalar` the field is `check`,
  a `ScalarCheckFn`. A default in the schema that `parse` refuses is an error of
  `finish`.
- A nullable variable may be used for a non-null argument or input field that has
  a default, and a `[T]!` for a `[T]`. A nullable variable whose default is null
  may not be used where null does not fit.
- A variable has to have the type of the place it is used in: a `$v: Int` is
  refused for an argument of type `Int!`, and a `$v: String` for one of type `ID`.
  The rule was there, but did not run. Clients that declare such a variable have
  to declare it with the type of the argument.
- `Int` is a signed integer of 32 bits, whatever the Rust type of the argument is.
  A value outside -2147483648 to 2147483647 is refused in the document, in the
  variables and as a default in the schema, where an `i64` or a `u64` took it
  before. For larger numbers, use the scalar `Long` instead. Clients then
  declare their variables as `Long`. Scalars with another name are not affected.
- A variable in the field of a oneof input object has to be of a non-null type or
  have a default that is not null: `$id: Int!` and not `$id: Int` for
  `{ id: $id }`. If null is given for one with a default, that is an error of the
  field that has the argument.
- An argument that a field of a dynamic schema cannot take when it runs is an error
  of that field, which is null if it may be. It left no data at all.
- A string is refused for an enum in a document: `SIT` and not `"SIT"`. In the
  JSON of the variables an enum is a string as before.
- A value that is not an object is refused for an input object by validation. It
  was an error of the field before, and null for an argument that may be null.
- `__typename` is checked like other fields. Arguments, unknown directives and a
  selection passed before, and a variable that only its directives use was
  reported as not used.
- The directives of variables are checked.
- A field with a directive `@ifdef` that its type does not have is refused.
- What is written in an argument is checked also if it has a variable that the
  request leaves out. Two fields in a oneof input object, a field that its type
  does not have, or a value of the wrong type passed validation then. Of several
  unknown fields, the first one is reported.
- Fields with one name in a response are checked as `FieldsInSetCanBeMerged`
  says. Refused now, where one was picked before: different fields or arguments
  if only one of the two is under a type condition, or if they are in the
  selections of two fields that are merged; and fields of different objects that
  return other scalars, enums, lists or nullabilities, such as `Int` and `Int!`.
  One with thousands of operations that all use thousands of fragments is refused.
- The fields of a fragment are compared with each other once, and not for each
  selection set that spreads it: a document of 20 KB with 1,000 spreads of a
  fragment of 1,000 fields takes about a hundredth of the time there. `limit_field_comparisons` of the
  schema builders, 1,000,000 by default, is for documents that merge ever new
  combinations of selections. The error has the code
  `ErrorCode::TooManyFieldComparisons` and the `limit`.
- An operation has at most 250,000 selections with its fragments written out, as
  have the operations of a batch together, and one with more is refused with the code `ErrorCode::TooManySelections`. How a
  field is resolved is worked out for each place it is asked for in, so 16 KB of
  fragments took 118 MiB. `limit_selections` of the schema builders changes it, and
  `ValidationResult::selections` is the number.
- The lists `fields`, `interfaces`, `possibleTypes` and `inputFields` of an
  introspection query are at most 2 deep in each other. They lead from a type back
  to itself: 110 bytes were answered with 8 MB for an interface of 500 types, and
  500 times that with each level. A deeper query is refused with the code
  `ErrorCode::IntrospectionTooDeep`, and `limit_introspection_depth` changes the
  number.
- A response is at most 256 MiB long, and so are those of a batch together. A
  short query can ask for one long text a lot of times. The operation ends when its
  response gets longer: no other field is resolved, and the response has the code
  `ErrorCode::ResponseTooLarge` and no `data`. What a mutation did until then is
  done. An event of a subscription counts for itself, and has null if it is too
  long. `limit_response_bytes` of the schema builders changes the length.
- A response has at most 100,000 errors of fields, and so have the requests of a
  batch together. There was one for each failed field in each item of a list, so
  10 KB of aliases for a field that fails were answered with 92 MB for 1,000 items.
  The operation ends with one more in the same way, the response has a few of the
  errors and the code `ErrorCode::TooManyExecutionErrors`, and
  `limit_execution_errors` changes the number.
- The fields of a request read at most 10,000,000 input values more than it has
  itself, and so do the requests of a batch together. A variable is copied wherever
  it is used: 65 KB with one list in 4,000 places took 4.7 GB. A field that needs
  more has an error with the code `ErrorCode::TooManyInputValues`, and
  `limit_input_values` of the schema builders changes the number. Text counts for
  each 64 bytes, and an input object for each 4 fields of its type.
- What is wrong with an input object is said for its fields in the order in which
  they are written, then for a field that is missing, and then for one that its type
  does not have. A type with a lot of fields takes less time for an object with few.
- The arguments of a document in the cache are only checked again if a variable is
  part of the literal of a scalar.
- Null for a nullable variable is an error of the field if it does not fit the
  argument or input field that the variable is used for, which may be where one of
  the two has a default. The whole request was refused.
- Null is refused for an argument or input field that is a list of values which may
  be null, such as `Vec<Option<i32>>`. It was a list with one null, where validation
  let it through. For an array `[T; 1]`, a single value stands for a list of one, as
  for the other lists.
- A dynamic schema refuses null for an argument or input field that is not
  nullable, and one that is left out, in `ValidationMode::Fast` too. The resolver
  was called with it.
- Suggestions for the arguments of directives are not made with
  `SchemaBuilder::disable_suggestions`. There are at most five for a name.
- A subscription has exactly one field at its root, counted after fragments. Two
  were run side by side before; send two operations instead. `@skip` and
  `@include` are refused at the root. Both hold in `ValidationMode::Fast` too.
- Fragments at the root of a subscription are followed, and the selections of
  one field are merged. A subscription in a fragment ended without an event
  before.
- `__schema` is `__Schema!`, so its error where introspection is disabled leaves no
  data.
- `__Schema.description` is the description of the schema, which the new
  `SchemaBuilder::description` sets and the SDL has too, or null. It was a text
  about schemas in general before.
- `__Type.interfaces` is a list for interfaces, and not null.
- `_service` and `_entities` of dynamic schemas answer if introspection is
  disabled.
- `SchemaBuilder::finish` of a dynamic schema checks all that the specification
  says about type systems. Refused now, where it was not before: a type that is
  registered twice (the last one was used); names with other characters, or that
  begin with `__`, of anything; interfaces, unions, enums, input objects and roots
  with nothing in them; roots that are the same type; an interface that does not
  exist; an interface that a type implements through another one, but does not
  name; an argument whose type is not that of the interface; a default that is not
  of its type, such as a string for an enum; a default that needs itself, as it
  leaves out a field whose default leads back; a required argument or input field
  that is deprecated; and a deprecated field if that of the interface is not:
  deprecate it in the interface too. A field may return a member of the union, or a type that
  implements the interface, that the field of its interface returns, which was
  refused before.
- An item of a subscription's stream that is an `Err` ends the subscription: the
  response with the error is the last one. In a schema of Rust types the events
  after it were sent. Return a union, or another type that has the failure as a
  value, for a subscription that goes on. An error in a field of an event is still
  that of one event. In a dynamic schema, the response has the `data` and the path
  that it has in a schema of Rust types.
- `Extension::execute` is called for a query or a mutation that a dynamic schema
  runs over a WebSocket, as it is for a schema of types.
- A field of a dynamic schema for which `FieldValue::NULL` is returned is null
  also if its type is an object or a list. It was an object whose fields were
  resolved, or an error. Return `FieldValue::owned_any(())` for an object without
  data.
- The values of the scalars `Int`, `Float`, `String`, `Boolean` and `ID` in a
  dynamic schema are checked: a text for an `Int` is an error of the field, and
  was in the response before. A number for an `ID` is written as text.
- The resolvers of a dynamic schema get a list for a single value that is given
  for one, and text for an `ID` that is given as a number.
- Schema coordinates such as `Type.field(argument:)` and `@directive` are read,
  written and looked up in a schema: `registry::SchemaCoordinate`, and
  `resolve_coordinate` of `Schema`, `dynamic::Schema` and `Registry`. The places
  that a `SchemaError` names are written by it.
- `SchemaError` is an enum with a variant for each cause, whose fields say where in
  the schema it is. It was a text.
- `SchemaBuilder::finish` and `Schema::new` of a schema of Rust types check it in
  the same way and return a `Result<Schema, SchemaError>`. They returned a
  `Schema`, whatever was wrong with it: add `?` or `.unwrap()`. Two Rust types of
  one name are the error `DuplicateType`, which names them both, and two
  directives of one name the error `Duplicate`: both were panics. `Schema` does not
  implement `Default` any longer, as that cannot return an error.
- Two scalars of one name are `DuplicateType` as well, and so are a scalar and
  another type. The first of them was used for both, with its description and its
  check. This is for a `Long` or a `DateTime` of your own in a schema that also has
  the one of the library. The types that the library has for one scalar, `i32` and
  `u64` for example, and one generic type with several parameters, are no conflict.
  `registry::MetaType::Scalar` has a `rust_typename`.
- The types of a dynamic schema do not panic on a field, or an interface to
  implement, that is added twice. `finish` returns `Duplicate` or
  `DuplicateInterface`. It does so for an argument and an enum value that is added
  twice too, of which the last one was used, and returns `DuplicateMember` for a
  member of a union.
- The interfaces that an interface of a dynamic schema implements are in the SDL
  and in introspection.
- A type of Rust types that is in an interface which is itself in another one
  implements both, and is one of the possible types of both. It named only the
  first, and `... on Film` was refused in a field that returns the second.
  `possibleTypes` has objects only, and no interfaces. An interface that a type
  implements is in the schema even if nothing returns it.
- `deprecationReason` of what is deprecated without a reason is
  `No longer supported`, the default of `@deprecated`, and not null.
- Directives and arguments of directives that are not visible are not in
  introspection. The fields of the introspection types have the order of the
  specification.
- `Int`, `Float` and `ID` are in introspection only if the schema uses them.
- `reason` of `@deprecated` is a `String!`.
- A directive can be deprecated, as the draft of the specification has it:
  `deprecation` of `#[Directive]` and `#[TypeDirective]`. The SDL has it, except
  that for federation, and `__Directive` has `isDeprecated` and
  `deprecationReason`. `__Schema.directives` takes `includeDeprecated`, without
  which a deprecated one is not listed. `@deprecated` and `__DirectiveLocation`
  have the location `DIRECTIVE_DEFINITION`, which a client that knows all the
  locations by name has to add. `registry::MetaDirective` has a `deprecation`.
- A directive that is on something twice without being `repeatable` is
  `SchemaError::RepeatedDirective`.
- `finish()` checks each use of a type-system directive against its definition. A
  `dynamic::Directive` without a definition was only written to the SDL, and is now
  `SchemaError::UnknownDirective`: `dynamic::SchemaBuilder::type_directive` adds the
  definition, which is a `dynamic::DirectiveDefinition` or made with
  `#[TypeDirective]`. The other errors are `MisplacedDirective`,
  `UnknownDirectiveArgument`, `MissingDirectiveArgument` and
  `InvalidDirectiveValue`. The directives that the SDL for federation imports need
  no definition with `enable_federation`.
- A directive of your own that is named `deprecated`, `specifiedBy` or `oneOf` is
  `SchemaError::BuiltinDirective`. The method or attribute for it, such as
  `deprecation`, does what it says.
- `#[derive(Union)]` takes `directive`, and `#[TypeDirective]` the location `Union`.
- `parse_schema` reads directives on the definition of a directive, and
  `extend directive @a @b`. `DirectiveDefinition` has `directives` and `extend`, and
  `DirectiveLocation` has `DirectiveDefinition`.
- The definitions of the directives that every schema has, which are `@skip`,
  `@include`, `@deprecated`, `@specifiedBy` and `@oneOf`, are no longer in the SDL.
  `SDLExportOptions::include_builtin_directives` writes all of them, for tools that
  do not know them.
- The SDL has no `schema` block if the root types are `Query`, `Mutation` and
  `Subscription`, no other type has one of these names, and the schema has no
  description.
- The SDL has the descriptions, deprecations and directives of the arguments of
  directives, and `@specifiedBy(url: …)` on scalars. `SDLExportOptions::include_specified_by`,
  which asked for that, is removed.
- A description that a block string cannot hold, such as one that begins with
  spaces or has control characters, is a string with escapes in the SDL. Reading
  the SDL gives the same descriptions.
- `SchemaBuilder::finish` refuses a oneof input object of which every field leads
  back to it, `input A @oneOf { a: A }` for example, with
  `SchemaError::EndlessInputObject`: no value of it ends.
- A fragment that spreads itself, in the operation that is executed, has the error
  `Cannot spread fragment "A"`, with the code `VALIDATION_FAILED` and the position
  of the spread. The error was that of the limit of the recursion depth.

### Cache control

- The rule for a response: the lowest max age wins, with `no_cache` below any
  number of seconds. A field that has an object, an interface or a union needs a
  max age, its own or that of the object, and so does a field of a root object that
  has a scalar or an enum, its own or that of the root object. If one has none, the
  default of the schema holds, or else the response is not to be stored. Other
  scalars are cached as the object they are in. The response is private if anything
  in it is.
- That a field had no max age was ignored before, so one field with a max age made
  a response with any others cacheable. Such a response has `no-store` now. So does
  one where `private` is all that is said, which had the header `private`.
- `SchemaBuilder::default_max_age` sets the seconds for fields that need a max age
  and have none.
- `CacheControl::NO_STORE` is the max age of what may not be stored, and
  `CacheControl::NO_CACHE` a name for `-1`. A max age of 0 is one that is unset.
- There is still no header if nothing in the schema says anything about caches.
- A response with an error of a field has `no-store`. It had no header, and a cache
  may keep one of those for a time that it chooses.
- `RequestOptions::conditional_get`, which needs the feature `persisted-queries`
  and is off by default, is for `GET` requests. The response has an `ETag`, and is
  `304 Not Modified` without a body if the client sends that tag in
  `If-None-Match`. A response with errors, or one that is not to be stored, has
  none. `Cache-Control` is `private` if the request has `Authorization` or
  `Cookie`, or one of the headers that the `RequestOptions` name for this, and
  `Vary` names them. `RequestOptions::also_credential_headers` adds to these two,
  and `only_credential_headers` replaces them. It is `no-cache` if the schema says
  nothing. A resolver can set the `ETag` itself, and then the response is not
  hashed. A `Cache-Control` of a resolver takes the place of the other one, but
  stays `private` for a request with credentials.
- The hash in an `ETag` has a random seed for each process. Several servers behind
  one cache need the same one, which `RequestOptions::etag_seed` sets.

### Federation

- `_entities` gives each representation its own answer. An entity that its
  resolver does not find is null, and one that fails is null with an error that
  has its index in the path. One failure left no data at all before. If no entity
  resolver takes a representation, the error is `No entity resolver takes this
  representation.` and not `Entity not found.`
- The members of `_Entity` are objects only. An interface with an entity resolver
  adds the objects that implement it, and not itself.
- `_Service.sdl` is `String!`.
- The SDL of a subgraph has a `schema` block if a root type has another name than
  `Query`, `Mutation` or `Subscription`, or if the schema has a description, and it
  always has `@specifiedBy`.
- `implements` comes before the directives of an interface.
- Quotes, backslashes and control characters are escaped in every string of the
  SDL, and `"""` in descriptions.
- The `@link`s of composed directives are sorted by their URL. Their order changed
  from run to run before.

### Parser

One hand-written parser reads all executable and type system documents in a
single pass. It grew from the one for common queries in the
[yaaytravel/async-graphql](https://github.com/yaaytravel/async-graphql) fork.
`pest` and its grammar are gone.

What a crate that uses the library has to change:

- `Error::Syntax` has a `kind`, a `SyntaxError`, and a `pos` in place of a
  message and two positions. `Error::RecursionLimitExceeded` has a `pos`. The
  messages of syntax errors are different.
- `SchemaDefinition` has a `description`, which was a syntax error before.
- `parse_const_value` reads a single value without variables.
- The first error in the document is the one returned. A duplicate operation, for
  example, is reported before a syntax error after it.
- `Pos::line` and `Pos::column` are `u32`, and `Pos` is made from a pair of them.
- `Shared` lists read like slices, not like a `Vec`. `Shared::to_mut` gives the
  `Vec` to change, in place of `DerefMut` and of iterating over `&mut`.
- `Selection::directives` returns a slice, and `Selection::directives_mut` a
  `&mut Shared`.
- `ExecutableDocument::fragments` and `DocumentOperations::Multiple` are
  `IndexMap`s in the order of the document, not `HashMap`s.

A list is allocated once, at its size, and a name that comes again soon shares
the memory of the one before. A large query takes about a quarter of the
allocations it took, and half the work.

The errors of validation are in the order of the document, the same every time.

Documents that are read differently:

- A keyword has to be a whole name: `queryA { a }` and `typeA { b: C }` are
  refused.
- A fragment cannot be named `on`.
- A number in a list cannot begin with a zero that has other digits after it.
  `[01]` was read as `[0, 1]`.
- `\u{1F600}` in a string is a character by its number, and `\uD83D\uDE00` one by
  its two halves. Both were a syntax error, as one half alone still is.
- `"""` always begins a block string.
- `\"""` in a block string stands for `"""`, without the backslash. A blank line
  that is shorter than the common indent is empty.
- White space, commas and comments may be anywhere in a type, and a comment
  directly after the `on` of a type condition.
- The directives of a variable are after its default value. Before it, they are
  refused, and so are variables in their arguments.
- An empty list of variables, as in `query () { a }`, is refused.
- A field that an input object has twice is refused, with
  `Error::InputFieldDuplicated`. The last one counted before.
- Operations, fragments and variables may have a description, which changes
  nothing. It is the new field `description` of `OperationDefinition`,
  `FragmentDefinition` and `VariableDefinition`, and
  `ExtensionContext::stringify_execute_doc` writes it.
- `ExtensionContext::stringify_execute_doc` writes a space before the selections of
  a fragment, and no longer writes its closing brace twice. It writes the
  variables of an operation without a name, which it left out.
- `extend interface A implements B` needs nothing else after it.
- `DirectiveDefinition::is_repeatable` is only true for directives that are
  `repeatable`.
- Lists nest at most 128 deep in every type, on every target.
- A `schema` definition may have a description, `SchemaDefinition::description`.

### Integrations

- Subscriptions over WebSockets need the new `ws` feature of the axum and
  actix-web integrations, which is off by default. The multipart subscriptions
  over HTTP do not.
- The actix-web integration has no feature `http2`, which was a default. An
  application that serves HTTP/2 turns on `http2` of `actix-web` itself. The
  integration no longer brings in `h2` 0.3, which has an advisory without a fix
  (RUSTSEC-2026-0258).
- The actix-web integration uses a channel of `tokio`, which `actix-web` needs
  anyway, in place of `async-channel`.
- A multipart request whose `Content-Type` is not ASCII is answered with status 415
  by the actix-web integration. Its body was read as JSON.
- The actix-web integration answers a `GET` request that it cannot read with
  status 400; it used to be 500.
- The body of a rejected request is a GraphQL response with the error and its code
  in both integrations. It was plain text, with axum the `Debug` form of
  `ParseRequestError`.
- Without `Accept: application/graphql-response+json` the content type of a
  response is `application/json`. A response with `Cache-Control` also has `Vary:
  Accept`.
- `BatchResponse::into_http` is the HTTP response with its status, headers and
  body, which both integrations send. The headers of the resolvers take the place
  of others in actix-web too, where `Cache-Control` could be there twice, and their
  `Vary` adds to that of the library.
- `GraphQL` of the actix-web integration answers a batch, as that for axum does. It
  refused one. `RequestOptions::allow_batch` turns that off, and a client that takes
  `multipart/mixed` still sends one request at a time. As a `Handler` it takes the
  `HttpRequest` and the `web::Payload`.
- `GraphQL` and `GraphQLSubscription` of the actix-web integration have
  `request_data`, like those for axum, with the `HttpRequest`.
- `GraphQLSubscription` for actix-web is for all connections and not for one. It is
  a handler itself, whose output is a `Result<HttpResponse, Error>`, and `start`
  borrows it. Its callbacks are `Fn` and `Sync`, as in
  axum; they were `FnOnce`. `start_with_data` takes the place of `with_data`.
- `Request::conditional` takes the headers of a `GET` request for
  `RequestOptions::conditional_get`.
- `GraphQLRejection` of the axum integration holds an `http::RequestRefusal`, and
  the rejection of the extractors has to be made from one.
- `RequestOptions` are set in axum with the layer `GraphQLOptions(options)` or
  with `GraphQL::options`, and in actix-web with `app_data` or `GraphQL::options`.
- A method other than `GET` and `POST` is answered with status 405 and `Allow:
  GET, POST`. The axum integration used to read a request of any other method.
- `GraphQLSubscription` and `GraphQLWebSocket` close a connection that is not
  initialised in 3 seconds. `connection_init_timeout` changes this.
- `parse_query_string` fails with `ParseRequestError::InvalidRequest` for
  `variables` or `extensions` that are not valid JSON; it used to be `Io`.
- The fork supports axum and actix-web.
- `async-graphql-poem`, `async-graphql-rocket` and `async-graphql-warp` are
  removed; they are not carried by the fork.
- WebAssembly is not a supported target. `async-graphql-axum` no longer builds
  without its subscriptions for it.
- The axum integration no longer turns on axum's default features. An application
  that serves with axum has to turn on those it uses, such as `http1`, `json` and
  `tokio`.

### Repository

- `Cargo.lock` is committed (upstream ignores it), and CI builds with `--locked`.
  The workspace uses resolver 3, which picks dependency versions that the
  `rust-version` can build where there are any.
- The compiler the repository is developed with is pinned in
  `rust-toolchain.toml`. The oldest supported version is Rust 1.97.
- CI is this repository's own and runs through `cargo xtask ci`. It covers the
  core crates and the axum and actix-web integrations. `cargo xtask ci test` fails
  if the code or the tests name a feature that `Cargo.toml` does not declare, and
  `cargo xtask ci bench` if the lock file of the comparison with `async-graphql` is
  out of date.
- `cargo xtask ci test:release` runs the tests that measure memory and stack with
  optimizations, as a server is built, and is a check of CI.
- `cargo xtask ci miri` runs the tests of the modules with `unsafe` code in Miri,
  and is a check of CI.
- The limits and defaults that the book states, in both languages, are compared with the
  code by a test. The rows for the `map` of an upload are with `MultipartOptions` now.
- The book is a site made with Astro and Starlight, in `docs/`, with a search, in place
  of two mdBooks. `cargo xtask ci docs` runs its examples and builds it, and is a check
  of CI. A link in it to a page or a heading that is not there fails the build.
- Releases are made by `.github/workflows/release.yml`, which publishes to
  crates.io through trusted publishing.
- `cargo xtask compile-bench` measures what a crate with a large schema costs to
  build, and with `--server` also one that serves it over HTTP and WebSockets. The
  schema has the proportions of a large one in use: how many objects, inputs and enums
  there are, how large they are, what the fields, arguments and descriptions are like.
  `generate --types <n> --to <directory>` writes one of another size.
- Development and test builds carry no debug information.
- The `examples` submodule is removed. It pointed to a separate repository of
  upstream's.
- `benches/versus` runs one schema with this library and with async-graphql
  8.0.0-rc.5, and compares instructions, allocations and time, also over HTTP. It
  is a workspace of its own, which no other command builds.
- `cargo xtask compile-bench versus` builds one schema with this library and with
  async-graphql 8.0.0-rc.5, in five sizes from 24 types to 2,752, with the default
  features and with all of them, and prints the time, the instructions of rustc and
  the memory of each build.
- `cargo bench --bench request_stages` measures what each stage of a request
  takes, and how much it allocates.

# [8.0.0-rc.5]

- Fix MergedObject exceeding compiler recursion limit by using flat dispatch instead of nested async delegation in `resolve_field`/`find_entity`, which overflows when cross-crate types amplify monomorphization depth
- Replace `mdbook test` with `cargo test --doc` via a `book-tests` crate to fix E0464 duplicate rlib errors in CI [#1794](https://github.com/async-graphql/async-graphql/issues/1794)
- Add option to restrict potential DoS vector [#1822](https://github.com/async-graphql/async-graphql/pull/1822)
- Fix GraphQL variables carrying a fractional number failing with `Invalid value for argument..., expected type Float/Int` when `serde_json`'s `arbitrary_precision` feature is active anywhere in the dependency graph [#1719](https://github.com/async-graphql/async-graphql/issues/1719)
- Fix `&Context<'_>` argument not being detected in resolvers generated by declarative macros [#1144](https://github.com/async-graphql/async-graphql/issues/1144)

# [8.0.0-rc.4]

- Fix MergedObject/MergedSubscription exceeding compiler recursion limit with 130+ merged types by using balanced binary tree instead of linear chain [#1813](https://github.com/async-graphql/async-graphql/pull/1813)
- Replace deprecated `actix-web-actors` with `actix-ws` in the Actix integration [#1811](https://github.com/async-graphql/async-graphql/pull/1811)
- Fix InputObject with generics failing to compile when using `name_type` attribute [#1812](https://github.com/async-graphql/async-graphql/pull/1812)
- feat: Adds `flatten` support for generic type params in `InputObject` [#1804](https://github.com/async-graphql/async-graphql/pull/1804)

# [8.0.0-rc.3]

- Fix GraphQL spec violation for `data` entry when the execution
  result contains errors [#1806](https://github.com/async-graphql/async-graphql/pull/1806)
- Prevent inlininte of `resolve_field` helpers to avoid stack overflows [#1802](https://github.com/async-graphql/async-graphql/pull/1802)

# [8.0.0-rc.2]

- Change response `errors` to be serialized before `data` [#1793](https://github.com/async-graphql/async-graphql/pull/1793)
- Remove `custom-error-conversion` feature. Use the `ErrorExtensions` trait
- Make `unblock` feature unconditional when using `tempfile` [#1797](https://github.com/async-graphql/async-graphql/pull/1797)
- Rework codegen for massive code size + check/compile time improvements [#1796](https://github.com/async-graphql/async-graphql/pull/1796)
- Remove email validator (use newtype from `async-graphql-extras`) [#1798](https://github.com/async-graphql/async-graphql/pull/1798)
- Remove URL validator (use `Url` type from `url`) [#1798](https://github.com/async-graphql/async-graphql/pull/1798)
- Remove IP validator (use the `IpAddr` type from `std`) [#1798](https://github.com/async-graphql/async-graphql/pull/1798)
- Add `clear_one` function to the DataLoder [#1799](https://github.com/async-graphql/async-graphql/pull/1799)

# [8.0.0-rc.1]

- Replace mutexes with lock-free data structures
- Replace `fnv` with `rustc-hash` for faster hashing on 64-bit architectures
- Remove allocations from `Delay` impl
- Delete `tide` integration (it's been umaintained for a while, just like async-std)
- Replace `Inflector` with `heck` (for real this time) [#1785](https://github.com/async-graphql/async-graphql/pull/1785)
- Remove CBOR feature [#1786](https://github.com/async-graphql/async-graphql/pull/1786)
- Remove BSON integration [#1786](https://github.com/async-graphql/async-graphql/pull/1786)
- Remove hashbrown integration [#1786](https://github.com/async-graphql/async-graphql/pull/1786)
- Remove `tokio-sync` feature [#1786](https://github.com/async-graphql/async-graphql/pull/1786)
- Remove `uuid-validator`feature [#1786](https://github.com/async-graphql/async-graphql/pull/1786)
- Remove `zxcvbn` integration [#1786](https://github.com/async-graphql/async-graphql/pull/1786)
- Remove `smol_str` integration [#1786](https://github.com/async-graphql/async-graphql/pull/1786)
- Remove `bigdecimal` integration [#1786](https://github.com/async-graphql/async-graphql/pull/1786)
- Remove Altair integration [#1791](https://github.com/async-graphql/async-graphql/pull/1791)
- Remove GraphQL Playground integration [#1791](https://github.com/async-graphql/async-graphql/pull/1791)
- Upgrade GraphiQL to v5 [#1791](https://github.com/async-graphql/async-graphql/pull/1791)
- Abstract over timers and spawn methods [#1789](https://github.com/async-graphql/async-graphql/pull/1789)
- Upgrade warp integration to v0.4
- Move OpenTelemetry to extras crate and upgrade [#1792](https://github.com/async-graphql/async-graphql/pull/1792)

# [7.2.0]

- fix: Use runtime timers when available [#1780](https://github.com/async-graphql/async-graphql/pull/1780)
- Fix validation failure with variables in multiple operations [#1669](https://github.com/async-graphql/async-graphql/pull/1669)
- Add `trace_scalars` option to Tracing and OpenTelemetry extensions [#1781](https://github.com/async-graphql/async-graphql/pull/1781)
- Macro hygiene [#1782](https://github.com/async-graphql/async-graphql/pull/1782)
- Add `jiff` support [#1778](https://github.com/async-graphql/async-graphql/pull/1778)

# [7.1.0]

- Replace async-stream in favour of asynk-strim
- Add `From<Option<T>>` for `ConstValue` [#1739](https://github.com/async-graphql/async-graphql/pull/1739)
- Don't bail early on first error when resolving containers [#1746](https://github.com/async-graphql/async-graphql/pull/1746)
- Allow accessing data on schema level [#1727](https://github.com/async-graphql/async-graphql/pull/1727)
- Mark generated interface methods as allowing missing docs [#1730](https://github.com/async-graphql/async-graphql/pull/1730)
- Tracing support for subscriptions of the axum integration [#1667](https://github.com/async-graphql/async-graphql/pull/1667)

# [7.0.19]

- Revert heck migration (breaks current schemas)

# [7.0.18]

- update MSRV to `1.89.0`
- Fix DataLoader with tracing [#1749](https://github.com/async-graphql/async-graphql/pull/1749)
- Fix clippy lints [#1770](https://github.com/async-graphql/async-graphql/pull/1770)
- Upgrade hashbrown to 0.16 [#1771](https://github.com/async-graphql/async-graphql/pull/1771)
- Upgrade zxcvbn to 3.1 [#1771](https://github.com/async-graphql/async-graphql/pull/1771)
- Upgrade lru to 0.16 [#1771](https://github.com/async-graphql/async-graphql/pull/1771)
- Upgrade handlebars to 6.3 [#1771](https://github.com/async-graphql/async-graphql/pull/1771)
- Upgrade schemars to 1.2 [#1771](https://github.com/async-graphql/async-graphql/pull/1771)
- Upgrade darling to 0.23
- Upgrade strum to 0.27
- Upgrade criterion to 0.8
- Move from Inflector to heck (since Inflector is archived) [#1732](https://github.com/async-graphql/async-graphql/pull/1732)
- Remove double boxing from subscription streams [#1736](https://github.com/async-graphql/async-graphql/pull/1736)
- Fix unblock feature without tempfile [#1718](https://github.com/async-graphql/async-graphql/pull/1718)
- Upgrade thiserror to 2.0

# [7.0.17]

- update MSRV to `1.86.0`
- Allow exporting SDL with spaces [#1688](https://github.com/async-graphql/async-graphql/pull/1688)
- Update GraphiQLSource to use React v18 [#1705](https://github.com/async-graphql/async-graphql/pull/1705)
- fix: generate description of directives. [#1681](https://github.com/async-graphql/async-graphql/pull/1681)
- feat: add @requiresScopes support [#1695](https://github.com/async-graphql/async-graphql/pull/1695)
- chore: fix clippy and fmt errors [#1713](https://github.com/async-graphql/async-graphql/pull/1713)
- use preferred mime-type [#1714](https://github.com/async-graphql/async-graphql/pull/1714)
- Add GraphiQLSource version [#1704](https://github.com/async-graphql/async-graphql/pull/1704)

# [7.0.16]

- dynamic: fixed `__typename` always returned `null` when introspection was disabled.
- update MSRV to `1.83.0`

# [7.0.15]

- feat: Add `custom-error-conversion` feature [#1631](https://github.com/async-graphql/async-graphql/pull/1631)
- Update graphql annotation directive property to support paths [#1663](https://github.com/async-graphql/async-graphql/pull/1663)

# [7.0.14]

- Update error messages for character length validation [#1657](https://github.com/async-graphql/async-graphql/pull/1657)
- Upgrade to axum v0.8 [#1653](https://github.com/async-graphql/async-graphql/pull/1653)
- Fix position calculator for unicode symbols [#1648](https://github.com/async-graphql/async-graphql/pull/1648)

# [7.0.13]

- add support introspection inputValueDeprecation [#1621](https://github.com/async-graphql/async-graphql/issues/1621)

# [7.0.12]

- update MSRV to `1.83.0`
- Add specified complexity for fields in `SimpleObject`.
- feat: expose SDL export utilities in ExtensionContext [#1606](https://github.com/async-graphql/async-graphql/pull/1606)
- feat(dynamic-schema): specify type directives in schema [#1607](https://github.com/async-graphql/async-graphql/pull/1607)
- Make http2 optional for actix [#1612](https://github.com/async-graphql/async-graphql/pull/1612)
- chore: use std OnceLock instead LazyLock [#1613](https://github.com/async-graphql/async-graphql/pull/1613)
- Add UUID validator [#1588](https://github.com/async-graphql/async-graphql/pull/1588)
- Update secrecy and support new types [#1627](https://github.com/async-graphql/async-graphql/pull/1627)
- fix [#1626](https://github.com/async-graphql/async-graphql/issues/1626)
- Allow non-native concrete types in generic structs deriving SimpleObject + InputObject [#1629](https://github.com/async-graphql/async-graphql/pull/1629)
- chore: update opentelemetry to 0.27 [#1614](https://github.com/async-graphql/async-graphql/pull/1614)
- connection: Allow 'first' and 'last' parameters to exist at the same time [#1602](https://github.com/async-graphql/async-graphql/pull/1602)
- feat(dynamic-schema): specify type directives in schema [#1607](https://github.com/async-graphql/async-graphql/pull/1607)
- Make boxed_any and borrowed_any for FieldValue work with trait objects again [#1636](https://github.com/async-graphql/async-graphql/pull/1636)
- Add new altair option [#1642](https://github.com/async-graphql/async-graphql/pull/1642)
- Fix Clippy for latest stable [#1639](https://github.com/async-graphql/async-graphql/pull/1639)
- Add `boxed-trait` feature [#1641](https://github.com/async-graphql/async-graphql/pull/1641)
- Support directive in complex object [#1644](https://github.com/async-graphql/async-graphql/pull/1644)

# [7.0.11]

- fix [#1598](https://github.com/async-graphql/async-graphql/issues/1598)

# [7.0.10]

- add `SchemeBuilder.limit_directives` method to set the maximum number of directives on a single field.
- remove needless ?Sized [#1593](https://github.com/async-graphql/async-graphql/pull/1593)
- fix: generate each variant description correctly. [#1589](https://github.com/async-graphql/async-graphql/pull/1589)
- Make `From<T>` for [Error] set source [#1561](https://github.com/async-graphql/async-graphql/pull/1561)
- feat(graphiql): add support for WS connection params [#1597](https://github.com/async-graphql/async-graphql/pull/1597)

# [7.0.9]

- add `on_ping` callback to `WebSocket`

# [7.0.8]

- chore: Make Extensions nullable [#1563](https://github.com/async-graphql/async-graphql/pull/1563)
- expose `rejection` in `async_graphql_axum` [#1571](https://github.com/async-graphql/async-graphql/pull/1571)
- Updated crate `time` to `3.36`, as it fixes a compilation error in rust `1.80` [#1572](https://github.com/async-graphql/async-graphql/pull/1572)
- Impl `Debug` for `dynamic::FieldValue` & Improve error messages for its methods [#1582](https://github.com/async-graphql/async-graphql/pull/1582)
- Support scraping `#[doc = ...]` attributes when generating descriptions [#1581](https://github.com/async-graphql/async-graphql/pull/1581)
- add `Websocket::keepalive_timeout` method to sets a timeout for receiving an acknowledgement of the keep-alive ping.

# [7.0.7]

- Support raw values from serde_json [#1554](https://github.com/async-graphql/async-graphql/pull/1554)
- The custom directive `ARGUMENT_DEFINITION` is not being output at the appropriate location in SDL [#1559](https://github.com/async-graphql/async-graphql/pull/1559)
- Support for JSON extended representations of BSON ObjectId and Uuid [#1542](https://github.com/async-graphql/async-graphql/pull/1542)
- feat: get directives from SelectionField [#1548](https://github.com/async-graphql/async-graphql/pull/1548)
- Support Directives on Subscriptions [#1500](https://github.com/async-graphql/async-graphql/pull/1500)
- fix subscription err typo [#1556](https://github.com/async-graphql/async-graphql/pull/1556)

# [7.0.6]

- add license files to each project [#1523](https://github.com/async-graphql/async-graphql/issues/1523)
- Improve alignment of directive behavior with GraphQL spec [#1524](https://github.com/async-graphql/async-graphql/pull/1524)
- dynamic schema: pass default vals to ResolverContext [#1527](https://github.com/async-graphql/async-graphql/pull/1527)
- Add [altair](https://github.com/altair-graphql/altair) source [#1530](https://github.com/async-graphql/async-graphql/pull/1530)
- feat: Add support for using `Interface` and `OneofObject` on the same struct [#1534](https://github.com/async-graphql/async-graphql/pull/1534)

# [7.0.5]

- Fix compiler and clippy warnings [#1501](https://github.com/async-graphql/async-graphql/pull/1501)
- Added support for deploying to wasm targets with axum - (without subscriptions) [#1517](https://github.com/async-graphql/async-graphql/pull/1517)
- Bump opentelemetry (0.21.0 -> 0.22.0) [#1513](https://github.com/async-graphql/async-graphql/pull/1513)
- Update lru dependency [#1504](https://github.com/async-graphql/async-graphql/pull/1504)
- Support TypeDirective for ArgumentDefinition, Enum, EnumValue, InputFieldDefinition, InputObject, Interface [#1509](https://github.com/async-graphql/async-graphql/pull/1509)
- Add `display` attribute for Enum macro [#1518](https://github.com/async-graphql/async-graphql/issues/1518)

# [7.0.3]

- Sort schema fields & enums if required [#1475](https://github.com/async-graphql/async-graphql/pull/1475)
- Change the `type_name` of `EmptySubscription` fix [#1435](https://github.com/async-graphql/async-graphql/issues/1435) [#1475](https://github.com/async-graphql/async-graphql/pull/1475)
- add `Request::set_parsed_query` method [#1483](https://github.com/async-graphql/async-graphql/pull/1483)
- Upgrade strum to 0.26 [#1485](https://github.com/async-graphql/async-graphql/pull/1485)
- Fix validation of non-nullable variables with default values [#1491](https://github.com/async-graphql/async-graphql/pull/1491)
- add `NextExecute::run_with_data` method to attach context data before execution
- feat: add registry method in dynamic::Registry [#1492](https://github.com/async-graphql/async-graphql/pull/1492)
- Allow non-scalars to be used as directive arguments [#1493](https://github.com/async-graphql/async-graphql/pull/1493)
- fix: add description to \_\_schema introspection result [#1489](https://github.com/async-graphql/async-graphql/pull/1489)

# [7.0.2]

- Fix `#[derive(OneofObject)]` rejecting enums where the type comes from a macro substitution [#1473](https://github.com/async-graphql/async-graphql/pull/1473)
- Optimize object proc-macro codegen [#1470](https://github.com/async-graphql/async-graphql/pull/1470)
- Use `impl Future` instead of `async-trait` in most traits. [#1468](https://github.com/async-graphql/async-graphql/pull/1468)
- Upgrade `base64` to `0.21` [#1466](https://github.com/async-graphql/async-graphql/pull/1466)
- Standardize space between Args, Lists and Binary items [#1392](https://github.com/async-graphql/async-graphql/pull/1392)
- feat: support bigdecimal 0.4.x [#1358](https://github.com/async-graphql/async-graphql/pull/1358)

# [7.0.1]

- Add `Shareable` Attribute To InputObjectField [#1459](https://github.com/async-graphql/async-graphql/pull/1459)
- Feature Generic Unions [#1424](https://github.com/async-graphql/async-graphql/pull/1424)
- Address axum integration compilation error with non-Sync body [#1460](https://github.com/async-graphql/async-graphql/pull/1460)
- fix: date cursor precision string format [#1462](https://github.com/async-graphql/async-graphql/pull/1462)

# [7.0.0]

- upgrade to `http1`
- Feature extend ResolveInfo with field attribute [#1428](https://github.com/async-graphql/async-graphql/pull/1428)

# [6.0.11]

- Clean up example docs [#1411](https://github.com/async-graphql/async-graphql/pull/1411)
- Run batch requests concurrently [#1420](https://github.com/async-graphql/async-graphql/pull/1420)
- Update opentelemetry to `v0.21.x` [#1422](https://github.com/async-graphql/async-graphql/pull/1422)

# [6.0.10]

- bump opentelemetry `0.20.0` [#1406](https://github.com/async-graphql/async-graphql/pull/1406)
- fix check for serial [#1405](https://github.com/async-graphql/async-graphql/pull/1405)
- fixes complexity visitor
- bump Rocket from `0.5.0-rc.2` to `0.5.0-rc.4`

# [6.0.9]

- add support uploading files in dynamic schema [#1384](https://github.com/async-graphql/async-graphql/discussions/1384)
- Include `@composeDirective` in Federation's `_service` field and document `#[TypeDirective]` [#1400](https://github.com/async-graphql/async-graphql/pull/1400)

# [6.0.7]

- initialize source field in tracing extension parse_query method [#1367](https://github.com/async-graphql/async-graphql/pull/1367)
- test(variables): empty object passes but empty array fails [#1377](https://github.com/async-graphql/async-graphql/pull/1377)
- Add support for entities without a reference resolver [#1378](https://github.com/async-graphql/async-graphql/pull/1378)
- Fixes [#1356](https://github.com/async-graphql/async-graphql/pull/1356)

# [6.0.6]

- fixed SDL formatting for resolver argument comments regressed [#1363](https://github.com/async-graphql/async-graphql/issues/1363)

# [6.0.5]

- Implement exporting argument documentation [#1352](https://github.com/async-graphql/async-graphql/pull/1352)
- Add `ValueAccessor::as_value` and `ListAccessor::as_values_slice` methods [#1353](https://github.com/async-graphql/async-graphql/pull/1353)
- dynamic: fixes key not found when using entity resolver [#1362](https://github.com/async-graphql/async-graphql/issues/1362)
- fix panic in complexity visitor [#1359](https://github.com/async-graphql/async-graphql/pull/1359)
- update MSRV to `1.70.0`

# [6.0.4]

- Parse "repeatable" in directive definitions. [#1336](https://github.com/async-graphql/async-graphql/pull/1336)
- add support `multipart/mixed` request. [#1348](https://github.com/async-graphql/async-graphql/issues/1348)
- async-graphql-actix-web: add `GraphQL` handler.
- async-graphql-axum: add `GraphQL` service.

# [6.0.3]

- dynamic: fix the error that some methods of `XXXAccessor` return reference lifetimes that are smaller than expected.
- dynamic: no longer throws an error if the Query object does not contain any fields but the schema contains entities.
- chore: make accessors public and reexport indexmap [#1329](https://github.com/async-graphql/async-graphql/pull/1329)
- feat: added `OutputType` implementation for `std::sync::Weak` [#1334](https://github.com/async-graphql/async-graphql/pull/1334)

# [6.0.1]

- dynamic: remove `TypeRefInner`
- update MSRV to `1.67.0`

# [6.0.0]

- Bump `syn` from `1.0` to `2.0`
- Bump `darling` from `0.14` to `0.20`
- Bump `indexmap` from `1.6.2` to `2`
- Attributes `guard`, `process_with`, `complexity` support expression or string as value [#1295](https://github.com/async-graphql/async-graphql/issues/1295)
- Schema (type) level directive support with optional support of federation composeDirective [#1308](https://github.com/async-graphql/async-graphql/pull/1308)
- Add support for generic structs derriving InputObject and SimpleObject [#1313](https://github.com/async-graphql/async-graphql/pull/1313)
- chore: trim up some unnecessary code [#1324](https://github.com/async-graphql/async-graphql/pull/1324)
- Adds `Dataloader::get_cached_values` method to the dataloader cache so that callers can access the contents of the cache without knowing the keys. [#1326](https://github.com/async-graphql/async-graphql/pull/1326)

## Breaking Changes

- Since `syn 2.0` no longer supports keywords as meta path, rename the parameter used to specify interface field types from `type` to `ty`.

  https://github.com/dtolnay/syn/issues/1458
  https://github.com/TedDriggs/darling/issues/238

```rust
#[derive(Interface)]
#[graphql(field(name = "id", ty = "&i32"))] // rename from type to ty
enum Node {
    MyObj(MyObj),
}
```

- Change the parameter `location` of the macro `Directive` to _PascalCase_

```rust
// #[Directive(location = "field")]
#[Directive(location = "Field")]
pub fn lowercase() -> impl CustomDirective {
    LowercaseDirective
}
```

# [5.0.10]

- Upgrade opentelemetry to 0.19.0 [#1252](https://github.com/async-graphql/async-graphql/pull/1262)
- Remove internal `CursorScalar` type and expose `Edge::cursor` member [#1302](https://github.com/async-graphql/async-graphql/pull/1302)

# [5.0.9]

- Prevent input check stack overflow [#1293](https://github.com/async-graphql/async-graphql/pull/1293)
- Change batch requests to run concurrently [#1290](https://github.com/async-graphql/async-graphql/issues/1290)

# [5.0.8]

- Improve documentation on Dataloader [#1282](https://github.com/async-graphql/async-graphql/pull/1282)
- Prevent recursive input type checking from hitting stack overflow [#1284](https://github.com/async-graphql/async-graphql/pull/1284)
- update MSRV to `1.65.0`

# [5.0.7]

- Disable default-features in workspace.dependencies [#1232](https://github.com/async-graphql/async-graphql/pull/1232)
- Copy edit extensions section of The Book [#1234](https://github.com/async-graphql/async-graphql/pull/1234)
- disable default features for async-graphql in workspace dependencies [#1237](https://github.com/async-graphql/async-graphql/pull/1237)
- chore: make edge field and connection field shareable [#1246](https://github.com/async-graphql/async-graphql/pull/1246)
- Added 3 new fns to the ObjectAccessor. [#1244](https://github.com/async-graphql/async-graphql/pull/1244)
- Dataloader futures lose span context [#1256](https://github.com/async-graphql/async-graphql/pull/1256)
- Propagate ErrorExtensionValues when calling InputValueError.propagate [#1257](https://github.com/async-graphql/async-graphql/pull/1257)
- Correct error string for object in ValueAccessor [#1260](https://github.com/async-graphql/async-graphql/pull/1260)

# [5.0.6]

- docs: Tweak dataloader example and link to full example [#1194](https://github.com/async-graphql/async-graphql/pull/1194)
- docs: Mention the importance of using dataloader with federation/entities [#1194](https://github.com/async-graphql/async-graphql/pull/1194)
- chore: enable GraphiQL/Playground via feature flag [#1202](https://github.com/async-graphql/async-graphql/pull/1202)
- fix: Export directives to federation SDL so they can be composed. [#1209](https://github.com/async-graphql/async-graphql/pull/1209)
- Fix doc contents details and add AutoCorrect lint to CI. [#1210](https://github.com/async-graphql/async-graphql/pull/1210)
- fix: provide correct type for \_service with dynamic schema [#1212](https://github.com/async-graphql/async-graphql/pull/1212)
- feat(subscription): support generics in MergedSubscription types [#1222](https://github.com/async-graphql/async-graphql/pull/1222)
- feat: modify Connection to allow optionally disable nodes field in gql output. [#1218](https://github.com/async-graphql/async-graphql/pull/1218)
- fixes interface type condition query [#1228](https://github.com/async-graphql/async-graphql/pull/1228)
- fixes [#1226](https://github.com/async-graphql/async-graphql/issues/1226)
- update MSRV to `1.64.0`

# [5.0.5]

- dynamic schema: add boxed_any function [#1179](https://github.com/async-graphql/async-graphql/pull/1179)
- Improve GraphiQL v2 [#1182](https://github.com/async-graphql/async-graphql/pull/1182)
- Fix: **Type.oneOf to **Type.isOneOf [#1188](https://github.com/async-graphql/async-graphql/pull/1188)
- Implement From<ID> for ConstValue [#1169](https://github.com/async-graphql/async-graphql/pull/1169)
- Fixes [#1192](https://github.com/async-graphql/async-graphql/issues/1192)

# [5.0.4]

- Fix named_list_nn [#1172](https://github.com/async-graphql/async-graphql/pull/1172)
- Add `DynamicRequestExt::root_value` to specify the root value for the request
- Change `CustomValidator::check` returns error type from `String` to `InputValueError<T>`.
- Add support that custom validators can set error extensions. [#1174](https://github.com/async-graphql/async-graphql/issues/1174)

# [5.0.3]

- Fixes [#1163](https://github.com/async-graphql/async-graphql/issues/1163)
- Fixes [#1161](https://github.com/async-graphql/async-graphql/issues/1161)

# [5.0.2]

- Fixes [#1157](https://github.com/async-graphql/async-graphql/issues/1157)

# [5.0.1]

- Add boolean dynamic ValueAccessor method [#1153](https://github.com/async-graphql/async-graphql/pull/1153)

# [5.0.0]

- Update MSRV to `1.60.0`
- [async-graphql-axum] bump axum from `0.5.1` to `0.6.0` [#1106](https://github.com/async-graphql/async-graphql/issues/1106)

# [5.0.0-alpha.5]

- Fixes [#1138](https://github.com/async-graphql/async-graphql/issues/1138)
- Fixes [#1140](https://github.com/async-graphql/async-graphql/issues/1140)
- Add `dynamic::Scalar::validator` method to set value validator.

# [5.0.0-alpha.4]

- Add support to federation(v2) for dynamic schema

# [5.0.0-alpha.3]

- Simplified way to create type reference `dynamic::TypeRef`

# [5.0.0-alpha.2]

- Keep object 'implements' order stable in SDL export [#1142](https://github.com/async-graphql/async-graphql/pull/1142)
- Fix regression on `ComplexObject` descriptions [#1141](https://github.com/async-graphql/async-graphql/pull/1141)

# [5.0.0-alpha.1]

- Add support for dynamic schema
- Add `tempfile` feature, enabled by default

# [4.0.17]

- Add support for using `Union` and `OneofObject` on the same struct [#1116](https://github.com/async-graphql/async-graphql/issues/1116)

# [4.0.16]

- Add credentials to GraphiQL 2 [#1105](https://github.com/async-graphql/async-graphql/pull/1105)
- Add TypeName support for InputObject [#1110](https://github.com/async-graphql/async-graphql/pull/1110)
- Fix error message [#1058](https://github.com/async-graphql/async-graphql/pull/1058)
- Add TypeName support for Enum, Union, OneofInputObject, Subscription, MergedObject, MergedSubscription, Scalar, Interface, Directive
- Fixes [#1052](https://github.com/async-graphql/async-graphql/issues/1052)
- Implement `CustomValidator<T>` for `F: Fn(&T) -> Result<(), E: Into<String>>`
- Add `validator` attribute to `InputObject` macro [#1072](https://github.com/async-graphql/async-graphql/issues/1072)

# [4.0.15]

- Dynamic Document Title for GraphiQL v2 and GraphQL Playground [#1099](https://github.com/async-graphql/async-graphql/pull/1099)
- Skip tracing for introspection queries. [#841](https://github.com/async-graphql/async-graphql/issues/841)
- Add `SchemaBuilder::disable_suggestions` method to disable field suggestions. [#1101](https://github.com/async-graphql/async-graphql/issues/1101)

# [4.0.14]

- Implement a simple approach to using the link directive. [#1060](https://github.com/async-graphql/async-graphql/pull/1060)
- docs: Update federation docs with examples of each directive. [#1080](https://github.com/async-graphql/async-graphql/pull/1080)
- Add support for parse request from query string. [#1085](https://github.com/async-graphql/async-graphql/issues/1085)

# [4.0.13]

- Compare to expected schema [#1048](https://github.com/async-graphql/async-graphql/pull/1048)
- docs: readme flair [#1054](https://github.com/async-graphql/async-graphql/pull/1054)
- Remove `bson-uuid` feature [#1032](https://github.com/async-graphql/async-graphql/issues/1032)
- Add `no_cache` for `cache_control` attribute [#1051](https://github.com/async-graphql/async-graphql/issues/1051)
- Resurrect code generation through tests [#1062](https://github.com/async-graphql/async-graphql/pull/1062)
- Support for primitive type in CursorType [#1049](https://github.com/async-graphql/async-graphql/pull/1049)
- Add `SDLExportOptions::include_specified_by` method to enable `specifiedBy` directive [#1065](https://github.com/async-graphql/async-graphql/issues/1065)

# [4.0.12]

- Update MSRV to `1.59.0`
- Support `@specifiedBy` directive in SDL export [#1041](https://github.com/async-graphql/async-graphql/pull/1041)
- Add GraphiQL v2 [#1044](https://github.com/async-graphql/async-graphql/pull/1044)
- Export SDL: consistently avoid trailing spaces [#1043](https://github.com/async-graphql/async-graphql/pull/1043)

# [4.0.11]

- Define `override` directive on fields [#1029](https://github.com/async-graphql/async-graphql/pull/1029)
- Add `@tag` support [#1038](https://github.com/async-graphql/async-graphql/pull/1038)
- Export SDL: avoid trailing space for scalar definitions [#1036](https://github.com/async-graphql/async-graphql/pull/1036)
- Fixes [#1039](https://github.com/async-graphql/async-graphql/issues/1039)

# [4.0.10]

- Fixes extension `request.data(X)` being lost in the resolver [#1018](https://github.com/async-graphql/async-graphql/pull/1018)
- Add Apollo federation `@shareable` directive support [#1025](https://github.com/async-graphql/async-graphql/pull/1025)
- Add Apollo Federation `@inaccessible` directive support [#1026](https://github.com/async-graphql/async-graphql/pull/1026)

# [4.0.9]

- `on_connection_init` takes `FnOnce` instead of `Fn` [#1022](https://github.com/async-graphql/async-graphql/issues/1022#issuecomment-1214575590)

# [4.0.8]

- Add tracing to dataloader methods when the tracing feature is enabled. [#996](https://github.com/async-graphql/async-graphql/pull/996)

# [4.0.7]

- Limit parser recursion depth to `64`.

# [4.0.6]

- Limit execution recursion depth to `32` by default.

# [4.0.5]

- Fix serializing of JSON default values [#969](https://github.com/async-graphql/async-graphql/issues/969)
- Bump `rocket-0.5.0-rc.1` to `rocket-0.5.0-rc.2` for `async-graphql-rocket` [#968](https://github.com/async-graphql/async-graphql/pull/968)
- Implement `Default` for `StringNumber` [#980](https://github.com/async-graphql/async-graphql/issues/980)
- Implement `Guard` for `Fn`
- Fix impossible to specify both `name` and `input_name` [#987](https://github.com/async-graphql/async-graphql/issues/987)

# [4.0.4] 2022-6-25

- Bump Actix-web from `4.0.1` to `4.1.0`
- Add a `prefer_single_line_descriptions` option on `SDLExportOptions` [#955](https://github.com/async-graphql/async-graphql/pull/955)
- Fixes [#957](https://github.com/async-graphql/async-graphql/issues/957)
- Fixes [#943](https://github.com/async-graphql/async-graphql/issues/943)

# [4.0.3] 2022-6-20

- Custom error type in axum request extractor [#945](https://github.com/async-graphql/async-graphql/pull/945)
- Add nodes exposure on `ConnectionType` so nesting through edges isn't always needed. [#952](https://github.com/async-graphql/async-graphql/pull/952)
- Make email-validator optional [#950](https://github.com/async-graphql/async-graphql/pull/950)

# [4.0.2] 2022-6-10

- Expose `Edge::node` to allow better testing. [#933](https://github.com/async-graphql/async-graphql/pull/933)
- Integrate with the [`bigdecimal` crate](https://crates.io/crates/bigdecimal). [#926](https://github.com/async-graphql/async-graphql/pull/926)
- Improve the examples in the book. [#940](https://github.com/async-graphql/async-graphql/pull/940)
- Fixed [#941](https://github.com/async-graphql/async-graphql/issues/941)
- Fixed [#848](https://github.com/async-graphql/async-graphql/issues/848)
- Bump `darling` from `0.13.0` to `0.14.0` [#939](https://github.com/async-graphql/async-graphql/pull/939)
- Fixed [#9461](https://github.com/async-graphql/async-graphql/issues/946)

# [4.0.1] 2022-5-24

- Add `Schema::build_with_ignore_name_conflicts` method to specifies a list to ignore type conflict detection.

# [4.0.0] 2022-5-17

- Implement the `ConnectionNameType` and `EdgeNameType` traits to specify GraphQL type names for `Connection` and `Edge`, which can be automatically generated using `DefaultConnectionName` and `DefaultEdgeName`.
- Add `#[non_exhaustive]` attribute to Request/Response types.
- Introduce ability to pre-parse Request's query. [#891](https://github.com/async-graphql/async-graphql/pull/891)
- Add `introspection-only` mode. [#894](https://github.com/async-graphql/async-graphql/pull/894)
- Add `bson-uuid` feature to implement `ScalarType` for `bson::Uuid`. [#875](https://github.com/async-graphql/async-graphql/pull/875)
- Bump `regex` crate from `1.4.5` to `1.5.5`. [#862](https://github.com/async-graphql/async-graphql/pull/862)
- Bump `chrono-tz` crate from `0.5.3` to `0.6.1`. [#831](https://github.com/async-graphql/async-graphql/pull/831)
- Move the pest parser code generation step into a test. [#901](https://github.com/async-graphql/async-graphql/pull/901)
- Update `log` to version `0.4.16`. [#903](https://github.com/async-graphql/async-graphql/pull/903)
- Added impl of `CursorType` for floats [#897](https://github.com/async-graphql/async-graphql/pull/897)
- Implement `OutputType` for `tokio::sync::RwLock` and `tokio::sync::Mutex`. [#896](https://github.com/async-graphql/async-graphql/pull/896)
- Bump [`uuid`](https://crates.io/crates/uuid) to `1.0.0`. [#907](https://github.com/async-graphql/async-graphql/pull/907/files)
- Add some options for exporting SDL. [#877](https://github.com/async-graphql/async-graphql/issues/877)
- Cache parsed `ExecuteDocument` in APQ. [#919](https://github.com/async-graphql/async-graphql/issues/919)
- Fixed `OneofObject` restriction on inner types being unique. [#923](https://github.com/async-graphql/async-graphql/issues/923)

# [3.0.38] 2022-4-8

- Update Axum integration to Axum 0.5.1 [#883](https://github.com/async-graphql/async-graphql/pull/883)
- Support macro type in enum variant. [#884](https://github.com/async-graphql/async-graphql/pull/884)
- Introduce process_with for input object [#817](https://github.com/async-graphql/async-graphql/pull/817)
- Add `MaybeUndefined::update_to` method. [#881](https://github.com/async-graphql/async-graphql/issues/881)

# [3.0.37] 2022-3-30

- Panics when the same Rust type has the same name. [#880](https://github.com/async-graphql/async-graphql/issues/880)

# [3.0.36] 2022-3-22

- Generate `@deprecated` to SDL. [#874](https://github.com/async-graphql/async-graphql/issues/874)
- Expose `Connection::edges`. [#871](https://github.com/async-graphql/async-graphql/issues/871)

# [3.0.35] 2022-3-14

- Make `HashMap` more generics for `InputOutput` and `OutputType`.
- Add support `group` attribute to Object/SimpleObject/ComplexObject/Subscription macros. [#838](https://github.com/async-graphql/async-graphql/issues/838)
- Fixed recursive generic input objects failing to compile. [#859](https://github.com/async-graphql/async-graphql/issues/859)
- Add `ErrorExtensionValues::get` method. [#855](https://github.com/async-graphql/async-graphql/issues/855)

# [3.0.34] 2022-3-5

- Export `@oneOf` directive to SDL when Oneof type is defined. [#766](https://github.com/async-graphql/async-graphql/issues/766)

# [3.0.33] 2022-3-4

- Add support for oneof field on object. [#766](https://github.com/async-graphql/async-graphql/issues/766)

# [3.0.32] 2022-3-4

- Bump `Actix-web` from `4.0.0-rc.3` to `4.0.1`.

# [3.0.31]

- Add `OneOfObject` macro to support for oneof input object.
- Bump actix-web from `4.0.0-rc.2` to `4.0.0-rc.3`.

# [3.0.30] 2022-2-15

- Implement `ScalarType` for `time::Date`. [#822](https://github.com/async-graphql/async-graphql/pull/822)

# [3.0.29] 2022-2-6

- Pass context to resolvers with flatten attribute. [#813](https://github.com/async-graphql/async-graphql/pull/813)
- Add support for using both `ComplexObject` and `InputObject`.
- Bump `Actix-web` from `4.0.0-beta.19` to `4.0.0-rc.2`.

# [3.0.28] 2022-1-30

- Implement `InputType` and `OutputType` for `Box<[T]>` and `Arc<[T]>`. [#805](https://github.com/async-graphql/async-graphql/issues/805)

# [3.0.27] 2022-1-28

- Fix possible stack overflow in validator, thanks @quapka.

# [3.0.26] 2022-1-26

- Add `skip_input` attribute to `InputObject` macro, `skip_output` attribute to `SimpleObject` macro.

# [3.0.25] 2022-1-24

- Fixed some integrations overwritten HTTP headers. [#793](https://github.com/async-graphql/async-graphql/issues/793)
- Fixed variable type not checked when given a default value. [#795](https://github.com/async-graphql/async-graphql/pull/795)

# [3.0.24] 2022-1-24

- Remove `'static` bound for `impl From<T> for Error`.

# [3.0.23] 2022-1-19

- Bump hashbrown from `0.11.2` to `0.12.0`.
- Implement `InputType` for `Box<str>` and `Arc<str>`. [#792](https://github.com/async-graphql/async-graphql/issues/792)
- Add scalars for the `time` crate's datetime types. [#791](https://github.com/async-graphql/async-graphql/pull/791)
- Add `DataContext` trait. [#786](https://github.com/async-graphql/async-graphql/pull/786)

## [3.0.22] 2022-1-11

- Add support `flatten` attribute for `SimpleObject`, `ComplexObject` and `Object` macros. [#533](https://github.com/async-graphql/async-graphql/issues/533)
- Actix integration: cbor response support + error handling improvements [#784](https://github.com/async-graphql/async-graphql/pull/784)

## [3.0.21] 2022-1-11

- Add `Union` and `Interface` support for trait objects. [#780](https://github.com/async-graphql/async-graphql/issues/780)

## [3.0.20] 2022-1-5

- Bump `lru` to `0.7.1`. [#773](https://github.com/async-graphql/async-graphql/pull/773)
- Align `indexmap` version to `1.6.2`. [#776](https://github.com/async-graphql/async-graphql/pull/776)
- Bump actix-web from `4.0.0-beta.18` to `4.0.0-beta.19`.
- Fix the generic `SimpleObject` can't define the lifetimes. [#774](https://github.com/async-graphql/async-graphql/issues/774)

## [3.0.19]

- Add `InputType` / `OutputType` support for `hashbrown` crate.
- Bump actix-web from `4.0.0-beta.14` to `4.0.0-beta.18`. [#768](https://github.com/async-graphql/async-graphql/pull/768)

## [3.0.18]

- Federation's `_Entity` should not be sent if empty as it's in conflict with [GraphQL Union type validation](https://spec.graphql.org/draft/#sec-Unions.Type-Validation) [#765](https://github.com/async-graphql/async-graphql/pull/765).
- Fix field guards not working on `ComplexObject`. [#767](https://github.com/async-graphql/async-graphql/issues/767)

## [3.0.17]

- Bump poem to `1.2.2`.

## [3.0.16]

- Bump poem to `1.2.1`.

## [3.0.15]

- Bump actix-web from `4.0.0-beta.11` to `4.0.0-beta.14`.

## [3.0.14]

- [async-graphql-axum] bump axum from `0.3` to `0.4`.

## [3.0.13]

- No longer assumes that a subscription stream that failed to resolve has ended. [#744](https://github.com/async-graphql/async-graphql/issues/744)
- Rework to implement `InputType` and `OutputType` for `HashMap` and `BTreeMap`.

## [3.0.12]

- Fix possible deadlock in dataloader. [#555](https://github.com/async-graphql/async-graphql/issues/555)
- Add some helper methods for `BatchRequest`.
  - BatchRequest::iter
  - BatchRequest::iter_mut
  - BatchRequest::variables
  - BatchRequest::data
  - BatchRequest::disable_introspection
- Fix implicit interfaces not being exposed via the \_\_schema introspection. [#741](https://github.com/async-graphql/async-graphql/pull/741)

## [3.0.11]

- Fix panic on f32-64::INFINITE/f32-64::NEG_INFINITE/f32-64::NAN output. [#735](https://github.com/async-graphql/async-graphql/issues/735)

## [3.0.10]

- Fix the custom validator cannot work on `Option<Vec<T>>`.

## [3.0.9]

- Fix the validator cannot work on `Option<Vec<T>>`.

## [3.0.8]

- `#[graphql(validator(list))]` no longer applies to `max_items` and `min_items`.
- Implement `InputValue`/`OutputValue` for `serde_json::Value`.
- Add support for `SmolStr` via a feature. [#730](https://github.com/async-graphql/async-graphql/pull/730)

## [3.0.7]

- Fix error extensions cause stack overflow. [#719](https://github.com/async-graphql/async-graphql/issues/719)

## [3.0.6]

- Custom directives. [Book](https://async-graphql.github.io/async-graphql/en/custom_directive.html)

## [3.0.5]

- Remove skipped fields from the document before executing the query.
- Add `isRepeatable` field to `__Directive` - [GraphQL - October 2021]

## [3.0.4]

- Remove `OutputJson` because `Json` can replace it.
- Allowed use validators on wrapper types, for example: `Option<T>`, `MaybeUnefined<T>`.

## [3.0.3]

- [integrations] Make `GraphQLWebSocket::new` use generic stream.
- [integrations] Add `GraphQLWebSocket::new_with_pair` method.

## [3.0.2]

- Add `url`, `regex` and `ip` validators.

## [3.0.1]

- Remove the `ctx` parameter of `CustomValidator::check`. [#710](https://github.com/async-graphql/async-graphql/issues/710)

## [3.0.0-alpha.2]

- Change the signature of the `connection::query` function to allow the callback to use any type that implements `Into<Error>`.
- Remove `ResolverError` and use `Error::new_with_source` instead.
- Add `ErrorExtensionValues::unset` method.
- Use the `SimpleObject` macro and the `InputObject` macro at the same time.
- Types that are not referenced will be hidden in introspection.
- Make the API of integrations is more consistent.
- Remove `async-graphql-tide`.
- Rework validators. [Book](https://async-graphql.github.io/async-graphql/en/input_value_validators.html)
- Rework guards. [Book](https://async-graphql.github.io/async-graphql/en/field_guard.html)

## [2.11.3]

- Implemented CursorType for i32/i64. [#701](https://github.com/async-graphql/async-graphql/pull/701)
- An error is returned when the number fails to parse. [#704](https://github.com/async-graphql/async-graphql/issues/704)
- Fix Federation entity union is empty during schema introspection. [#700](https://github.com/async-graphql/async-graphql/issues/700)

## [2.11.2]

- Fix the problem that `EmptyMutation` may cause when used in `MergedObject`. [#694](https://github.com/async-graphql/async-graphql/issues/694)
- If a GraphQL name conflict is detected when creating schema, it will cause panic. [#499](https://github.com/async-graphql/async-graphql/issues/499)

## [2.11.1]

- Add `chrono::Duration` custom scalar. [#689](https://github.com/async-graphql/async-graphql/pull/689)
- Implement `From<Option<Option<T>>>` for `MaybeUndefined<T>`.
- Add `MaybeUndefined::as_opt_ref`, `MaybeUndefined::as_opt_deref`, `MaybeUndefined::map`, `MaybeUndefined::map_value`, `MaybeUndefined::contains`, `MaybeUndefined::contains_value`, and `MaybeUndefined::transpose` methods.
- Made `MaybeUndefined::is_undefined`, `MaybeUndefined::is_null`, `MaybeUndefined::is_value`, `MaybeUndefined::value` and `MaybeUndefined::as_opt_ref` const.
- Add `ResolverError` type. [#671](https://github.com/async-graphql/async-graphql/issues/671)
- [async-graphql-axum] Bump axum from `0.2.5` to `0.3`.
- [async-graphql-poem] Export the HTTP headers in the `Context`.

## [2.11.0]

- Use Rust `2021` edition.
- Subscription typename - [GraphQL - October 2021] [#681](https://github.com/async-graphql/async-graphql/issues/681)
- Allow directive on variable definition - [GraphQL - October 2021] [#678](https://github.com/async-graphql/async-graphql/issues/678)
- Specified By - [GraphQL - October 2021] [#677](https://github.com/async-graphql/async-graphql/issues/677)
- Add `specified_by_url` for `Tz`, `DateTime<Tz>`, `Url`, `Uuid` and `Upload` scalars.
- Number value literal lookahead restrictions - [GraphQL - October 2021] [#685](https://github.com/async-graphql/async-graphql/issues/685)

## [2.10.8]

- [async-graphql-poem] Bump poem to `1.0.13`.

## [2.10.6]

- Add derived for object & simple object & complex object. [#667](https://github.com/async-graphql/async-graphql/pull/667) [#670](https://github.com/async-graphql/async-graphql/pull/670)
- Respect query object field order. [#612](https://github.com/async-graphql/async-graphql/issues/612)

## [2.10.5]

- Bump poem from `0.6.6` to `1.0.7`.

## [2.10.4]

- Implement `Default` for ID #659.
- Implement `ScalarType` for `bson::Bson` and `bson::Document`. [#661](https://github.com/async-graphql/async-graphql/pull/661)
- Add `CharsMinLength` and `CharsMaxLength` validators. [#656](https://github.com/async-graphql/async-graphql/pull/656)
- Fix the `Subscription` macro to work on Rust 2021. [#665](https://github.com/async-graphql/async-graphql/pull/665)

## [2.10.3]

- Add `visible` macro argument for union type. [#655](https://github.com/async-graphql/async-graphql/pull/655)

## [2.10.2]

- Add concrete names support for `Object` macro. [#633](https://github.com/async-graphql/async-graphql/issues/633)
- Add `Lookahead::selection_fields` method. [#643](https://github.com/async-graphql/async-graphql/pull/643)

## [2.10.1]

- Add `DataLoader::enable_all_cache` and `DataLoader::enable_cache` methods. [#642](https://github.com/async-graphql/async-graphql/issues/642)
- Change the execution order of `chain` and `race` guards. [#614](https://github.com/async-graphql/async-graphql/issues/614)
- Change log level from `error` to `info`. [#518](https://github.com/async-graphql/async-graphql/issues/518)

## [2.10.0]

- Add support for `graphql-ws` pings. [#635](https://github.com/async-graphql/async-graphql/issues/635)
- Add feature gate `websocket` for async-graphql-tide. [#636](https://github.com/async-graphql/async-graphql/issues/636)
- Implement GraphQL enum to `Value` conversion. [#617](https://github.com/async-graphql/async-graphql/issues/617)
- Implement `ScalarType` for `HashMap`/`BTreeMap` to use `ToString`/`FromStr`. [#585](https://github.com/async-graphql/async-graphql/issues/585)

## [2.9.15]

- Added Axum error handling. [#629](https://github.com/async-graphql/async-graphql/pull/629)
- Bump bson from `2.0.0-beta.1` to `2.0.0`. [#628](https://github.com/async-graphql/async-graphql/pull/628)

## [2.9.14]

- Add support for [serde_cbor](https://crates.io/crates/serde_cbor). [#619](https://github.com/async-graphql/async-graphql/pull/619)

## [2.9.13]

- Released [`Axum`](https://github.com/tokio-rs/axum) integration. [`async-graphql-axum`](https://crates.io/crates/async-graphql-axum)

## [2.9.12]

- Add integration for [`Poem`](https://github.com/poem-web/poem).
- Ignore items flagged `@skip` in `SelectionField` and `Lookahead`. [#605](https://github.com/async-graphql/async-graphql/pull/605)

## [2.9.11]

- Implement `From<MaybeUndefined<T>> for Option<Option<T>>`. [#599](https://github.com/async-graphql/async-graphql/issues/599)
- Add human readable for serializer. [#604](https://github.com/async-graphql/async-graphql/pull/604)

## [2.9.10]

- Change `GraphQLPlaygroundConfig::with_setting` to accept `impl Into<Value>` [#583](https://github.com/async-graphql/async-graphql/issues/583)
- Remove unnecessary unwrap in multipart handler [#594](https://github.com/async-graphql/async-graphql/pull/594)

## [2.9.9]

- Add binary types to `ConstValue` and `Value`. [#569](https://github.com/async-graphql/async-graphql/issues/569)
- Implemented `OutputType` for [Bytes](https://docs.rs/bytes/1.0.1/bytes/struct.Bytes.html).
- Changed Lookahead to support multiple fields. [#574](https://github.com/async-graphql/async-graphql/issues/574)
- Implement `TryFrom<&[SelectionField<'a>]>` for `Lookahead<'a>`. [#575](https://github.com/async-graphql/async-graphql/issues/575)
- Attach custom HTTP headers to the response when an error occurs. [#572](https://github.com/async-graphql/async-graphql/issues/572)
- Allow field visible to support paths. [#578](https://github.com/async-graphql/async-graphql/pull/578)
- Add `list` attribute to the input value validator. [#579](https://github.com/async-graphql/async-graphql/issues/579)

## [2.9.8]

- Add Extensions in Error of `InputValueValidator`. [#564](https://github.com/async-graphql/async-graphql/pull/564)

- Fix SDL print is not stable. [#547](https://github.com/async-graphql/async-graphql/issues/547)

## [2.9.7]

- Add support for generic `ComplexObject`. [#562](https://github.com/async-graphql/async-graphql/pull/562)

## [2.9.6]

- Implement `From<SelectionField>` for `Lookahead`. [#557](https://github.com/async-graphql/async-graphql/issues/557)
- Add Decimal scalar (from `rust_decimal` crate) [#559](https://github.com/async-graphql/async-graphql/pull/559)

## [2.9.5]

- Allows to get the actual field name and alias in `ResolveInfo`. [#551](https://github.com/async-graphql/async-graphql/issues/551)

## [2.9.4]

- Fix the bug that `MergedObject` may cause panic. [#539](https://github.com/async-graphql/async-graphql/issues/539#issuecomment-862209442)

## [2.9.3]

- Bump upstream crate `bson` from `v1.2.0` to `v2.0.0-beta.1`. [#516](https://github.com/async-graphql/async-graphql/pull/516)

- Add `serial` attribute for `Object`, `SimpleObject` and `MergedObject` macros. [#539](https://github.com/async-graphql/async-graphql/issues/539)

- Remove the `static` constraint of the `receive_body` and `receive_batch_body` functions. [#544](https://github.com/async-graphql/async-graphql/issues/544)

- Implement `InputType` and `OutputType` for `[T; N]` array.

## [2.9.2]

- Allow field guards to support paths. [#536](https://github.com/async-graphql/async-graphql/issues/536)
- Add the `operation_name` to `Extension::execute` method. [#538](https://github.com/async-graphql/async-graphql/issues/538)

## [2.9.1]

- Rework error propagation. [#531](https://github.com/async-graphql/async-graphql/issues/531)

## [2.9.0]

- Add support for returning multiple resolver errors. [#531](https://github.com/async-graphql/async-graphql/issues/531)

- Bump upstream crate `multer` from `v1.2.2` to `v2.0.0`.

- Aligned NaiveDateTime formatting with DateTime. [#535](https://github.com/async-graphql/async-graphql/pull/535)

## [2.8.6]

- Allow the ability to set GraphQL Playground settings. [#508](https://github.com/async-graphql/async-graphql/pull/508)

- WebSocket is now generic in graphql_subscription_upgrade functions. [#530](https://github.com/async-graphql/async-graphql/pull/530)

- Removed `Copy` trait from initializer in `graphql_subscription_with_data`. [#530](https://github.com/async-graphql/async-graphql/pull/530)

## [2.8.5]

- If `InputObject` contains an unnamed field, the correct error message will be given. [#498](https://github.com/async-graphql/async-graphql/issues/498)

- Added `Websocket::with_message_stream` for client message customization. [#501](https://github.com/async-graphql/async-graphql/pull/501)

- Added the `Secret` type using [secrecy](https://crates.io/crates/secrecy) crate.

## [2.8.4]

- Fix the problem that the `ComplexObject` macro cannot work due to the `secret` attribute.

## [2.8.3]

- Fixed an error in exporting Federation SDL.

## [2.8.2]

- Now when the resolver returns the `Result` type, `E` can be all types that implement `async_graphql::Into<Error>`.

## [2.8.1]

### Fixed

- Fix stack overflow during Registry::create_type for recursive type while running Schema::build. [#474](https://github.com/async-graphql/async-graphql/issues/474)

### Added

- Add `secret` attribute for arguments, they will not appear in the log.

```rust
#[Object]
impl Query {
    async fn login(&self, username:String, #[graphql(secret)] password: String) -> i32 {
        todo!()
    }
}
```

## [2.8.0]

### Changed

- Rework `Extension`, now fully supports asynchronous, better to use than before, and can achieve more features, it contains a lot of changes. _(if you don't have a custom extension, it will not cause the existing code to fail to compile)_

### Added

- Add `async_graphql_warp::graphql_protocol`, `async_graphql_warp::graphql_subscription_upgrade` and `async_graphql_warp::graphql_subscription_upgrade_with_data` to control WebSocket subscription more finely.

## [2.7.4]

- Add the `BuildHasher` generic parameter to `dataloader::HashMapCache` to allow custom hashing algorithms. [#455](https://github.com/async-graphql/async-graphql/issues/455)

## [2.7.3]

## Added

- Add cache support for DataLoader. [#455](https://github.com/async-graphql/async-graphql/issues/455)
- Implements `ScalarType` for `serde_json::Value`.
- Add `SelectionField::alias` and `SelectionField::arguments` methods.

## Fixed

- Prevent Warp WS Close, Ping, and Pong messages from being parsed as GraphQL [#459](https://github.com/async-graphql/async-graphql/pull/459)
- Fix Schema::sdl() does not include subscription definitions. [#464](https://github.com/async-graphql/async-graphql/issues/464)

## [2.7.2]

## Removed

- Remove `SchemaBuilder::override_name` method. [#437](https://github.com/async-graphql/async-graphql/issues/437)

## Added

- Add `name` and `visible` attributes for `Newtype` macro for define a new scalar. [#437](https://github.com/async-graphql/async-graphql/issues/437)
- `NewType` macro now also implements `From<InnerType>` and `Into<InnerType>`.

## [2.7.1]

- Add `Request::disable_introspection` method. [#456](https://github.com/async-graphql/async-graphql/issues/456)

## [2.7.0]

## Fixed

- Fix chrono-tz integration. [#452](https://github.com/async-graphql/async-graphql/pull/452)

## Changed

- Rework Extension & TracingExtension & OpenTelemetryExtension

## [2.6.5]

- In websocket, if the client sends `start` before `connection_init`, the connection will be immediately disconnected and return `1011` error. [#451](https://github.com/async-graphql/async-graphql/issues/451)

## [2.6.4]

- Fix docs.

## [2.6.3]

### Added

- Add `extension::OpenTelemetry`.

### Removed

- Remove `TracingConfig`, now Request span always takes the current span as the parent, so this option is no longer needed.
- Remove `multipart` feature.

### Changed

- Now all features are not activated by default.

## [2.6.2]

- Add `SchemaBuilder::enable_subscription_in_federation` method. [#449](https://github.com/async-graphql/async-graphql/issues/449)

## [2.6.1]

- Fix tracing extension doesn't work with async code. [#448](https://github.com/async-graphql/async-graphql/issues/448)

## [2.6.0]

- Add [ComplexObject](https://docs.rs/async-graphql/2.6.0/async_graphql/attr.ComplexObject.html) macro.

## [2.5.14]

- Add `DataLoader::loader` method. [#441](https://github.com/async-graphql/async-graphql/issues/441)
- Fix the validation does not work on some inline fragments.

## [2.5.13]

- Support generics in Subscription types. [#438](https://github.com/async-graphql/async-graphql/pull/438)

## [2.5.12]

- Remove unnecessary Box from WebSocket messages.
- Export subscription type to Federation SDL. (for [GraphGate](https://github.com/async-graphql/graphgate) 😁)
- Add `extends` attribute for derive macros Subscription and MergedSubscription.
- Add `SchemaBuilder::override_name` method. [#437](https://github.com/async-graphql/async-graphql/issues/437)

## [2.5.11]

- Execute `_entity` requests in parallel. [#431](https://github.com/async-graphql/async-graphql/issues/431)

## [2.5.10]

- Add descriptions for the exported Federation SDL.

## [2.5.9]

### Changed

- Moved `Variables` from `async_graphql::context::Variables` to `async_graphql::Variables`.

## [2.5.8]

### Added

- Allow the `deprecation` attribute to have no reason.

  ```rust
  #[derive(SimpleObject)]
  struct MyObject {
      #[graphql(deprecation)]
      a: i32,

      #[graphql(deprecation = true)]
      b: i32,

      #[graphql(deprecation = false)]
      c: i32,

      #[graphql(deprecation = "reason")]
      d: i32,
  }
  ```

## [2.5.7]

### Fixed

- Fix the problem that the borrowing lifetime returned by the `Context::data` function is too small.

## [2.5.6]

### Changed

- When introspection is disabled, introspection related types are no longer registered.

## [2.5.5]

### Added

- Add support for Federation [nested keys](https://www.apollographql.com/docs/federation/entities/#defining-a-compound-primary-key).

## [2.5.4]

### Fixed

- Fixed the error that the directive locations `FIELD_DEFINITION` and `ENUM_VALUE` cannot be parsed.

## [2.5.3]

### Fixed

- Fixed [#409](https://github.com/async-graphql/async-graphql/issues/409)

## [2.5.2]

### Added

- Add subscription support for tide with [tide-websockets](https://crates.io/crates/tide-websockets).

### Fixed

- Fixed the bug that can accept subscription requests during the initialization of WebSocket.
- Fixed GraphQL over WebSocket Protocol does not support ConnectionError events. [#406](https://github.com/async-graphql/async-graphql/issues/406)
