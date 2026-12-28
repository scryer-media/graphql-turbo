// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{
    any::{Any, TypeId},
    borrow::Cow,
    marker::PhantomData,
    ops::Deref,
    sync::Arc,
};

#[cfg(all(feature = "resolvers", feature = "persisted-queries"))]
use crate::persisted_queries::PersistedQueries;
use crate::{
    InputType, IntWidth, ObjectType, OutputType, ServerError, SubscriptionType,
    by_name::sort_map,
    context::Data,
    custom_directive::CustomDirectiveFactory,
    hash::{HashMap, HashSet},
    int_width::InputRules,
    registry::{
        Registry, SDLExportOptions, SchemaCoordinate, SchemaCoordinateError, SchemaElement,
        SchemaError,
    },
    validation::{Limits, ValidationMode},
};
#[cfg(feature = "resolvers")]
use crate::{
    document_cache::{DocumentCache, DocumentCacheOptions},
    extensions::ExtensionFactory,
    introspection::LastIntrospection,
    persisted_queries::Persisted,
    resolver_utils::Viewed,
    subscription::RootSubscription,
};

#[cfg(feature = "resolvers")]
mod run;

#[cfg(feature = "dynamic-schema")]
pub(crate) use run::{complete, no_stream, no_subscription, prepare_request};

/// Introspection mode
#[derive(Debug, Copy, Clone, PartialEq, Eq, Default)]
pub enum IntrospectionMode {
    /// Introspection only
    IntrospectionOnly,
    /// Enables introspection
    #[default]
    Enabled,
    /// Disables introspection
    Disabled,
}

/// Schema builder
pub struct SchemaBuilder<Query, Mutation, Subscription> {
    parts: Box<Parts>,
    roots: PhantomData<Roots<Query, Mutation, Subscription>>,
}

/// The types of the roots, which nothing is held of.
type Roots<Query, Mutation, Subscription> = fn() -> (Query, Mutation, Subscription);

/// What a schema does with each error before it is sent.
pub(crate) type ErrorMapper = Box<dyn Fn(ServerError) -> ServerError + Send + Sync>;

/// What a [`SchemaBuilder`] holds. It does not name the types of the roots, so
/// neither does what is done with it.
struct Parts {
    objects: RootObjects,
    registry: Registry,
    data: Data,
    checks: Checks,
    error_mapper: Option<ErrorMapper>,
    #[cfg(feature = "resolvers")]
    extensions: Vec<Box<dyn ExtensionFactory>>,
    custom_directives: HashMap<String, Box<dyn CustomDirectiveFactory>>,
}

/// The roots themselves. Without the feature `resolvers` nothing asks them.
struct RootObjects {
    #[cfg(feature = "resolvers")]
    query: Box<dyn Viewed>,
    #[cfg(feature = "resolvers")]
    mutation: Box<dyn Viewed>,
    #[cfg(feature = "resolvers")]
    subscription: Box<dyn RootSubscription>,
}

/// What a schema, static or dynamic, checks a request against beside its types,
/// and what it keeps of the requests that passed.
pub(crate) struct Checks {
    pub(crate) validation_mode: ValidationMode,
    pub(crate) limits: Limits,
    #[cfg(feature = "resolvers")]
    pub(crate) documents: Option<DocumentCache>,
    #[cfg(feature = "resolvers")]
    pub(crate) persisted: Persisted,
    #[cfg(feature = "resolvers")]
    pub(crate) introspection: LastIntrospection,
}

impl Default for Checks {
    fn default() -> Self {
        Self {
            validation_mode: ValidationMode::Strict,
            limits: Limits::default(),
            #[cfg(feature = "resolvers")]
            documents: None,
            #[cfg(feature = "resolvers")]
            persisted: Persisted::off(),
            #[cfg(feature = "resolvers")]
            introspection: LastIntrospection::default(),
        }
    }
}

#[cfg(all(feature = "resolvers", feature = "persisted-queries"))]
impl Checks {
    pub(crate) fn set_persisted_queries(&mut self, mode: PersistedQueries) {
        self.persisted = Persisted::new(mode);
        if self.persisted.needs_cache() && self.documents.is_none() {
            self.documents = Some(DocumentCache::new(DocumentCacheOptions::default()));
        }
    }
}

impl<Query, Mutation, Subscription> SchemaBuilder<Query, Mutation, Subscription> {
    /// Manually register a input type in the schema.
    ///
    /// You can use this function to register schema types that are not directly
    /// referenced.
    #[must_use]
    pub fn register_input_type<T: InputType>(mut self) -> Self {
        T::create_type_info(&mut self.parts.registry);
        self
    }

    /// Manually register a output type in the schema.
    ///
    /// You can use this function to register schema types that are not directly
    /// referenced.
    #[must_use]
    pub fn register_output_type<T: OutputType>(mut self) -> Self {
        T::create_type_info(&mut self.parts.registry);
        self
    }

    /// Set the description of the schema, which introspection and the SDL show.
    #[must_use]
    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.parts.registry.description = Some(description.into().into());
        self
    }

    /// Sets how many seconds a field may be cached that has to say so and does
    /// not: one of a root object, or one with an object, an interface or a union.
    /// Without it the response is not to be cached. See
    /// [`CacheControl`](crate::CacheControl).
    #[must_use]
    pub fn default_max_age(mut self, seconds: u32) -> Self {
        self.parts.registry.default_max_age = Some(seconds);
        self
    }

    /// Set how many bits an `Int` has, default is [`IntWidth::Bits32`].
    ///
    /// Every integer type of Rust is published as `Int`. The specification gives
    /// that 32 bits: a literal, a variable or a default outside -2147483648 to
    /// 2147483647 is refused, and such a number in a response is an error at its
    /// field.
    ///
    /// With [`IntWidth::Bits64`], an `Int` is any number that the Rust type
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
    pub fn int_width(mut self, int_width: IntWidth) -> Self {
        self.parts.registry.int_width = int_width;
        self.parts.registry.input.int_width = int_width;
        self
    }

    /// Disable introspection queries.
    #[must_use]
    pub fn disable_introspection(mut self) -> Self {
        self.parts.registry.introspection_mode = IntrospectionMode::Disabled;
        self
    }

    /// Only process introspection queries, everything else is processed as an
    /// error.
    #[must_use]
    pub fn introspection_only(mut self) -> Self {
        self.parts.registry.introspection_mode = IntrospectionMode::IntrospectionOnly;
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
        self.parts.checks.limits.complexity = Some(complexity);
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
        self.parts.checks.limits.aliases = Some(max_aliases);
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
    pub fn document_cache(mut self, options: DocumentCacheOptions) -> Self {
        self.parts.checks.documents = Some(DocumentCache::new(options));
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
    pub fn persisted_queries(mut self, mode: PersistedQueries) -> Self {
        self.parts.checks.set_persisted_queries(mode);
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
        self.parts.checks.limits.depth = Some(depth);
        self
    }

    /// Set the maximum recursive depth a query can have. (default: 32)
    ///
    /// If the value is too large, stack overflow may occur, usually `32` is
    /// enough.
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
        self.parts.checks.limits.recursive_depth = depth;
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
        self.parts.checks.limits.directives = max_directives;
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
        self.parts.checks.limits.nested_directives = max_directives;
        self
    }

    /// Set how many errors of fields a response has at most. (default: 100,000)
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
        self.parts.checks.limits.execution_errors = max_errors;
        self
    }

    /// Set how many bytes a response may have. (default: 256 MiB)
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
        self.parts.checks.limits.response_bytes = max_bytes;
        self
    }

    /// Set how many fields and items of a request may wait at once. (default: 16,384)
    ///
    /// Each that waits has a future in memory, and nothing in the response yet. While so
    /// many of them wait, no further item of a list or field of an object is begun, unless
    /// none of that list or object waits. The next ones are begun as some of these are
    /// done. So this never refuses a request, and the response is the same. The requests of
    /// a batch count together.
    ///
    /// What a `DataLoader` is asked for later is in a later batch, so its batches have no
    /// more keys than this.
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
        self.parts.checks.limits.waiting = max_waiting;
        self
    }

    /// Set how many input values a request may read. (default: 10,000,000)
    ///
    /// The value of a variable is read wherever the variable is used, and each
    /// argument for each object whose field has it, so a request can read a lot more
    /// than it has. What it has itself does not count towards the limit. Text
    /// counts for each 64 bytes, and an input object for each 4 fields of its type
    /// as well. A single value for a list counts for each list that is made around it,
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
    /// #     async fn count(&self, numbers: Vec<i32>) -> usize { numbers.len() }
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
    /// // Each field reads the 600 values, and those of the request itself come on top
    /// // of the limit: the second field is one too many.
    /// assert_eq!(response.errors[0].code, Some(ErrorCode::TooManyInputValues));
    /// # });
    /// ```
    #[must_use]
    pub fn limit_input_values(mut self, max_values: usize) -> Self {
        self.parts.checks.limits.input_values = max_values;
        self
    }

    /// Set how many selections an operation may have with its fragments written
    /// out. (default: 250,000)
    ///
    /// A fragment counts each time it is spread, so a short query can have a lot
    /// of them. One with more is refused with the code
    /// [`ErrorCode::TooManySelections`](crate::ErrorCode::TooManySelections). The
    /// requests of a batch count together.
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
        self.parts.checks.limits.selections = max_selections;
        self
    }

    /// Set how many items a document may have. (default: 250,000)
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
    /// the default.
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
        self.parts.checks.limits.document_items = max_items;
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
        self.parts.checks.limits.introspection_depth = max_depth;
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
        self.parts.checks.limits.errors = max_errors;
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
        self.parts.checks.limits.comparisons = max_comparisons;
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
        self.parts.registry.input.bytes = max_bytes;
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
        self.parts.registry.input.digits = max_digits;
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
        f: impl Fn(ServerError) -> ServerError + Send + Sync + 'static,
    ) -> Self {
        self.parts.error_mapper = Some(Box::new(f));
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
    pub fn extension(mut self, extension: impl ExtensionFactory) -> Self {
        self.parts.add_extension(Box::new(extension));
        self
    }

    /// Add a global data that can be accessed in the `Schema`. You access it
    /// with `Context::data`.
    #[must_use]
    pub fn data<D: Any + Send + Sync>(mut self, data: D) -> Self {
        self.parts.data.insert(data);
        self
    }

    /// Set the validation mode, default is `ValidationMode::Strict`.
    #[must_use]
    pub fn validation_mode(mut self, validation_mode: ValidationMode) -> Self {
        self.parts.checks.validation_mode = validation_mode;
        self
    }

    /// Enable federation, which is automatically enabled if the Query has least
    /// one entity definition.
    #[must_use]
    pub fn enable_federation(mut self) -> Self {
        self.parts.registry.enable_federation = true;
        self
    }

    /// Make the Federation SDL include subscriptions.
    ///
    /// Note: Not included by default, in order to be compatible with Apollo
    /// Server.
    #[must_use]
    pub fn enable_subscription_in_federation(mut self) -> Self {
        self.parts.registry.federation_subscription = true;
        self
    }

    /// Override the name of the specified input type.
    #[must_use]
    pub fn override_input_type_description<T: InputType>(mut self, desc: &'static str) -> Self {
        self.parts.registry.set_description(&*T::type_name(), desc);
        self
    }

    /// Override the name of the specified output type.
    #[must_use]
    pub fn override_output_type_description<T: OutputType>(mut self, desc: &'static str) -> Self {
        self.parts.registry.set_description(&*T::type_name(), desc);
        self
    }

    /// Register a custom directive.
    ///
    /// The schema can have only one of a name: [`finish`](Self::finish) returns
    /// the error.
    #[must_use]
    pub fn directive<T: CustomDirectiveFactory>(mut self, directive: T) -> Self {
        let name = directive.name();
        let registry = &mut self.parts.registry;
        // Those of the library are there, and those that a type of the schema has.
        if registry.directives.contains_key(&name) {
            registry.refuse_directive(&name);
        } else {
            directive.register(registry);
            let directives = &mut self.parts.custom_directives;
            directives.insert(name.into(), Box::new(directive));
        }
        self
    }

    /// Disable field suggestions.
    #[must_use]
    pub fn disable_suggestions(mut self) -> Self {
        self.parts.registry.enable_suggestions = false;
        self
    }

    /// Make all fields sorted on introspection queries.
    pub fn with_sorted_fields(mut self) -> Self {
        use crate::registry::MetaType;
        for ty in self.parts.registry.types.values_mut() {
            match ty {
                MetaType::Object { fields, .. } | MetaType::Interface { fields, .. } => {
                    sort_map(fields);
                }
                MetaType::InputObject { input_fields, .. } => {
                    sort_map(input_fields);
                }
                MetaType::Scalar { .. } | MetaType::Enum { .. } | MetaType::Union { .. } => {
                    // have no fields
                }
            }
        }
        self
    }

    /// Make all enum variants sorted on introspection queries.
    pub fn with_sorted_enums(mut self) -> Self {
        use crate::registry::MetaType;
        for ty in &mut self.parts.registry.types.values_mut() {
            if let MetaType::Enum { enum_values, .. } = ty {
                sort_map(enum_values);
            }
        }
        self
    }

    /// Consumes this builder and returns a schema.
    ///
    /// Rust, and the macros, rule out only some of what is not valid: an
    /// interface whose object does not have one of its arguments, for example,
    /// compiles. The schema is checked here.
    ///
    /// # Errors
    ///
    /// Returns the first rule of the specification for type systems that the
    /// schema breaks.
    pub fn finish(self) -> Result<Schema<Query, Mutation, Subscription>, SchemaError> {
        Ok(Schema(self.parts.finish()?, PhantomData))
    }
}

impl Parts {
    fn new(
        objects: RootObjects,
        roots: &RootTypes,
        ignore_name_conflicts: HashSet<crate::registry::Text>,
    ) -> Box<Self> {
        Box::new(Parts {
            objects,
            registry: create_registry(roots, ignore_name_conflicts),
            data: Default::default(),
            checks: Checks::default(),
            error_mapper: None,
            #[cfg(feature = "resolvers")]
            extensions: Default::default(),
            custom_directives: Default::default(),
        })
    }

    #[cfg(feature = "resolvers")]
    fn add_extension(&mut self, extension: Box<dyn ExtensionFactory>) {
        self.extensions.push(extension);
    }

    fn finish(mut self: Box<Self>) -> Result<Arc<SchemaInner>, SchemaError> {
        // Types may have been added since the registry was created.
        self.registry.inherit_interfaces();
        // federation
        if self.registry.enable_federation || self.registry.has_entities() {
            self.registry.create_federation_types();
        }
        self.registry.finish()?;

        Ok(Arc::new(SchemaInner {
            objects: self.objects,
            error_mapper: self.error_mapper,
            #[cfg(feature = "resolvers")]
            extensions: self.extensions,
            env: SchemaEnv(Arc::new(SchemaEnvInner {
                limits: self.checks.limits,
                registry: self.registry,
                data: self.data,
                custom_directives: self.custom_directives,
            })),
            checks: self.checks,
        }))
    }
}

#[doc(hidden)]
pub struct SchemaEnvInner {
    pub registry: Registry,
    pub data: Data,
    pub custom_directives: HashMap<String, Box<dyn CustomDirectiveFactory>>,
    pub(crate) limits: Limits,
}

#[doc(hidden)]
#[derive(Clone)]
pub struct SchemaEnv(pub(crate) Arc<SchemaEnvInner>);

impl Deref for SchemaEnv {
    type Target = SchemaEnvInner;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

/// What a [`Schema`] holds. Like [`Parts`], it does not name the types of the
/// roots: requests run in this crate, whatever the schema.
pub(crate) struct SchemaInner {
    objects: RootObjects,
    pub(crate) checks: Checks,
    error_mapper: Option<ErrorMapper>,
    #[cfg(feature = "resolvers")]
    pub(crate) extensions: Vec<Box<dyn ExtensionFactory>>,
    pub(crate) env: SchemaEnv,
}

/// GraphQL schema.
///
/// Cloning a schema is cheap, so it can be easily shared.
pub struct Schema<Query, Mutation, Subscription>(
    pub(crate) Arc<SchemaInner>,
    PhantomData<Roots<Query, Mutation, Subscription>>,
);

impl<Query, Mutation, Subscription> Clone for Schema<Query, Mutation, Subscription> {
    fn clone(&self) -> Self {
        Schema(self.0.clone(), PhantomData)
    }
}

impl<Query, Mutation, Subscription> Schema<Query, Mutation, Subscription>
where
    Query: ObjectType + 'static,
    Mutation: ObjectType + 'static,
    Subscription: SubscriptionType + 'static,
{
    /// Create a schema builder
    ///
    /// The root object for the query and Mutation needs to be specified.
    /// If there is no mutation, you can use `EmptyMutation`.
    /// If there is no subscription, you can use `EmptySubscription`.
    pub fn build(
        query: Query,
        mutation: Mutation,
        subscription: Subscription,
    ) -> SchemaBuilder<Query, Mutation, Subscription> {
        SchemaBuilder {
            parts: Parts::new(
                Self::objects(query, mutation, subscription),
                &Self::ROOTS,
                HashSet::default(),
            ),
            roots: PhantomData,
        }
    }

    /// Create a schema builder and specifies a list to ignore type conflict
    /// detection.
    ///
    /// NOTE: It is not recommended to use it unless you know what it does.
    #[must_use]
    pub fn build_with_ignore_name_conflicts<I, T>(
        query: Query,
        mutation: Mutation,
        subscription: Subscription,
        ignore_name_conflicts: I,
    ) -> SchemaBuilder<Query, Mutation, Subscription>
    where
        I: IntoIterator<Item = T>,
        T: Into<String>,
    {
        SchemaBuilder {
            parts: Parts::new(
                Self::objects(query, mutation, subscription),
                &Self::ROOTS,
                ignore_name_conflicts
                    .into_iter()
                    .map(|name| crate::registry::Text::Owned(name.into()))
                    .collect(),
            ),
            roots: PhantomData,
        }
    }

    #[cfg(feature = "resolvers")]
    fn objects(query: Query, mutation: Mutation, subscription: Subscription) -> RootObjects {
        RootObjects {
            query: Box::new(query),
            mutation: Box::new(mutation),
            subscription: Box::new(subscription),
        }
    }

    #[cfg(not(feature = "resolvers"))]
    fn objects(_query: Query, _mutation: Mutation, _subscription: Subscription) -> RootObjects {
        RootObjects {}
    }

    const ROOTS: RootTypes = RootTypes {
        query: RootType {
            name: Query::type_name,
            create: Query::create_type_info,
        },
        mutation: RootType {
            name: Mutation::type_name,
            create: Mutation::create_type_info,
        },
        has_mutation: || !Mutation::is_empty(),
        subscription: RootType {
            name: Subscription::type_name,
            create: Subscription::create_type_info,
        },
        has_subscription: || !Subscription::is_empty(),
    };

    #[cfg(test)]
    pub(crate) fn create_registry(
        ignore_name_conflicts: HashSet<crate::registry::Text>,
    ) -> Registry {
        create_registry(&Self::ROOTS, ignore_name_conflicts)
    }

    /// Create a schema
    ///
    /// # Errors
    ///
    /// See [`SchemaBuilder::finish`].
    pub fn new(
        query: Query,
        mutation: Mutation,
        subscription: Subscription,
    ) -> Result<Schema<Query, Mutation, Subscription>, SchemaError> {
        Self::build(query, mutation, subscription).finish()
    }

    #[inline]
    #[allow(unused)]
    pub(crate) fn registry(&self) -> &Registry {
        &self.0.env.registry
    }

    /// What a coordinate such as `Type.field` names, or `None` if the type is there
    /// and the field is not.
    ///
    /// # Errors
    ///
    /// If what the element would be in is not there, or cannot have it.
    pub fn resolve_coordinate(
        &self,
        coordinate: SchemaCoordinate<'_>,
    ) -> Result<Option<SchemaElement<'_>>, SchemaCoordinateError> {
        self.registry().resolve_coordinate(coordinate)
    }

    /// Returns SDL(Schema Definition Language) of this schema.
    pub fn sdl(&self) -> String {
        self.0.env.registry.export_sdl(Default::default())
    }

    /// Returns SDL(Schema Definition Language) of this schema with options.
    pub fn sdl_with_options(&self, options: SDLExportOptions) -> String {
        self.0.env.registry.export_sdl(options)
    }

    /// Get all names in this schema
    ///
    /// Maybe you want to serialize a custom binary protocol. In order to
    /// minimize message size, a dictionary is usually used to compress type
    /// names, field names, directive names, and parameter names. This function
    /// gets all the names, so you can create this dictionary.
    pub fn names(&self) -> Vec<String> {
        self.0.env.registry.names()
    }

    /// Access global data stored in the Schema
    pub fn data<D: Any + Send + Sync>(&self) -> Option<&D> {
        self.0
            .env
            .data
            .get(&TypeId::of::<D>())
            .and_then(|d| d.downcast_ref::<D>())
    }
}

/// The name of a root, and what registers it.
struct RootType {
    name: fn() -> Cow<'static, str>,
    create: fn(&mut Registry) -> crate::registry::Text,
}

/// The types of the roots, as a constant for each schema and not as code.
struct RootTypes {
    query: RootType,
    mutation: RootType,
    has_mutation: fn() -> bool,
    subscription: RootType,
    has_subscription: fn() -> bool,
}

fn create_registry(
    roots: &RootTypes,
    ignore_name_conflicts: HashSet<crate::registry::Text>,
) -> Registry {
    let mutation = (roots.has_mutation)().then_some(&roots.mutation);
    let subscription = (roots.has_subscription)().then_some(&roots.subscription);
    let mut registry = Registry {
        description: None,
        default_max_age: None,
        int_width: IntWidth::default(),
        input: InputRules::default(),
        uses_cache_control: false,
        types: Default::default(),
        directives: Default::default(),
        implements: Default::default(),
        query_type: (roots.query.name)(),
        mutation_type: mutation.map(|root| (root.name)()),
        subscription_type: subscription.map(|root| (root.name)()),
        introspection_mode: IntrospectionMode::Enabled,
        enable_federation: false,
        federation_subscription: false,
        ignore_name_conflicts,
        enable_suggestions: true,
        abstract_types: Default::default(),
        entity_params: Default::default(),
        error: None,
        clash: None,
        recent: Default::default(),
    };
    registry.add_system_types();

    (roots.query.create)(&mut registry);
    registry.create_introspection_types();
    for root in [mutation, subscription].into_iter().flatten() {
        (root.create)(&mut registry);
    }

    registry.inherit_interfaces();
    registry.remove_unused_types();
    registry
}
