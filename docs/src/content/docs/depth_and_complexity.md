---
title: Query complexity and depth
---

⚠️GraphQL provides a powerful way to query your data, but putting great
power in the hands of your API clients also exposes you to a risk of denial 
of service attacks. You can mitigate that risk with `Async-graphql` by limiting the 
complexity and depth of the queries you allow.

## Expensive Queries

Consider a schema that allows listing blog posts. Each blog post is also related to other posts.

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

It's not too hard to craft a query that will cause a very large response:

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

The size of the response increases exponentially with every other level of the `related` field. Fortunately, `Async-graphql` provides 
a way to prevent such queries.

## Limiting Query depth

The depth is the number of nesting levels of the field, and the following is a query with a depth of `3`.

```graphql
{
    a {
        b {
            c
        }
    }
}
```

You can limit the depth when creating `Schema`. If the query exceeds this limit, an error will occur and the 
message `Query is nested too deep` will be returned.

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# struct Query;
# #[Object]
# impl Query { async fn version(&self) -> &str { "1.0" } }
let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
    .limit_depth(5) // Limit the maximum depth to 5
    .finish().unwrap();
```

## Limiting Query complexity

The complexity is the number of fields in the query. The default complexity of each field is `1`. Below is a 
query with a complexity of `6`.

```graphql
{
    a b c {
        d {
            e f
        }
    }
}
```

You can limit the complexity when creating the `Schema`. If the query exceeds this limit, an error will occur 
and `Query is too complex` will be returned.

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# struct Query;
# #[Object]
# impl Query { async fn version(&self) -> &str { "1.0" } }
let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
    .limit_complexity(5) // Limit the maximum complexity to 5
    .finish().unwrap();
```

## Limits that are always there

Some limits have a default, because a short query can ask for a lot without them:

| Method | Default | Error code | Counts |
|---|---|---|---|
| `limit_selections` | 250,000 | `TOO_MANY_SELECTIONS` | The fields and fragments of the operation, or of those of a batch together. A fragment counts each time it is spread. |
| `limit_directives` | 32 | `DIRECTIVE_LIMIT_EXCEEDED` | The directives in one place: on a field, a fragment, a spread of one, a variable or the operation. |
| `limit_nested_directives` | 64 | `TOO_MANY_NESTED_DIRECTIVES` | The custom directives of a field, of the field that it is in, and so on, without `@include` and `@skip`. The resolver of a field, with all that is in it, runs inside of each of its directives, which takes stack, and much more of it in a debug build. |
| `limit_introspection_depth` | 2 | `INTROSPECTION_TOO_DEEP` | The lists `fields`, `interfaces`, `possibleTypes` and `inputFields` of an introspection query that are in each other. The queries of tools need one, and graphql-js allows two as well. |
| `limit_response_bytes` | 256 MiB | `RESPONSE_TOO_LARGE` | The length of the response with its errors, or of the responses of a batch together. Each event of a subscription counts for itself. |
| `limit_execution_errors` | 100,000 | `TOO_MANY_EXECUTION_ERRORS` | The errors of fields in a response, or in the responses of a batch. Each event of a subscription counts for itself. |
| `limit_input_values` | 10,000,000 | `TOO_MANY_INPUT_VALUES` | The input values that the request, or the batch, reads and does not have itself: a variable is read wherever it is used, and an argument for each object whose field has it. 64 bytes of text count as one, and so do 4 fields of the type of an input object. `RequestOptions::max_json_values` has the same code, and limits what the request has itself. |

When a response gets longer than `limit_response_bytes`, or has more errors than
`limit_execution_errors`, the operation ends there: no other field is resolved, and
the response has the error and no `data`. What a mutation did until then is done. An
event of a subscription has `null` for its `data` then, and the next events come.

## Custom Complexity Calculation

There are two ways to customize the complexity for non-list type and list type fields.

In the following code, the complexity of the `value` field is `5`. The complexity of the `values` field is `count * child_complexity`, 
`child_complexity` is a special variable that represents the complexity of the subquery, and `count` is the parameter of the field,
used to calculate the complexity of the `values` field, and the type of the return value must be `usize`.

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

    #[graphql(complexity = "count * child_complexity")]
    async fn values(&self, count: usize) -> i32 {
        todo!()
    }
}
```

**Note: The complexity calculation is done in the validation phase and not the execution phase,
so you don't have to worry about partial execution of over-limit queries.**
