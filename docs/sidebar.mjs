// The order of the pages. Each has its name in English, its name in Chinese, and the name
// of its file in `src/content/docs/`.

const named = (label, chinese) => ({ label, translations: { 'zh-CN': chinese } });
const page = (label, chinese, slug) => ({ ...named(label, chinese), slug });
const group = (label, chinese, items) => ({ ...named(label, chinese), items });

export const sidebar = [
  page('Introduction', '介绍', 'index'),
  page('Quickstart', '快速开始', 'quickstart'),
  page('Migrating from async-graphql', '从 async-graphql 迁移', 'migrating_from_async_graphql'),
  group('Type System', '类型系统', [
    page('Overview', '概述', 'typesystem'),
    page('SimpleObject', '简单对象 (SimpleObject)', 'define_simple_object'),
    group('Object', '对象 (Object)', [
      page('Overview', '概述', 'define_complex_object'),
      page('Context', '查询上下文 (Context)', 'context'),
      page('Error handling', '错误处理', 'error_handling'),
      page('Merging Objects / Subscriptions', '合并对象 (MergedObject)', 'merging_objects'),
      page('Derived fields', '派生字段', 'derived_fields'),
    ]),
    page('Enum', '枚举 (Enum)', 'define_enum'),
    page('Interface', '接口 (Interface)', 'define_interface'),
    page('Union', '联合 (Union)', 'define_union'),
    page('InputObject', '输入对象 (InputObject)', 'define_input_object'),
    page('OneofObject', 'OneofObject', 'define_one_of_object'),
    page('Scalars and error codes', '标量和错误码', 'scalars'),
    page('Default value', '默认值', 'default_value'),
    page('Generics', '泛型', 'generic'),
  ]),
  group('Schema', '定义模式 (Schema)', [
    page('Overview', '概述', 'define_schema'),
    page('Query and Mutation', '查询和变更', 'query_and_mutation'),
    page('Subscription', '订阅', 'subscription'),
    page('SDL Export', '导出 SDL', 'sdl_export'),
  ]),
  group('Utilities', '实用功能', [
    page('Overview', '概述', 'utilities'),
    page('Field guard', '字段守卫', 'field_guard'),
    page('Input value validators', '输入值校验器', 'input_value_validators'),
    page('Cache control', '查询缓存控制', 'cache_control'),
    page('Persisted queries', '持久化查询', 'persisted_queries'),
    page('Cursor connections', '游标连接', 'cursor_connections'),
    page('Error extensions', '错误扩展', 'error_extensions'),
    page('Apollo Tracing', 'Apollo Tracing 支持', 'apollo_tracing'),
    page('Query complexity and depth', '查询的深度和复杂度', 'depth_and_complexity'),
    page('Hide content in introspection', '在内省中隐藏内容', 'visibility'),
  ]),
  group('Extensions', '扩展', [
    page('Overview', '概述', 'extensions'),
    page('How extensions are working', '扩展如何工作', 'extensions_inner_working'),
    page('Available extensions', '可用的扩展列表', 'extensions_available'),
  ]),
  group('Integrations', '集成到 WebServer', [
    page('Overview', '概述', 'integrations'),
    page('Axum', 'Axum', 'integrations_to_axum'),
    page('Actix-web', 'Actix-web', 'integrations_to_actix_web'),
  ]),
  group('Advanced topics', '高级主题', [
    page('Overview', '概述', 'advanced_topics'),
    page('Custom scalars', '自定义标量', 'custom_scalars'),
    page('Optimizing N+1 queries', '优化查询（解决 N+1 问题）', 'dataloader'),
    page('Custom directive', '自定义指令', 'custom_directive'),
    page('Apollo Federation', 'Apollo Federation 集成', 'apollo_federation'),
    page('Compile time', '编译时间', 'compile_time'),
    page('Run time', '运行时间', 'run_time'),
  ]),
];
