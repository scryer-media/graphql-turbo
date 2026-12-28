---
title: 集成
---

根据 HTTP 框架选择集成。两个适配器都接收构建好的模式，读取传入的请求，并将 GraphQL 结果转换为 HTTP 响应。

- [axum](integrations_to_axum.md)，使用 [graphql-turbo-axum](https://crates.io/crates/graphql-turbo-axum)
- [actix-web](integrations_to_actix_web.md)，使用 [graphql-turbo-actix-web](https://crates.io/crates/graphql-turbo-actix-web)

两者共用 [HTTP 请求选项](http_requests.md)。启用 `ws` 特性后，都支持 [WebSocket](websockets.md)。两者的行为相同，因为这些都在 `graphql-turbo` 中。使用其他框架时，见[自己的服务器](http_requests.md#自己的服务器)。
