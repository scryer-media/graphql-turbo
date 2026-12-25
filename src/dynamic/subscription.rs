use std::{fmt, fmt::Debug, sync::Arc};

use futures_util::{
    Future, FutureExt, Stream, StreamExt, TryStreamExt, future::BoxFuture, stream::BoxStream,
};

use super::{
    Directive,
    checks::Guards,
    directive::to_meta_directive_invocation,
    field::{BoxComplexityFn, compute_complexity},
    insert,
};
use crate::{
    ContextSelectionSet, Data, QueryPathNode, QueryPathSegment, Response, Result, Value,
    dynamic::{
        FieldValue, InputValue, ObjectAccessor, ResolverContext, Schema, SchemaError, TypeRef,
        input_value::coerce_arguments,
        resolve::{collect_fields, resolve},
    },
    error_order::sort_errors,
    extensions::ResolveInfo,
    hash::{HashSet, IndexMap},
    registry::Text,
    registry::{Deprecation, MetaField, MetaType, Registry, SchemaCoordinate},
    subscription::BoxFieldStream,
};

type BoxResolveFut<'a> = BoxFuture<'a, Result<BoxStream<'a, Result<FieldValue<'a>>>>>;

/// A future that returned from field resolver
pub struct SubscriptionFieldFuture<'a>(pub(crate) BoxResolveFut<'a>);

impl<'a> SubscriptionFieldFuture<'a> {
    /// Create a ResolverFuture
    ///
    /// Each successful item is completed using the field's declared type.
    /// [`FieldValue::NULL`] is a null event, not an object placeholder; use
    /// `FieldValue::owned_any(())` for a payload-free object event.
    /// An error in the stream is that of one event, as a value that does not fit
    /// the type is, and does not stop later events. A stream that cannot go on ends
    /// after it. An error of the future is the only response, as there is no stream.
    pub fn new<Fut, S, T>(future: Fut) -> Self
    where
        Fut: Future<Output = Result<S>> + Send + 'a,
        S: Stream<Item = Result<T>> + Send + 'a,
        T: Into<FieldValue<'a>> + Send + 'a,
    {
        Self(
            async move {
                let res = future.await?.map_ok(Into::into);
                Ok(res.boxed())
            }
            .boxed(),
        )
    }
}

type BoxResolverFn =
    Arc<dyn for<'a> Fn(ResolverContext<'a>) -> SubscriptionFieldFuture<'a> + Send + Sync>;

/// A GraphQL subscription field
pub struct SubscriptionField {
    pub(crate) visible: Option<fn(&crate::Context<'_>) -> bool>,
    pub(crate) name: Text,
    pub(crate) description: Option<Text>,
    pub(crate) arguments: IndexMap<Text, InputValue>,
    /// The first name that was added twice.
    duplicate: Option<Text>,
    pub(crate) ty: TypeRef,
    pub(crate) resolver_fn: BoxResolverFn,
    pub(crate) deprecation: Deprecation,
    directives: Vec<Directive>,
    guards: Guards,
    complexity: Option<BoxComplexityFn>,
}

impl SubscriptionField {
    /// Create a GraphQL subscription field
    pub fn new<N, T, F>(name: N, ty: T, resolver_fn: F) -> Self
    where
        N: Into<String>,
        T: Into<TypeRef>,
        F: for<'a> Fn(ResolverContext<'a>) -> SubscriptionFieldFuture<'a> + Send + Sync + 'static,
    {
        Self {
            visible: None,
            name: Text::Owned(name.into()),
            description: None,
            arguments: Default::default(),
            duplicate: None,
            ty: ty.into(),
            resolver_fn: Arc::new(resolver_fn),
            deprecation: Deprecation::NoDeprecated,
            directives: Vec::new(),
            guards: Guards::default(),
            complexity: None,
        }
    }

    impl_set_description!();
    impl_set_visible!();
    impl_set_deprecation!();
    impl_directive!();
    impl_guard!();
    impl_set_complexity!();

    /// Add an argument to the subscription field
    #[inline]
    pub fn argument(mut self, input_value: InputValue) -> Self {
        let name = input_value.name.clone();
        insert(&mut self.arguments, &mut self.duplicate, name, input_value);
        self
    }
}

impl Debug for SubscriptionField {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Field")
            .field("name", &self.name)
            .field("description", &self.description)
            .field("arguments", &self.arguments)
            .field("ty", &self.ty)
            .field("deprecation", &self.deprecation)
            .finish()
    }
}

/// A GraphQL subscription type
#[derive(Debug)]
pub struct Subscription {
    pub(crate) visible: Option<fn(&crate::Context<'_>) -> bool>,
    pub(crate) name: Text,
    pub(crate) description: Option<Text>,
    pub(crate) fields: IndexMap<Text, SubscriptionField>,
    /// The first name that was added twice.
    duplicate: Option<Text>,
    directives: Vec<Directive>,
}

impl Subscription {
    /// Create a GraphQL object type
    #[inline]
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            visible: None,
            name: Text::Owned(name.into()),
            description: None,
            fields: Default::default(),
            duplicate: None,
            directives: Vec::new(),
        }
    }

    impl_set_description!();
    impl_set_visible!();
    impl_directive!();

    /// Add an field to the object
    #[inline]
    pub fn field(mut self, field: SubscriptionField) -> Self {
        let name = field.name.clone();
        insert(&mut self.fields, &mut self.duplicate, name, field);
        self
    }

    /// Returns the type name
    #[inline]
    pub fn type_name(&self) -> &str {
        &self.name
    }

    pub(crate) fn register(&self, registry: &mut Registry) -> Result<(), SchemaError> {
        if let Some(name) = &self.duplicate {
            return Err(SchemaError::Duplicate {
                at: SchemaCoordinate::Type(&self.name).member(name).to_string(),
            });
        }
        let mut fields = IndexMap::default();

        for field in self.fields.values() {
            if let Some(argument) = &field.duplicate {
                return Err(SchemaError::Duplicate {
                    at: SchemaCoordinate::Type(&self.name)
                        .member(&field.name)
                        .argument(argument)
                        .to_string(),
                });
            }
            let mut args = IndexMap::default();

            for argument in field.arguments.values() {
                args.insert(argument.name.clone(), argument.to_meta_input_value());
            }

            fields.insert(
                field.name.clone(),
                MetaField {
                    name: field.name.clone(),
                    description: field.description.clone(),
                    args,
                    ty: Text::Owned(field.ty.to_string()),
                    deprecation: field.deprecation.clone(),
                    cache_control: Default::default(),
                    external: false,
                    requires: None,
                    provides: None,
                    visible: field.visible,
                    shareable: false,
                    inaccessible: false,
                    tags: vec![],
                    override_from: None,
                    compute_complexity: None,
                    dynamic_complexity: compute_complexity(
                        field.complexity.as_ref(),
                        &field.arguments,
                    ),
                    directive_invocations: to_meta_directive_invocation(field.directives.clone()),
                    requires_scopes: vec![],
                    sure: false,
                },
            );
        }

        registry.types.insert(
            self.name.clone(),
            MetaType::Object {
                name: self.name.clone(),
                description: self.description.clone(),
                fields,
                cache_control: Default::default(),
                extends: false,
                shareable: false,
                resolvable: true,
                keys: None,
                visible: self.visible,
                inaccessible: false,
                interface_object: false,
                tags: vec![],
                is_subscription: true,
                rust_typename: None,
                directive_invocations: to_meta_directive_invocation(self.directives.clone()),
                requires_scopes: vec![],
            },
        );

        Ok(())
    }

    pub(crate) fn collect_streams<'a>(
        &'a self,
        schema: &Schema,
        ctx: &ContextSelectionSet<'a>,
        streams: &mut Vec<BoxFieldStream<'a>>,
        root_value: &'a FieldValue<'static>,
    ) {
        let mut grouped_fields = IndexMap::default();
        if let Err(err) = collect_fields(
            &mut grouped_fields,
            &self.name,
            ctx,
            &mut HashSet::default(),
        ) {
            streams.push(
                futures_util::stream::once(async move { Response::from_request_errors(vec![err]) })
                    .boxed(),
            );
            return;
        }
        for field in grouped_fields.into_values() {
            if let Some(field_def) = self.fields.get(field.node.name.node.as_str()) {
                let schema = schema.clone();
                let field_type = field_def.ty.clone();
                let resolver_fn = field_def.resolver_fn.clone();
                let arguments = &field_def.arguments;
                let guards = &field_def.guards;
                let ctx = ctx.clone();

                streams.push(
                    asynk_strim::try_stream_fn(move |mut yielder| async move {
                        let field = &field;
                        let ctx_field = ctx.with_field(field);
                        let field_name = ctx_field.item.node.response_key().node.clone();
                        guards.check(&ctx_field).await.map_err(|err| {
                            ctx_field.set_error_path(err.into_server_error(ctx_field.item.pos))
                        })?;
                        let arguments = coerce_arguments(&schema, &ctx_field, &arguments)?;

                        let mut stream = resolver_fn(ResolverContext {
                            ctx: &ctx_field,
                            args: arguments,
                            parent_value: root_value,
                        })
                        .0
                        .await
                        .map_err(|err| {
                            ctx_field.set_error_path(err.into_server_error(ctx_field.item.pos))
                        })?;

                        while let Some(value) = stream.next().await {
                            // The stream ends with an error of its own.
                            let is_last = value.is_err();
                            let value = value.map_err(|err| {
                                ctx_field.set_error_path(err.into_server_error(ctx_field.item.pos))
                            });
                            let f = |execute_data: Option<Data>| {
                                let schema = schema.clone();
                                let field_name = field_name.clone();
                                let field_type = field_type.clone();
                                let ctx_field = ctx_field.clone();

                                async move {
                                    let event_env = ctx_field.query_env.with_fresh_errors();
                                    let mut ctx_field = ctx_field.clone();
                                    ctx_field.query_env = &event_env;
                                    ctx_field.execute_data = execute_data.as_ref();
                                    let ri = ResolveInfo {
                                        path_node: &QueryPathNode {
                                            parent: None,
                                            segment: QueryPathSegment::Name(&field_name),
                                        },
                                        parent_type: schema
                                            .0
                                            .env
                                            .registry
                                            .subscription_type
                                            .as_ref()
                                            .unwrap(),
                                        return_type: &field_type.to_string(),
                                        name: field.node.name.node.as_str(),
                                        alias: field
                                            .node
                                            .alias
                                            .as_ref()
                                            .map(|alias| alias.node.as_str()),
                                        is_for_introspection: false,
                                        field: &field.node,
                                    };
                                    // An event's explicit null is absent output, not the
                                    // object placeholder supported by query resolvers.
                                    let resolve_fut = async {
                                        let value = value.as_ref().map_err(Clone::clone)?;
                                        let value = (value.as_value() != Some(&Value::Null))
                                            .then_some(value);
                                        resolve(&schema, &ctx_field, &field_type, value).await
                                    };
                                    futures_util::pin_mut!(resolve_fut);
                                    let value = ctx_field
                                        .query_env
                                        .extensions
                                        .resolve(ri, &mut resolve_fut)
                                        .await;
                                    let value = match value {
                                        Err(err) if field_type.is_nullable() => {
                                            ctx_field.add_error(err);
                                            Ok(None)
                                        }
                                        result => result,
                                    };

                                    let mut response = match value {
                                        Ok(value) => {
                                            let mut map = IndexMap::default();
                                            map.insert(
                                                field_name.clone(),
                                                value.unwrap_or_default(),
                                            );
                                            Response::new(Value::Object(map))
                                        }
                                        Err(err) => Response::from_errors(vec![err]),
                                    };
                                    response.errors.extend(std::mem::take(
                                        &mut *event_env.errors().lock().unwrap(),
                                    ));
                                    sort_errors(&mut response.errors, &event_env.prepared);
                                    response
                                }
                            };
                            let resp = ctx_field
                                .query_env
                                .extensions
                                .execute(ctx_field.query_env.prepared.name.as_deref(), f)
                                .await;
                            yielder.yield_ok(resp).await;
                            if is_last {
                                break;
                            }
                        }

                        Ok(())
                    })
                    .map(|res| res.unwrap_or_else(|err| Response::from_request_errors(vec![err])))
                    .boxed(),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use futures_util::StreamExt;

    use crate::{Value, dynamic::*, value};

    #[tokio::test]
    async fn subscription() {
        struct MyObjData {
            value: i32,
        }

        let my_obj = Object::new("MyObject").field(Field::new(
            "value",
            TypeRef::named_nn(TypeRef::INT),
            |ctx| {
                FieldFuture::new(async {
                    Ok(Some(Value::from(
                        ctx.parent_value.try_downcast_ref::<MyObjData>()?.value,
                    )))
                })
            },
        ));

        let query = Object::new("Query").field(Field::new(
            "value",
            TypeRef::named_nn(TypeRef::INT),
            |_| FieldFuture::new(async { Ok(FieldValue::none()) }),
        ));

        let subscription = Subscription::new("Subscription").field(SubscriptionField::new(
            "obj",
            TypeRef::named_nn(my_obj.type_name()),
            |_| {
                SubscriptionFieldFuture::new(async {
                    Ok(asynk_strim::try_stream_fn(|mut yielder| async move {
                        for i in 0..10 {
                            tokio::time::sleep(Duration::from_millis(100)).await;
                            yielder
                                .yield_ok(FieldValue::owned_any(MyObjData { value: i }))
                                .await;
                        }

                        Ok(())
                    }))
                })
            },
        ));

        let schema = Schema::build(query.type_name(), None, Some(subscription.type_name()))
            .register(my_obj)
            .register(query)
            .register(subscription)
            .finish()
            .unwrap();

        let mut stream = schema.execute_stream("subscription { obj { value } }");
        for i in 0..10 {
            assert_eq!(
                stream.next().await.unwrap().into_result().unwrap().data,
                value!({
                    "obj": { "value": i }
                })
            );
        }
    }

    #[tokio::test]
    async fn borrow_context() {
        struct State {
            value: i32,
        }

        let query =
            Object::new("Query").field(Field::new("value", TypeRef::named(TypeRef::INT), |_| {
                FieldFuture::new(async { Ok(FieldValue::NONE) })
            }));

        let subscription = Subscription::new("Subscription").field(SubscriptionField::new(
            "values",
            TypeRef::named_nn(TypeRef::INT),
            |ctx| {
                SubscriptionFieldFuture::new(async move {
                    Ok(asynk_strim::try_stream_fn(|mut yielder| async move {
                        for i in 0..10 {
                            tokio::time::sleep(Duration::from_millis(100)).await;
                            yielder
                                .yield_ok(FieldValue::value(
                                    ctx.data_unchecked::<State>().value + i,
                                ))
                                .await;
                        }

                        Ok(())
                    }))
                })
            },
        ));

        let schema = Schema::build("Query", None, Some(subscription.type_name()))
            .register(query)
            .register(subscription)
            .data(State { value: 123 })
            .finish()
            .unwrap();

        let mut stream = schema.execute_stream("subscription { values }");
        for i in 0..10 {
            assert_eq!(
                stream.next().await.unwrap().into_result().unwrap().data,
                value!({ "values": i + 123 })
            );
        }
    }
}
