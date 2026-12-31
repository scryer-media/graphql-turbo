// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What is set on a schema in the same way, whether its types are of Rust or made at run
//! time.

use std::sync::Arc;

use crate::{
    CustomDirectiveFactory,
    context::Data,
    registry::{Registry, SchemaError, Text},
    schema::{Checks, ErrorMapper, IntrospectionMode, SchemaEnvInner},
    validation::Limits,
};
#[cfg(feature = "resolvers")]
use crate::{
    budget::Defaults, extensions::ExtensionFactory, hash::IndexSet, registry::MetaType,
    subscription::MOST_AT_ONCE,
};

/// What both builders hold.
pub(crate) struct Settings {
    pub(crate) description: Option<Text>,
    pub(crate) default_max_age: Option<u32>,
    pub(crate) introspection_mode: IntrospectionMode,
    pub(crate) enable_suggestions: bool,
    pub(crate) enable_federation: bool,
    pub(crate) federation_subscription: bool,
    pub(crate) sorted_fields: bool,
    pub(crate) sorted_enums: bool,
    pub(crate) checks: Checks,
    /// Those that the setters say, whichever mode is set.
    pub(crate) limits: Limits,
    pub(crate) data: Data,
    pub(crate) error_mapper: Option<ErrorMapper>,
    #[cfg(feature = "resolvers")]
    pub(crate) extensions: Vec<Box<dyn ExtensionFactory>>,
    #[cfg(feature = "resolvers")]
    pub(crate) events_at_once: usize,
    /// Those for queries, in the order in which they were given.
    pub(crate) custom_directives: Vec<Box<dyn CustomDirectiveFactory>>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            description: None,
            default_max_age: None,
            introspection_mode: IntrospectionMode::default(),
            enable_suggestions: true,
            enable_federation: false,
            federation_subscription: false,
            sorted_fields: false,
            sorted_enums: false,
            checks: Checks::default(),
            limits: Limits::default(),
            data: Data::default(),
            error_mapper: None,
            #[cfg(feature = "resolvers")]
            extensions: Vec::new(),
            #[cfg(feature = "resolvers")]
            events_at_once: 1,
            custom_directives: Vec::new(),
        }
    }
}

impl Settings {
    /// Not generic, so that a program which adds one does not compile it again.
    #[cfg(feature = "resolvers")]
    pub(crate) fn add_extension(&mut self, extension: Box<dyn ExtensionFactory>) {
        self.extensions.push(extension);
    }

    /// The end of every schema, once the registry has all of its types and directives.
    ///
    /// # Errors
    ///
    /// Returns the first rule that the schema breaks.
    pub(crate) fn finish(self, mut registry: Registry) -> Result<Finished, SchemaError> {
        self.limits.check_nesting()?;
        #[cfg(feature = "resolvers")]
        if !(1..=MOST_AT_ONCE).contains(&self.events_at_once) {
            return Err(SchemaError::EventsAtOnce {
                value: self.events_at_once,
                most: MOST_AT_ONCE,
            });
        }
        // Types that are registered late are there whether something uses them or not.
        registry.take_all_back();
        registry.description = self.description;
        registry.default_max_age = self.default_max_age;
        registry.input = self.limits.input;
        registry.introspection_mode = self.introspection_mode;
        registry.enable_suggestions = self.enable_suggestions;
        registry.federation_subscription = self.federation_subscription;
        registry.enable_federation = self.enable_federation || registry.has_entities();
        // They are there if introspection is disabled as well: it is refused where it is
        // asked for.
        registry.finish_introspection();
        registry.sort_implementors();
        if self.sorted_fields {
            registry.sort_fields();
        }
        if self.sorted_enums {
            registry.sort_enum_values();
        }
        if registry.enable_federation {
            // The entities are in the order of this.
            registry.sort_types();
            registry.create_federation_types();
        }
        registry.finish()?;

        let custom_directives = self.custom_directives.into_iter();
        Ok(Finished {
            env: SchemaEnvInner {
                #[cfg(feature = "resolvers")]
                types_of_a_field: types_of_a_field(&registry),
                #[cfg(feature = "resolvers")]
                defaults: Defaults::of(&registry),
                registry,
                data: self.data,
                custom_directives: custom_directives
                    .map(|directive| (directive.name().into_owned(), directive))
                    .collect(),
                limits: self.limits.by_mode().map(Arc::new),
                #[cfg(feature = "dynamic-schema")]
                types: Default::default(),
                #[cfg(feature = "resolvers")]
                events_at_once: self.events_at_once,
                #[cfg(feature = "resolvers")]
                extensions: self.extensions,
            },
            checks: self.checks,
            error_mapper: self.error_mapper,
        })
    }
}

/// The most types of objects that a field may have, or no number if there is no telling.
#[cfg(feature = "resolvers")]
fn types_of_a_field(registry: &Registry) -> usize {
    if !registry.ignore_name_conflicts.is_empty() {
        return usize::MAX;
    }
    let types = registry.types.values().filter_map(MetaType::possible_types);
    types.map(IndexSet::len).max().unwrap_or(1).max(1)
}

/// What both kinds of schema have of their [`Settings`] and their registry.
pub(crate) struct Finished {
    pub(crate) env: SchemaEnvInner,
    pub(crate) checks: Checks,
    pub(crate) error_mapper: Option<ErrorMapper>,
}

/// The setters that both builders have, with their documentation. The first argument is
/// where a builder has its [`Settings`], the second is what takes a directive: a schema
/// of Rust types registers it at once, and a dynamic one after its types, which go before
/// those that the directive brings.
macro_rules! shared_setters {
    ($($settings:ident).+, $($add_directive:ident).+) => {
        fn limits_mut(&mut self) -> &mut $crate::validation::Limits {
            &mut self.$($settings).+.limits
        }

        $crate::limit_table::limit_table!($crate::limit_table::limit_setters);

        /// How much the objects that wait may take before others do with less.
        #[cfg(all(test, feature = "resolvers"))]
        #[allow(dead_code)] // For one of the two kinds of schema.
        pub(crate) fn limit_held(mut self, bytes: usize) -> Self {
            self.limits_mut().held = bytes;
            self
        }

        /// Set the description of the schema, which introspection and the SDL show.
        #[must_use]
        pub fn description(mut self, description: impl Into<String>) -> Self {
            self.$($settings).+.description = Some(description.into().into());
            self
        }

        /// Sets how many seconds a field may be cached that has to say so and does
        /// not: one of a root object, or one with an object, an interface or a union.
        /// Without it the response is not to be cached. See
        /// [`CacheControl`](crate::CacheControl).
        #[must_use]
        pub fn default_max_age(mut self, seconds: u32) -> Self {
            self.$($settings).+.default_max_age = Some(seconds);
            self
        }

        /// Set how many bits an `Int` has, default is
        /// [`IntWidth::Bits32`](crate::IntWidth::Bits32).
        ///
        /// Every integer type of Rust is published as `Int`. The specification gives
        /// that 32 bits: a literal, a variable or a default outside -2147483648 to
        /// 2147483647 is refused, and such a number in a response is an error at its
        /// field.
        ///
        /// With [`IntWidth::Bits64`](crate::IntWidth::Bits64), an `Int` is any number that the Rust type
        /// behind it holds, both ways: up to 9223372036854775807 for an `i64`, and
        /// 18446744073709551615 for a `u64`.
        ///
        /// Clients cannot see that. Introspection and the SDL are the same, and the
        /// type still has the name `Int`, so typed clients that are generated from
        /// them store it in 32 bits, and may fail or cut off a larger number.
        /// JavaScript loses precision above 9007199254740991 (2^53 - 1). Use it where
        /// all the clients are your own and expect such numbers. For others, the
        /// scalar [`Long`](crate::Long) says what it is. It always has 64 bits,
        /// whatever this is set to, and so has a scalar of your own.
        #[must_use]
        pub fn int_width(mut self, int_width: $crate::IntWidth) -> Self {
            self.$($settings).+.limits.input.int_width = int_width;
            self
        }

        /// Disable introspection queries.
        #[must_use]
        pub fn disable_introspection(mut self) -> Self {
            self.$($settings).+.introspection_mode = $crate::IntrospectionMode::Disabled;
            self
        }

        /// Let introspection queries past [`limit_depth`](Self::limit_depth) and
        /// [`limit_complexity`](Self::limit_complexity): what is selected below `__schema` and
        /// `__type` counts for neither. Each of the two fields itself has a depth and a
        /// complexity of 1, and all other fields of the operation count in full.
        ///
        /// The query that GraphiQL and other tools send has a depth of 15 and a complexity of
        /// 220, which can be more than what is right for the queries of clients.
        ///
        /// This weakens the two limits. An introspection query is still held to the others, such
        /// as [`limit_introspection_depth`](Self::limit_introspection_depth),
        /// [`limit_selections`](Self::limit_selections) and
        /// [`limit_response_bytes`](Self::limit_response_bytes).
        ///
        /// ```
        /// use graphql_turbo::*;
        /// # struct Query;
        /// # #[Object]
        /// # impl Query {
        /// #     async fn value(&self) -> i32 { 1 }
        /// # }
        ///
        /// # tokio::runtime::Runtime::new().unwrap().block_on(async {
        /// let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
        ///     .limit_depth(2)
        ///     .exempt_introspection()
        ///     .finish()
        ///     .unwrap();
        /// let response = schema.execute("{ __schema { queryType { fields { name } } } }").await;
        /// assert!(response.errors.is_empty());
        /// # });
        /// ```
        #[must_use]
        pub fn exempt_introspection(mut self) -> Self {
            self.limits_mut().exempt_introspection = true;
            self
        }

        /// Only process introspection queries, everything else is processed as an
        /// error.
        #[must_use]
        pub fn introspection_only(mut self) -> Self {
            self.$($settings).+.introspection_mode =
                $crate::IntrospectionMode::IntrospectionOnly;
            self
        }

        /// Remember the documents of the last different queries that passed
        /// validation, so that the same query text is not parsed and checked against
        /// the schema again.
        ///
        /// The limits, and the checks of the values of variables, still run for every
        /// request. An [`Extension`](crate::extensions::Extension) still
        /// sees the document of every request in `parse_query`. If it returns another
        /// one, that one is checked in full and not remembered. Neither is a document
        /// for which an extension's `validation` did not call the next one. By
        /// default nothing is remembered.
        #[cfg(feature = "resolvers")]
        #[must_use]
        pub fn document_cache(
            mut self,
            options: $crate::document_cache::DocumentCacheOptions,
        ) -> Self {
            let cache = $crate::document_cache::DocumentCache::new(options);
            self.$($settings).+.checks.documents = Some(cache);
            self
        }

        /// Set which queries run, and whether a request may name one by its hash. By
        /// default every query runs from its text.
        ///
        /// ```
        /// use graphql_turbo::{persisted_queries::PersistedQueries, *};
        ///
        /// # struct Query;
        /// # #[Object]
        /// # impl Query {
        /// #     async fn value(&self) -> i32 { 1 }
        /// # }
        /// let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
        ///     .persisted_queries(PersistedQueries::Automatic { store: None })
        ///     .finish()
        ///     .unwrap();
        /// ```
        #[cfg(all(feature = "resolvers", feature = "persisted-queries"))]
        #[cfg_attr(docsrs, doc(cfg(feature = "persisted-queries")))]
        #[must_use]
        pub fn persisted_queries(
            mut self,
            mode: $crate::persisted_queries::PersistedQueries,
        ) -> Self {
            self.$($settings).+.checks.set_persisted_queries(mode);
            self
        }

        /// Change the errors of a response before it is sent. The function is called
        /// once for each of them, after the extensions, and what it returns takes
        /// the place of the error.
        ///
        /// This is the place to log an error or to hide what a client is not to
        /// see. An HTTP request that is refused before it gets to the schema has no
        /// such call.
        ///
        /// # Examples
        ///
        /// ```rust
        /// use graphql_turbo::*;
        ///
        /// struct Query;
        ///
        /// #[Object]
        /// impl Query {
        ///     async fn value(&self) -> Result<i32> {
        ///         Err(Error::new("cannot connect to 10.0.0.1"))
        ///     }
        /// }
        ///
        /// # tokio::runtime::Runtime::new().unwrap().block_on(async move {
        /// let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
        ///     .map_errors(|mut err| {
        ///         if err.sent_code().is_none() {
        ///             err.message = "Something went wrong.".to_string();
        ///             err.code = Some(ErrorCode::InternalServerError);
        ///         }
        ///         err
        ///     })
        ///     .finish()
        ///     .unwrap();
        /// let response = schema.execute("{ value }").await;
        /// assert_eq!(response.errors[0].message, "Something went wrong.");
        /// # });
        /// ```
        #[must_use]
        pub fn map_errors(
            mut self,
            f: impl Fn($crate::ServerError) -> $crate::ServerError + Send + Sync + 'static,
        ) -> Self {
            self.$($settings).+.error_mapper = Some(Box::new(f));
            self
        }

        /// Add an extension to the schema.
        ///
        /// # Examples
        ///
        /// ```rust
        /// use graphql_turbo::*;
        ///
        /// struct Query;
        ///
        /// #[Object]
        /// impl Query {
        ///     async fn value(&self) -> i32 {
        ///         100
        ///     }
        /// }
        ///
        /// let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
        ///     .extension(extensions::Analyzer)
        ///     .finish()
        ///     .unwrap();
        /// ```
        #[cfg(feature = "resolvers")]
        #[must_use]
        pub fn extension(mut self, extension: impl $crate::extensions::ExtensionFactory) -> Self {
            self.$($settings).+.add_extension(Box::new(extension));
            self
        }

        /// Add a global data that can be accessed in the `Schema`. You access it
        /// with `Context::data`.
        #[must_use]
        pub fn data<D: ::std::any::Any + Send + Sync>(mut self, data: D) -> Self {
            self.$($settings).+.data.insert(data);
            self
        }

        /// Set the validation mode, default is `ValidationMode::Strict`.
        #[must_use]
        pub fn validation_mode(mut self, validation_mode: $crate::ValidationMode) -> Self {
            self.$($settings).+.checks.validation_mode = validation_mode;
            self
        }

        /// Set which limits a request is held to that does not say so itself, default is
        /// [`LimitMode::Strict`](crate::LimitMode::Strict). See
        /// [`Request::limit_mode`](crate::Request::limit_mode).
        ///
        /// With [`LimitMode::SafeMax`](crate::LimitMode::SafeMax) each limit is the larger
        /// of what its setter says and its safe maximum. The setters can come before this or
        /// after it, and what they say still holds for a request that is
        /// [`LimitMode::Strict`](crate::LimitMode::Strict).
        #[must_use]
        pub fn limit_mode(mut self, limit_mode: $crate::LimitMode) -> Self {
            self.$($settings).+.checks.limit_mode = limit_mode;
            self
        }

        /// Enable federation, which is automatically enabled if the Query has least
        /// one entity definition.
        #[must_use]
        pub fn enable_federation(mut self) -> Self {
            self.$($settings).+.enable_federation = true;
            self
        }

        /// Make the Federation SDL include subscriptions.
        ///
        /// Note: Not included by default, in order to be compatible with Apollo
        /// Server.
        #[must_use]
        pub fn enable_subscription_in_federation(mut self) -> Self {
            self.$($settings).+.federation_subscription = true;
            self
        }

        /// Sort the fields of all types by their names, in introspection and the SDL.
        pub fn with_sorted_fields(mut self) -> Self {
            self.$($settings).+.sorted_fields = true;
            self
        }

        /// Sort the values of all enums by their names, in introspection and the SDL.
        pub fn with_sorted_enums(mut self) -> Self {
            self.$($settings).+.sorted_enums = true;
            self
        }

        /// Resolve up to so many events of a subscription at the same time. The default is 1:
        /// an event is resolved, and its response is sent, before the next one is taken from
        /// the stream.
        ///
        /// It is for events that wait for something, such as a database, and come faster than
        /// one after the other can be resolved. The responses still come in the order of the
        /// stream, so one that takes long holds back those after it. If the stream gives an
        /// error, that is the last response, after those of the events before it.
        ///
        /// It is for each subscription. No more events than these are taken before the client
        /// has the first of their responses, and the server may hold as many responses, each
        /// with its own errors and within the limits for one event. If the subscription ends,
        /// the resolvers of all of them are dropped.
        ///
        /// Hooks of an [`Extension`](crate::extensions::Extension) run for each event as
        /// before, but those of several events may run at the same time. One that keeps
        /// something from one hook to the next, as `ApolloTracing` does, mixes them up.
        ///
        /// A field whose events are shared, see the feature `shared-subscriptions`, does not
        /// look at this: its events are resolved once anyway, in the order of the hub.
        ///
        /// It can be 256 at most. With more, or with 0, [`finish`](Self::finish) returns
        /// [`SchemaError::EventsAtOnce`](crate::SchemaError::EventsAtOnce).
        #[cfg(feature = "resolvers")]
        #[must_use]
        pub fn subscription_events_at_once(mut self, count: usize) -> Self {
            self.$($settings).+.events_at_once = count;
            self
        }

        /// Register a directive that queries can use, which runs around the resolvers
        /// of the fields that have it. See [`CustomDirective`](crate::CustomDirective).
        ///
        /// The schema can have only one of a name: [`finish`](Self::finish) returns
        /// the error.
        #[must_use]
        pub fn directive<T: $crate::CustomDirectiveFactory>(mut self, directive: T) -> Self {
            self.$($add_directive).+(Box::new(directive));
            self
        }

        /// Disable field suggestions.
        #[must_use]
        pub fn disable_suggestions(mut self) -> Self {
            self.$($settings).+.enable_suggestions = false;
            self
        }
    };
}

pub(crate) use shared_setters;
