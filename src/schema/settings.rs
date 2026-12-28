// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What is set on a schema in the same way, whether its types are of Rust or made at run
//! time.

use std::sync::Arc;

#[cfg(feature = "resolvers")]
use crate::extensions::ExtensionFactory;
use crate::{
    CustomDirectiveFactory,
    context::Data,
    registry::{Registry, SchemaError, Text},
    schema::{Checks, ErrorMapper, IntrospectionMode, SchemaEnvInner},
    validation::Limits,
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
                registry,
                data: self.data,
                custom_directives: custom_directives
                    .map(|directive| (directive.name().into_owned(), directive))
                    .collect(),
                limits: self.limits.by_mode().map(Arc::new),
                #[cfg(feature = "dynamic-schema")]
                types: Default::default(),
            },
            checks: self.checks,
            error_mapper: self.error_mapper,
            #[cfg(feature = "resolvers")]
            extensions: self.extensions,
        })
    }
}

/// What both kinds of schema have of their [`Settings`] and their registry.
pub(crate) struct Finished {
    pub(crate) env: SchemaEnvInner,
    pub(crate) checks: Checks,
    pub(crate) error_mapper: Option<ErrorMapper>,
    #[cfg(feature = "resolvers")]
    pub(crate) extensions: Vec<Box<dyn ExtensionFactory>>,
}

/// The setters that both builders have, with their documentation. The first argument is
/// where a builder has its [`Settings`], the second is what takes a directive: a schema
/// of Rust types registers it at once, and a dynamic one after its types, which go before
/// those that the directive brings.
macro_rules! shared_setters {
    ($($settings:ident).+, $($add_directive:ident).+) => {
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

        /// Only process introspection queries, everything else is processed as an
        /// error.
        #[must_use]
        pub fn introspection_only(mut self) -> Self {
            self.$($settings).+.introspection_mode =
                $crate::IntrospectionMode::IntrospectionOnly;
            self
        }

        /// Set the maximum complexity a query can have. By default, there is no
        /// limit.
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
        ///     .limit_complexity(2)
        ///     .finish()
        ///     .unwrap();
        /// let response = schema.execute("{ a: value b: value c: value }").await;
        /// assert_eq!(response.errors[0].code, Some(ErrorCode::QueryTooComplex));
        /// # });
        /// ```
        #[must_use]
        pub fn limit_complexity(mut self, complexity: usize) -> Self {
            self.$($settings).+.limits.complexity = Some(complexity);
            self
        }

        /// Set the maximum amount of aliases a query can have. By default, there is
        /// no limit.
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
        ///     .limit_aliases(1)
        ///     .finish()
        ///     .unwrap();
        /// let response = schema.execute("{ a: value b: value }").await;
        /// assert_eq!(response.errors[0].code, Some(ErrorCode::AliasLimitExceeded));
        /// # });
        /// ```
        #[must_use]
        pub fn limit_aliases(mut self, max_aliases: usize) -> Self {
            self.$($settings).+.limits.aliases = Some(max_aliases);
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

        /// Set the maximum depth a query can have. By default, there is no limit.
        ///
        /// ```
        /// use graphql_turbo::*;
        /// # struct Query;
        /// # #[Object]
        /// # impl Query {
        /// #     async fn me(&self) -> Query { Query }
        /// #     async fn value(&self) -> i32 { 1 }
        /// # }
        ///
        /// # tokio::runtime::Runtime::new().unwrap().block_on(async {
        /// let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
        ///     .limit_depth(2)
        ///     .finish()
        ///     .unwrap();
        /// let response = schema.execute("{ me { me { value } } }").await;
        /// assert_eq!(response.errors[0].code, Some(ErrorCode::QueryTooDeep));
        /// # });
        /// ```
        #[must_use]
        pub fn limit_depth(mut self, depth: usize) -> Self {
            self.$($settings).+.limits.depth = Some(depth);
            self
        }

        /// Set how many fields with selections can be in each other. (default: 32)
        ///
        /// Fragments do not count: a field is as deep in one as with the fragment written
        /// out. [`limit_nested_selections`](Self::limit_nested_selections) is for both.
        ///
        /// The fields are on the stack together, with what each extension that has
        /// [`Extension::resolve`](crate::extensions::Extension::resolve) takes there. So it
        /// can be 32 at most, or 256 with the feature `grow-stack`, which adds to the stack
        /// where that is needed. `finish` returns
        /// [`SchemaError::LimitTooLarge`](crate::SchemaError::LimitTooLarge) for more. Beyond
        /// 128, raise [`limit_nested_selections`](Self::limit_nested_selections) as well.
        ///
        /// ```
        /// use graphql_turbo::*;
        /// # struct Query;
        /// # #[Object]
        /// # impl Query {
        /// #     async fn me(&self) -> Query { Query }
        /// #     async fn value(&self) -> i32 { 1 }
        /// # }
        ///
        /// # tokio::runtime::Runtime::new().unwrap().block_on(async {
        /// let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
        ///     .limit_recursive_depth(2)
        ///     .finish()
        ///     .unwrap();
        /// let response = schema.execute("{ me { me { me { value } } } }").await;
        /// assert_eq!(response.errors[0].code, Some(ErrorCode::RecursionLimitExceeded));
        /// # });
        /// ```
        #[must_use]
        pub fn limit_recursive_depth(mut self, depth: usize) -> Self {
            self.$($settings).+.limits.recursive_depth = depth;
            self
        }

        /// Set how many selection sets can be in each other, of fields, of inline fragments
        /// and of fragments that are spread. (default: 128)
        ///
        /// Those of fields have a limit of their own,
        /// [`limit_recursive_depth`](Self::limit_recursive_depth). An operation with more is
        /// refused with the code
        /// [`ErrorCode::TooManyNestedSelections`](crate::ErrorCode::TooManyNestedSelections).
        ///
        /// It can be 128 at most, or 512 with the feature `grow-stack`. `finish` returns
        /// [`SchemaError::LimitTooLarge`](crate::SchemaError::LimitTooLarge) for more.
        ///
        /// ```
        /// use graphql_turbo::*;
        /// # struct Query;
        /// # #[Object]
        /// # impl Query {
        /// #     async fn me(&self) -> Query { Query }
        /// #     async fn value(&self) -> i32 { 1 }
        /// # }
        ///
        /// # tokio::runtime::Runtime::new().unwrap().block_on(async {
        /// let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
        ///     .limit_nested_selections(2)
        ///     .finish()
        ///     .unwrap();
        /// let response = schema.execute("{ me { ... { ... { value } } } }").await;
        /// let error = &response.errors[0];
        /// assert_eq!(error.code, Some(ErrorCode::TooManyNestedSelections));
        /// # });
        /// ```
        #[must_use]
        pub fn limit_nested_selections(mut self, depth: usize) -> Self {
            self.$($settings).+.limits.nested_selections = depth;
            self
        }

        /// Set the maximum number of directives in one place: on a field, a fragment, a
        /// spread of one, a variable or the operation. (default: 32)
        ///
        /// It is checked before the rules of the validation, so a request with too many
        /// has the error of the limit only, and none about each that is repeated.
        ///
        /// A field can have no more custom directives than
        /// [`limit_nested_directives`](Self::limit_nested_directives) allows either.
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
        ///     .limit_directives(1)
        ///     .finish()
        ///     .unwrap();
        /// let response = schema.execute("{ value @skip(if: false) @include(if: true) }").await;
        /// assert_eq!(response.errors[0].code, Some(ErrorCode::DirectiveLimitExceeded));
        /// # });
        /// ```
        #[must_use]
        pub fn limit_directives(mut self, max_directives: usize) -> Self {
            self.$($settings).+.limits.directives = max_directives;
            self
        }

        /// Set how many custom directives of fields can run inside of each other: those of a
        /// field, of the field that it is in, and so on. `@include` and `@skip` do not
        /// count. (default: 64)
        ///
        /// The resolver of a field, with all that is in it, runs inside of each of its
        /// directives, so these are on the stack together. If the value is too large, or a
        /// directive has much on the stack itself, that overflows, first in a build without
        /// optimizations. An operation with more is refused with the code
        /// [`ErrorCode::TooManyNestedDirectives`](crate::ErrorCode::TooManyNestedDirectives).
        #[must_use]
        pub fn limit_nested_directives(mut self, max_directives: usize) -> Self {
            self.$($settings).+.limits.nested_directives = max_directives;
            self
        }

        /// Set how many errors of fields a response has at most. (default: 10,000)
        ///
        /// A field that fails in each item of a list has an error for each. The
        /// operation ends with the next one, and is answered with the code
        /// [`ErrorCode::TooManyExecutionErrors`](crate::ErrorCode::TooManyExecutionErrors),
        /// a few of the errors, and without `data`. What a mutation did until then is
        /// done. The requests of a batch count together, and each event of a
        /// subscription for itself: that one has null then, and the next ones come.
        ///
        /// ```
        /// use graphql_turbo::*;
        /// # struct Query;
        /// # #[Object]
        /// # impl Query {
        /// #     async fn fails(&self) -> Result<Option<i32>> { Err("no".into()) }
        /// # }
        ///
        /// # tokio::runtime::Runtime::new().unwrap().block_on(async {
        /// let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
        ///     .limit_execution_errors(1)
        ///     .finish()
        ///     .unwrap();
        /// let response = schema.execute("{ a: fails b: fails }").await;
        /// assert_eq!(response.errors[0].code, Some(ErrorCode::TooManyExecutionErrors));
        /// # });
        /// ```
        #[must_use]
        pub fn limit_execution_errors(mut self, max_errors: usize) -> Self {
            self.$($settings).+.limits.execution_errors = max_errors;
            self
        }

        /// Set how many bytes a response may have. (default: 64 MiB)
        ///
        /// A short query can ask for one long text again and again, or for a list in
        /// each item of a list. The operation ends when the response gets longer than
        /// this, and it is answered with the code
        /// [`ErrorCode::ResponseTooLarge`](crate::ErrorCode::ResponseTooLarge) and
        /// without `data`. What a mutation did until then is done. The errors count as
        /// well, the extensions of the response do not, and in a dynamic schema the
        /// length is an estimate that is a little less. The requests of a batch count
        /// together, and each event of a subscription for itself: one that is too long
        /// has null and the error, and the next ones come.
        ///
        /// The selections that resolvers look at, with a [`Lookahead`](crate::Lookahead) or a
        /// [`SelectionField`](crate::SelectionField), count a byte each once a request has looked
        /// at 1,048,576 of them. An operation that has room for its response but not for these is
        /// answered with
        /// [`ErrorCode::TooManyLookaheadSelections`](crate::ErrorCode::TooManyLookaheadSelections).
        ///
        /// ```
        /// use graphql_turbo::*;
        /// # struct Query;
        /// # #[Object]
        /// # impl Query {
        /// #     async fn text(&self) -> String { "a".repeat(600) }
        /// # }
        ///
        /// # tokio::runtime::Runtime::new().unwrap().block_on(async {
        /// let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
        ///     .limit_response_bytes(1_000)
        ///     .finish()
        ///     .unwrap();
        /// let response = schema.execute("{ a: text b: text }").await;
        /// assert_eq!(response.errors[0].code, Some(ErrorCode::ResponseTooLarge));
        /// # });
        /// ```
        #[must_use]
        pub fn limit_response_bytes(mut self, max_bytes: usize) -> Self {
            self.$($settings).+.limits.response_bytes =
                max_bytes.min($crate::validation::Limits::MOST_BYTES);
            self
        }

        /// Set how many fields and items of a request may wait at once. (default: 2,048)
        ///
        /// Each that waits has a future in memory, and nothing in the response yet. While so
        /// many of them wait, no further item of a list or field of an object is begun, unless
        /// none of that list or object waits. The next ones are begun as some of these are
        /// done. So this never refuses a request, and the response is the same. The requests of
        /// a batch count together, and so do the operations of a WebSocket connection, each of
        /// which may still have a few that wait.
        ///
        /// The same is done, whatever this is set to, while the objects that wait take
        /// 128 MiB.
        ///
        /// What a `DataLoader` is asked for later is in a later batch, so a low number gives it
        /// smaller batches.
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
        ///     .limit_waiting(1)
        ///     .finish()
        ///     .unwrap();
        /// let response = schema.execute("{ a: value b: value }").await;
        /// assert!(response.is_ok());
        /// # });
        /// ```
        #[must_use]
        pub fn limit_waiting(mut self, max_waiting: usize) -> Self {
            self.$($settings).+.limits.waiting = max_waiting;
            self
        }

        /// How much the objects that wait may take before others do with less.
        #[cfg(all(test, feature = "resolvers"))]
        #[allow(dead_code)] // For one of the two kinds of schema.
        pub(crate) fn limit_held(mut self, bytes: usize) -> Self {
            self.$($settings).+.limits.held = bytes;
            self
        }

        /// Set how many input values the resolvers of a request may hold at once.
        /// (default: 250,000)
        ///
        /// This is for memory. The value of a variable is read wherever the variable is
        /// used, and each argument for each object whose field has it, so the resolvers
        /// that wait at the same time can have a lot more than the request has. Once a
        /// resolver is done, what its arguments took is there for others again. As many
        /// values as the request has itself come on top of the limit. Text
        /// counts for each 64 bytes, and so does the memory that a list or an argument
        /// takes for input objects, by the size of their Rust type.
        /// The check of the variables and the validation count what they go through, each
        /// for itself and up to the same number; the validation counts
        /// an input object for each 4 fields of its type as well. A single value for a list
        /// counts for each list that is made around it,
        /// and the default of a field for each input object that leaves the field out.
        /// A field whose arguments take more has an error with the code
        /// [`ErrorCode::TooManyInputValues`](crate::ErrorCode::TooManyInputValues), and
        /// the request is refused if its validation does. The requests of a batch
        /// count together.
        ///
        /// ```
        /// use graphql_turbo::*;
        /// # struct Query;
        /// # #[Object]
        /// # impl Query {
        /// #     async fn count(&self, numbers: Vec<i32>) -> usize {
        /// #         tokio::task::yield_now().await;
        /// #         numbers.len()
        /// #     }
        /// # }
        ///
        /// # tokio::runtime::Runtime::new().unwrap().block_on(async {
        /// let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
        ///     .limit_input_values(500)
        ///     .finish()
        ///     .unwrap();
        /// let response = {
        ///     let query = "query($n: [Int!]!) { a: count(numbers: $n) b: count(numbers: $n) }";
        ///     let variables = Variables::from_value(value!({ "n": (vec![1; 600]) }));
        ///     schema.execute(Request::new(query).variables(variables))
        /// }.await;
        /// // Each resolver waits with its 600 values, and those of the request itself come on
        /// // top of the limit: the second field is one too many.
        /// assert_eq!(response.errors[0].code, Some(ErrorCode::TooManyInputValues));
        /// # });
        /// ```
        #[must_use]
        pub fn limit_input_values(mut self, max_values: usize) -> Self {
            self.$($settings).+.limits.input_values = max_values;
            self
        }

        /// Set how many selections an operation may have with its fragments written
        /// out. (default: 50,000)
        ///
        /// A fragment counts each time it is spread, so a short query can have a lot
        /// of them. One with more is refused with the code
        /// [`ErrorCode::TooManySelections`](crate::ErrorCode::TooManySelections). The
        /// requests of a batch count together.
        ///
        /// Those on an interface or a union count again for each type of object that the
        /// data has there. If these are too many the response has the same error, and no
        /// data.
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
        ///     .limit_selections(3)
        ///     .finish()
        ///     .unwrap();
        /// let response = schema.execute("{ ...F ...F } fragment F on Query { a: value b: value }").await;
        /// assert_eq!(response.errors[0].code, Some(ErrorCode::TooManySelections));
        /// # });
        /// ```
        #[must_use]
        pub fn limit_selections(mut self, max_selections: usize) -> Self {
            self.$($settings).+.limits.selections = max_selections;
            self
        }

        /// Set how many items a document may have. (default: 50,000)
        ///
        /// These are its operations and fragments, and what is in them, without the fragments
        /// written out: the selections, variables, arguments and directives, the items of lists,
        /// the fields of input objects, and the lists of a type. One takes up to a few hundred
        /// bytes, however short its text is. A document with more is refused with the code
        /// [`ErrorCode::TooManyDocumentItems`](crate::ErrorCode::TooManyDocumentItems) while it is
        /// parsed. The documents that are parsed for a batch count together, and what is in the
        /// variables of a request does not count.
        ///
        /// [`Request::parsed_query`](crate::Request::parsed_query) knows no schema, and goes by
        /// the default. If that is more than the schema allows, the schema refuses the request.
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
        ///     .limit_document_items(3)
        ///     .finish()
        ///     .unwrap();
        /// assert!(schema.execute("{ a: value b: value }").await.is_ok());
        /// let response = schema.execute("{ a: value b: value c: value }").await;
        /// assert_eq!(response.errors[0].code, Some(ErrorCode::TooManyDocumentItems));
        /// # });
        /// ```
        #[must_use]
        pub fn limit_document_items(mut self, max_items: usize) -> Self {
            self.$($settings).+.limits.document_items = max_items;
            self
        }

        /// Set how many lists of an introspection query may be in each other.
        /// (default: 2)
        ///
        /// The fields `fields`, `interfaces`, `possibleTypes` and `inputFields` lead
        /// from a type to others and back, and multiply the types with each level. The
        /// queries of tools need one. More than this is refused with the code
        /// [`ErrorCode::IntrospectionTooDeep`](crate::ErrorCode::IntrospectionTooDeep).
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
        ///     .limit_introspection_depth(1)
        ///     .finish()
        ///     .unwrap();
        /// let response = schema.execute("{ __schema { types { fields { type { fields { name } } } } } }").await;
        /// assert_eq!(response.errors[0].code, Some(ErrorCode::IntrospectionTooDeep));
        /// # });
        /// ```
        #[must_use]
        pub fn limit_introspection_depth(mut self, max_depth: usize) -> Self {
            self.$($settings).+.limits.introspection_depth = max_depth;
            self
        }

        /// Set the maximum number of validation errors in a response. (default: 100)
        ///
        /// The validation stops at the next one, and an error with the code
        /// [`ErrorCode::TooManyValidationErrors`](crate::ErrorCode::TooManyValidationErrors)
        /// comes after the others.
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
        ///     .limit_validation_errors(1)
        ///     .finish()
        ///     .unwrap();
        /// let response = schema.execute("{ a b c }").await;
        /// assert_eq!(response.errors.len(), 2);
        /// assert_eq!(
        ///     response.errors[1].code,
        ///     Some(ErrorCode::TooManyValidationErrors)
        /// );
        /// # });
        /// ```
        #[must_use]
        pub fn limit_validation_errors(mut self, max_errors: usize) -> Self {
            self.$($settings).+.limits.errors = max_errors;
            self
        }

        /// Set how much fields may be compared with each other. (default: 1,000,000)
        ///
        /// Fields with one name in the response have to be the same, also those of
        /// different fragments. That takes a few steps for each selection and one for
        /// each value of the arguments that are compared, but there are documents that
        /// merge ever new combinations of them. A field that is selected on an interface
        /// takes one for each further object that calculates its complexity. Validation
        /// refuses what takes more steps than this, with the code
        /// [`ErrorCode::TooManyFieldComparisons`](crate::ErrorCode::TooManyFieldComparisons), or
        /// [`ErrorCode::TooManyComplexityCalculations`](crate::ErrorCode::TooManyComplexityCalculations)
        /// if it is one of the objects that takes the last step.
        ///
        /// ```
        /// use graphql_turbo::*;
        /// # struct Query;
        /// # #[Object]
        /// # impl Query {
        /// #     async fn me(&self) -> Query { Query }
        /// #     async fn value(&self) -> i32 { 1 }
        /// # }
        ///
        /// # tokio::runtime::Runtime::new().unwrap().block_on(async {
        /// let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
        ///     .limit_field_comparisons(1)
        ///     .finish()
        ///     .unwrap();
        /// let response = schema.execute("{ me { a: value } me { b: value } }").await;
        /// assert_eq!(response.errors[0].code, Some(ErrorCode::TooManyFieldComparisons));
        /// # });
        /// ```
        #[must_use]
        pub fn limit_field_comparisons(mut self, max_comparisons: usize) -> Self {
            self.$($settings).+.limits.comparisons = max_comparisons;
            self
        }

        /// Set how many bytes the text of an argument of the scalar
        /// [`Bytes`](crate::Bytes) may stand for, default is 16 MiB.
        ///
        /// Text for more is refused before it is decoded. What a resolver returns has
        /// no limit. The size of a request over HTTP has a limit of its own, which is
        /// 16 MiB too: raise both.
        ///
        /// ```
        /// use graphql_turbo::*;
        /// # struct Query;
        /// # #[Object]
        /// # impl Query {
        /// #     async fn len(&self, data: Bytes) -> usize { data.0.len() }
        /// # }
        ///
        /// # tokio::runtime::Runtime::new().unwrap().block_on(async {
        /// let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
        ///     .limit_decoded_bytes(3)
        ///     .finish()
        ///     .unwrap();
        /// let response = schema.execute(r#"{ a: len(data: "Zm9v") }"#).await;
        /// assert!(response.is_ok());
        /// let response = schema.execute(r#"{ a: len(data: "Zm9vYg==") }"#).await;
        /// assert_eq!(response.errors[0].code, Some(ErrorCode::BadUserInput));
        /// # });
        /// ```
        #[must_use]
        pub fn limit_decoded_bytes(mut self, max_bytes: u32) -> Self {
            self.$($settings).+.limits.input.bytes = max_bytes;
            self
        }

        /// Set how many digits an argument of the scalars
        /// [`BigInt`](crate::BigInt) and [`BigDecimal`](crate::BigDecimal) may have,
        /// default is 4,096.
        ///
        /// They are counted without an exponent, so `1e3` has four. What a resolver
        /// returns has no limit.
        ///
        /// ```
        /// use graphql_turbo::*;
        /// # struct Query;
        /// # #[Object]
        /// # impl Query {
        /// #     async fn same(&self, value: BigInt) -> BigInt { value }
        /// # }
        ///
        /// # tokio::runtime::Runtime::new().unwrap().block_on(async {
        /// let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
        ///     .limit_big_number_digits(4)
        ///     .finish()
        ///     .unwrap();
        /// let response = schema.execute(r#"{ same(value: "12345") }"#).await;
        /// assert_eq!(response.errors[0].code, Some(ErrorCode::BadUserInput));
        /// # });
        /// ```
        #[cfg(feature = "big-numbers")]
        #[must_use]
        pub fn limit_big_number_digits(mut self, max_digits: u32) -> Self {
            self.$($settings).+.limits.input.digits = max_digits;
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
