// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{fmt, fmt::Debug, mem::take, sync::Arc};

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
    Context, ContextSelectionSet, Positioned, Result, ServerResult, Value,
    apart::boxed,
    dynamic::{
        FieldValue, InputValue, ObjectAccessor, ResolverContext, SchemaError, Type, TypeRef, Types,
        input_value::move_meta_arguments,
        read::read_arguments,
        request::root_value,
        resolve::{Groups, resolve},
    },
    hash::{IndexMap, map_for},
    parser::types::Field,
    registry::Text,
    registry::{Deprecation, MetaField, MetaType, Registry, SchemaCoordinate},
    resolver_utils::Told,
    schema::no_object,
    subscription::{EventKind, Message, Messages, NotStarted, RootSubscription, Start},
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

    pub(crate) fn register(&mut self, registry: &mut Registry) -> Result<(), SchemaError> {
        if let Some(name) = &self.duplicate {
            return Err(SchemaError::Duplicate {
                at: SchemaCoordinate::Type(&self.name).member(name).to_string(),
            });
        }
        let mut fields = map_for(self.fields.len());

        for field in self.fields.values_mut() {
            if let Some(argument) = &field.duplicate {
                return Err(SchemaError::Duplicate {
                    at: SchemaCoordinate::Type(&self.name)
                        .member(&field.name)
                        .argument(argument)
                        .to_string(),
                });
            }
            let args = move_meta_arguments(&mut field.arguments);

            fields.insert(
                field.name.clone(),
                MetaField {
                    name: take(&mut field.name),
                    description: field.description.take(),
                    args,
                    ty: field.ty.to_text(),
                    type_index: Default::default(),
                    deprecation: take(&mut field.deprecation),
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
                    directive_invocations: to_meta_directive_invocation(take(
                        &mut field.directives,
                    )),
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
                description: self.description.take(),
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
                directive_invocations: to_meta_directive_invocation(take(&mut self.directives)),
                requires_scopes: vec![],
            },
        );

        Ok(())
    }
}

impl SubscriptionField {
    /// Asks the guards, reads the arguments and waits for the resolver to return its
    /// stream.
    async fn start<'a>(
        &'a self,
        types: &'a Types,
        ctx: &'a Context<'a>,
    ) -> Result<Messages<'a, NamedEvent<'a>>, NotStarted> {
        self.guards.check(ctx).await?;
        let args = match read_arguments(types, ctx, &self.arguments) {
            Ok(args) => args,
            Err(err) => return NotStarted::fail(err),
        };
        let started = (self.resolver_fn)(ResolverContext {
            ctx,
            args,
            parent_value: root_value(ctx.query_env),
        });
        let stream = started.0.await?;
        let ty = &self.ty;
        Ok(Box::pin(stream.map(move |value| Message {
            is_last: value.is_err(),
            value: NamedEvent { types, ty, value },
        })))
    }
}

/// The root is the one of these types that the registry names.
impl RootSubscription<Named> for Types {
    fn subscribe<'a>(&'a self, ctx: &'a Context<'a>) -> Start<'a, Named> {
        let name = ctx.schema_env.registry.subscription_type.as_ref();
        let root = name.and_then(|name| self.by_name.get(name));
        let Some(root) = root.and_then(Type::as_subscription) else {
            return Start::Failed(Box::new(no_object()));
        };
        match root.fields.get(ctx.item.node.name.node.as_str()) {
            Some(field) => Start::Later(Box::pin(field.start(self, ctx))),
            None => Start::Unknown,
        }
    }
}

/// The events of a schema whose types have names. An event says nothing of its type,
/// which its field has.
pub(crate) enum Named {}

pub(crate) struct NamedEvent<'a> {
    types: &'a Types,
    ty: &'a TypeRef,
    value: Result<FieldValue<'a>>,
}

impl EventKind for Named {
    type Event<'a> = NamedEvent<'a>;

    fn resolve<'a>(
        event: &'a Self::Event<'_>,
        ctx: &'a ContextSelectionSet<'_>,
        field: &'a Positioned<Field>,
        told: &'a Told<'_>,
    ) -> impl Future<Output = ServerResult<Value>> + Send + 'a {
        event.resolve(ctx, field, told.unwanted)
    }

    /// All that is in it was noted, but a null is not.
    fn noted(value: &Value) -> usize {
        match value {
            Value::Null => 0,
            value => value.uncharged(),
        }
    }
}

impl NamedEvent<'_> {
    /// Resolves it with the selection set of its field. The `unwanted` extensions are not
    /// told of the items in it.
    fn resolve<'a>(
        &'a self,
        ctx: &'a ContextSelectionSet<'_>,
        field: &'a Positioned<Field>,
        unwanted: u32,
    ) -> BoxFuture<'a, ServerResult<Value>> {
        boxed(move || async move {
            let value = match &self.value {
                Ok(value) => value,
                Err(err) => {
                    let err = err.clone().into_server_error(field.pos);
                    return Err(ctx.set_error_path(err));
                }
            };
            let env = ctx.query_env;
            let ctx = env.create_context(ctx.schema_env, ctx.path_node, field, ctx.execute_data);
            let groups = Groups::default();
            // A null is no event of an object without a value, as it would be for the
            // resolver of a query, but null.
            let is_null = value.as_value() == Some(&Value::Null);
            let value = (!is_null).then_some(value);
            let value = resolve(self.types, &ctx, &groups, self.ty, value, unwanted).await?;
            Ok(value.unwrap_or_default())
        })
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
