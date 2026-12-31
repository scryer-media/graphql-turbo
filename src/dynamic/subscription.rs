// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{fmt, fmt::Debug, mem::take, sync::Arc};

use futures_util::{
    Future, FutureExt, Stream, StreamExt, TryStreamExt, future::BoxFuture, stream::BoxStream,
};

#[cfg(feature = "shared-subscriptions")]
use std::{any::Any, borrow::Cow};

use super::{
    Directive,
    checks::Guards,
    directive::to_meta_directive_invocation,
    field::BoxComplexityFn,
    field_parts::{FieldParts, Registered, register_fields},
    insert,
};
use crate::{
    Context, ContextSelectionSet, Positioned, Result, ServerResult, Value,
    dynamic::{
        FieldValue, InputValue, ObjectAccessor, ResolverContext, SchemaError, Type, TypeRef, Types,
        read::read_arguments, request::root_value, seam::Typed,
    },
    hash::IndexMap,
    parser::types::Field,
    registry::Text,
    registry::{ObjectBuilder, Registry},
    resolver_utils::{Told, guard_subscription, resolve_output},
    schema::no_object,
    subscription::{EventKind, Message, NotStarted, RootSubscription, Start, Started},
};
#[cfg(feature = "shared-subscriptions")]
use crate::{
    SchemaEnv,
    shared_subscriptions::SharedStream,
    subscription::{Messages, shared},
};

type BoxResolveFut<'a> = BoxFuture<'a, Result<Events<'a>>>;

/// What a resolver gives.
pub(crate) enum Events<'a> {
    Own(BoxStream<'a, Result<FieldValue<'a>>>),
    /// Others may have them too.
    #[cfg(feature = "shared-subscriptions")]
    Shared(SharedStream<FieldValue<'static>>),
}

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
                Ok(Events::Own(res.boxed()))
            }
            .boxed(),
        )
    }
}

/// A future that returns the events of a hub, for [`SubscriptionField::shared`]
#[cfg(feature = "shared-subscriptions")]
#[cfg_attr(docsrs, doc(cfg(feature = "shared-subscriptions")))]
pub struct SharedFieldFuture<'a>(BoxResolveFut<'a>);

#[cfg(feature = "shared-subscriptions")]
impl<'a> SharedFieldFuture<'a> {
    /// Create one from a future that subscribes to a hub
    ///
    /// # Errors
    ///
    /// An error of the future is the only response, as there is no stream.
    pub fn new<Fut>(future: Fut) -> Self
    where
        Fut: Future<Output = Result<SharedStream<FieldValue<'static>>>> + Send + 'a,
    {
        Self(Box::pin(async move { Ok(Events::Shared(future.await?)) }))
    }
}

type BoxResolverFn =
    Arc<dyn for<'a> Fn(ResolverContext<'a>) -> SubscriptionFieldFuture<'a> + Send + Sync>;

/// A GraphQL subscription field
pub struct SubscriptionField {
    pub(super) parts: FieldParts,
    pub(crate) resolver_fn: BoxResolverFn,
    guards: Guards,
    skip_object_guard: bool,
    complexity: Option<BoxComplexityFn>,
    #[cfg(feature = "shared-subscriptions")]
    is_shared: bool,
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
            parts: FieldParts::new(name.into(), ty.into()),
            resolver_fn: Arc::new(resolver_fn),
            guards: Guards::default(),
            skip_object_guard: false,
            complexity: None,
            #[cfg(feature = "shared-subscriptions")]
            is_shared: false,
        }
    }

    /// Create a GraphQL subscription field whose events are resolved once for all subscribers
    /// that ask for the same, as with `#[graphql(shared)]`. The events are those of a hub, see
    /// [`shared_subscriptions`](crate::shared_subscriptions).
    ///
    /// ```
    /// # #[cfg(feature = "resolvers")] {
    /// use graphql_turbo::{dynamic::*, shared_subscriptions::*};
    ///
    /// let ticks: SharedEvents<FieldValue<'static>> = SharedEvents::new(16, Lag::Skip);
    /// let hub = ticks.clone();
    /// let field = SubscriptionField::shared("ticks", TypeRef::named_nn(TypeRef::INT), move |_| {
    ///     let events = hub.subscribe();
    ///     SharedFieldFuture::new(async move { Ok(events) })
    /// });
    /// ticks.send(FieldValue::value(1));
    /// # let _ = field;
    /// # }
    /// ```
    #[cfg(feature = "shared-subscriptions")]
    #[cfg_attr(docsrs, doc(cfg(feature = "shared-subscriptions")))]
    pub fn shared<N, T, F>(name: N, ty: T, resolver_fn: F) -> Self
    where
        N: Into<String>,
        T: Into<TypeRef>,
        F: for<'a> Fn(ResolverContext<'a>) -> SharedFieldFuture<'a> + Send + Sync + 'static,
    {
        Self {
            is_shared: true,
            ..Self::new(name, ty, move |ctx| {
                SubscriptionFieldFuture(resolver_fn(ctx).0)
            })
        }
    }

    impl_field_parts!();
    impl_guard!();
    impl_set_complexity!();
}

impl Debug for SubscriptionField {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Field")
            .field("name", &self.parts.name)
            .field("description", &self.parts.description)
            .field("arguments", &self.parts.arguments)
            .field("ty", &self.parts.ty)
            .field("deprecation", &self.parts.deprecation)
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
    /// Those that are for each of the fields.
    guards: Guards,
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
            guards: Guards::default(),
        }
    }

    impl_set_description!();
    impl_set_visible!();
    impl_directive!();
    impl_guard_of_fields!();

    /// Add a field to the object
    #[inline]
    pub fn field(mut self, field: SubscriptionField) -> Self {
        let name = field.parts.name.clone();
        insert(&mut self.fields, &mut self.duplicate, name, field);
        self
    }

    /// Returns the type name
    #[inline]
    pub fn type_name(&self) -> &str {
        &self.name
    }

    pub(crate) fn register(&mut self, registry: &mut Registry) -> Result<(), SchemaError> {
        let fields = self.fields.values_mut().map(|field| Registered {
            #[cfg(feature = "shared-subscriptions")]
            shared: field.is_shared,
            complexity: field.complexity.as_ref(),
            ..Registered::from(&mut field.parts)
        });
        let fields = register_fields(&self.name, self.duplicate.as_ref(), fields)?;

        registry.types.insert(
            self.name.clone(),
            ObjectBuilder::new(self.name.clone(), fields)
                .description(self.description.take())
                .visible(self.visible)
                .is_subscription(true)
                .directive_invocations(to_meta_directive_invocation(take(&mut self.directives)))
                .build(),
        );

        Ok(())
    }
}

impl SubscriptionField {
    /// Asks the guards, reads the arguments and waits for the resolver to return its
    /// stream.
    async fn start<'a>(
        &'a self,
        root: &'a Subscription,
        types: &'a Types,
        ctx: &'a Context<'a>,
    ) -> Result<Started<'a, Named>, NotStarted> {
        if !self.skip_object_guard {
            root.guards.check(ctx).await?;
        }
        if let Some(inputs) = guard_subscription(ctx)
            && let Err(err) = inputs.await
        {
            return NotStarted::fail(err);
        }
        self.guards.check(ctx).await?;
        let args = match read_arguments(types, ctx, &self.parts.arguments) {
            Ok(args) => args,
            Err(err) => return NotStarted::fail(err),
        };
        let started = (self.resolver_fn)(ResolverContext {
            ctx,
            args,
            parent_value: root_value(ctx.query_env),
        });
        let ty = &self.parts.ty;
        match started.0.await? {
            Events::Own(stream) => Ok(Started::Own(Box::pin(stream.map(move |value| Message {
                is_last: value.is_err(),
                value: NamedEvent {
                    ty,
                    value: value.map(EventValue::Own),
                },
            })))),
            #[cfg(feature = "shared-subscriptions")]
            Events::Shared(stream) => {
                let own = move |member| -> Messages<'a, NamedEvent<'a>> {
                    let stream = SharedStream::<FieldValue<'static>>::new(member);
                    Box::pin(stream.map(move |value| Message {
                        is_last: value.is_err(),
                        value: NamedEvent {
                            ty,
                            value: value.map(EventValue::Kept),
                        },
                    }))
                };
                shared(stream.member, (), Box::new(own))
            }
        }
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
            Some(field) => Start::Later(Box::pin(field.start(root, self, ctx))),
            None => Start::Unknown,
        }
    }
}

/// The events of a schema whose types have names. An event says nothing of its type,
/// which its field has.
pub(crate) enum Named {}

pub(crate) struct NamedEvent<'a> {
    ty: &'a TypeRef,
    value: Result<EventValue<'a>>,
}

enum EventValue<'a> {
    Own(FieldValue<'a>),
    /// Others may have it too.
    #[cfg(feature = "shared-subscriptions")]
    Kept(Arc<FieldValue<'static>>),
    /// The same for as long as it is resolved.
    #[cfg(feature = "shared-subscriptions")]
    Lent(&'a FieldValue<'static>),
}

impl EventKind for Named {
    type Event<'a> = NamedEvent<'a>;

    fn resolve<'a>(
        event: &'a Self::Event<'_>,
        ctx: &'a ContextSelectionSet<'_>,
        field: &'a Positioned<Field>,
        told: &'a Told<'_>,
    ) -> impl Future<Output = ServerResult<Value>> + Send + 'a {
        event.resolve(ctx, field, told)
    }

    #[cfg(feature = "shared-subscriptions")]
    type View = ();

    #[cfg(feature = "shared-subscriptions")]
    fn shared<'a>(
        (): (),
        schema_env: &'a SchemaEnv,
        field: &'a Field,
        event: &'a (dyn Any + Send + Sync),
    ) -> NamedEvent<'a> {
        const UNKNOWN: &TypeRef = &TypeRef::Named(Cow::Borrowed(""));
        let name = schema_env.registry.subscription_type.as_ref();
        let root = name.and_then(|name| schema_env.types.by_name.get(name));
        let root = root.and_then(Type::as_subscription);
        let field = root.and_then(|root| root.fields.get(field.name.node.as_str()));
        // The subscriber came by that field, and a hub has events of one type.
        NamedEvent {
            ty: field.map_or(UNKNOWN, |field| &field.parts.ty),
            value: Ok(EventValue::Lent(
                event.downcast_ref().unwrap_or(&FieldValue::NULL),
            )),
        }
    }
}

impl NamedEvent<'_> {
    /// Resolves it with the selection set of its field. The extensions that `told` names
    /// are not told of the items in it.
    async fn resolve(
        &self,
        ctx: &ContextSelectionSet<'_>,
        field: &Positioned<Field>,
        told: &Told<'_>,
    ) -> ServerResult<Value> {
        let value = match &self.value {
            Ok(EventValue::Own(value)) => value,
            #[cfg(feature = "shared-subscriptions")]
            Ok(EventValue::Kept(value)) => &**value,
            #[cfg(feature = "shared-subscriptions")]
            Ok(EventValue::Lent(value)) => *value,
            Err(err) => {
                let err = err.clone().into_server_error(field.pos);
                return Err(ctx.set_error_path(err));
            }
        };
        // An event that is null is that, whatever type it says it is of.
        let value = match value.as_value() {
            Some(Value::Null) => &FieldValue::NULL,
            _ => value,
        };
        let value = Typed::lent(ctx.schema_env, self.ty, value);
        resolve_output(&value, ctx, field, Some(told)).await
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
