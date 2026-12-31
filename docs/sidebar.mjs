// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

// The order of the pages. Each has its name and the name of its file in `src/content/docs/`.

const page = (label, slug) => ({ label, slug });
const group = (label, items) => ({ label, items });

export const sidebar = [
  group('Start', [
    page('Introduction', 'index'),
    page('Quickstart', 'quickstart'),
    page('Cargo features', 'features'),
    page('Migrating from async-graphql', 'migrating_from_async_graphql'),
  ]),
  group('Types', [
    page('Overview', 'typesystem'),
    page('Schema', 'define_schema'),
    page('SimpleObject', 'define_simple_object'),
    page('Object', 'define_complex_object'),
    page('Merged objects', 'merging_objects'),
    page('Derived fields', 'derived_fields'),
    page('Generics', 'generic'),
    page('Enum', 'define_enum'),
    page('Interface', 'define_interface'),
    page('Union', 'define_union'),
    page('InputObject', 'define_input_object'),
    page('OneofObject', 'define_one_of_object'),
    page('Scalars', 'scalars'),
    page('Custom scalars', 'custom_scalars'),
    page('Default value', 'default_value'),
  ]),
  group('Operations', [
    page('Queries and mutations', 'query_and_mutation'),
    page('Context', 'context'),
    page('Input value validators', 'input_value_validators'),
    page('Error handling', 'error_handling'),
    page('Error extensions', 'error_extensions'),
    page('Subscriptions', 'subscription'),
    page('Cursor connections', 'cursor_connections'),
    page('DataLoader', 'dataloader'),
  ]),
  group('Serving', [
    page('Overview', 'integrations'),
    page('Axum', 'integrations_to_axum'),
    page('Actix-web', 'integrations_to_actix_web'),
    page('HTTP requests', 'http_requests'),
    page('WebSockets', 'websockets'),
    page('GraphiQL', 'graphiql'),
    page('Persisted queries', 'persisted_queries'),
    page('Cache control', 'cache_control'),
  ]),
  group('Protecting a server', [
    page('Limits', 'limits'),
    page('Depth and complexity', 'depth_and_complexity'),
    page('Field guards', 'field_guard'),
    page('Visibility', 'visibility'),
  ]),
  group('Extending', [
    page('Extensions', 'extensions'),
    page('How extensions work', 'extensions_inner_working'),
    page('Available extensions', 'extensions_available'),
    page('Apollo Tracing', 'apollo_tracing'),
    page('Custom directives', 'custom_directive'),
    page('Apollo Federation', 'apollo_federation'),
  ]),
  group('Tooling', [
    page('SDL export', 'sdl_export'),
    page('Testing', 'testing'),
    page('Dynamic schemas', 'dynamic_schema'),
  ]),
  group('Performance', [
    page('Compile time', 'compile_time'),
    page('Run time', 'run_time'),
  ]),
  group('Reference', [
    page('Error codes', 'error_codes'),
  ]),
];
