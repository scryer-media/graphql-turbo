// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What a schema of Rust types and a dynamic one have in common.

/// The methods that both kinds of schema have, with their documentation.
macro_rules! shared_methods {
    () => {
        /// What a coordinate such as `Type.field` names, or `None` if the type is there
        /// and the field is not.
        ///
        /// # Errors
        ///
        /// If what the element would be in is not there, or cannot have it.
        pub fn resolve_coordinate(
            &self,
            coordinate: $crate::registry::SchemaCoordinate<'_>,
        ) -> ::std::result::Result<
            Option<$crate::registry::SchemaElement<'_>>,
            $crate::registry::SchemaCoordinateError,
        > {
            self.0.env.registry.resolve_coordinate(coordinate)
        }

        /// Returns SDL(Schema Definition Language) of this schema.
        ///
        /// If any crate of the build activates the feature `incremental-delivery`, it has the
        /// definitions of `@defer` and `@stream`, whether or not this schema is used with them.
        pub fn sdl(&self) -> String {
            self.sdl_with_options(Default::default())
        }

        /// Returns SDL(Schema Definition Language) of this schema with options.
        pub fn sdl_with_options(&self, options: $crate::SDLExportOptions) -> String {
            self.0.env.registry.export_sdl(options)
        }

        /// Get all names in this schema, such as for a dictionary that compresses
        /// them in a protocol of your own.
        pub fn names(&self) -> Vec<String> {
            self.0.env.registry.names()
        }

        /// Access global data stored in the Schema
        pub fn data<D: ::std::any::Any + Send + Sync>(&self) -> Option<&D> {
            self.0.data()
        }

        /// Replace the queries that a schema with
        /// [`PersistedQueries::Allowlist`](crate::persisted_queries::PersistedQueries::Allowlist)
        /// runs. Requests that run already go on.
        ///
        /// Each query is parsed and checked against the schema here, and not again
        /// when it runs.
        ///
        /// # Errors
        ///
        /// Fails if one of the operations is not valid, and names all of these. Then
        /// the queries of the call before are still the ones that run.
        #[cfg(all(feature = "resolvers", feature = "persisted-queries"))]
        #[cfg_attr(docsrs, doc(cfg(feature = "persisted-queries")))]
        pub fn load_persisted_queries(
            &self,
            manifest: $crate::persisted_queries::PersistedQueryManifest,
        ) -> ::std::result::Result<(), $crate::persisted_queries::LoadError> {
            self.0.load_persisted_queries(manifest)
        }

        /// Whether the events of a subscription are resolved once for all subscribers that send
        /// it, see [`shared_subscriptions`](crate::shared_subscriptions). This is for the tests
        /// of an application: nothing else tells that a selection is no longer shared.
        ///
        /// The request is read and checked as any other, without session data. No resolver and
        /// no guard runs, and nothing is subscribed to. How many groups a topic has is not
        /// looked at.
        ///
        /// # Errors
        ///
        /// Says the first thing for which each subscriber resolves the events itself.
        #[cfg(all(feature = "resolvers", feature = "shared-subscriptions"))]
        #[cfg_attr(docsrs, doc(cfg(feature = "shared-subscriptions")))]
        pub async fn check_shared_subscription(
            &self,
            request: impl Into<$crate::Request> + Send,
        ) -> ::std::result::Result<(), $crate::shared_subscriptions::NotShared> {
            self.0.check_shared_subscription(request.into()).await
        }
    };
}

#[cfg(feature = "resolvers")]
/// What [`Executor`](crate::Executor) has, for a schema whose first field is the
/// [`SchemaInner`](super::SchemaInner).
macro_rules! executor_methods {
    () => {
        fn execute(
            &self,
            request: $crate::Request,
        ) -> impl Future<Output = $crate::Response> + Send {
            self.0.execute(request)
        }

        fn execute_batch(
            &self,
            batch_request: $crate::BatchRequest,
        ) -> impl Future<Output = $crate::BatchResponse> + Send {
            self.0.execute_batch(batch_request)
        }

        fn execute_stream(
            &self,
            request: $crate::Request,
            session_data: Option<::std::sync::Arc<$crate::Data>>,
        ) -> ::futures_util::stream::BoxStream<'static, $crate::Response> {
            self.0
                .clone()
                .start_stream(request, session_data.unwrap_or_default())
        }

        fn limit_mode(&self) -> $crate::LimitMode {
            self.0.checks.limit_mode
        }

        fn into_any(self) -> $crate::AnyExecutor {
            $crate::AnyExecutor(self.0)
        }
    };
}

#[cfg(feature = "resolvers")]
pub(crate) use executor_methods;
pub(crate) use shared_methods;
