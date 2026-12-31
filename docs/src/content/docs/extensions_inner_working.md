---
title: How extensions are defined
---

Implement `Extension` to wrap individual stages of a request. Each hook receives an `ExtensionContext` and a `next` value. Call `next.run` to pass control to the remaining extensions and the underlying operation. The default hooks forward the call.

<figure class="diagram">
<figcaption>Two request hooks registered in order A, B</figcaption>
<div class="nest"><b>A</b> · start timer
<div class="nest"><b>B</b> · log request
<div class="nest"><samp>next.run(ctx).await</samp> · process request</div>
<b>B</b> · log response</div>
<b>A</b> · stop timer</div>
</figure>

An `ExtensionFactory` makes one extension for each request, so the extension can hold what belongs to the request:

```rust
# extern crate graphql_turbo;
use graphql_turbo::{*, extensions::*};
use std::{sync::Arc, time::Instant};

struct Slow;

impl ExtensionFactory for Slow {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(SlowRequest)
    }
}

struct SlowRequest;

impl Extension for SlowRequest {
    fn request<'a>(&'a self, ctx: &'a ExtensionContext<'_>, next: NextRequest<'a>) -> BoxFuture<'a, Response> {
        Box::pin(async move {
            let start = Instant::now();
            let response = next.run(ctx).await;
            if start.elapsed().as_millis() > 500 {
                eprintln!("a slow request: {:?}", start.elapsed());
            }
            response
        })
    }

    // This one has no hook for fields.
    fn has_resolve(&self) -> bool {
        false
    }
}

# struct Query;
# #[Object]
# impl Query { async fn version(&self) -> &str { "1.0" } }
let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
    .extension(Slow)
    .finish()
    .unwrap();
```

The hooks return a `BoxFuture`, so an extension needs no `async_trait`. With several extensions, the one that was added first is the outermost. `ExtensionContext::data` finds the data of the request and of the schema.

The schema checks `ExtensionFactory::is_enabled` at the start of each request. Returning `false` skips that factory for this request. Other enabled extensions still run.

## The steps of a request

### request

The whole request, if it is not a subscription. What it returns is the response.

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# use graphql_turbo::extensions::*;
# struct MyExtension;
# impl Extension for MyExtension {
fn request<'a>(&'a self, ctx: &'a ExtensionContext<'_>, next: NextRequest<'a>) -> BoxFuture<'a, Response> {
    Box::pin(async move {
        next.run(ctx).await
    })
}
# }
```

### prepare_request

It gets the `Request` before anything is done with it, and can change it or refuse it.

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# use graphql_turbo::extensions::*;
# struct MyExtension;
# impl Extension for MyExtension {
fn prepare_request<'a>(
    &'a self,
    ctx: &'a ExtensionContext<'_>,
    request: Request,
    next: NextPrepareRequest<'a>,
) -> BoxFuture<'a, ServerResult<Request>> {
    Box::pin(async move {
        next.run(ctx, request).await
    })
}
# }
```

### persisted_query

It is told what became of a request for a [persisted query](persisted_queries.md#counting), and changes nothing.

### parse_query

It makes the `ExecutableDocument` of the text. It is called for a document that the schema has [kept](run_time.md#keep-the-documents) too: `next` returns that one then.

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# use graphql_turbo::extensions::*;
# use graphql_turbo::parser::types::ExecutableDocument;
# struct MyExtension;
# impl Extension for MyExtension {
/// Called at parse query.
fn parse_query<'a>(
    &'a self,
    ctx: &'a ExtensionContext<'_>,
    // The raw query
    query: &'a str,
    // The variables
    variables: &'a Variables,
    next: NextParseQuery<'a>,
) -> BoxFuture<'a, ServerResult<std::sync::Arc<ExecutableDocument>>> {
    Box::pin(async move {
        next.run(ctx, query, variables).await
    })
}
# }
```

### validation

It checks the document against the schema, by the rules of the `validation_mode`, and against the limits. The `ValidationResult` has the complexity and the depth.

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# use graphql_turbo::extensions::*;
# struct MyExtension;
# impl Extension for MyExtension {
/// Called at validation query.
fn validation<'a>(
  &'a self,
  ctx: &'a ExtensionContext<'_>,
  next: NextValidation<'a>,
) -> BoxFuture<'a, Result<ValidationResult, Vec<ServerError>>> {
    Box::pin(async move {
      next.run(ctx).await
    })
}
# }
```

### execute

It runs the operation: the fields of a query side by side, and those of a mutation one after the other. For a subscription it is called for each event.

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# use graphql_turbo::extensions::*;
# struct MyExtension;
# impl Extension for MyExtension {
/// Called at execute query.
fn execute<'a>(
    &'a self,
    ctx: &'a ExtensionContext<'_>,
    operation_name: Option<&'a str>,
    next: NextExecute<'a>,
) -> BoxFuture<'a, Response> {
    Box::pin(async move {
        next.run(ctx, operation_name).await
    })
}
# }
```

### delivered

With the feature `incremental-delivery`, an operation can have [several responses](query_and_mutation.md#parts-that-come-later). `execute` ends with the first of them, for which `Response::has_next` is true. An extension that keeps, counts or signs whole answers has to look at that:

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# use graphql_turbo::extensions::*;
# struct Kept;
# impl Kept { fn insert(&self, _: &Response) {} }
# struct MyExtension { kept: Kept }
# impl Extension for MyExtension {
fn execute<'a>(
    &'a self,
    ctx: &'a ExtensionContext<'_>,
    operation_name: Option<&'a str>,
    next: NextExecute<'a>,
) -> BoxFuture<'a, Response> {
    Box::pin(async move {
        let response = next.run(ctx, operation_name).await;
        // Only an answer that has all of its data.
        if !response.has_next() {
            self.kept.insert(&response);
        }
        response
    })
}
# }
```

The parts belong to the response that `next` gives. An extension can change that one, as long as what a part is in stays in the data. If it returns another response, or one without data, that is the only one, and the parts are not resolved.

`delivered` is told of each response after the first one, before it is sent, and changes nothing. `Response::delivery` has what came of the parts, and `Response::all_errors` also the errors in them. `limits_used` is called once, when the last part is done, and `limits_used_so_far` for the first response of several.

### resolve

It is called for each field, and for each item of a list.

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# use graphql_turbo::extensions::*;
# struct MyExtension;
# impl Extension for MyExtension { 
/// Called at resolve field.
fn resolve<'a>(
    &'a self,
    ctx: &'a ExtensionContext<'_>,
    info: ResolveInfo<'a>,
    next: NextResolve<'a>,
) -> BoxFuture<'a, ServerResult<Option<Value>>> {
    Box::pin(async move {
        next.run(ctx, info).await
    })
}
# }
```

Being told of a field takes time, and most fields are scalars. With `has_resolve` an extension says for a request that it is for no field at all, and with `wants` which fields it is for. The answer of `wants` is kept with the document of the query, so it may depend on the schema and on how the extension was set up, and not on the request:

```rust
# extern crate graphql_turbo;
# use graphql_turbo::extensions::*;
# struct MyExtension;
# impl Extension for MyExtension {
/// `resolve` is not called for scalars and enums.
fn wants(&self, field: &FieldInfo<'_>) -> bool {
    !field.is_leaf()
}
# }
```

The field of the schema is `field.field`, which is read with functions:

```rust
# extern crate graphql_turbo;
# use graphql_turbo::extensions::*;
# struct MyExtension;
# impl Extension for MyExtension {
/// `resolve` is only called for the fields of `User` whose names start with `secret`.
fn wants(&self, field: &FieldInfo<'_>) -> bool {
    field.parent_type == "User" && field.field.name().starts_with("secret")
}
# }
```

### subscribe

It is what `request` is, for a subscription, and gets the stream of responses. So it is for each operation that comes through `Schema::execute_stream`: a query over a WebSocket, and one that can have parts that come later, have all of their responses in this stream. An extension that changes the later ones does so here.

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# use graphql_turbo::extensions::*;
# use futures_util::stream::BoxStream;
# struct MyExtension;
# impl Extension for MyExtension {
/// Called at subscribe request.
fn subscribe<'s>(
    &self,
    ctx: &ExtensionContext<'_>,
    stream: BoxStream<'s, Response>,
    next: NextSubscribe<'_>,
) -> BoxStream<'s, Response> {
    next.run(ctx, stream)
}
# }
```

## Events for many subscribers

With the feature `shared-subscriptions`, an event of a subscription can be [resolved once for many subscribers](subscription.md#one-event-for-many-subscribers). An extension may do something in its hooks that is for one of them. So a schema shares no events unless each of its extensions says how it takes part, with `ExtensionFactory::event_sharing`:

| `EventSharing` | `subscribe`, `execute`, `limits_used` | `resolve` for a shared event |
| --- | --- | --- |
| `Never`, the default | nothing is shared, so all hooks are called for each subscriber | |
| `WithoutResolve` | for each subscriber, around the shared answer | not called |
| `ResolveOnce` | for each subscriber, around the shared answer | once for all of them |

```rust
# extern crate graphql_turbo;
use graphql_turbo::{*, extensions::*};
use std::sync::Arc;

/// Nobody gets to see an address.
struct NoAddresses;

impl ExtensionFactory for NoAddresses {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(NoAddressesExtension)
    }

    // It does the same whoever asks.
    fn event_sharing(&self) -> EventSharing {
        EventSharing::ResolveOnce
    }
}

struct NoAddressesExtension;

impl Extension for NoAddressesExtension {
    fn resolve<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        info: ResolveInfo<'a>,
        next: NextResolve<'a>,
    ) -> BoxFuture<'a, ServerResult<Option<Value>>> {
        Box::pin(async move {
            let is_address = info.name == "address";
            let value = next.run(ctx, info).await?;
            Ok(if is_address { Some(Value::from("hidden")) } else { value })
        })
    }
}
```

- **Do not say `ResolveOnce` or `WithoutResolve` if `resolve` decides who sees a field.** The first subscriber would decide for the others, or nobody.
- With `ResolveOnce`, the `resolve` of a shared event is called on an instance that `create` makes for this event, and on the task that resolves it. Its context has the data of the schema and of the scope, and not that of a request.
- The data that `execute` passes to `next` does not get to the resolvers of a shared event.
- A subscriber that resolves an event itself has all hooks called, as without the feature.

`Schema::check_shared_subscription` returns `NotShared::Extension` with the name of the extension that stops the sharing.
