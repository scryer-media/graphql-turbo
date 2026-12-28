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
use crate::persisted_queries::{LoadError, PersistedQueryManifest};
use crate::{
    AnyExecutor, CustomDirectiveFactory, Data, ErrorCode, Executor, ID, InputValueError,
    IntrospectionMode, QueryEnv, Request, Response, SDLExportOptions, SchemaEnv, ServerError,
    ServerResult, SharedData, TypeDirective, Value,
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
    int_width::{OwnRules, OwnRulesStream},
    registry::{
        MetaType, Registry, RootNames, ScalarCheckFn, SchemaCoordinate, SchemaCoordinateError,
        SchemaElement, Text, scalar_check,
    },
    response_stream::ResponseStream,
    schema::{
        Checks, ErrorMapper, Settings, complete, no_stream, no_subscription, prepare_request,
        shared_setters,
    },
    subscription::{Begun, Responses},
    types::introspection_only,
};

/// Dynamic schema builder
pub struct SchemaBuilder {
    query_type: Text,
    mutation_type: Option<Text>,
    subscription_type: Option<Text>,
    types: IndexMap<Text, Type>,
    /// The first name of which two types are registered.
    duplicate: Option<Text>,
    directives: Vec<Box<dyn TypeDirective + Send + Sync>>,
    settings: Settings,
    entity_resolver: Option<BoxResolverFn>,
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

    shared_setters!(settings, add_directive);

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

    /// It is registered after the types, see [`finish`](Self::finish).
    fn add_directive(&mut self, directive: Box<dyn CustomDirectiveFactory>) {
        self.settings.custom_directives.push(directive);
    }

    /// Consumes this builder and returns a schema.
    pub fn finish(mut self) -> Result<Schema, SchemaError> {
        if let Some(name) = self.duplicate {
            return Err(SchemaError::DuplicateType {
                name: name.into(),
                rust_types: None,
            });
        }
        let roots = RootNames {
            query: self.query_type,
            mutation: self.mutation_type,
            subscription: self.subscription_type,
        };
        let mut registry = Registry::new(roots, HashSet::default());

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
        for directive in &self.settings.custom_directives {
            registry.add_custom_directive(&**directive);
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
            self.settings.introspection_mode,
            IntrospectionMode::Enabled | IntrospectionMode::IntrospectionOnly
        ) {
            registry.create_introspection_types();
        } else {
            registry.refuse_introspection_names();
        }

        let finished = self.settings.finish(registry)?;
        if let Some(entities) = finished
            .env
            .registry
            .types
            .get("_Entity")
            .and_then(MetaType::possible_types)
        {
            let entity = entities.iter().fold(Union::new("_Entity"), |entity, name| {
                entity.possible_type(name.as_ref())
            });
            self.types
                .insert(Text::Borrowed("_Entity"), Type::Union(entity));
        }

        let inner = SchemaInner {
            env: finished.env,
            extensions: finished.extensions,
            types: self.types,
            checks: finished.checks,
            error_mapper: finished.error_mapper,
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
            query_type: Text::Owned(query.to_string()),
            mutation_type: mutation.map(|it| Text::Owned(it.to_string())),
            subscription_type: subscription.map(|it| Text::Owned(it.to_string())),
            types: Default::default(),
            duplicate: None,
            directives: Vec::new(),
            settings: Settings::default(),
            entity_resolver: None,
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
