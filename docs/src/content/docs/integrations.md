---
title: Integrations
---

Choose the integration for your HTTP framework. Each adapter accepts a built schema, reads incoming requests and turns GraphQL results into HTTP responses.

- [axum](integrations_to_axum.md), with [graphql-turbo-axum](https://crates.io/crates/graphql-turbo-axum)
- [actix-web](integrations_to_actix_web.md), with [graphql-turbo-actix-web](https://crates.io/crates/graphql-turbo-actix-web)

Both integrations share [HTTP request options](http_requests.md) and support [WebSockets](websockets.md) with the `ws` feature. For another framework, use the [HTTP helpers](http_requests.md#a-server-of-your-own) to implement the same request checks and response handling.
