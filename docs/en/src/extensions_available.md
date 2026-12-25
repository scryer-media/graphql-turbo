# Extensions available

There are a lot of available extensions in the `graphql-turbo` to empower your GraphQL Server, some of these documentations are documented here.

## Analyzer
*Available in the repository*

The `analyzer` extension will output a field containing `complexity` and `depth` in the response extension field of each query.

## Apollo Tracing
*Available in the repository*

Apollo Tracing is an extension which includes analytics data for your queries. This extension works to follow the old and now deprecated [Apollo Tracing Spec](https://github.com/apollographql/apollo-tracing).

## Logger
*Available in the repository*

Logger is a simple extension allowing you to add some logging feature to `graphql-turbo`. It's also a good example to learn how to create your own extension. 

## OpenTelemetry
*Available in the `graphql-turbo-extras` crate*

OpenTelemetry is an extension providing an integration with the [opentelemetry crate](https://crates.io/crates/opentelemetry) to allow your application to capture distributed traces and metrics from `graphql-turbo`. 

This extension is available in the [`graphql-turbo-extras`](https://crates.io/crates/graphql-turbo-extras) crate. See the [extras crate README](https://github.com/async-graphql/async-graphql/tree/master/extras) for installation instructions and usage examples.

## Tracing
*Available in the repository*

Tracing is a simple extension allowing you to add some tracing feature to `graphql-turbo`. A little like the `Logger` extension. 
