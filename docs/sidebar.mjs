// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

// The order of the pages. Each has its name in English, its name in Chinese, and the name
// of its file in `src/content/docs/`.

const named = (label, chinese) => ({ label, translations: { 'zh-CN': chinese } });
const page = (label, chinese, slug) => ({ ...named(label, chinese), slug });
const group = (label, chinese, items) => ({ ...named(label, chinese), items });

export const sidebar = [
  group('Start', '开始', [
    page('Introduction', '介绍', 'index'),
    page('Quickstart', '快速开始', 'quickstart'),
    page('Cargo features', 'Cargo 特性', 'features'),
    page('Migrating from async-graphql', '从 async-graphql 迁移', 'migrating_from_async_graphql'),
  ]),
  group('Types', '类型', [
    page('Overview', '概述', 'typesystem'),
    page('Schema', '模式 (Schema)', 'define_schema'),
    page('SimpleObject', '简单对象 (SimpleObject)', 'define_simple_object'),
    page('Object', '对象 (Object)', 'define_complex_object'),
    page('Merged objects', '合并对象 (MergedObject)', 'merging_objects'),
    page('Derived fields', '派生字段', 'derived_fields'),
    page('Generics', '泛型', 'generic'),
    page('Enum', '枚举 (Enum)', 'define_enum'),
    page('Interface', '接口 (Interface)', 'define_interface'),
    page('Union', '联合 (Union)', 'define_union'),
    page('InputObject', '输入对象 (InputObject)', 'define_input_object'),
    page('OneofObject', 'OneofObject', 'define_one_of_object'),
    page('Scalars', '标量', 'scalars'),
    page('Custom scalars', '自定义标量', 'custom_scalars'),
    page('Default value', '默认值', 'default_value'),
  ]),
  group('Operations', '操作', [
    page('Queries and mutations', '查询和变更', 'query_and_mutation'),
    page('Context', '查询上下文 (Context)', 'context'),
    page('Input value validators', '输入值校验器', 'input_value_validators'),
    page('Error handling', '错误处理', 'error_handling'),
    page('Error extensions', '错误扩展', 'error_extensions'),
    page('Subscriptions', '订阅', 'subscription'),
    page('Cursor connections', '游标连接', 'cursor_connections'),
    page('DataLoader', 'DataLoader', 'dataloader'),
  ]),
  group('Serving', '提供服务', [
    page('Overview', '概述', 'integrations'),
    page('Axum', 'Axum', 'integrations_to_axum'),
    page('Actix-web', 'Actix-web', 'integrations_to_actix_web'),
    page('HTTP requests', 'HTTP 请求', 'http_requests'),
    page('WebSockets', 'WebSocket', 'websockets'),
    page('GraphiQL', 'GraphiQL', 'graphiql'),
    page('Persisted queries', '持久化查询', 'persisted_queries'),
    page('Cache control', '查询缓存控制', 'cache_control'),
  ]),
  group('Protecting a server', '保护服务器', [
    page('Limits', '限制', 'limits'),
    page('Depth and complexity', '查询的深度和复杂度', 'depth_and_complexity'),
    page('Field guards', '字段守卫', 'field_guard'),
    page('Visibility', '可见性', 'visibility'),
  ]),
  group('Extending', '扩展功能', [
    page('Extensions', '扩展', 'extensions'),
    page('How extensions work', '扩展如何工作', 'extensions_inner_working'),
    page('Available extensions', '可用的扩展列表', 'extensions_available'),
    page('Apollo Tracing', 'Apollo Tracing 支持', 'apollo_tracing'),
    page('Custom directives', '自定义指令', 'custom_directive'),
    page('Apollo Federation', 'Apollo Federation 集成', 'apollo_federation'),
  ]),
  group('Tooling', '工具', [
    page('SDL export', '导出 SDL', 'sdl_export'),
    page('Testing', '测试', 'testing'),
    page('Dynamic schemas', '动态模式', 'dynamic_schema'),
  ]),
  group('Performance', '性能', [
    page('Compile time', '编译时间', 'compile_time'),
    page('Run time', '运行时间', 'run_time'),
  ]),
  group('Reference', '参考', [
    page('Error codes', '错误码', 'error_codes'),
  ]),
];
