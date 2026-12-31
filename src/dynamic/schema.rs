// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{fmt::Debug, ops::AsyncFnOnce, sync::Arc};

use futures_util::{future::BoxFuture, stream::BoxStream};

use crate::{
    Context, CustomDirective, CustomDirectiveFactory, Data, Executor, ID, InputValueError,
    Response, ServerError, TypeDirective, Value,
    dynamic::{
        DirectiveDefinition, DynamicRequest, FieldFuture, ObjectAccessor, ResolverContext, Scalar,
        SchemaError, TypeRef, Union,
        directive::Executable,
        field::BoxResolverFn,
        scalar::{BuiltIn, NATIVE},
        seam::{EntityResolver, Types},
        r#type::Type,
    },
    hash::{HashMap, HashSet, IndexMap},
    registry::{
        MetaType, Registry, RootNames, ScalarCheckFn, SchemaCoordinate, Text, federation,
        scalar_check,
    },
    schema::{Kind, SchemaInner, Settings, executor_methods, shared_methods, shared_setters},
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

    /// Register a directive that queries can use, which runs around the resolvers of the
    /// fields that have it. Its definition is made while the program runs. One that is made
    /// with `#[Directive]` is for [`directive`](Self::directive).
    ///
    /// `make` gets the arguments that a field has for it, as a resolver gets those of a
    /// field: with the defaults, and once the validators have seen them. It returns what runs
    /// for that field, or the error of the field.
    ///
    /// A directive runs on fields, so the definition needs the location
    /// [`FIELD`](super::DirectiveLocation::FIELD). It can have others too. An operation can
    /// have the directive there, and it is checked, but nothing runs for it: that is for an
    /// extension which reads the document. With a location of the schema, a
    /// [`Directive`](super::Directive) can use it as well.
    ///
    /// The schema can have only one of a name: [`finish`](Self::finish) returns
    /// the error.
    ///
    /// ```
    /// use graphql_turbo::{
    ///     BoxFuture, Context, CustomDirective, ResolveFut, ServerResult, Value, dynamic::*, value,
    /// };
    ///
    /// struct Prefix(String);
    ///
    /// impl CustomDirective for Prefix {
    ///     fn resolve_field<'a>(
    ///         &'a self,
    ///         _ctx: &'a Context<'_>,
    ///         resolve: ResolveFut<'a>,
    ///     ) -> BoxFuture<'a, ServerResult<Option<Value>>> {
    ///         Box::pin(async move {
    ///             Ok(match resolve.await? {
    ///                 Some(Value::String(text)) => Some(format!("{}{text}", self.0).into()),
    ///                 value => value,
    ///             })
    ///         })
    ///     }
    /// }
    ///
    /// # tokio::runtime::Runtime::new().unwrap().block_on(async move {
    /// let prefix = DirectiveDefinition::new("prefix")
    ///     .argument(InputValue::new("with", TypeRef::named_nn(TypeRef::STRING)))
    ///     .location(DirectiveLocation::FIELD);
    /// let name = Field::new("name", TypeRef::named(TypeRef::STRING), |_| {
    ///     FieldFuture::from_value(Some("Ann".into()))
    /// });
    /// let schema = Schema::build("Query", None, None)
    ///     .register(Object::new("Query").field(name))
    ///     .executable_directive(prefix, |arguments| {
    ///         let with = arguments.try_get("with")?;
    ///         Ok(Prefix(with.string()?.to_owned()))
    ///     })
    ///     .finish()?;
    /// let response = schema.execute(r#"{ name @prefix(with: "Dr. ") }"#).await;
    /// assert_eq!(response.data, value!({ "name": "Dr. Ann" }));
    /// # Ok::<_, SchemaError>(())
    /// # }).unwrap();
    /// ```
    #[must_use]
    pub fn executable_directive<F, D>(mut self, definition: DirectiveDefinition, make: F) -> Self
    where
        F: Fn(ObjectAccessor<'_>) -> crate::Result<D> + Send + Sync + 'static,
        D: CustomDirective,
    {
        self.add_directive(Box::new(Executable { definition, make }));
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
        // With those of the library, which are fewer than this.
        registry.types.reserve_exact(self.types.len() + 32);

        for ty in self.types.values_mut() {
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
            (TypeRef::INT, BuiltIn::Int, Some(whole)),
            (TypeRef::FLOAT, BuiltIn::Float, scalar_check::<f64>()),
            (TypeRef::BOOLEAN, BuiltIn::Boolean, scalar_check::<bool>()),
            (TypeRef::STRING, BuiltIn::String, scalar_check::<String>()),
            (TypeRef::ID, BuiltIn::Id, scalar_check::<ID>()),
        ];
        for (name, built_in, validator) in scalars {
            let mut scalar = Scalar::new(name);
            scalar.validator = validator;
            scalar.built_in = Some(built_in);
            self.types
                .insert(Text::Borrowed(name), Type::Scalar(scalar));
        }

        let mut finished = self.settings.finish(registry)?;
        if let Some(entities) = finished
            .env
            .registry
            .types
            .get(federation::ENTITY)
            .and_then(MetaType::possible_types)
        {
            let entity = entities
                .iter()
                .fold(Union::new(federation::ENTITY), |entity, name| {
                    entity.possible_type(name.as_ref())
                });
            self.types
                .insert(Text::Borrowed(federation::ENTITY), Type::Union(entity));
        }

        finished.env.types = Types {
            by_name: self.types,
            entities: self.entity_resolver.map(|resolver_fn| EntityResolver {
                resolver_fn,
                ty: TypeRef::named_list_nn(federation::ENTITY),
            }),
        };
        Ok(Schema(SchemaInner::new(Kind::Dynamic, finished)))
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

impl Schema {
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

    shared_methods!();

    /// Execute a GraphQL query.
    pub fn execute(&self, request: impl Into<DynamicRequest>) -> BoxFuture<'_, Response> {
        self.0.execute(request.into().inner)
    }

    /// Execute a GraphQL subscription with session data.
    pub fn execute_stream_with_session_data(
        &self,
        request: impl Into<DynamicRequest>,
        session_data: Arc<Data>,
    ) -> BoxStream<'static, Response> {
        let request = request.into().inner;
        self.0.clone().start_stream(request, session_data)
    }

    /// Execute a GraphQL subscription.
    pub fn execute_stream(
        &self,
        request: impl Into<DynamicRequest>,
    ) -> BoxStream<'static, Response> {
        self.execute_stream_with_session_data(request, Default::default())
    }

    /// Calls `run` with the context that the first field of the request has, and resolves
    /// nothing, as [`with_context`](crate::Schema::with_context) does for a schema of Rust
    /// types.
    ///
    /// # Errors
    ///
    /// Those of the request, if it is not one that would run.
    pub async fn with_context<T>(
        &self,
        request: impl Into<DynamicRequest>,
        run: impl AsyncFnOnce(&Context<'_>) -> T,
    ) -> Result<T, Vec<ServerError>> {
        self.0.with_context(request.into().inner, &[], run).await
    }

    /// The same for a field that is in others, as
    /// [`with_context_at`](crate::Schema::with_context_at) does.
    ///
    /// # Errors
    ///
    /// Those of the request, and [`ErrorCode::BadRequest`](crate::ErrorCode::BadRequest) if it
    /// has no such field.
    pub async fn with_context_at<T>(
        &self,
        request: impl Into<DynamicRequest>,
        path: &[&str],
        run: impl AsyncFnOnce(&Context<'_>) -> T,
    ) -> Result<T, Vec<ServerError>> {
        self.0.with_context(request.into().inner, path, run).await
    }

    /// Returns the registry of this schema.
    pub fn registry(&self) -> &Registry {
        &self.0.env.registry
    }
}

impl Executor for Schema {
    executor_methods!();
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
            let mut scalar = Type::Scalar(scalar());
            scalar.register(registry)?;
            types.insert(Text::Borrowed(name), scalar);
        }
    }
    Ok(())
}

fn update_interface_possible_types(types: &mut IndexMap<Text, Type>, registry: &mut Registry) {
    let mut interfaces = registry
        .types
        .iter_mut()
        .filter_map(|(name, ty)| match ty {
            MetaType::Interface { possible_types, .. } => Some((name, possible_types)),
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
        assert_eq!(fields["__schema"].ty(), "__Schema!");
        assert_eq!(fields["__type"].ty(), "__Type");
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
