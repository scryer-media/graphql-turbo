---
title: Query complexity and depth
---

Depth measures nesting. Complexity estimates the work a query asks for. Set both limits on the schema to reject expensive operations before any resolver runs. Neither has a default. See [Limits](limits.md) for the separate recursion and selection limits.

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

If each list returns 100 posts, this query selects 100 million titles.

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

<figure class="diagram">
<figcaption>Four lists, each with 100 items</figcaption>
<div class="growth">
<samp>posts</samp><i style="--level: 1"></i><strong>100</strong>
<samp>related</samp><i style="--level: 2"></i><strong>10,000</strong>
<samp>related</samp><i style="--level: 3"></i><strong>1,000,000</strong>
<samp>related</samp><i style="--level: 4"></i><strong>100,000,000</strong>
</div>
</figure>

Each step in bar length represents a 100-fold increase. The query has depth 5 including `title`. Its default complexity is also 5, regardless of `count`. To account for the lists, assign a cost that uses `count`.

## Limit the depth

Count the fields along the longest path from the root. Here `a → b → c` has depth 3.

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

## Introspection

The introspection query that GraphiQL sends has a depth of 15 and a complexity of 220, so lower limits refuse it. `exempt_introspection` lets it past both:

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# struct Query;
# #[Object]
# impl Query { async fn version(&self) -> &str { "1.0" } }
let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
    .limit_depth(5)
    .limit_complexity(50)
    .exempt_introspection()
    .finish().unwrap();
```

`__schema` and `__type` then cost 1 each, whatever is selected in them. All other fields of the operation count in full, and so do these two if they are not at the root. This weakens the two limits for anyone who may send introspection queries, which `limit_introspection_depth`, `limit_selections` and `limit_response_bytes` still bound.

## The complexity of a field

Set `complexity` to a fixed cost or an expression that returns `usize`. A custom expression replaces the default cost for the whole field. Include `child_complexity` to count the selected subfields.

Here `posts` costs one unit plus the cost of its selection for each requested post. Selecting only `title` costs 3 units for two posts and 4 for three. The schema accepts the first query and rejects the second.

```rust
# extern crate graphql_turbo;
use graphql_turbo::*;

#[derive(SimpleObject)]
struct Post {
    title: String,
}

struct Query;

#[Object]
impl Query {
    #[graphql(complexity = 5)]
    async fn value(&self) -> i32 {
        42
    }

    #[graphql(complexity = "1usize.saturating_add(count.saturating_mul(child_complexity))")]
    async fn posts(&self, count: usize) -> Vec<Post> {
        ["A", "B", "C"].into_iter().take(count)
            .map(|title| Post { title: title.into() })
            .collect()
    }
}

# #[tokio::main]
# async fn main() {
let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
    .limit_complexity(3)
    .finish().unwrap();

let ok = schema.execute("{ posts(count: 2) { title } }").await;
assert_eq!(ok.data, value!({ "posts": [{ "title": "A" }, { "title": "B" }] }));
let over = schema.execute("{ posts(count: 3) { title } }").await;
assert_eq!(over.errors[0].sent_code().as_deref(), Some("QUERY_TOO_COMPLEX"));
# }
```

A field that is selected on an interface has the greatest complexity that it has for one of the objects that implement the interface.

Use saturating arithmetic so a large argument cannot wrap the cost back to a small number. For a list of scalars there are no subfields, so charge for `count` directly.
