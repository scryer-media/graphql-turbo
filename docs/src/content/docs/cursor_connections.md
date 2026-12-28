---
title: Cursor connections
---

[Relay cursor connections](https://relay.dev/graphql/connections.htm) let clients page through a stable ordering. To move forward, pass the previous page's `endCursor` as `after`. To move backward, pass `startCursor` as `before`. The boundary item is excluded in both directions.

<figure class="diagram">
<figcaption>Two ways to select nodes 5 and 6</figcaption>
<samp>first: 2, after: "4"</samp>
<div class="edges"><span>3</span> <b>4</b> <strong>5</strong> <strong>6</strong> <span>7</span> <span>8</span></div>
<samp>last: 2, before: "7"</samp>
<div class="edges"><span>3</span> <span>4</span> <strong>5</strong> <strong>6</strong> <b>7</b> <span>8</span></div>
</figure>

The dashed outline marks the excluded cursor. The underlined items form the page, in the same order either way. These cursors are numbers for illustration. Clients should pass cursor strings back unchanged.

`connection::query` rejects negative `first` or `last` values and cursors it cannot decode. It passes the decoded bounds to your closure, which selects the edges and sets `hasPreviousPage` and `hasNextPage` on the connection.

```rust
# extern crate graphql_turbo;
use graphql_turbo::{*, types::connection::*};

struct Query;

#[Object]
impl Query {
    async fn numbers(
        &self,
        after: Option<String>,
        before: Option<String>,
        first: Option<i32>,
        last: Option<i32>,
    ) -> Result<Connection<usize, i32, EmptyFields, EmptyFields>> {
        const COUNT: usize = 10_000;

        query(
            after,
            before,
            first,
            last,
            |after: Option<usize>, before: Option<usize>, first: Option<usize>, last: Option<usize>| async move {
                let mut end = before.unwrap_or(COUNT).min(COUNT);
                let mut start = after.map_or(0, |after| after.saturating_add(1)).min(end);
                if let Some(first) = first {
                    end = start.saturating_add(first).min(end);
                }
                if let Some(last) = last {
                    start = end.saturating_sub(last).max(start);
                }
                let mut connection = Connection::new(start > 0, end < COUNT);
                connection.edges.extend((start..end).map(|n| Edge::new(n, n as i32)));
                Ok::<_, graphql_turbo::Error>(connection)
            },
        )
        .await
    }
}

# #[tokio::main]
# async fn main() {
let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
let query = r#"{ numbers(first: 2, after: "4") { nodes pageInfo { hasNextPage endCursor } } }"#;
assert_eq!(
    schema.execute(query).await.data,
    value!({ "numbers": { "nodes": [5, 6], "pageInfo": { "hasNextPage": true, "endCursor": "6" } } })
);
# for (arguments, nodes) in [
#     (r#"last: 2, before: "7""#, vec![5, 6]),
#     (r#"after: "18446744073709551615""#, vec![]),
#     (r#"last: 3, before: "2""#, vec![0, 1]),
#     (r#"first: 2147483647, after: "9997""#, vec![9998, 9999]),
#     (r#"before: "5", after: "7""#, vec![]),
# ] {
#     let response = schema.execute(format!("{{ numbers({arguments}) {{ nodes }} }}")).await;
#     assert_eq!(response.data, value!({ "numbers": { "nodes": nodes } }), "{arguments}");
# }
# }
```

A cursor comes from the client, so the example takes care that no number overflows and that a cursor past the end gives an empty page. `first` and `last` have no limit of their own: `Some(first.min(100))`, for example, keeps the pages small.

A type of your own is a cursor if it implements `CursorType`. `OpaqueCursor<T>` makes one of any type with JSON, and refuses a cursor whose JSON has more than 10,000 values.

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
