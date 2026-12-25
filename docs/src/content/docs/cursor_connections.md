---
title: Cursor connections
---

Relay's cursor connection specification is designed to provide a consistent method for query paging. For more details on the specification see the [GraphQL Cursor Connections Specification](https://facebook.github.io/relay/graphql/connections.htm)。

Defining a cursor connection in `graphql-turbo` is very simple, you just call the `connection::query` function and query data in the closure.

```rust
# extern crate graphql_turbo;
use graphql_turbo::*;
use graphql_turbo::types::connection::*;

struct Query;

#[Object]
impl Query {
    async fn numbers(&self,
        after: Option<String>,
        before: Option<String>,
        first: Option<i32>,
        last: Option<i32>,
    ) -> Result<Connection<usize, i32, EmptyFields, EmptyFields>> {
        query(after, before, first, last, |after, before, first, last| async move {
            let mut start = after.map(|after| after + 1).unwrap_or(0);
            let mut end = before.unwrap_or(10000);
            if let Some(first) = first {
                end = (start + first).min(end);
            }
            if let Some(last) = last {
                start = if last > end - start {
                     end
                } else {
                    end - last
                };
            }
            let mut connection = Connection::new(start > 0, end < 10000);
            connection.edges.extend(
                (start..end).into_iter().map(|n|
                    Edge::with_additional_fields(n, n as i32, EmptyFields)
            ));
            Ok::<_, graphql_turbo::Error>(connection)
        }).await
    }
}

```

## Names, descriptions and fields

A connection has the fields `pageInfo` and `edges`, which the specification asks for, and `nodes`, which it does not. `DisableNodesField` leaves `nodes` out. The traits `ConnectionNameType` and `EdgeNameType` set the names and the descriptions of the two types. A type alias keeps this in one place:

```rust
# extern crate graphql_turbo;
# use std::borrow::Cow;
use graphql_turbo::*;
use graphql_turbo::types::connection::*;

struct Page;

impl ConnectionNameType for Page {
    fn type_name<T: OutputType>() -> String { format!("{}Page", T::type_name()) }

    fn description<T: OutputType>() -> Option<Cow<'static, str>> {
        Some(format!("A page of {}s.", T::type_name()).into())
    }
}

type PageOf<T> = Connection<usize, T, EmptyFields, EmptyFields, Page, DefaultEdgeName, DisableNodesField>;

struct Query;

#[Object]
impl Query {
    async fn numbers(&self) -> PageOf<i32> { Connection::new(false, false) }
}
# let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
# assert!(schema.sdl().contains("A page of Ints."));
# assert!(!schema.sdl().contains("nodes"));
```
