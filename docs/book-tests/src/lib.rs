// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

// This crate exists solely to test code examples in the book's markdown files.
// It uses #[doc = include_str!(...)] so that `cargo test --doc` compiles and
// runs the embedded code blocks.
//
// See docs/book-tests/README.md for background.

#[cfg(doctest)]
mod en {
    #[doc = include_str!("../../src/content/docs/index.md")]
    mod index {}
    #[doc = include_str!("../../src/content/docs/quickstart.md")]
    mod quickstart {}
    #[doc = include_str!("../../src/content/docs/features.md")]
    mod features {}
    #[doc = include_str!("../../src/content/docs/migrating_from_async_graphql.md")]
    mod migrating_from_async_graphql {}
    #[doc = include_str!("../../src/content/docs/typesystem.md")]
    mod typesystem {}
    #[doc = include_str!("../../src/content/docs/define_schema.md")]
    mod define_schema {}
    #[doc = include_str!("../../src/content/docs/define_simple_object.md")]
    mod define_simple_object {}
    #[doc = include_str!("../../src/content/docs/define_complex_object.md")]
    mod define_complex_object {}
    #[doc = include_str!("../../src/content/docs/merging_objects.md")]
    mod merging_objects {}
    #[doc = include_str!("../../src/content/docs/derived_fields.md")]
    mod derived_fields {}
    #[doc = include_str!("../../src/content/docs/generic.md")]
    mod generic {}
    #[doc = include_str!("../../src/content/docs/define_enum.md")]
    mod define_enum {}
    #[doc = include_str!("../../src/content/docs/define_interface.md")]
    mod define_interface {}
    #[doc = include_str!("../../src/content/docs/define_union.md")]
    mod define_union {}
    #[doc = include_str!("../../src/content/docs/define_input_object.md")]
    mod define_input_object {}
    #[doc = include_str!("../../src/content/docs/define_one_of_object.md")]
    mod define_one_of_object {}
    #[doc = include_str!("../../src/content/docs/scalars.md")]
    mod scalars {}
    #[doc = include_str!("../../src/content/docs/custom_scalars.md")]
    mod custom_scalars {}
    #[doc = include_str!("../../src/content/docs/default_value.md")]
    mod default_value {}
    #[doc = include_str!("../../src/content/docs/query_and_mutation.md")]
    mod query_and_mutation {}
    #[doc = include_str!("../../src/content/docs/context.md")]
    mod context {}
    #[doc = include_str!("../../src/content/docs/input_value_validators.md")]
    mod input_value_validators {}
    #[doc = include_str!("../../src/content/docs/error_handling.md")]
    mod error_handling {}
    #[doc = include_str!("../../src/content/docs/error_extensions.md")]
    mod error_extensions {}
    #[doc = include_str!("../../src/content/docs/subscription.md")]
    mod subscription {}
    #[doc = include_str!("../../src/content/docs/cursor_connections.md")]
    mod cursor_connections {}
    #[doc = include_str!("../../src/content/docs/dataloader.md")]
    mod dataloader {}
    #[doc = include_str!("../../src/content/docs/integrations.md")]
    mod integrations {}
    #[doc = include_str!("../../src/content/docs/integrations_to_axum.md")]
    mod integrations_to_axum {}
    #[doc = include_str!("../../src/content/docs/integrations_to_actix_web.md")]
    mod integrations_to_actix_web {}
    #[doc = include_str!("../../src/content/docs/http_requests.md")]
    mod http_requests {}
    #[doc = include_str!("../../src/content/docs/websockets.md")]
    mod websockets {}
    #[doc = include_str!("../../src/content/docs/graphiql.md")]
    mod graphiql {}
    #[doc = include_str!("../../src/content/docs/persisted_queries.md")]
    mod persisted_queries {}
    #[doc = include_str!("../../src/content/docs/cache_control.md")]
    mod cache_control {}
    #[doc = include_str!("../../src/content/docs/limits.md")]
    mod limits {}
    #[doc = include_str!("../../src/content/docs/depth_and_complexity.md")]
    mod depth_and_complexity {}
    #[doc = include_str!("../../src/content/docs/field_guard.md")]
    mod field_guard {}
    #[doc = include_str!("../../src/content/docs/visibility.md")]
    mod visibility {}
    #[doc = include_str!("../../src/content/docs/extensions.md")]
    mod extensions {}
    #[doc = include_str!("../../src/content/docs/extensions_inner_working.md")]
    mod extensions_inner_working {}
    #[doc = include_str!("../../src/content/docs/extensions_available.md")]
    mod extensions_available {}
    #[doc = include_str!("../../src/content/docs/apollo_tracing.md")]
    mod apollo_tracing {}
    #[doc = include_str!("../../src/content/docs/custom_directive.md")]
    mod custom_directive {}
    #[doc = include_str!("../../src/content/docs/apollo_federation.md")]
    mod apollo_federation {}
    #[doc = include_str!("../../src/content/docs/sdl_export.md")]
    mod sdl_export {}
    #[doc = include_str!("../../src/content/docs/testing.md")]
    mod testing {}
    #[doc = include_str!("../../src/content/docs/dynamic_schema.md")]
    mod dynamic_schema {}
    #[doc = include_str!("../../src/content/docs/compile_time.md")]
    mod compile_time {}
    #[doc = include_str!("../../src/content/docs/run_time.md")]
    mod run_time {}
    #[doc = include_str!("../../src/content/docs/error_codes.md")]
    mod error_codes {}
}
