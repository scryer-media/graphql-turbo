// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{
    fmt::{self, Debug, Display},
    mem::take,
    sync::Arc,
};

use super::{Directive, directive::to_meta_directive_invocation};
use crate::{
    Date, DateTime, InputValueError, LocalTime, Value,
    dynamic::{SchemaError, TypeRef},
    registry::{FederationDirective, Registry, ScalarBuilder, ScalarCheckFn, Text, scalar_check},
    types::{NativeScalar, json},
};

/// The scalars of the library that a schema has without registering them, if it
/// refers to them.
#[expect(clippy::type_complexity, reason = "the type is used in this one place")]
pub(crate) const NATIVE: &[(&str, fn() -> Scalar)] = &[
    (TypeRef::DATE_TIME, Scalar::native::<DateTime>),
    (TypeRef::DATE, Scalar::native::<Date>),
    (TypeRef::LOCAL_TIME, Scalar::native::<LocalTime>),
    (TypeRef::DURATION, Scalar::native::<crate::Duration>),
    (TypeRef::UUID, Scalar::native::<crate::Uuid>),
    (TypeRef::BYTES, Scalar::native::<crate::Bytes>),
    (TypeRef::JSON, Scalar::json),
    (TypeRef::LONG, Scalar::native::<crate::Long>),
    #[cfg(feature = "big-numbers")]
    (TypeRef::BIG_INT, Scalar::native::<crate::BigInt>),
    #[cfg(feature = "big-numbers")]
    (TypeRef::BIG_DECIMAL, Scalar::native::<crate::BigDecimal>),
];

/// The scalars that every schema has.
#[derive(Clone, Copy)]
pub(super) enum BuiltIn {
    Int,
    Float,
    Boolean,
    String,
    Id,
}

/// A GraphQL scalar type
///
/// # Examples
///
/// ```
/// use graphql_turbo::{dynamic::*, value, Value};
///
/// let my_scalar = Scalar::new("MyScalar");
///
/// let query = Object::new("Query").field(Field::new("value", TypeRef::named_nn(my_scalar.type_name()), |ctx| {
///     FieldFuture::new(async move { Ok(Some(Value::from("abc"))) })
/// }));
///
/// # tokio::runtime::Runtime::new().unwrap().block_on(async move {
///
/// let schema = Schema::build(query.type_name(), None, None)
///     .register(my_scalar)
///     .register(query)
///     .finish()?;
///
/// assert_eq!(
///    schema
///        .execute("{ value }")
///        .await
///        .into_result()
///        .unwrap()
///        .data,
///    value!({ "value": "abc" })
/// );
///
/// # Ok::<_, SchemaError>(())
/// # }).unwrap();
/// ```
pub struct Scalar {
    pub(crate) visible: Option<fn(&crate::Context<'_>) -> bool>,
    pub(crate) name: Text,
    pub(crate) description: Option<Text>,
    pub(crate) specified_by_url: Option<Text>,
    pub(crate) validator: Option<ScalarCheckFn>,
    /// Which one it is of those that every schema has.
    pub(super) built_in: Option<BuiltIn>,
    inaccessible: bool,
    tags: Vec<Text>,
    pub(crate) directives: Vec<Directive>,
    requires_scopes: Vec<Text>,
    federation: Vec<FederationDirective>,
}

impl Debug for Scalar {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Scalar")
            .field("name", &self.name)
            .field("description", &self.description)
            .field("specified_by_url", &self.specified_by_url)
            .field("inaccessible", &self.inaccessible)
            .field("tags", &self.tags)
            .field("requires_scopes", &self.requires_scopes)
            .field("federation", &self.federation)
            .finish()
    }
}

impl Scalar {
    /// Create a GraphQL scalar type
    #[inline]
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            visible: None,
            name: Text::Owned(name.into()),
            description: None,
            specified_by_url: None,
            validator: None,
            built_in: None,
            inaccessible: false,
            tags: Vec::new(),
            directives: Vec::new(),
            requires_scopes: Vec::new(),
            federation: Vec::new(),
        }
    }

    /// A scalar of the library. All of a value is checked, since nothing else
    /// reads it.
    fn native<N: NativeScalar>() -> Self {
        Self {
            name: Text::Borrowed(N::NAME),
            description: Some(Text::Borrowed(N::DESCRIPTION)),
            specified_by_url: N::SPECIFIED_BY_URL.map(Text::Borrowed),
            validator: scalar_check::<N>(),
            ..Self::new(N::NAME)
        }
    }

    /// The scalar of [`Json`](crate::Json), which takes any value.
    fn json() -> Self {
        Self::new(json::NAME).description(json::DESCRIPTION)
    }

    impl_set_description!();
    impl_set_visible!();
    impl_set_inaccessible!();
    impl_set_tags!();
    impl_directive!();
    impl_set_requires_scopes!();
    impl_set_authenticated_and_policy!();
    impl_set_cost!();

    /// Set what says why a value is not one of the scalar.
    ///
    /// ```
    /// use graphql_turbo::{Value, dynamic::Scalar};
    ///
    /// let even = Scalar::new("Even").validator(|value| match value {
    ///     Value::Number(number) if number.as_i64().is_some_and(|n| n % 2 == 0) => Ok(()),
    ///     _ => Err("only even numbers"),
    /// });
    /// ```
    pub fn validator<E: Display>(
        self,
        validator: impl Fn(&Value) -> Result<(), E> + Send + Sync + 'static,
    ) -> Self {
        Self {
            validator: Some(Arc::new(move |value| {
                validator(value).map_err(|reason| InputValueError::refused(&reason))
            })),
            ..self
        }
    }

    #[inline]
    pub(crate) fn validate(&self, value: &Value) -> bool {
        match &self.validator {
            Some(validator) => validator(value).is_ok(),
            None => true,
        }
    }

    /// Set the specified by url
    #[inline]
    pub fn specified_by_url(self, specified_by_url: impl Into<String>) -> Self {
        Self {
            specified_by_url: Some(Text::Owned(specified_by_url.into())),
            ..self
        }
    }

    /// Returns the type name
    #[inline]
    pub fn type_name(&self) -> &str {
        &self.name
    }

    pub(crate) fn register(&mut self, registry: &mut Registry) -> Result<(), SchemaError> {
        registry.types.insert(
            self.name.clone(),
            ScalarBuilder::new(self.name.clone())
                .description(self.description.take())
                .check(self.validator.clone())
                .visible(self.visible)
                .inaccessible(self.inaccessible)
                .tags(take(&mut self.tags))
                .specified_by_url(self.specified_by_url.take())
                .directive_invocations(to_meta_directive_invocation(take(&mut self.directives)))
                .requires_scopes(take(&mut self.requires_scopes))
                .federation(take(&mut self.federation).into())
                .build(),
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use graphql_turbo_parser::Pos;

    use crate::{PathSegment, ServerError, dynamic::*, value};

    #[tokio::test]
    async fn custom_scalar() {
        let scalar = Scalar::new("MyScalar");
        let query = Object::new("Query").field(Field::new(
            "value",
            TypeRef::named_nn(scalar.type_name()),
            |_| {
                FieldFuture::new(async move {
                    Ok(Some(value!({
                        "a": 1,
                        "b": "abc",
                    })))
                })
            },
        ));

        let schema = Schema::build(query.type_name(), None, None)
            .register(query)
            .register(scalar)
            .finish()
            .unwrap();

        assert_eq!(
            schema
                .execute("{ value }")
                .await
                .into_result()
                .unwrap()
                .data,
            value!({
                "value": {
                    "a": 1,
                    "b": "abc",
                }
            })
        );
    }

    #[tokio::test]
    async fn invalid_scalar_value() {
        let scalar = Scalar::new("MyScalar");
        let query = Object::new("Query").field(Field::new(
            "value",
            TypeRef::named_nn(scalar.type_name()),
            |_| FieldFuture::new(async move { Ok(Some(FieldValue::owned_any(10i32))) }),
        ));

        let schema = Schema::build(query.type_name(), None, None)
            .register(query)
            .register(scalar)
            .finish()
            .unwrap();

        assert_eq!(
            schema.execute("{ value }").await.into_result().unwrap_err(),
            vec![ServerError::coded(crate::ErrorCode::InternalServerError, "internal: invalid value for scalar \"MyScalar\", expected \"FieldValue::Value\""
                    , Some(Pos { column: 3, line: 1 })).with_path(vec![PathSegment::Field("value".to_owned())])]
        );
    }
}
