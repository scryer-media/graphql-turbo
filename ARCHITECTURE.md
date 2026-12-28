# graphql-turbo Architecture

This document describes the internal architecture of `graphql-turbo`, and can be useful to
people wanting to contribute.

## Schema

When you create a schema, the first thing it does it asks the query, mutation and subscription types
to register themselves in the schema's list of GraphQL types called the **registry**. Those types
will then recursively register all the types that they depend on in the registry, and so on until
every single type that is used has been registered in the registry.

## Query Execution

First of all, `graphql-turbo` will use the `graphql-turbo-parser` crate (located in the `parser/`
directory) to parse the request document source. This also performs some necessary validations
such as making sure that operation (i.e. query/mutation/subscription) names are unique and that the
query does not contain an anonymous operation as well as a named one.

It then will validate the document as per the rest of GraphQL's validation rules. The `validation/`
module handles this, and it works by walking through the entire document once and notifying the
validation rules on the way to perform their validations and report errors if necessary. If
`ValidationMode::Fast` is turned on, far fewer rules are used.

The limits of a request, such as its depth and its complexity, are measured by a walk of their own, in
`validation/costs.rs`. It looks at each fragment once and keeps what it found.

At this point all the unnecessary operations (ones not selected by `operationName`) are dropped, and
we will execute just one.

At the core of all the resolver logic there are two traits: `InputType` and `OutputType`
which represent a GraphQL input value and GraphQL output value respectively. `InputType` just
requires conversions to and from `graphql_turbo::Value`. `OutputType` says what the type is called and
adds it to the registry. How a value is resolved is said by `resolver_utils::Output`, which it
requires: that gives the library a view of the value, such as a scalar to write, a list, or an object
with the table of its fields. The library reads the selection set and writes the response from it.

A field of a table has one small function that calls the resolver, and only one whose resolver waits
has a future. All of this is made by the macros and is not written by hand.
