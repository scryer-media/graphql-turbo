---
title: Integrations
---

Choose the integration for your HTTP framework. Each adapter accepts a built schema, reads incoming requests and turns GraphQL results into HTTP responses.

- [axum](integrations_to_axum.md), with [graphql-turbo-axum](https://crates.io/crates/graphql-turbo-axum)
- [actix-web](integrations_to_actix_web.md), with [graphql-turbo-actix-web](https://crates.io/crates/graphql-turbo-actix-web)

Both integrations share [HTTP request options](http_requests.md) and support [WebSockets](websockets.md) with the `ws` feature. Both behave the same, as all of that is in `graphql-turbo` itself. For another framework, see [a server of your own](http_requests.md#a-server-of-your-own).
