// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{
    mem::take,
    sync::{Arc, OnceLock},
};

use super::{
    Directive,
    checks::{Guards, Steps},
    directive::to_meta_directive_invocation,
};
use crate::{
    __private::map_for,
    CustomValidator, Guard, InputType, Name, Value,
    dynamic::TypeRef,
    hash::IndexMap,
    registry::{Deprecation, FederationDirective, InputGuard, MetaInputValue, Text},
};

/// A GraphQL input value type
#[derive(Debug)]
pub struct InputValue {
    pub(crate) visible: Option<fn(&crate::Context<'_>) -> bool>,
    pub(crate) name: Text,
    pub(crate) description: Option<Text>,
    pub(crate) ty: TypeRef,
    pub(crate) default_value: Option<Value>,
    pub(crate) inaccessible: bool,
    pub(crate) tags: Vec<Text>,
    pub(crate) directives: Vec<Directive>,
    federation: Vec<FederationDirective>,
    pub(crate) deprecation: Deprecation,
    pub(super) secret: bool,
    pub(super) steps: Steps,
    guards: Guards,
    /// The name in the objects that are made with a value of this, once there is one.
    key: OnceLock<Name>,
}

impl InputValue {
    /// Create a GraphQL input value type
    #[inline]
    pub fn new(name: impl Into<String>, ty: impl Into<TypeRef>) -> Self {
        Self {
            key: OnceLock::new(),
            visible: None,
            name: Text::Owned(name.into()),
            description: None,
            ty: ty.into(),
            default_value: None,
            inaccessible: false,
            tags: Vec::new(),
            directives: vec![],
            federation: Vec::new(),
            deprecation: Deprecation::NoDeprecated,
            secret: false,
            steps: Steps::default(),
            guards: Guards::default(),
        }
    }

    impl_set_description!();
    impl_set_visible!();
    impl_set_inaccessible!();
    impl_set_tags!();
    impl_directive!();
    impl_set_deprecation!();
    impl_set_cost!();

    /// The router gives the argument a value from an object above the field when using
    /// Apollo Federation. This is the name of a context with a `$`, and a selection of one
    /// field: `$user { id }`. Only for an argument of a field, whose type has to allow null.
    ///
    /// Reference: <https://www.apollographql.com/docs/graphos/reference/federation/directives#fromcontext>
    #[inline]
    pub fn from_context(mut self, field: impl Into<String>) -> Self {
        FederationDirective::FromContext(Text::Owned(field.into())).add_to(&mut self.federation);
        self
    }

    /// Set the default value
    #[inline]
    pub fn default_value(self, value: impl Into<Value>) -> Self {
        Self {
            default_value: Some(value.into()),
            ..self
        }
    }

    /// Keep the value out of errors, logs and traces
    #[inline]
    pub fn secret(self) -> Self {
        Self {
            secret: true,
            ..self
        }
    }

    /// Change the value before the resolver gets it. It is called for what the request has,
    /// which can be null if the type allows it. It is not called for what is left out, and not
    /// for a default, which is only checked.
    ///
    /// Several of these, and the [`validator`](Self::validator)s, run in the order
    /// in which they are added.
    #[inline]
    pub fn process_with(mut self, process: impl Fn(&mut Value) + Send + Sync + 'static) -> Self {
        self.steps.process(process);
        self
    }

    /// Check the value before the resolver gets it. It is not called for null.
    ///
    /// `T` is the Rust type that the value is read as: any [`InputType`], so the
    /// functions of [`validators`](crate::validators) can be used, with their codes.
    ///
    /// ```
    /// use graphql_turbo::{ErrorCode, dynamic::*, validators::maximum};
    ///
    /// # tokio::runtime::Runtime::new().unwrap().block_on(async move {
    /// let first = InputValue::new("first", TypeRef::named_nn(TypeRef::INT))
    ///     .validator(|first: &i32| maximum(first, 100));
    /// let items = Field::new("items", TypeRef::named(TypeRef::INT), |_| {
    ///     FieldFuture::from_value(None)
    /// });
    /// let schema = Schema::build("Query", None, None)
    ///     .register(Object::new("Query").field(items.argument(first)))
    ///     .finish()?;
    /// let response = schema.execute("{ items(first: 101) }").await;
    /// assert_eq!(response.errors[0].code, Some(ErrorCode::ValueTooLarge));
    /// # Ok::<_, SchemaError>(())
    /// # }).unwrap();
    /// ```
    #[inline]
    pub fn validator<T: InputType>(
        mut self,
        validator: impl CustomValidator<T> + Send + Sync + 'static,
    ) -> Self {
        self.steps.validate(validator);
        self
    }

    /// Check each item of a list before the resolver gets it, as `list` does for the
    /// validators of the macros. It is not called for an item that is null, and the error
    /// has the `index` of the item.
    ///
    /// ```
    /// use graphql_turbo::{Value, dynamic::*, validators::maximum};
    ///
    /// # tokio::runtime::Runtime::new().unwrap().block_on(async move {
    /// let ids = InputValue::new("ids", TypeRef::named_nn_list_nn(TypeRef::INT))
    ///     .item_validator(|id: &i32| maximum(id, 100));
    /// let items = Field::new("items", TypeRef::named(TypeRef::INT), |_| {
    ///     FieldFuture::from_value(None)
    /// });
    /// let schema = Schema::build("Query", None, None)
    ///     .register(Object::new("Query").field(items.argument(ids)))
    ///     .finish()?;
    /// let response = schema.execute("{ items(ids: [1, 101]) }").await;
    /// let index = response.errors[0].extensions().get("index");
    /// assert_eq!(index, Some(&Value::from(1)));
    /// # Ok::<_, SchemaError>(())
    /// # }).unwrap();
    /// ```
    #[inline]
    pub fn item_validator<T: InputType>(
        mut self,
        validator: impl CustomValidator<T> + Send + Sync + 'static,
    ) -> Self {
        self.steps.validate_items(validator);
        self
    }

    /// Add a guard to a field of an input object. It is asked if the request gives the field,
    /// also as `null` and wherever the input object is, before the resolver that would get it
    /// runs. If it refuses, that is the error of the field which has the argument. With more
    /// than one, all of them have to agree. They are not asked for a field that is left out,
    /// and not for a default.
    ///
    /// On an argument of a field or of a directive it is asked if the request gives the
    /// argument. For a field of an interface, those of the object that is there are asked: a
    /// guard on an argument of the interface itself is [`SchemaError::GuardOnInterface`] from
    /// [`finish`](super::SchemaBuilder::finish).
    ///
    /// [`SchemaError::GuardOnInterface`]: super::SchemaError::GuardOnInterface
    ///
    /// ```
    /// use graphql_turbo::{Context, Result, dynamic::*};
    ///
    /// struct Admin;
    ///
    /// fn admin(ctx: &Context<'_>) -> Result<()> {
    ///     match ctx.data_opt::<Admin>() {
    ///         Some(_) => Ok(()),
    ///         None => Err("Admins only.".into()),
    ///     }
    /// }
    ///
    /// # tokio::runtime::Runtime::new().unwrap().block_on(async move {
    /// let filter = InputObject::new("Filter")
    ///     .field(InputValue::new("name", TypeRef::named(TypeRef::STRING)))
    ///     .field(InputValue::new("deleted", TypeRef::named(TypeRef::BOOLEAN)).guard(admin));
    /// let users = Field::new("users", TypeRef::named(TypeRef::INT), |_| {
    ///     FieldFuture::from_value(Some(5.into()))
    /// });
    /// let users = users.argument(InputValue::new("filter", TypeRef::named("Filter")));
    /// let schema = Schema::build("Query", None, None)
    ///     .register(filter)
    ///     .register(Object::new("Query").field(users))
    ///     .finish()?;
    /// assert!(schema.execute(r#"{ users(filter: { name: "a" }) }"#).await.is_ok());
    /// let response = schema.execute("{ users(filter: { deleted: true }) }").await;
    /// assert_eq!(response.errors[0].message, "Admins only.");
    /// # Ok::<_, SchemaError>(())
    /// # }).unwrap();
    /// ```
    #[inline]
    pub fn guard(mut self, guard: impl Guard + Send + Sync + 'static) -> Self {
        self.guards.push(guard);
        self
    }

    pub(super) fn has_guard(&self) -> bool {
        !self.guards.is_empty()
    }

    /// Its texts are moved, but for what a request reads: its name and its default value.
    pub(crate) fn move_meta_input_value(&mut self) -> MetaInputValue {
        let shown = (
            self.description.take(),
            take(&mut self.deprecation),
            take(&mut self.tags),
            take(&mut self.directives),
            take(&mut self.federation),
        );
        self.meta(shown)
    }

    /// The same for one that stays as it is.
    pub(crate) fn to_meta_input_value(&self) -> MetaInputValue {
        self.meta((
            self.description.clone(),
            self.deprecation.clone(),
            self.tags.clone(),
            self.directives.clone(),
            self.federation.clone(),
        ))
    }

    fn meta(
        &self,
        (description, deprecation, tags, directives, federation): (
            Option<Text>,
            Deprecation,
            Vec<Text>,
            Vec<Directive>,
            Vec<FederationDirective>,
        ),
    ) -> MetaInputValue {
        let mut meta = MetaInputValue::described(self.name.clone(), description, self.ty.to_text());
        let default = self.default_value.as_ref();
        meta.set_default_value(default.map(|it| Text::Owned(it.to_string())));
        meta.set_is_secret(self.secret);
        meta.set_deprecation(deprecation);
        meta.set_visible(self.visible);
        meta.set_inaccessible(self.inaccessible);
        meta.set_tags(tags);
        meta.set_directive_invocations(to_meta_directive_invocation(directives));
        if !self.guards.is_empty() {
            meta.guard_with(InputGuard::Dynamic(Arc::new(self.guards.clone())));
        }
        meta.set_federation(federation.into());
        meta
    }

    /// The name for an object that is made with a value of this.
    #[inline]
    pub(super) fn key(&self) -> Name {
        self.key.get_or_init(|| Name::new(&self.name)).clone()
    }
}

/// What the registry has for the arguments of a field.
pub(super) fn move_meta_arguments(
    arguments: &mut IndexMap<Text, InputValue>,
) -> IndexMap<Text, MetaInputValue> {
    let mut args = map_for(arguments.len());
    for (name, argument) in arguments {
        args.insert(name.clone(), argument.move_meta_input_value());
    }
    args
}
