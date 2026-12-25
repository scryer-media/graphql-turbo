---
title: 扩展
---

通过 `SchemaBuilder::extension` 注册扩展来观察或改变请求处理过程。例如，在 `request` 钩子中统计整个请求的耗时，在 `resolve` 钩子中查看各字段。

- [可用的扩展](extensions_available.md)列出已有的扩展。
- [扩展如何工作](extensions_inner_working.md)说明如何编写扩展。
