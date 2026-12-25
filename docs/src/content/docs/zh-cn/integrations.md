---
title: 集成
---

两个 crate 把模式与 Web 服务器连接起来：

- [axum](integrations_to_axum.md)，使用 [graphql-turbo-axum](https://crates.io/crates/graphql-turbo-axum)
- [actix-web](integrations_to_actix_web.md)，使用 [graphql-turbo-actix-web](https://crates.io/crates/graphql-turbo-actix-web)

两者接受相同的请求，并以相同的方式回答，见 [HTTP 请求](http_requests.md)和 [WebSocket](websockets.md)。对于其他服务器，本库的模块 `http` 中有构成这两者的[各个部分](http_requests.md#自己的服务器)。
