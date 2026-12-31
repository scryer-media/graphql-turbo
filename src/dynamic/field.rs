// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{
    any::Any,
    borrow::Cow,
    fmt::{self, Debug},
    ops::Deref,
    sync::Arc,
};

use futures_util::{Future, FutureExt, future::BoxFuture};

use super::{
    Directive, Type, checks::Guards, field_parts::FieldParts, insert,
    read::arguments_for_complexity,
};
use crate::{
    CacheControl, Context, Error, ErrorCode, Result, Value,
    dynamic::{InputValue, ObjectAccessor, TypeRef},
    hash::IndexMap,
    registry::Complexity,
    registry::FederationDirective,
    registry::Text,
};

/// A value returned from the resolver function
pub struct FieldValue<'a>(pub(crate) FieldValueInner<'a>);

pub(crate) enum FieldValueInner<'a> {
    /// Const value
    Value(Value),
    /// Borrowed any value
    /// The first item is the [`std::any::type_name`] of the value used for
    /// debugging.
    BorrowedAny(Cow<'static, str>, &'a (dyn Any + Send + Sync)),
    /// Owned any value
    /// The first item is the [`std::any::type_name`] of the value used for
    /// debugging.
    OwnedAny(Cow<'static, str>, Box<dyn Any + Send + Sync>),
    /// A list
    List(Vec<FieldValue<'a>>),
    /// A typed Field value
    WithType {
        /// Field value
        value: Box<FieldValue<'a>>,
        /// Object name
        ty: Cow<'static, str>,
    },
}

impl Debug for FieldValue<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.0 {
            FieldValueInner::Value(v) => write!(f, "{}", v),
            FieldValueInner::BorrowedAny(ty, _)
            | FieldValueInner::OwnedAny(ty, _)
            | FieldValueInner::WithType { ty, .. } => write!(f, "{}", ty),
            FieldValueInner::List(list) => match list.first() {
                Some(v) => {
                    write!(f, "[{:?}, ...]", v)
                }
                None => {
                    write!(f, "[()]")
                }
            },
        }
    }
}

impl From<()> for FieldValue<'_> {
    #[inline]
    fn from(_: ()) -> Self {
        Self(FieldValueInner::Value(Value::Null))
    }
}

impl From<Value> for FieldValue<'_> {
    #[inline]
    fn from(value: Value) -> Self {
        Self(FieldValueInner::Value(value))
    }
}

impl<'a, T: Into<FieldValue<'a>>> From<Vec<T>> for FieldValue<'a> {
    fn from(values: Vec<T>) -> Self {
        Self(FieldValueInner::List(
            values.into_iter().map(Into::into).collect(),
        ))
    }
}

impl<'a> FieldValue<'a> {
    /// A null value equivalent to `FieldValue::Value(Value::Null)`
    ///
    /// It is null for a field of any type. For an object that has no data, whose
    /// fields do not need any, use `FieldValue::owned_any(())`.
    pub const NULL: FieldValue<'a> = Self(FieldValueInner::Value(Value::Null));

    /// A none value equivalent to `None::<FieldValue>`
    ///
    /// It is more convenient to use when your resolver needs to return `None`.
    ///
    /// # Examples
    ///
    /// ```
    /// use graphql_turbo::dynamic::*;
    ///
    /// let query =
    ///     Object::new("Query").field(Field::new("value", TypeRef::named(TypeRef::INT), |ctx| {
    ///         FieldFuture::new(async move { Ok(FieldValue::NONE) })
    ///     }));
    /// ```
    pub const NONE: Option<FieldValue<'a>> = None;

    /// Returns a `None::<FieldValue>` meaning the resolver no results.
    pub const fn none() -> Option<FieldValue<'a>> {
        None
    }

    /// Create a FieldValue from [`Value`]
    #[inline]
    pub fn value(value: impl Into<Value>) -> Self {
        Self(FieldValueInner::Value(value.into()))
    }

    /// Create a FieldValue from owned any value
    #[inline]
    pub fn owned_any<T: Any + Send + Sync>(obj: T) -> Self {
        Self(FieldValueInner::OwnedAny(
            std::any::type_name::<T>().into(),
            Box::new(obj),
        ))
    }

    /// Create a FieldValue from unsized any value
    #[inline]
    pub fn boxed_any(obj: Box<dyn Any + Send + Sync>) -> Self {
        Self(FieldValueInner::OwnedAny("Any".into(), obj))
    }

    /// Create a FieldValue from owned any value
    #[inline]
    pub fn borrowed_any(obj: &'a (dyn Any + Send + Sync)) -> Self {
        Self(FieldValueInner::BorrowedAny("Any".into(), obj))
    }

    /// Create a FieldValue from list
    #[inline]
    pub fn list<I, T>(values: I) -> Self
    where
        I: IntoIterator<Item = T>,
        T: Into<FieldValue<'a>>,
    {
        Self(FieldValueInner::List(
            values.into_iter().map(Into::into).collect(),
        ))
    }

    /// Create a FieldValue and specify its type, which must be an object
    ///
    /// NOTE: Fields of type `Interface` or `Union` must return
    /// `FieldValue::WithType`.
    ///
    /// # Examples
    ///
    /// ```
    /// use graphql_turbo::{dynamic::*, value, Value};
    ///
    /// struct MyObjData {
    ///     a: i32,
    /// }
    ///
    /// let my_obj = Object::new("MyObj").field(Field::new(
    ///     "a",
    ///     TypeRef::named_nn(TypeRef::INT),
    ///     |ctx| FieldFuture::new(async move {
    ///         let data = ctx.parent_value.try_downcast_ref::<MyObjData>()?;
    ///         Ok(Some(Value::from(data.a)))
    ///     }),
    /// ));
    ///
    /// let my_union = Union::new("MyUnion").possible_type(my_obj.type_name());
    ///
    /// let query = Object::new("Query").field(Field::new(
    ///     "obj",
    ///     TypeRef::named_nn(my_union.type_name()),
    ///     |_| FieldFuture::new(async move {
    ///         Ok(Some(FieldValue::owned_any(MyObjData { a: 10 }).with_type("MyObj")))
    ///     }),
    /// ));
    ///
    /// let schema = Schema::build("Query", None, None)
    ///     .register(my_obj)
    ///     .register(my_union)
    ///     .register(query)
    ///     .finish()
    ///     .unwrap();
    ///
    /// # tokio::runtime::Runtime::new().unwrap().block_on(async move {
    /// assert_eq!(
    ///    schema
    ///        .execute("{ obj { ... on MyObj { a } } }")
    ///        .await
    ///        .into_result()
    ///        .unwrap()
    ///        .data,
    ///    value!({ "obj": { "a": 10 } })
    /// );
    /// # });
    /// ```
    pub fn with_type(self, ty: impl Into<Cow<'static, str>>) -> Self {
        Self(FieldValueInner::WithType {
            value: Box::new(self),
            ty: ty.into(),
        })
    }

    /// If the FieldValue is a value, returns the associated
    /// Value. Returns `None` otherwise.
    #[inline]
    pub fn as_value(&self) -> Option<&Value> {
        match &self.0 {
            FieldValueInner::Value(value) => Some(value),
            FieldValueInner::WithType { value, .. } => value.as_value(),
            _ => None,
        }
    }

    /// Like `as_value`, but returns `Result`.
    #[inline]
    pub fn try_to_value(&self) -> Result<&Value> {
        self.as_value().ok_or_else(|| {
            Error::coded(
                ErrorCode::InternalServerError,
                format!("internal: \"{:?}\" not a Value", self),
            )
        })
    }

    /// If the FieldValue is a list, returns the associated
    /// vector. Returns `None` otherwise.
    #[inline]
    pub fn as_list(&self) -> Option<&[FieldValue<'_>]> {
        match &self.0 {
            FieldValueInner::List(values) => Some(values),
            FieldValueInner::WithType { value, .. } => value.as_list(),
            _ => None,
        }
    }

    /// Like `as_list`, but returns `Result`.
    #[inline]
    pub fn try_to_list(&self) -> Result<&[FieldValue<'_>]> {
        self.as_list().ok_or_else(|| {
            Error::coded(
                ErrorCode::InternalServerError,
                format!("internal: \"{:?}\" not a List", self),
            )
        })
    }

    /// If the FieldValue is a any, returns the associated
    /// vector. Returns `None` otherwise.
    #[inline]
    pub fn downcast_ref<T: Any>(&self) -> Option<&T> {
        match &self.0 {
            FieldValueInner::BorrowedAny(_, value) => value.downcast_ref::<T>(),
            FieldValueInner::OwnedAny(_, value) => value.downcast_ref::<T>(),
            _ => None,
        }
    }

    /// Like `downcast_ref`, but returns `Result`.
    #[inline]
    pub fn try_downcast_ref<T: Any>(&self) -> Result<&T> {
        self.downcast_ref().ok_or_else(|| {
            Error::coded(
                ErrorCode::InternalServerError,
                format!(
                    "internal: \"{:?}\" is not of the expected type \"{}\"",
                    self,
                    std::any::type_name::<T>()
                ),
            )
        })
    }
}

type BoxResolveFut<'a> = BoxFuture<'a, Result<Option<FieldValue<'a>>>>;

/// A context for resolver function
pub struct ResolverContext<'a> {
    /// GraphQL context
    pub ctx: &'a Context<'a>,
    /// Field arguments
    pub args: ObjectAccessor<'a>,
    /// Parent value
    pub parent_value: &'a FieldValue<'a>,
}

impl<'a> Deref for ResolverContext<'a> {
    type Target = Context<'a>;

    fn deref(&self) -> &Self::Target {
        self.ctx
    }
}

/// A future that returned from field resolver
pub enum FieldFuture<'a> {
    /// A pure value without any async operation
    Value(Option<FieldValue<'a>>),

    /// A future that returned from field resolver
    Future(BoxResolveFut<'a>),
}

impl<'a> FieldFuture<'a> {
    /// Create a `FieldFuture` from a `Future`
    pub fn new<Fut, R>(future: Fut) -> Self
    where
        Fut: Future<Output = Result<Option<R>>> + Send + 'a,
        R: Into<FieldValue<'a>> + Send,
    {
        FieldFuture::Future(
            async move {
                let res = future.await?;
                Ok(res.map(Into::into))
            }
            .boxed(),
        )
    }

    /// Create a `FieldFuture` from a `Value`
    pub fn from_value(value: Option<Value>) -> Self {
        FieldFuture::Value(value.map(FieldValue::from))
    }
}

pub(crate) type BoxResolverFn =
    Box<dyn for<'a> Fn(ResolverContext<'a>) -> FieldFuture<'a> + Send + Sync>;

pub(crate) type BoxComplexityFn = Arc<dyn Fn(&ObjectAccessor<'_>, usize) -> usize + Send + Sync>;

/// What the check of the limits calls for the complexity of a field.
pub(crate) fn compute_complexity(
    complexity: Option<&BoxComplexityFn>,
    parent: &Text,
    name: &Text,
) -> Option<Complexity> {
    let (complexity, parent, name) = (complexity?.clone(), parent.clone(), name.clone());
    Some(Complexity::Dynamic(Arc::new(
        move |ctx, variables, field, child| {
            // The definitions are those that the resolver has.
            let found = ctx.types.and_then(|types| {
                let arguments = match types.by_name.get(&parent)? {
                    Type::Object(object) => &object.fields.get(&name)?.parts.arguments,
                    Type::Subscription(object) => &object.fields.get(&name)?.parts.arguments,
                    _ => return None,
                };
                Some((types, arguments))
            });
            let values = match found {
                Some((types, arguments)) => {
                    arguments_for_complexity(ctx, types, variables, field, arguments)?
                }
                None => ObjectAccessor::arguments(IndexMap::default()),
            };
            Ok(complexity(&values, child))
        },
    )))
}

/// A GraphQL field
pub struct Field {
    pub(crate) parts: FieldParts,
    pub(crate) resolver_fn: BoxResolverFn,
    pub(crate) guards: Guards,
    pub(crate) skip_object_guard: bool,
    pub(crate) complexity: Option<BoxComplexityFn>,
    pub(crate) cache_control: CacheControl,
}

impl Debug for Field {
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

impl Field {
    /// Create a GraphQL field
    pub fn new<N, T, F>(name: N, ty: T, resolver_fn: F) -> Self
    where
        N: Into<String>,
        T: Into<TypeRef>,
        F: for<'a> Fn(ResolverContext<'a>) -> FieldFuture<'a> + Send + Sync + 'static,
    {
        Self {
            parts: FieldParts::new(name.into(), ty.into()),
            resolver_fn: Box::new(resolver_fn),
            guards: Guards::default(),
            skip_object_guard: false,
            complexity: None,
            cache_control: CacheControl::default(),
        }
    }

    impl_field_parts!();
    impl_federated_field_parts!();
    impl_set_cache_control!();
    impl_guard!();
    impl_set_complexity!();

    /// Say that the field may be another for each of those who ask for it, as with
    /// `#[graphql(shared = false)]`. Then a subscriber whose selection has it resolves each
    /// event itself, see [`shared_subscriptions`](crate::shared_subscriptions). A field with a
    /// guard is so without this.
    #[cfg(feature = "shared-subscriptions")]
    #[cfg_attr(docsrs, doc(cfg(feature = "shared-subscriptions")))]
    #[inline]
    pub fn not_shared(mut self) -> Self {
        self.parts.unshared = true;
        self
    }

    impl_set_cost!(parts);
    impl_set_cache_tag!(parts);

    /// Say how many items the list of the field has, for the cost that the router counts when
    /// using Apollo Federation.
    ///
    /// Reference: <https://www.apollographql.com/docs/graphos/reference/federation/directives#listsize>
    #[inline]
    pub fn list_size(mut self, size: ListSize) -> Self {
        size.0.add_to(&mut self.parts.federation);
        self
    }

    /// Set the label of the `@override`, which says for how many of the requests the field is
    /// taken over: `percent(10)`. It has no effect without
    /// [`override_from`](Self::override_from).
    ///
    /// Reference: <https://www.apollographql.com/docs/graphos/reference/federation/directives#override>
    #[inline]
    pub fn override_label(mut self, label: impl Into<String>) -> Self {
        FederationDirective::OverrideLabel(Text::Owned(label.into()))
            .add_to(&mut self.parts.federation);
        self
    }
}

/// How many items the list of a field has, for [`Field::list_size`].
///
/// ```
/// use graphql_turbo::dynamic::*;
///
/// let users = Field::new("users", TypeRef::named_nn_list("User"), |_| {
///     FieldFuture::from_value(None)
/// })
/// .argument(InputValue::new("first", TypeRef::named(TypeRef::INT)))
/// .list_size(ListSize::new().slicing_arguments(["first"]));
/// ```
#[derive(Debug, Clone)]
pub struct ListSize(FederationDirective);

impl Default for ListSize {
    fn default() -> Self {
        Self(FederationDirective::ListSize {
            assumed_size: None,
            slicing_arguments: Vec::new().into(),
            sized_fields: Vec::new().into(),
            require_one_slicing_argument: None,
        })
    }
}

impl ListSize {
    /// One that says nothing yet
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The most items that there are, if no slicing argument says it
    #[must_use]
    pub fn assumed_size(mut self, size: i32) -> Self {
        if let FederationDirective::ListSize { assumed_size, .. } = &mut self.0 {
            *assumed_size = Some(size);
        }
        self
    }

    /// The arguments of the field that say how many items are asked for
    #[must_use]
    pub fn slicing_arguments<I: IntoIterator<Item = T>, T: Into<String>>(
        mut self,
        names: I,
    ) -> Self {
        if let FederationDirective::ListSize {
            slicing_arguments, ..
        } = &mut self.0
        {
            *slicing_arguments = names.into_iter().map(|it| Text::Owned(it.into())).collect();
        }
        self
    }

    /// The fields that have the items, if the field returns an object with these lists
    #[must_use]
    pub fn sized_fields<I: IntoIterator<Item = T>, T: Into<String>>(mut self, names: I) -> Self {
        if let FederationDirective::ListSize { sized_fields, .. } = &mut self.0 {
            *sized_fields = names.into_iter().map(|it| Text::Owned(it.into())).collect();
        }
        self
    }

    /// Whether a request has to have exactly one of the slicing arguments, as it does
    /// without this
    #[must_use]
    pub fn require_one_slicing_argument(mut self, require: bool) -> Self {
        if let FederationDirective::ListSize {
            require_one_slicing_argument,
            ..
        } = &mut self.0
        {
            *require_one_slicing_argument = Some(require);
        }
        self
    }
}
