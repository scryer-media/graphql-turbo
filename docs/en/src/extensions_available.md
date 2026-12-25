# Extensions available

There are a lot of available extensions in the `graphql-turbo` to empower your GraphQL Server, some of these documentations are documented here.

## Analyzer
*Available in the repository*

The `analyzer` extension will output a field containing `complexity` and `depth` in the response extension field of each query.


## Apollo Persisted Queries
*Available in the repository*

To improve network performance for large queries, you can enable this Persisted Queries extension. With this extension enabled, each unique query is associated to a unique identifier, so clients can send this identifier instead of the corresponding query string to reduce requests sizes.

This extension doesn't force you to use some cache strategy, you can choose the caching strategy you want, you'll just have to implement the `CacheStorage` trait:
```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
pub trait CacheStorage: Send + Sync + Clone + 'static {
    /// Load the query by `key`.
    fn get(&self, key: String) -> impl Future<Output = Option<String>> + Send;
    /// Save the query by `key`.
    fn set(&self, key: String, query: String) -> impl Future<Output = ()> + Send;
}
```

A query is saved once it passed the validation. A hash without a saved query is answered with an error that has the code `PERSISTED_QUERY_NOT_FOUND` in its extensions, and the client sends the query again. A server without this extension answers with `PERSISTED_QUERY_NOT_SUPPORTED`.

References: [Apollo doc - Persisted Queries](https://www.apollographql.com/docs/react/api/link/persisted-queries/)

## Apollo Tracing
*Available in the repository*

Apollo Tracing is an extension which includes analytics data for your queries. This extension works to follow the old and now deprecated [Apollo Tracing Spec](https://github.com/apollographql/apollo-tracing). If you want to check the newer Apollo Reporting Protocol, it's implemented by [graphql-turbo Apollo studio extension](https://github.com/async-graphql/async_graphql_apollo_studio_extension) for Apollo Studio.

## Apollo Studio
*Available at [graphql-turbo/async_graphql_apollo_studio_extension](https://github.com/async-graphql/async_graphql_apollo_studio_extension)*

Apollo Studio is a cloud platform that helps you build, validate, and secure your organization's graph (description from the official documentation). It's a service allowing you to monitor & work with your team around your GraphQL Schema. `graphql-turbo` provides an extension implementing the official [Apollo Specification](https://www.apollographql.com/docs/studio/setup-analytics/#third-party-support) available at [async-graphql-extension-apollo-tracing](https://github.com/async-graphql/async_graphql_apollo_studio_extension) and [Crates.io](https://crates.io/crates/async-graphql-extension-apollo-tracing).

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
