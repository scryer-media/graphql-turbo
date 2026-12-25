---
title: Integrations
---

Two crates connect a schema with a web server:

- [axum](integrations_to_axum.md), with [graphql-turbo-axum](https://crates.io/crates/graphql-turbo-axum)
- [actix-web](integrations_to_actix_web.md), with [graphql-turbo-actix-web](https://crates.io/crates/graphql-turbo-actix-web)

Both take the same requests and answer them in the same way, which [HTTP requests](http_requests.md) and [WebSockets](websockets.md) describe. For another server, the module `http` of the library has [the parts](http_requests.md#a-server-of-your-own) that these two are made of.
