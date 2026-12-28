// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use super::{Directive, checks::Steps, directive::to_meta_directive_invocation, insert};
use crate::hash::{IndexMap, map_for};
use crate::{
    CustomValidator, InputType,
    dynamic::InputValue,
    registry::Text,
    registry::{MetaType, Registry, SchemaCoordinate},
};
use std::mem::take;

/// A GraphQL input object type
///
/// # Examples
///
/// ```
/// use graphql_turbo::{dynamic::*, value, Value};
///
/// let my_input = InputObject::new("MyInput")
///     .field(InputValue::new("a", TypeRef::named_nn(TypeRef::INT)))
///     .field(InputValue::new("b", TypeRef::named_nn(TypeRef::INT)));
///
/// let query = Object::new("Query").field(
///     Field::new("add", TypeRef::named_nn(TypeRef::INT), |ctx| {
///         FieldFuture::new(async move {
///             let input = ctx.args.try_get("input")?;
///             let input = input.object()?;
///             let a = input.try_get("a")?.i64()?;
///             let b = input.try_get("b")?.i64()?;
///             Ok(Some(Value::from(a + b)))
///         })
///     })
///     .argument(InputValue::new("input", TypeRef::named_nn(my_input.type_name())))
/// );
///
/// # tokio::runtime::Runtime::new().unwrap().block_on(async move {
///
/// let schema = Schema::build(query.type_name(), None, None)
///     .register(my_input)
///     .register(query)
///     .finish()?;
///
/// assert_eq!(
///    schema
///        .execute("{ add(input: { a: 10, b: 20 }) }")
///        .await
///        .into_result()
///        .unwrap()
///        .data,
///    value!({ "add": 30 })
/// );
///
/// # Ok::<_, SchemaError>(())
/// # }).unwrap();
/// ```
#[derive(Debug)]
pub struct InputObject {
    pub(crate) visible: Option<fn(&crate::Context<'_>) -> bool>,
    pub(crate) name: Text,
    pub(crate) description: Option<Text>,
    pub(crate) fields: IndexMap<Text, InputValue>,
    /// The first name that was added twice.
    duplicate: Option<Text>,
    pub(crate) oneof: bool,
    inaccessible: bool,
    tags: Vec<Text>,
    directives: Vec<Directive>,
    pub(crate) steps: Steps,
}

impl InputObject {
    /// Create a GraphQL input object type
    #[inline]
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            visible: None,
            name: Text::Owned(name.into()),
            description: None,
            fields: Default::default(),
            duplicate: None,
            oneof: false,
            inaccessible: false,
            tags: Vec::new(),
            directives: Vec::new(),
            steps: Steps::default(),
        }
    }

    impl_set_description!();
    impl_set_visible!();
    impl_set_inaccessible!();
    impl_set_tags!();
    impl_directive!();

    /// Add a field
    #[inline]
    pub fn field(mut self, field: InputValue) -> Self {
        let name = field.name.clone();
        insert(&mut self.fields, &mut self.duplicate, name, field);
        self
    }

    /// Check the object after the values of its fields, before the resolver gets
    /// it.
    ///
    /// `T` is the Rust type that it is read as, such as [`Any`](crate::Any), which
    /// has the [`Value`](crate::Value).
    pub fn validator<T: InputType>(
        mut self,
        validator: impl CustomValidator<T> + Send + Sync + 'static,
    ) -> Self {
        self.steps.validate(validator);
        self
    }

    /// Indicates this Input Object is a OneOf Input Object
    pub fn oneof(self) -> Self {
        Self {
            oneof: true,
            ..self
        }
    }

    /// Returns the type name
    #[inline]
    pub fn type_name(&self) -> &str {
        &self.name
    }

    pub(crate) fn register(&mut self, registry: &mut Registry) -> Result<(), super::SchemaError> {
        if let Some(name) = &self.duplicate {
            return Err(super::SchemaError::Duplicate {
                at: SchemaCoordinate::Type(&self.name).member(name).to_string(),
            });
        }
        let mut input_fields = map_for(self.fields.len());

        for field in self.fields.values_mut() {
            input_fields.insert(field.name.clone(), field.move_meta_input_value());
        }

        registry.types.insert(
            self.name.clone(),
            MetaType::InputObject {
                name: self.name.clone(),
                description: self.description.take(),
                input_fields,
                visible: self.visible,
                inaccessible: self.inaccessible,
                tags: take(&mut self.tags),
                rust_typename: None,
                oneof: self.oneof,
                directive_invocations: to_meta_directive_invocation(take(&mut self.directives)),
            },
        );

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::{Pos, ServerError, Value, dynamic::*, value};

    #[tokio::test]
    async fn input_object() {
        let myinput = InputObject::new("MyInput")
            .field(InputValue::new("a", TypeRef::named_nn(TypeRef::INT)))
            .field(InputValue::new("b", TypeRef::named_nn(TypeRef::INT)));
        let query = Object::new("Query").field(
            Field::new("add", TypeRef::named_nn(TypeRef::INT), |ctx| {
                FieldFuture::new(async move {
                    let input = ctx.args.try_get("input")?;
                    let input = input.object()?;
                    let a = input.try_get("a")?.i64()?;
                    let b = input.try_get("b")?.i64()?;
                    Ok(Some(Value::from(a + b)))
                })
            })
            .argument(InputValue::new(
                "input",
                TypeRef::named_nn(myinput.type_name()),
            )),
        );

        let schema = Schema::build(query.type_name(), None, None)
            .register(query)
            .register(myinput)
            .finish()
            .unwrap();

        assert_eq!(
            schema
                .execute("{ add(input: {a: 10, b: 20}) }")
                .await
                .into_result()
                .unwrap()
                .data,
            value!({
                "add": 30
            })
        );
    }

    #[tokio::test]
    async fn oneof_input_object() {
        let myinput = InputObject::new("MyInput")
            .oneof()
            .field(InputValue::new("a", TypeRef::named(TypeRef::INT)))
            .field(InputValue::new("b", TypeRef::named(TypeRef::INT)));

        let query = Object::new("Query").field(
            Field::new("add10", TypeRef::named_nn(TypeRef::INT), |ctx| {
                FieldFuture::new(async move {
                    let input = ctx.args.try_get("input")?;
                    let input = input.object()?;
                    Ok(Some(Value::from(if let Some(a) = input.get("a") {
                        a.i64()? + 10
                    } else if let Some(b) = input.get("b") {
                        b.i64()? + 10
                    } else {
                        unreachable!()
                    })))
                })
            })
            .argument(InputValue::new(
                "input",
                TypeRef::named_nn(myinput.type_name()),
            )),
        );

        let schema = Schema::build(query.type_name(), None, None)
            .register(query)
            .register(myinput)
            .finish()
            .unwrap();

        assert_eq!(
            schema
                .execute("{ add10(input: {a: 10}) }")
                .await
                .into_result()
                .unwrap()
                .data,
            value!({
                "add10": 20
            })
        );

        assert_eq!(
            schema
                .execute("{ add10(input: {b: 20}) }")
                .await
                .into_result()
                .unwrap()
                .data,
            value!({
                "add10": 30
            })
        );

        assert_eq!(
            schema
                .execute("{ add10(input: {}) }")
                .await
                .into_result()
                .unwrap_err(),
            vec![ServerError::coded(
                crate::ErrorCode::BadUserInput,
                "Invalid value for argument \"input\", Oneof input objects requires have exactly one field",
                Some(Pos { column: 9, line: 1 })
            )]
        );

        assert_eq!(
            schema
                .execute("{ add10(input: { a: 10, b: 20 }) }")
                .await
                .into_result()
                .unwrap_err(),
            vec![ServerError::coded(
                crate::ErrorCode::BadUserInput,
                "Invalid value for argument \"input\", Oneof input objects requires have exactly one field",
                Some(Pos { column: 9, line: 1 })
            )]
        );
    }

    #[tokio::test]
    async fn invalid_oneof_input_object() {
        let myinput = InputObject::new("MyInput")
            .oneof()
            .field(InputValue::new("a", TypeRef::named(TypeRef::INT)))
            .field(InputValue::new("b", TypeRef::named_nn(TypeRef::INT)));

        let query = Object::new("Query").field(
            Field::new("value", TypeRef::named_nn(TypeRef::INT), |_| {
                FieldFuture::new(async move { Ok(Some(Value::from(10))) })
            })
            .argument(InputValue::new(
                "input",
                TypeRef::named_nn(myinput.type_name()),
            )),
        );

        let err = Schema::build(query.type_name(), None, None)
            .register(query)
            .register(myinput)
            .finish()
            .unwrap_err();
        let expected = SchemaError::InvalidOneOfField {
            at: "MyInput.b".to_string(),
        };
        assert_eq!(err, expected);

        let myinput = InputObject::new("MyInput")
            .oneof()
            .field(InputValue::new("a", TypeRef::named(TypeRef::INT)))
            .field(InputValue::new("b", TypeRef::named(TypeRef::INT)).default_value(value!(10)));

        let query = Object::new("Query").field(
            Field::new("value", TypeRef::named_nn(TypeRef::INT), |_| {
                FieldFuture::new(async move { Ok(Some(Value::from(10))) })
            })
            .argument(InputValue::new(
                "input",
                TypeRef::named_nn(myinput.type_name()),
            )),
        );

        let err = Schema::build(query.type_name(), None, None)
            .register(query)
            .register(myinput)
            .finish()
            .unwrap_err();
        assert_eq!(err, expected);
    }

    #[tokio::test]
    async fn defaults_of_what_is_omitted() {
        use futures_util::StreamExt;

        let inner = InputObject::new("Inner")
            .field(InputValue::new("x", TypeRef::named(TypeRef::INT)).default_value(1));
        let outer = InputObject::new("Outer")
            .field(InputValue::new("a", TypeRef::named(TypeRef::INT)).default_value(2))
            .field(InputValue::new("inner", TypeRef::named("Inner")).default_value(value!({})))
            .field(InputValue::new(
                "list",
                TypeRef::named_nn_list(inner.type_name()),
            ));
        let argument = || InputValue::new("input", TypeRef::named_nn(outer.type_name()));
        let query = Object::new("Query").field(
            Field::new("value", TypeRef::named(TypeRef::STRING), |ctx| {
                FieldFuture::new(async move {
                    Ok(Some(Value::from(
                        ctx.args.try_get("input")?.as_value().to_string(),
                    )))
                })
            })
            .argument(argument()),
        );
        let subscription = Subscription::new("Subscription").field(
            SubscriptionField::new("value", TypeRef::named(TypeRef::STRING), |ctx| {
                SubscriptionFieldFuture::new(async move {
                    let input = ctx.args.try_get("input")?.as_value().to_string();
                    Ok(futures_util::stream::iter([Ok(Value::from(input))]))
                })
            })
            .argument(argument().default_value(value!({}))),
        );
        let schema = Schema::build(query.type_name(), None, Some(subscription.type_name()))
            .register(query)
            .register(subscription)
            .register(inner)
            .register(outer)
            .finish()
            .unwrap();

        assert_eq!(
            schema
                .execute("query($a: Int) { value(input: { a: $a, list: [{}, { x: null }] }) }")
                .await
                .into_result()
                .unwrap()
                .data,
            value!({ "value": "{a: 2, inner: {x: 1}, list: [{x: 1}, {x: null}]}" })
        );
        assert_eq!(
            schema
                .execute_stream("subscription($input: Outer) { value(input: $input) }")
                .next()
                .await
                .unwrap()
                .into_result()
                .unwrap()
                .data,
            value!({ "value": "{a: 2, inner: {x: 1}}" })
        );
    }
}
