// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{
    fmt,
    fmt::Debug,
    sync::{Arc, atomic::AtomicU64},
};

use futures_util::{
    Future, FutureExt, Stream, StreamExt, TryStreamExt,
    future::{BoxFuture, Either},
    stream::{BoxStream, select_all},
};

use graphql_turbo_value::{key_len, object_len};

use super::{
    Directive,
    checks::Guards,
    directive::to_meta_directive_invocation,
    field::{BoxComplexityFn, compute_complexity},
    insert,
};
use crate::{
    Context, Data, Error, Positioned, QueryEnv, QueryPathNode, QueryPathSegment, Response, Result,
    SchemaEnv, ServerError, ServerResult, Value,
    dynamic::{
        FieldValue, InputValue, ObjectAccessor, ResolverContext, SchemaError, Type, TypeRef, Types,
        read::read_arguments,
        request::root_value,
        resolve::{Groups, Merged, collect_fields, resolve},
    },
    extensions::ResolveInfo,
    hash::{HashSet, IndexMap, map_for},
    merged_fields::differing_root,
    parser::types::Field,
    registry::Text,
    registry::{Deprecation, MetaField, MetaType, Registry, SchemaCoordinate},
    resolver_utils::{pin, resolve_event_with_hooks},
    response_stream::{ResponseStream, send},
    schema::no_object,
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
    ///
    /// # Errors
    ///
    /// - An error of the future is the only response, as there is no stream.
    /// - An error that the stream yields is sent as a response, and ends the
    ///   subscription. What the stream has after it is not asked for.
    /// - An error of an event, such as a value that does not fit the type or a field
    ///   that fails, is in the response for that event. Later events are sent.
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
        let mut fields = map_for(self.fields.len());

        for field in self.fields.values() {
            if let Some(argument) = &field.duplicate {
                return Err(SchemaError::Duplicate {
                    at: SchemaCoordinate::Type(&self.name)
                        .member(&field.name)
                        .argument(argument)
                        .to_string(),
                });
            }
            let mut args = map_for(field.arguments.len());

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
                    type_index: Default::default(),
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
                    name_is_checked: false,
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

    /// What a subscription needs until it ends.
    fn run<'a>(
        &'a self,
        types: &'a Types,
        schema_env: &'a SchemaEnv,
        env: &'a QueryEnv,
    ) -> impl Future<Output = ()> + Send + 'a {
        let mut fields = self.root_fields(schema_env, env);
        // An operation that passed the checks has one field.
        let single = match &mut fields {
            Ok(fields) if fields.len() == 1 => fields.pop(),
            _ => None,
        };
        match single {
            Some((definition, field)) => {
                Either::Left(run_field(types, schema_env, env, definition, field))
            }
            None => Either::Right(pin(run_together(types, schema_env, env, fields))),
        }
    }

    fn root_fields(&self, schema_env: &SchemaEnv, env: &QueryEnv) -> ServerResult<RootFields<'_>> {
        let selection_set = &env.prepared.operation.node.selection_set;
        let ctx = env.create_context(schema_env, None, selection_set, None);
        let mut grouped = IndexMap::default();
        collect_fields(&mut grouped, &self.name, &ctx, &mut HashSet::default())?;
        for Merged {
            field, conflict, ..
        } in grouped.values()
        {
            if let Some(difference) = *conflict {
                return Err(differing_root(field, difference));
            }
        }
        let fields = grouped.into_values().filter_map(|Merged { field, .. }| {
            let definition = self.fields.get(field.node.name.node.as_str())?;
            Some((definition, Box::new(field)))
        });
        Ok(fields.collect())
    }
}

/// Has `send` take the responses of a subscription until it ends.
pub(crate) async fn run_dynamic_subscription(
    types: &Types,
    schema_env: &SchemaEnv,
    env: &QueryEnv,
) {
    let name = schema_env.registry.subscription_type.as_ref();
    let root = name.and_then(|name| types.by_name.get(name));
    match root.and_then(Type::as_subscription) {
        Some(root) => root.run(types, schema_env, env).await,
        None => send(Response::from_request_errors(vec![no_object()])).await,
    }
}

type RootFields<'a> = Vec<(&'a SubscriptionField, Box<Positioned<Field>>)>;

async fn run_together(
    types: &Types,
    schema_env: &SchemaEnv,
    env: &QueryEnv,
    fields: ServerResult<RootFields<'_>>,
) {
    let fields = match fields {
        Ok(fields) => fields,
        Err(err) => {
            let response = Response::from_request_errors(vec![err]);
            return send(response).await;
        }
    };
    let mut responses = select_all(fields.into_iter().map(|(definition, field)| {
        Box::pin(ResponseStream::new(run_field(
            types, schema_env, env, definition, field,
        )))
    }));
    while let Some(response) = responses.next().await {
        send(response).await;
    }
}

/// Each field that waits for a message holds the state of this, so there is nothing in
/// it that only a message needs.
// Not an `async fn`, which has its arguments twice: as they came, and as variables.
#[expect(
    clippy::manual_async_fn,
    reason = "an `async fn` holds its arguments twice"
)]
fn run_field<'a>(
    types: &'a Types,
    schema_env: &'a SchemaEnv,
    env: &'a QueryEnv,
    definition: &'a SubscriptionField,
    field: Box<Positioned<Field>>,
) -> impl Future<Output = ()> + Send + 'a {
    async move {
        let path = QueryPathNode {
            parent: None,
            segment: QueryPathSegment::Name(&field.node.response_key().node),
        };
        let ctx = env.create_context(schema_env, Some(path), &*field, None);
        let mut messages = {
            let started = pin(start(types, definition, &ctx)).await;
            match started {
                Ok(messages) => messages,
                Err(err) => {
                    // There is no stream, so this is the only response.
                    let send = pin(async {
                        let response = Response::from_request_errors(vec![err]);
                        send(response).await;
                    });
                    return send.await;
                }
            }
        };
        loop {
            let (is_last, respond) = {
                let Some(value) = messages.next().await else {
                    break;
                };
                // The stream ends with an error of its own.
                let is_last = value.is_err();
                let value = value.map_err(|err| place(&ctx, err));
                let ctx = &ctx;
                let field = MessageField {
                    types,
                    ctx,
                    definition,
                };
                (is_last, pin(field.respond(value)))
            };
            respond.await;
            if is_last {
                break;
            }
        }
    }
}

fn place(ctx: &Context<'_>, err: Error) -> ServerError {
    ctx.set_error_path(err.into_server_error(ctx.item.pos))
}

/// Waits for the resolver to return its stream.
async fn start<'a>(
    types: &'a Types,
    definition: &'a SubscriptionField,
    ctx: &'a Context<'a>,
) -> ServerResult<BoxStream<'a, Result<FieldValue<'a>>>> {
    let guards = &definition.guards;
    guards.check(ctx).await.map_err(|err| place(ctx, err))?;
    let args = read_arguments(types, ctx, &definition.arguments)?;
    let started = (definition.resolver_fn)(ResolverContext {
        ctx,
        args,
        parent_value: root_value(ctx.query_env),
    });
    started.0.await.map_err(|err| place(ctx, err))
}

/// A field of the root whose messages have a response each.
struct MessageField<'a> {
    types: &'a Types,
    ctx: &'a Context<'a>,
    definition: &'a SubscriptionField,
}

impl<'a> MessageField<'a> {
    /// The response to a message, which is executed like a query of its own.
    async fn respond(self, message: ServerResult<FieldValue<'a>>) {
        let (field, message) = (&self, &message);
        let run = |data: Option<Data>| async move { field.execute(message, data.as_ref()).await };
        let env = self.ctx.query_env;
        let response = env
            .extensions
            .execute(env.prepared.name.as_deref(), run)
            .await;
        send(response).await;
    }

    async fn execute(
        &self,
        message: &ServerResult<FieldValue<'_>>,
        execute_data: Option<&Data>,
    ) -> Response {
        let field = self.ctx.item;
        let ty = &self.definition.ty;
        // Other fields go on at the same time, and their errors are not of this one.
        let mut env = self.ctx.query_env.clone();
        env.start_event();
        let mut ctx = self.ctx.clone();
        ctx.query_env = &env;
        ctx.execute_data = execute_data;

        let key = &field.node.response_key().node;
        let registry = &self.ctx.schema_env.registry;
        let info = ResolveInfo {
            path_node: &QueryPathNode {
                parent: None,
                segment: QueryPathSegment::Name(key),
            },
            parent_type: registry.subscription_type.as_deref().unwrap_or_default(),
            return_type: &ty.to_string(),
            name: field.node.name.node.as_str(),
            alias: field.node.alias.as_ref().map(|alias| alias.node.as_str()),
            is_for_introspection: false,
            field: &field.node,
        };
        let unwanted =
            env.extensions
                .unwanted(&AtomicU64::new(0), info.parent_type, info.name, false);
        // An event's explicit null is absent output, not the object placeholder
        // supported by query resolvers.
        let groups = Groups::default();
        let mut resolve = std::pin::pin!(async {
            let value = message.as_ref().map_err(Clone::clone)?;
            let value = (value.as_value() != Some(&Value::Null)).then_some(value);
            resolve(self.types, &ctx, &groups, ty, value, unwanted).await
        });
        let result = resolve_event_with_hooks(&ctx, unwanted, info, &mut resolve).await;
        let result = match result {
            Err(err) if ty.is_nullable() => {
                ctx.add_error(err);
                Ok(None)
            }
            result => result,
        };

        // All that is in the value was noted when it was made.
        let (mut response, uncounted) = match result {
            Ok(value) => {
                let value = value.unwrap_or_default();
                let len = if matches!(value, Value::Null) {
                    Value::Null.json_len()
                } else {
                    0
                };
                let mut map = IndexMap::default();
                map.insert(key.clone(), value);
                let around = object_len(1) + key_len(key);
                (Response::new(Value::Object(map)), around + len)
            }
            Err(err) => (Response::from_errors(vec![err]), 0),
        };
        env.finish(self.ctx.schema_env, &mut response, uncounted);
        response
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use futures_util::{StreamExt, stream};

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
                    Ok(stream::iter(0..10).then(move |i| async move {
                        tokio::time::sleep(Duration::from_millis(100)).await;
                        Ok(FieldValue::owned_any(MyObjData { value: i }))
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
                let ctx = ctx.ctx;
                SubscriptionFieldFuture::new(async move {
                    Ok(stream::iter(0..10).then(move |i| async move {
                        tokio::time::sleep(Duration::from_millis(100)).await;
                        Ok(FieldValue::value(ctx.data_unchecked::<State>().value + i))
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
