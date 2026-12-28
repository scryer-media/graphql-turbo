// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{
    any::{Any, TypeId},
    fmt::Debug,
    sync::Arc,
};

use futures_util::{
    StreamExt,
    future::{BoxFuture, FutureExt},
    stream::BoxStream,
};
use graphql_turbo_parser::types::OperationType;

#[cfg(feature = "persisted-queries")]
use crate::persisted_queries::{LoadError, PersistedQueries, PersistedQueryManifest};
use crate::{
    AnyExecutor, CustomDirectiveFactory, Data, ErrorCode, Executor, ID, InputValueError, IntWidth,
    IntrospectionMode, QueryEnv, Request, Response, SDLExportOptions, SchemaEnv, ServerError,
    ServerResult, SharedData, TypeDirective, ValidationMode, Value,
    document_cache::{DocumentCache, DocumentCacheOptions},
    dynamic::{
        DynamicRequest, FieldFuture, FieldValue, Object, ResolverContext, Scalar, SchemaError,
        Subscription, TypeRef, Union,
        field::BoxResolverFn,
        request::NULL_ROOT,
        resolve::{Groups, resolve_container},
        scalar::NATIVE,
        r#type::Type,
    },
    extensions::{ExtensionFactory, Extensions},
    hash::{HashMap, HashSet, IndexMap},
    int_width::{InputRules, OwnRules, OwnRulesStream},
    registry::{
        MetaType, Registry, ScalarCheckFn, SchemaCoordinate, SchemaCoordinateError, SchemaElement,
        Text, scalar_check,
    },
    response_stream::ResponseStream,
    schema::{
        Checks, ErrorMapper, SchemaEnvInner, complete, no_stream, no_subscription, prepare_request,
    },
    subscription::{Begun, Responses},
    types::introspection_only,
};

/// Dynamic schema builder
pub struct SchemaBuilder {
    description: Option<Text>,
    query_type: Text,
    mutation_type: Option<Text>,
    subscription_type: Option<Text>,
    types: IndexMap<Text, Type>,
    /// The first name of which two types are registered.
    duplicate: Option<Text>,
    directives: Vec<Box<dyn TypeDirective + Send + Sync>>,
    data: Data,
    extensions: Vec<Box<dyn ExtensionFactory>>,
    checks: Checks,
    error_mapper: Option<ErrorMapper>,
    enable_suggestions: bool,
    input: InputRules,
    introspection_mode: IntrospectionMode,
    enable_federation: bool,
    entity_resolver: Option<BoxResolverFn>,
    custom_directives: Vec<Box<dyn CustomDirectiveFactory>>,
    default_max_age: Option<u32>,
}

impl SchemaBuilder {
    /// Register a GraphQL type
    #[must_use]
    pub fn register(mut self, ty: impl Into<Type>) -> Self {
        let ty = ty.into();
        let name = Text::Owned(ty.name().to_string());
        if self.types.insert(name.clone(), ty).is_some() {
            self.duplicate.get_or_insert(name);
        }
        self
    }

    /// Enable uploading files (register Upload type).
    pub fn enable_uploading(mut self) -> Self {
        self.types
            .insert(Text::Borrowed(TypeRef::UPLOAD), Type::Upload);
        self
    }

    /// Register the definition of a directive for the types: a
    /// [`DirectiveDefinition`](super::DirectiveDefinition), or what is made with
    /// `#[TypeDirective]`. A [`Directive`](super::Directive) is where one is used,
    /// and needs its definition.
    ///
    /// The schema can have only one of a name: [`finish`](Self::finish) returns
    /// the error.
    #[must_use]
    pub fn type_directive(mut self, directive: impl TypeDirective + Send + Sync + 'static) -> Self {
        self.directives.push(Box::new(directive));
        self
    }

    /// Register a directive that queries can use, which runs around the resolvers
    /// of the fields that have it. See [`CustomDirective`](crate::CustomDirective).
    ///
    /// The schema can have only one of a name: [`finish`](Self::finish) returns
    /// the error.
    #[must_use]
    pub fn directive(mut self, directive: impl CustomDirectiveFactory) -> Self {
        self.custom_directives.push(Box::new(directive));
        self
    }

    /// Sets how many seconds a field may be cached that has to say so and does
    /// not: one of a root object, or one with an object, an interface or a union.
    /// Without it the response is not to be cached. See
    /// [`CacheControl`](crate::CacheControl).
    #[must_use]
    pub fn default_max_age(mut self, seconds: u32) -> Self {
        self.default_max_age = Some(seconds);
        self
    }

    /// Add a global data that can be accessed in the `Schema`. You access it
    /// with `Context::data`.
    #[must_use]
    pub fn data<D: Any + Send + Sync>(mut self, data: D) -> Self {
        self.data.insert(data);
        self
    }

    /// Add an extension to the schema.
    #[must_use]
    pub fn extension(mut self, extension: impl ExtensionFactory) -> Self {
        self.extensions.push(Box::new(extension));
        self
    }

    /// Change the errors of a response before it is sent. The function is called
    /// once for each of them, after the extensions, and what it returns takes
    /// the place of the error.
    #[must_use]
    pub fn map_errors(
        mut self,
        f: impl Fn(ServerError) -> ServerError + Send + Sync + 'static,
    ) -> Self {
        self.error_mapper = Some(Box::new(f));
        self
    }

    /// Set the maximum complexity a query can have. By default, there is no
    /// limit.
    #[must_use]
    pub fn limit_complexity(mut self, complexity: usize) -> Self {
        self.checks.limits.complexity = Some(complexity);
        self
    }

    /// Set the maximum depth a query can have. By default, there is no limit.
    #[must_use]
    pub fn limit_depth(mut self, depth: usize) -> Self {
        self.checks.limits.depth = Some(depth);
        self
    }

    /// Set the maximum recursive depth a query can have. (default: 32)
    ///
    /// If the value is too large, stack overflow may occur, usually `32` is
    /// enough.
    #[must_use]
    pub fn limit_recursive_depth(mut self, depth: usize) -> Self {
        self.checks.limits.recursive_depth = depth;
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
    #[must_use]
    pub fn limit_directives(mut self, max_directives: usize) -> Self {
        self.checks.limits.directives = max_directives;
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
        self.checks.limits.nested_directives = max_directives;
        self
    }

    /// Set the maximum number of aliases on a single query. (default: no
    /// limit)
    #[must_use]
    pub fn limit_aliases(mut self, max_aliases: usize) -> Self {
        self.checks.limits.aliases = Some(max_aliases);
        self
    }

    /// Remember the documents of the last different queries that passed
    /// validation, so that the same query text is not parsed and checked against
    /// the schema again.
    ///
    /// The limits, and the rule that checks the values of variables, still run
    /// for every request. An [`Extension`](crate::extensions::Extension) still
    /// sees the document of every request in `parse_query`. If it returns another
    /// one, that one is checked in full and not remembered. Neither is a document
    /// for which an extension's `validation` did not call the next one. By
    /// default nothing is remembered.
    #[must_use]
    pub fn document_cache(mut self, options: DocumentCacheOptions) -> Self {
        self.checks.documents = Some(DocumentCache::new(options));
        self
    }

    /// Set which queries run, and whether a request may name one by its hash. By
    /// default every query runs from its text.
    #[cfg(feature = "persisted-queries")]
    #[cfg_attr(docsrs, doc(cfg(feature = "persisted-queries")))]
    #[must_use]
    pub fn persisted_queries(mut self, mode: PersistedQueries) -> Self {
        self.checks.set_persisted_queries(mode);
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
    #[must_use]
    pub fn limit_execution_errors(mut self, max_errors: usize) -> Self {
        self.checks.limits.execution_errors = max_errors;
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
    #[must_use]
    pub fn limit_response_bytes(mut self, max_bytes: usize) -> Self {
        self.checks.limits.response_bytes = max_bytes;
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
    #[must_use]
    pub fn limit_waiting(mut self, max_waiting: usize) -> Self {
        self.checks.limits.waiting = max_waiting;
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
    #[must_use]
    pub fn limit_input_values(mut self, max_values: usize) -> Self {
        self.checks.limits.input_values = max_values;
        self
    }

    /// Set how many selections an operation may have with its fragments written
    /// out. (default: 250,000)
    ///
    /// A fragment counts each time it is spread, so a short query can have a lot
    /// of them. One with more is refused with the code
    /// [`ErrorCode::TooManySelections`](crate::ErrorCode::TooManySelections). The
    /// requests of a batch count together.
    #[must_use]
    pub fn limit_selections(mut self, max_selections: usize) -> Self {
        self.checks.limits.selections = max_selections;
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
    #[must_use]
    pub fn limit_document_items(mut self, max_items: usize) -> Self {
        self.checks.limits.document_items = max_items;
        self
    }

    /// Set how many lists of an introspection query may be in each other.
    /// (default: 2)
    ///
    /// The fields `fields`, `interfaces`, `possibleTypes` and `inputFields` lead
    /// from a type to others and back, and multiply the types with each level. The
    /// queries of tools need one. More than this is refused with the code
    /// [`ErrorCode::IntrospectionTooDeep`](crate::ErrorCode::IntrospectionTooDeep).
    #[must_use]
    pub fn limit_introspection_depth(mut self, max_depth: usize) -> Self {
        self.checks.limits.introspection_depth = max_depth;
        self
    }

    /// Set the maximum number of validation errors in a response. (default: 100)
    ///
    /// The validation stops at the next one, and an error with the code
    /// [`ErrorCode::TooManyValidationErrors`](crate::ErrorCode::TooManyValidationErrors)
    /// comes after the others.
    #[must_use]
    pub fn limit_validation_errors(mut self, max_errors: usize) -> Self {
        self.checks.limits.errors = max_errors;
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
    #[must_use]
    pub fn limit_field_comparisons(mut self, max_comparisons: usize) -> Self {
        self.checks.limits.comparisons = max_comparisons;
        self
    }

    /// Set the validation mode, default is `ValidationMode::Strict`.
    #[must_use]
    pub fn validation_mode(mut self, validation_mode: ValidationMode) -> Self {
        self.checks.validation_mode = validation_mode;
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
        self.input.int_width = int_width;
        self
    }

    /// Set how many bytes the text of an argument of the scalar
    /// [`Bytes`](crate::Bytes) may stand for, default is 16 MiB.
    ///
    /// Text for more is refused before it is decoded. What a resolver returns has
    /// no limit. The size of a request over HTTP has a limit of its own, which is
    /// 16 MiB too: raise both.
    #[must_use]
    pub fn limit_decoded_bytes(mut self, max_bytes: u32) -> Self {
        self.input.bytes = max_bytes;
        self
    }

    /// Set how many digits an argument of the scalars
    /// [`BigInt`](crate::BigInt) and [`BigDecimal`](crate::BigDecimal) may have,
    /// default is 4,096.
    ///
    /// They are counted without an exponent, so `1e3` has four. What a resolver
    /// returns has no limit.
    #[cfg(feature = "big-numbers")]
    #[must_use]
    pub fn limit_big_number_digits(mut self, max_digits: u32) -> Self {
        self.input.digits = max_digits;
        self
    }

    /// Disable field suggestions.
    #[must_use]
    pub fn disable_suggestions(mut self) -> Self {
        self.enable_suggestions = false;
        self
    }

    /// Set the description of the schema, which introspection and the SDL show.
    #[must_use]
    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into().into());
        self
    }

    /// Disable introspection queries.
    #[must_use]
    pub fn disable_introspection(mut self) -> Self {
        self.introspection_mode = IntrospectionMode::Disabled;
        self
    }

    /// Only process introspection queries, everything else is processed as an
    /// error.
    #[must_use]
    pub fn introspection_only(mut self) -> Self {
        self.introspection_mode = IntrospectionMode::IntrospectionOnly;
        self
    }

    /// Enable federation, which is automatically enabled if the Query has least
    /// one entity definition.
    #[must_use]
    pub fn enable_federation(mut self) -> Self {
        self.enable_federation = true;
        self
    }

    /// Set the entity resolver for federation
    pub fn entity_resolver<F>(self, resolver_fn: F) -> Self
    where
        F: for<'a> Fn(ResolverContext<'a>) -> FieldFuture<'a> + Send + Sync + 'static,
    {
        Self {
            entity_resolver: Some(Box::new(resolver_fn)),
            ..self
        }
    }

    /// Consumes this builder and returns a schema.
    pub fn finish(mut self) -> Result<Schema, SchemaError> {
        let mut registry = Registry {
            description: self.description,
            default_max_age: self.default_max_age,
            int_width: self.input.int_width,
            input: self.input,
            uses_cache_control: false,
            types: Default::default(),
            directives: Default::default(),
            implements: Default::default(),
            query_type: self.query_type,
            mutation_type: self.mutation_type,
            subscription_type: self.subscription_type,
            introspection_mode: self.introspection_mode,
            enable_federation: false,
            federation_subscription: false,
            ignore_name_conflicts: Default::default(),
            enable_suggestions: self.enable_suggestions,
            abstract_types: Default::default(),
            entity_params: Default::default(),
            error: None,
            clash: None,
            recent: Default::default(),
        };
        if let Some(name) = self.duplicate {
            return Err(SchemaError::DuplicateType {
                name: name.into(),
                rust_types: None,
            });
        }
        registry.add_system_types();

        for ty in self.types.values() {
            ty.register(&mut registry)?;
        }
        add_native_scalars(&mut self.types, &mut registry)?;
        // One may have been registered by another one, which uses it.
        let mut names: HashSet<_> = registry.directives.keys().cloned().collect();
        for directive in self.directives {
            let name = directive.name();
            if !names.insert(name.clone()) {
                return Err(SchemaError::Duplicate {
                    at: SchemaCoordinate::Directive(&name).to_string(),
                });
            }
            directive.register(&mut registry);
        }
        let mut custom_directives = HashMap::default();
        for directive in self.custom_directives {
            let name = directive.name();
            if !names.insert(name.clone()) {
                return Err(SchemaError::Duplicate {
                    at: SchemaCoordinate::Directive(&name).to_string(),
                });
            }
            directive.register(&mut registry);
            custom_directives.insert(name.into_owned(), directive);
        }
        // Those that only a directive takes.
        add_native_scalars(&mut self.types, &mut registry)?;
        update_interface_possible_types(&mut self.types, &mut registry);

        // create system scalars
        // How wide an `Int` is, is checked where it is read and written.
        let whole: ScalarCheckFn = Arc::new(|value| match value {
            Value::Number(number) if !number.is_f64() => Ok(()),
            _ => Err(InputValueError::refused(&"not a whole number")),
        });
        let scalars = [
            (TypeRef::INT, Some(whole)),
            (TypeRef::FLOAT, scalar_check::<f64>()),
            (TypeRef::BOOLEAN, scalar_check::<bool>()),
            (TypeRef::STRING, scalar_check::<String>()),
            (TypeRef::ID, scalar_check::<ID>()),
        ];
        for (name, validator) in scalars {
            let mut scalar = Scalar::new(name);
            scalar.validator = validator;
            self.types
                .insert(Text::Borrowed(name), Type::Scalar(scalar));
        }

        // create introspection types
        if matches!(
            self.introspection_mode,
            IntrospectionMode::Enabled | IntrospectionMode::IntrospectionOnly
        ) {
            registry.create_introspection_types();
        } else {
            registry.refuse_introspection_names();
        }

        // create entity types
        if self.enable_federation || registry.has_entities() {
            registry.enable_federation = true;
            // The entities are in the order of this.
            registry.sort_types();
            registry.create_federation_types();

            let entity = Union::new("_Entity");
            let entity = match registry
                .types
                .get("_Entity")
                .and_then(MetaType::possible_types)
            {
                Some(types) => types
                    .iter()
                    .fold(entity, |entity, name| entity.possible_type(name.as_ref())),
                None => entity,
            };
            self.types
                .insert(Text::Borrowed("_Entity"), Type::Union(entity));
        }

        registry.finish()?;

        let inner = SchemaInner {
            env: SchemaEnv(Arc::new(SchemaEnvInner {
                registry,
                data: self.data,
                custom_directives,
                limits: self.checks.limits,
            })),
            extensions: self.extensions,
            types: self.types,
            checks: self.checks,
            error_mapper: self.error_mapper,
            entity_resolver: self.entity_resolver,
        };
        Ok(Schema(Arc::new(inner)))
    }
}

/// Dynamic GraphQL schema.
///
/// Cloning a schema is cheap, so it can be easily shared.
#[derive(Clone)]
pub struct Schema(pub(crate) Arc<SchemaInner>);

impl Debug for Schema {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Schema").finish()
    }
}

pub struct SchemaInner {
    pub(crate) env: SchemaEnv,
    pub(crate) types: IndexMap<Text, Type>,
    extensions: Vec<Box<dyn ExtensionFactory>>,
    pub(super) checks: Checks,
    error_mapper: Option<ErrorMapper>,
    pub(crate) entity_resolver: Option<BoxResolverFn>,
}

impl Schema {
    /// Get all names in this schema, such as for a dictionary that compresses
    /// them in a protocol of your own.
    pub fn names(&self) -> Vec<String> {
        self.0.env.registry.names()
    }

    /// Access global data stored in the Schema
    pub fn data<D: Any + Send + Sync>(&self) -> Option<&D> {
        let data = self.0.env.data.get(&TypeId::of::<D>())?;
        data.downcast_ref()
    }

    /// Create a schema builder
    pub fn build(query: &str, mutation: Option<&str>, subscription: Option<&str>) -> SchemaBuilder {
        SchemaBuilder {
            description: None,
            query_type: Text::Owned(query.to_string()),
            mutation_type: mutation.map(|it| Text::Owned(it.to_string())),
            subscription_type: subscription.map(|it| Text::Owned(it.to_string())),
            types: Default::default(),
            custom_directives: Vec::new(),
            default_max_age: None,
            duplicate: None,
            directives: Vec::new(),
            data: Default::default(),
            extensions: Default::default(),
            checks: Checks::default(),
            error_mapper: None,
            enable_suggestions: true,
            input: InputRules::default(),
            introspection_mode: IntrospectionMode::Enabled,
            entity_resolver: None,
            enable_federation: false,
        }
    }

    fn create_extensions(&self, session_data: SharedData) -> Extensions {
        Extensions::new(&self.0.extensions, self.0.env.clone(), session_data)
    }

    fn query_root(&self) -> ServerResult<&Object> {
        self.0
            .types
            .get(&self.0.env.registry.query_type)
            .and_then(Type::as_object)
            .ok_or_else(|| {
                ServerError::coded(ErrorCode::InternalServerError, "Query root not found", None)
            })
    }

    fn mutation_root(&self) -> ServerResult<&Object> {
        self.0
            .env
            .registry
            .mutation_type
            .as_ref()
            .and_then(|mutation_name| self.0.types.get(mutation_name))
            .and_then(Type::as_object)
            .ok_or_else(|| {
                ServerError::coded(
                    ErrorCode::OperationNotSupported,
                    "Mutation root not found",
                    None,
                )
            })
    }

    fn subscription_root(&self) -> ServerResult<&Subscription> {
        self.0
            .env
            .registry
            .subscription_type
            .as_ref()
            .and_then(|subscription_name| self.0.types.get(subscription_name))
            .and_then(Type::as_subscription)
            .ok_or_else(|| {
                ServerError::coded(
                    ErrorCode::OperationNotSupported,
                    "Subscription root not found",
                    None,
                )
            })
    }

    /// Returns SDL(Schema Definition Language) of this schema.
    pub fn sdl(&self) -> String {
        self.0.env.registry.export_sdl(Default::default())
    }

    /// Returns SDL(Schema Definition Language) of this schema with options.
    pub fn sdl_with_options(&self, options: SDLExportOptions) -> String {
        self.0.env.registry.export_sdl(options)
    }

    async fn execute_once(
        &self,
        env: &QueryEnv,
        root_value: &FieldValue<'static>,
        execute_data: Option<&Data>,
    ) -> Response {
        // execute
        let groups = Groups::default();
        let ctx = env.create_context(
            &self.0.env,
            None,
            &env.prepared.operation.node.selection_set,
            execute_data,
        );
        let (root, serial) = match &env.prepared.operation.node.ty {
            OperationType::Query => (self.query_root(), false),
            OperationType::Mutation => (self.mutation_root(), true),
            OperationType::Subscription => return no_stream(),
        };
        let res = match root {
            Ok(root) => resolve_container(self, root, &ctx, &groups, root_value, serial).await,
            Err(err) => Err(err),
        };

        let mut resp = match res {
            Ok(value) => Response::new(value.unwrap_or_default()),
            Err(err) => Response::from_errors(vec![err]),
        }
        .http_headers(env.take_http_headers());

        // All of the data was noted when it was made.
        env.finish(&self.0.env, &mut resp, 0);
        resp
    }

    /// Replace the queries that a schema with
    /// [`PersistedQueries::Allowlist`] runs. Requests that run already go on.
    ///
    /// Each query is parsed and checked against the schema here, and not again
    /// when it runs.
    ///
    /// # Errors
    ///
    /// Fails if one of the operations is not valid, and names all of these. Then
    /// the queries of the call before are still the ones that run.
    #[cfg(feature = "persisted-queries")]
    #[cfg_attr(docsrs, doc(cfg(feature = "persisted-queries")))]
    pub fn load_persisted_queries(
        &self,
        manifest: PersistedQueryManifest,
    ) -> Result<(), LoadError> {
        let schema = &self.0;
        schema
            .checks
            .persisted
            .load(manifest, &schema.env.registry, &schema.checks)
    }

    /// Execute a GraphQL query.
    pub fn execute(&self, request: impl Into<DynamicRequest>) -> BoxFuture<'_, Response> {
        self.execute_boxed(request.into())
    }

    fn execute_boxed(&self, mut request: DynamicRequest) -> BoxFuture<'_, Response> {
        let format = request.inner.response_format;
        let condition = std::mem::take(&mut request.inner.condition);
        let complete = move |response| {
            let mut response = complete(response, format, self.0.error_mapper.as_ref());
            response.condition = condition;
            response
        };
        if !self.0.extensions.iter().any(|factory| factory.is_enabled()) {
            let future = self.answer(None, request);
            Box::pin(OwnRules::new(future).map(complete))
        } else {
            let future = self.answer_with_hooks(request);
            Box::pin(OwnRules::new(future).map(complete))
        }
    }

    #[expect(
        clippy::manual_async_fn,
        reason = "the bound says once that the future is `Send`"
    )]
    fn answer_with_hooks(&self, request: DynamicRequest) -> impl Future<Output = Response> + Send {
        async move {
            let extensions = self.create_extensions(Default::default());
            let answer = self.answer(Some(extensions.clone()), request);
            futures_util::pin_mut!(answer);
            extensions.request(&mut answer).await
        }
    }

    /// `extensions` are those of the request, if the schema has any.
    ///
    /// Two futures as in a schema of types.
    fn answer(
        &self,
        extensions: Option<Extensions>,
        mut request: DynamicRequest,
    ) -> impl Future<Output = Response> + Send {
        let prepare = async move {
            // None of the schema's are asked: there is none that is enabled.
            let extensions = extensions
                .unwrap_or_else(|| Extensions::new(&[], self.0.env.clone(), Default::default()));
            let prepared = prepare_request(
                extensions,
                &mut request.inner,
                &self.0.env.registry,
                &self.0.checks,
            )
            .await;
            (prepared, request.root_value)
        };
        prepare.then(move |(prepared, root_value)| async move {
            let (env, cache_control) = match prepared {
                Ok(prepared) => prepared,
                Err(refusal) => return refusal.into_response(),
            };
            let root_value = root_value.as_deref().unwrap_or(&NULL_ROOT);
            let env = &env;
            if env.extensions.is_empty() {
                let response = self.execute_once(env, root_value, None).await;
                return response.cache_control(cache_control);
            }
            let execute = move |execute_data: Option<Data>| async move {
                self.execute_once(env, root_value, execute_data.as_ref())
                    .await
                    .cache_control(cache_control)
            };
            env.extensions
                .execute(env.prepared.name.as_deref(), execute)
                .await
        })
    }

    /// Execute a GraphQL subscription with session data.
    pub fn execute_stream_with_session_data(
        &self,
        request: impl Into<DynamicRequest>,
        session_data: Arc<Data>,
    ) -> BoxStream<'static, Response> {
        let schema = self.clone();
        let mut request = request.into();
        let format = request.inner.response_format;
        let session_data = SharedData::from(session_data);
        let extensions = self.create_extensions(session_data);

        let stream = {
            let schema = schema.clone();
            let extensions = extensions.clone();

            let begin = async move {
                let prepared = prepare_request(
                    extensions,
                    &mut request.inner,
                    &schema.0.env.registry,
                    &schema.0.checks,
                );
                let (env, cache_control) = match prepared.await {
                    Ok(prepared) => prepared,
                    Err(refusal) => return Begun::Answered(refusal.into_response()),
                };

                if env.prepared.operation.node.ty != OperationType::Subscription {
                    let (env, schema, root_value) = (
                        &env,
                        &schema,
                        request.root_value.as_deref().unwrap_or(&NULL_ROOT),
                    );
                    let execute = move |execute_data: Option<Data>| async move {
                        schema
                            .execute_once(env, root_value, execute_data.as_ref())
                            .await
                            .cache_control(cache_control)
                    };
                    let response = env
                        .extensions
                        .execute(env.prepared.name.as_deref(), execute);
                    return Begun::Answered(response.await);
                }

                if introspection_only(&schema.0.env, &env) {
                    return Begun::Answered(no_subscription());
                }
                if let Err(err) = schema.subscription_root() {
                    return Begun::Answered(Response::from_request_errors(vec![err]));
                }
                Begun::Subscribed(subscribe(schema, env, request.root_value))
            };
            Responses::Beginning(Box::pin(begin))
        };
        OwnRulesStream::new(extensions.subscribe(stream.boxed()))
            .map(move |response| complete(response, format, schema.0.error_mapper.as_ref()))
            .boxed()
    }

    /// Execute a GraphQL subscription.
    pub fn execute_stream(
        &self,
        request: impl Into<DynamicRequest>,
    ) -> BoxStream<'static, Response> {
        self.execute_stream_with_session_data(request, Default::default())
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

    /// Returns the registry of this schema.
    pub fn registry(&self) -> &Registry {
        &self.0.env.registry
    }
}

impl Executor for Schema {
    fn execute(&self, request: Request) -> impl Future<Output = Response> + Send {
        Schema::execute(self, request)
    }

    fn execute_stream(
        &self,
        request: Request,
        session_data: Option<Arc<Data>>,
    ) -> BoxStream<'static, Response> {
        Schema::execute_stream_with_session_data(self, request, session_data.unwrap_or_default())
    }

    // The default would be compiled in the crate that calls it.
    fn into_any(self) -> AnyExecutor {
        AnyExecutor::new(self)
    }
}

/// The responses of a subscription. It may be there for days, so it holds what the
/// request came to and not the request.
fn subscribe(
    schema: Schema,
    env: QueryEnv,
    root_value: Option<Box<FieldValue<'static>>>,
) -> BoxStream<'static, Response> {
    ResponseStream::new(async move {
        // It was there when the request was checked.
        if let Ok(subscription) = schema.subscription_root() {
            let root_value = root_value.as_deref().unwrap_or(&NULL_ROOT);
            subscription.run(&schema, &env, root_value).await;
        }
    })
    .boxed()
}

/// Adds the scalars of the library that something in the registry has, and that are not
/// there.
fn add_native_scalars(
    types: &mut IndexMap<Text, Type>,
    registry: &mut Registry,
) -> Result<(), SchemaError> {
    let is_used = registry.refers_to(&NATIVE.iter().map(|(name, _)| *name).collect::<Vec<_>>());
    for ((name, scalar), is_used) in NATIVE.iter().zip(is_used) {
        // A directive that is made with a macro has added what it takes.
        if is_used && !types.contains_key(*name) && !registry.types.contains_key(*name) {
            let scalar = Type::Scalar(scalar());
            scalar.register(registry)?;
            types.insert(Text::Borrowed(name), scalar);
        }
    }
    Ok(())
}

fn update_interface_possible_types(types: &mut IndexMap<Text, Type>, registry: &mut Registry) {
    let mut interfaces = registry
        .types
        .values_mut()
        .filter_map(|ty| match ty {
            MetaType::Interface {
                name,
                possible_types,
                ..
            } => Some((name, possible_types)),
            _ => None,
        })
        .collect::<HashMap<_, _>>();

    let objs = types.values().filter_map(|ty| match ty {
        Type::Object(obj) => Some((&obj.name, &obj.implements)),
        _ => None,
    });

    for (obj_name, implements) in objs {
        for interface in implements {
            if let Some(possible_types) = interfaces.get_mut(interface) {
                possible_types.insert(obj_name.clone());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use futures_util::{StreamExt, future::BoxFuture, stream::BoxStream};
    use graphql_turbo_parser::{Pos, types::ExecutableDocument};
    use graphql_turbo_value::Variables;
    use tokio::sync::Mutex;

    use crate::{
        PathSegment, Request, Response, ServerError, ServerResult, ValidationResult, Value,
        dynamic::*,
        extensions::*,
        response_stream::{ResponseStream, send},
        value,
    };

    #[tokio::test]
    async fn the_future_of_a_request_is_small() {
        let query =
            Object::new("Query").field(Field::new("value", TypeRef::named(TypeRef::INT), |_| {
                FieldFuture::new(async { Ok(Some(Value::from(100))) })
            }));
        let schema = Schema::build("Query", None, None)
            .register(query)
            .finish()
            .unwrap();
        // See the test of the same name of a schema of types.
        let size = size_of_val(&*schema.execute("{ value }"));
        assert!(size <= 704, "{size} bytes");
    }

    #[tokio::test]
    async fn basic_query() {
        let myobj = Object::new("MyObj")
            .field(Field::new("a", TypeRef::named(TypeRef::INT), |_| {
                FieldFuture::new(async { Ok(Some(Value::from(123))) })
            }))
            .field(Field::new("b", TypeRef::named(TypeRef::STRING), |_| {
                FieldFuture::new(async { Ok(Some(Value::from("abc"))) })
            }));

        let query = Object::new("Query")
            .field(Field::new("value", TypeRef::named(TypeRef::INT), |_| {
                FieldFuture::new(async { Ok(Some(Value::from(100))) })
            }))
            .field(Field::new(
                "valueObj",
                TypeRef::named_nn(myobj.type_name()),
                |_| FieldFuture::new(async { Ok(Some(FieldValue::owned_any(()))) }),
            ));
        let schema = Schema::build("Query", None, None)
            .register(query)
            .register(myobj)
            .finish()
            .unwrap();

        assert_eq!(
            schema
                .execute("{ value valueObj { a b } }")
                .await
                .into_result()
                .unwrap()
                .data,
            value!({
                "value": 100,
                "valueObj": {
                    "a": 123,
                    "b": "abc",
                }
            })
        );
    }

    #[tokio::test]
    async fn root_value() {
        let query =
            Object::new("Query").field(Field::new("value", TypeRef::named(TypeRef::INT), |ctx| {
                FieldFuture::new(async {
                    Ok(Some(Value::Number(
                        (*ctx.parent_value.try_downcast_ref::<i32>()?).into(),
                    )))
                })
            }));

        let schema = Schema::build("Query", None, None)
            .register(query)
            .finish()
            .unwrap();
        assert_eq!(
            schema
                .execute("{ value }".root_value(FieldValue::owned_any(100)))
                .await
                .into_result()
                .unwrap()
                .data,
            value!({ "value": 100, })
        );
    }

    #[tokio::test]
    async fn field_alias() {
        let query =
            Object::new("Query").field(Field::new("value", TypeRef::named(TypeRef::INT), |_| {
                FieldFuture::new(async { Ok(Some(Value::from(100))) })
            }));
        let schema = Schema::build("Query", None, None)
            .register(query)
            .finish()
            .unwrap();

        assert_eq!(
            schema
                .execute("{ a: value }")
                .await
                .into_result()
                .unwrap()
                .data,
            value!({
                "a": 100,
            })
        );
    }

    #[tokio::test]
    async fn fragment_spread() {
        let myobj = Object::new("MyObj")
            .field(Field::new("a", TypeRef::named(TypeRef::INT), |_| {
                FieldFuture::new(async { Ok(Some(Value::from(123))) })
            }))
            .field(Field::new("b", TypeRef::named(TypeRef::STRING), |_| {
                FieldFuture::new(async { Ok(Some(Value::from("abc"))) })
            }));

        let query = Object::new("Query").field(Field::new(
            "valueObj",
            TypeRef::named_nn(myobj.type_name()),
            |_| FieldFuture::new(async { Ok(Some(FieldValue::owned_any(()))) }),
        ));
        let schema = Schema::build("Query", None, None)
            .register(query)
            .register(myobj)
            .finish()
            .unwrap();

        let query = r#"
            fragment A on MyObj {
                a b
            }

            { valueObj { ... A } }
            "#;

        assert_eq!(
            schema.execute(query).await.into_result().unwrap().data,
            value!({
                "valueObj": {
                    "a": 123,
                    "b": "abc",
                }
            })
        );
    }

    #[tokio::test]
    async fn inline_fragment() {
        let myobj = Object::new("MyObj")
            .field(Field::new("a", TypeRef::named(TypeRef::INT), |_| {
                FieldFuture::new(async { Ok(Some(Value::from(123))) })
            }))
            .field(Field::new("b", TypeRef::named(TypeRef::STRING), |_| {
                FieldFuture::new(async { Ok(Some(Value::from("abc"))) })
            }));

        let query = Object::new("Query").field(Field::new(
            "valueObj",
            TypeRef::named_nn(myobj.type_name()),
            |_| FieldFuture::new(async { Ok(Some(FieldValue::owned_any(()))) }),
        ));
        let schema = Schema::build("Query", None, None)
            .register(query)
            .register(myobj)
            .finish()
            .unwrap();

        let query = r#"
            {
                valueObj {
                     ... on MyObj { a }
                     ... { b }
                }
            }
            "#;

        assert_eq!(
            schema.execute(query).await.into_result().unwrap().data,
            value!({
                "valueObj": {
                    "a": 123,
                    "b": "abc",
                }
            })
        );
    }

    #[tokio::test]
    async fn non_null() {
        let query = Object::new("Query")
            .field(Field::new(
                "valueA",
                TypeRef::named_nn(TypeRef::INT),
                |_| FieldFuture::new(async { Ok(FieldValue::none()) }),
            ))
            .field(Field::new(
                "valueB",
                TypeRef::named_nn(TypeRef::INT),
                |_| FieldFuture::new(async { Ok(Some(Value::from(100))) }),
            ))
            .field(Field::new("valueC", TypeRef::named(TypeRef::INT), |_| {
                FieldFuture::new(async { Ok(FieldValue::none()) })
            }))
            .field(Field::new("valueD", TypeRef::named(TypeRef::INT), |_| {
                FieldFuture::new(async { Ok(Some(Value::from(200))) })
            }));
        let schema = Schema::build("Query", None, None)
            .register(query)
            .finish()
            .unwrap();

        assert_eq!(
            schema
                .execute("{ valueA }")
                .await
                .into_result()
                .unwrap_err(),
            vec![
                ServerError::coded(
                    crate::ErrorCode::InternalServerError,
                    "internal: non-null types require a return value",
                    Some(Pos { column: 3, line: 1 })
                )
                .with_path(vec![PathSegment::Field("valueA".to_owned())])
            ]
        );

        assert_eq!(
            schema
                .execute("{ valueB }")
                .await
                .into_result()
                .unwrap()
                .data,
            value!({
                "valueB": 100
            })
        );

        assert_eq!(
            schema
                .execute("{ valueC valueD }")
                .await
                .into_result()
                .unwrap()
                .data,
            value!({
                "valueC": null,
                "valueD": 200,
            })
        );
    }

    #[tokio::test]
    async fn list() {
        let query = Object::new("Query")
            .field(Field::new(
                "values",
                TypeRef::named_nn_list_nn(TypeRef::INT),
                |_| {
                    FieldFuture::new(async {
                        Ok(Some(vec![Value::from(3), Value::from(6), Value::from(9)]))
                    })
                },
            ))
            .field(Field::new(
                "values2",
                TypeRef::named_nn_list_nn(TypeRef::INT),
                |_| {
                    FieldFuture::new(async {
                        Ok(Some(Value::List(vec![
                            Value::from(3),
                            Value::from(6),
                            Value::from(9),
                        ])))
                    })
                },
            ))
            .field(Field::new(
                "values3",
                TypeRef::named_nn_list(TypeRef::INT),
                |_| FieldFuture::new(async { Ok(None::<Vec<Value>>) }),
            ));
        let schema = Schema::build("Query", None, None)
            .register(query)
            .finish()
            .unwrap();

        assert_eq!(
            schema
                .execute("{ values values2 values3 }")
                .await
                .into_result()
                .unwrap()
                .data,
            value!({
                "values": [3, 6, 9],
                "values2": [3, 6, 9],
                "values3": null,
            })
        );
    }

    #[tokio::test]
    async fn extensions() {
        struct MyExtensionImpl {
            calls: Arc<Mutex<Vec<&'static str>>>,
        }

        #[allow(unused_variables)]
        impl Extension for MyExtensionImpl {
            fn request<'a>(
                &'a self,
                ctx: &'a ExtensionContext<'_>,
                next: NextRequest<'a>,
            ) -> BoxFuture<'a, Response> {
                Box::pin(async move {
                    self.calls.lock().await.push("request_start");
                    let res = next.run(ctx).await;
                    self.calls.lock().await.push("request_end");
                    res
                })
            }

            fn subscribe<'s>(
                &self,
                ctx: &ExtensionContext<'_>,
                mut stream: BoxStream<'s, Response>,
                next: NextSubscribe<'_>,
            ) -> BoxStream<'s, Response> {
                let calls = self.calls.clone();
                next.run(
                    ctx,
                    Box::pin(ResponseStream::new(async move {
                        calls.lock().await.push("subscribe_start");
                        while let Some(item) = stream.next().await {
                            send(item).await;
                        }
                        calls.lock().await.push("subscribe_end");
                    })),
                )
            }

            fn prepare_request<'a>(
                &'a self,
                ctx: &'a ExtensionContext<'_>,
                request: Request,
                next: NextPrepareRequest<'a>,
            ) -> BoxFuture<'a, ServerResult<Request>> {
                Box::pin(async move {
                    self.calls.lock().await.push("prepare_request_start");
                    let res = next.run(ctx, request).await;
                    self.calls.lock().await.push("prepare_request_end");
                    res
                })
            }

            fn parse_query<'a>(
                &'a self,
                ctx: &'a ExtensionContext<'_>,
                query: &'a str,
                variables: &'a Variables,
                next: NextParseQuery<'a>,
            ) -> BoxFuture<'a, ServerResult<Arc<ExecutableDocument>>> {
                Box::pin(async move {
                    self.calls.lock().await.push("parse_query_start");
                    let res = next.run(ctx, query, variables).await;
                    self.calls.lock().await.push("parse_query_end");
                    res
                })
            }

            fn validation<'a>(
                &'a self,
                ctx: &'a ExtensionContext<'_>,
                next: NextValidation<'a>,
            ) -> BoxFuture<'a, Result<ValidationResult, Vec<ServerError>>> {
                Box::pin(async move {
                    self.calls.lock().await.push("validation_start");
                    let res = next.run(ctx).await;
                    self.calls.lock().await.push("validation_end");
                    res
                })
            }

            fn execute<'a>(
                &'a self,
                ctx: &'a ExtensionContext<'_>,
                operation_name: Option<&'a str>,
                next: NextExecute<'a>,
            ) -> BoxFuture<'a, Response> {
                Box::pin(async move {
                    assert_eq!(operation_name, Some("Abc"));
                    self.calls.lock().await.push("execute_start");
                    let res = next.run(ctx, operation_name).await;
                    self.calls.lock().await.push("execute_end");
                    res
                })
            }

            fn resolve<'a>(
                &'a self,
                ctx: &'a ExtensionContext<'_>,
                info: ResolveInfo<'a>,
                next: NextResolve<'a>,
            ) -> BoxFuture<'a, ServerResult<Option<Value>>> {
                Box::pin(async move {
                    self.calls.lock().await.push("resolve_start");
                    let res = next.run(ctx, info).await;
                    self.calls.lock().await.push("resolve_end");
                    res
                })
            }
        }

        struct MyExtension {
            calls: Arc<Mutex<Vec<&'static str>>>,
        }

        impl ExtensionFactory for MyExtension {
            fn create(&self) -> Arc<dyn Extension> {
                Arc::new(MyExtensionImpl {
                    calls: self.calls.clone(),
                })
            }
        }

        {
            let query = Object::new("Query")
                .field(Field::new(
                    "value1",
                    TypeRef::named_nn(TypeRef::INT),
                    |_| FieldFuture::new(async { Ok(Some(Value::from(10))) }),
                ))
                .field(Field::new(
                    "value2",
                    TypeRef::named_nn(TypeRef::INT),
                    |_| FieldFuture::new(async { Ok(Some(Value::from(10))) }),
                ));

            let calls: Arc<Mutex<Vec<&'static str>>> = Default::default();
            let schema = Schema::build(query.type_name(), None, None)
                .register(query)
                .extension(MyExtension {
                    calls: calls.clone(),
                })
                .finish()
                .unwrap();

            let _ = schema
                .execute("query Abc { value1 value2 }")
                .await
                .into_result()
                .unwrap();
            let calls = calls.lock().await;
            assert_eq!(
                &*calls,
                &vec![
                    "request_start",
                    "prepare_request_start",
                    "prepare_request_end",
                    "parse_query_start",
                    "parse_query_end",
                    "validation_start",
                    "validation_end",
                    "execute_start",
                    "resolve_start",
                    "resolve_end",
                    "resolve_start",
                    "resolve_end",
                    "execute_end",
                    "request_end",
                ]
            );
        }

        {
            let query = Object::new("Query").field(Field::new(
                "value1",
                TypeRef::named_nn(TypeRef::INT),
                |_| FieldFuture::new(async { Ok(Some(Value::from(10))) }),
            ));

            let subscription = Subscription::new("Subscription").field(SubscriptionField::new(
                "value",
                TypeRef::named_nn(TypeRef::INT),
                |_| {
                    SubscriptionFieldFuture::new(async {
                        Ok(futures_util::stream::iter([1, 2, 3])
                            .map(|value| Ok(Value::from(value))))
                    })
                },
            ));

            let calls: Arc<Mutex<Vec<&'static str>>> = Default::default();
            let schema = Schema::build(query.type_name(), None, Some(subscription.type_name()))
                .register(query)
                .register(subscription)
                .extension(MyExtension {
                    calls: calls.clone(),
                })
                .finish()
                .unwrap();

            // One that is no subscription is executed like any other.
            let mut stream = schema.execute_stream("query Abc { value1 }");
            while stream.next().await.is_some() {}
            let once = std::mem::take(&mut *calls.lock().await);
            assert_eq!(
                once[once.len() - 5..],
                [
                    "execute_start",
                    "resolve_start",
                    "resolve_end",
                    "execute_end",
                    "subscribe_end",
                ]
            );

            let mut stream = schema.execute_stream("subscription Abc { value }");
            while stream.next().await.is_some() {}
            let calls = calls.lock().await;
            assert_eq!(
                &*calls,
                &vec![
                    "subscribe_start",
                    "prepare_request_start",
                    "prepare_request_end",
                    "parse_query_start",
                    "parse_query_end",
                    "validation_start",
                    "validation_end",
                    // push 1
                    "execute_start",
                    "resolve_start",
                    "resolve_end",
                    "execute_end",
                    // push 2
                    "execute_start",
                    "resolve_start",
                    "resolve_end",
                    "execute_end",
                    // push 3
                    "execute_start",
                    "resolve_start",
                    "resolve_end",
                    "execute_end",
                    // end
                    "subscribe_end",
                ]
            );
        }
    }

    #[tokio::test]
    async fn federation() {
        let user = Object::new("User")
            .field(Field::new(
                "name",
                TypeRef::named_nn(TypeRef::STRING),
                |_| FieldFuture::new(async { Ok(Some(FieldValue::value("test"))) }),
            ))
            .key("name");

        let query =
            Object::new("Query").field(Field::new("value", TypeRef::named(TypeRef::INT), |_| {
                FieldFuture::new(async { Ok(Some(Value::from(100))) })
            }));

        let schema = Schema::build("Query", None, None)
            .register(query)
            .register(user)
            .entity_resolver(|ctx| {
                FieldFuture::new(async move {
                    let representations = ctx.args.try_get("representations")?.list()?;
                    let mut values = Vec::new();

                    for item in representations.iter() {
                        let item = item.object()?;
                        let typename = item
                            .try_get("__typename")
                            .and_then(|value| value.string())?;

                        if typename == "User" {
                            values.push(FieldValue::borrowed_any(&()).with_type("User"));
                        }
                    }

                    Ok(Some(FieldValue::list(values)))
                })
            })
            .finish()
            .unwrap();

        assert_eq!(
            schema
                .execute(
                    r#"
                {
                    _entities(representations: [{__typename: "User", name: "test"}]) {
                        __typename
                        ... on User {
                            name
                        }
                    }
                }
                "#
                )
                .await
                .into_result()
                .unwrap()
                .data,
            value!({
                "_entities": [{
                    "__typename": "User",
                    "name": "test",
                }],
            })
        );
    }

    #[tokio::test]
    async fn introspection_of_the_schema() {
        let build = || {
            let query = Object::new("Query").field(Field::new(
                "value",
                TypeRef::named(TypeRef::INT),
                |_| FieldFuture::Value(Some(FieldValue::value(100))),
            ));
            Schema::build("Query", None, None).register(query)
        };

        let schema = build().description("All of it.").finish().unwrap();
        let fields = schema.registry().types["Query"].fields().unwrap();
        assert_eq!(fields["__schema"].ty, "__Schema!");
        assert_eq!(fields["__type"].ty, "__Type");
        let query = "{ __schema { description } }";
        assert_eq!(
            schema.execute(query).await.into_result().unwrap().data,
            value!({ "__schema": { "description": "All of it." } })
        );
        assert!(
            schema
                .sdl()
                .contains("\"\"\"\nAll of it.\n\"\"\"\nschema {")
        );

        let request = Request::new("{ value __type(name: \"Query\") { name } }");
        let response = schema.execute(request.disable_introspection()).await;
        assert_eq!(response.data, value!({ "value": 100, "__type": null }));
        assert_eq!(response.errors.len(), 1);
        assert_eq!(response.errors[0].message, "Introspection is disabled.");
        assert_eq!(
            response.errors[0].path(),
            [PathSegment::Field("__type".to_string())]
        );
        let response = schema
            .execute(Request::new(query).disable_introspection())
            .await;
        assert_eq!(response.data, Value::Null);
        assert_eq!(response.errors[0].message, "Introspection is disabled.");

        // The query object has no such fields.
        let schema = build()
            .disable_introspection()
            .enable_federation()
            .finish()
            .unwrap();
        let response = schema.execute(query).await;
        assert_eq!(response.data, Value::Null);
        assert_eq!(response.errors.len(), 1);

        // This is for the router, which asks for it in any case.
        let response = schema.execute("{ _service { __typename } }").await;
        assert_eq!(response.errors, []);
        assert_eq!(
            response.data,
            value!({ "_service": { "__typename": "_Service" } })
        );
    }
}
