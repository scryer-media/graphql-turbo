---
title: Query complexity and depth
---

A short query can ask for a lot. A limit on the depth and one on the complexity refuse such a query before anything is executed. Neither is set by default, as the right number depends on the schema. [Limits](limits.md) has all the others, most of which are.

## Expensive queries

In this schema, each blog post is related to others:

```graphql
type Query {
	posts(count: Int = 10): [Post!]!
}

type Post {
	title: String!
	text: String!
	related(count: Int = 10): [Post!]!
}
```

So this query asks for a hundred million titles:

```graphql
{
    posts(count: 100) {
        related(count: 100) {
            related(count: 100) {
                related(count: 100) {
                    title
                }
            }
        }
    }
}
```

## Limit the depth

The depth is how many fields are in each other. It is `3` here:

```graphql
{
    a {
        b {
            c
        }
    }
}
```

`limit_depth` refuses a deeper one with the code `QUERY_TOO_DEEP`:

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# struct Query;
# #[Object]
# impl Query { async fn version(&self) -> &str { "1.0" } }
let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
    .limit_depth(5)
    .finish().unwrap();
```

## Limit the complexity

The complexity is the sum over all fields, each of which counts as `1` unless you say otherwise. It is `6` here:

```graphql
{
    a b c {
        d {
            e f
        }
    }
}
```

`limit_complexity` refuses a larger one with the code `QUERY_TOO_COMPLEX`:

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# struct Query;
# #[Object]
# impl Query { async fn version(&self) -> &str { "1.0" } }
let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
    .limit_complexity(5)
    .finish().unwrap();
```

## The complexity of a field

`complexity` sets that of a field: a number, or an expression that returns a `usize`. The expression can use the arguments of the field, and `child_complexity`, which is the sum of all that is selected in it.

A field with a list should count each item, as `values` does here:

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
struct Query;

#[Object]
impl Query {
    #[graphql(complexity = 5)]
    async fn value(&self) -> i32 {
        todo!()
    }

    #[graphql(complexity = "count.saturating_mul(child_complexity)")]
    async fn values(&self, count: usize) -> i32 {
        todo!()
    }
}
```

It is computed when the query is checked, so nothing of a query that is over the limit runs.
