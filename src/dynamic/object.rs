// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use super::{
    Directive, directive::to_meta_directive_invocation, field::compute_complexity,
    input_value::move_meta_arguments, insert, seam::ObjectKey,
};
use crate::hash::{IndexMap, IndexSet, map_for};
use crate::{
    CacheControl,
    dynamic::{Field, SchemaError},
    registry::Text,
    registry::{MetaField, MetaType, Registry, SchemaCoordinate},
};
use std::mem::take;

/// A GraphQL object type
///
/// # Examples
///
/// ```
/// use graphql_turbo::{dynamic::*, value, Value};
///
/// let query = Object::new("Query").field(Field::new("value", TypeRef::named_nn(TypeRef::STRING), |ctx| {
///     FieldFuture::new(async move { Ok(Some(Value::from("abc"))) })
/// }));
///
/// # tokio::runtime::Runtime::new().unwrap().block_on(async move {
///
/// let schema = Schema::build(query.type_name(), None, None)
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
#[derive(Debug)]
pub struct Object {
    pub(crate) visible: Option<fn(&crate::Context<'_>) -> bool>,
    /// Stands for the type in the plans of a query.
    pub(super) key: ObjectKey,
    pub(crate) name: Text,
    pub(crate) description: Option<Text>,
    pub(crate) fields: IndexMap<Text, Field>,
    pub(crate) implements: IndexSet<Text>,
    /// The first name that was added twice.
    duplicate: Option<Text>,
    /// The first interface that was added twice.
    duplicate_interface: Option<Text>,
    keys: Vec<Text>,
    extends: bool,
    shareable: bool,
    resolvable: bool,
    inaccessible: bool,
    interface_object: bool,
    tags: Vec<Text>,
    pub(crate) directives: Vec<Directive>,
    cache_control: CacheControl,
    requires_scopes: Vec<Text>,
}

impl Object {
    /// Create a GraphQL object type
    #[inline]
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            visible: None,
            key: ObjectKey::next(),
            name: Text::Owned(name.into()),
            description: None,
            fields: Default::default(),
            implements: Default::default(),
            duplicate: None,
            duplicate_interface: None,
            keys: Vec::new(),
            extends: false,
            shareable: false,
            resolvable: true,
            inaccessible: false,
            interface_object: false,
            tags: Vec::new(),
            directives: Vec::new(),
            cache_control: CacheControl::default(),
            requires_scopes: Vec::new(),
        }
    }

    impl_set_description!();
    impl_set_visible!();
    impl_set_extends!();
    impl_set_shareable!();
    impl_set_inaccessible!();
    impl_set_interface_object!();
    impl_set_tags!();
    impl_directive!();
    impl_set_cache_control!();

    /// Add an field to the object
    #[inline]
    pub fn field(mut self, field: Field) -> Self {
        let name = field.name.clone();
        insert(&mut self.fields, &mut self.duplicate, name, field);
        self
    }

    /// Add an implement to the object
    #[inline]
    pub fn implement(mut self, interface: impl Into<String>) -> Self {
        let interface = Text::Owned(interface.into());
        if !self.implements.insert(interface.clone()) {
            self.duplicate_interface.get_or_insert(interface);
        }
        self
    }

    /// Add an entity key
    ///
    /// # Examples
    ///
    /// ```
    /// use graphql_turbo::{Value, dynamic::*};
    ///
    /// let obj = Object::new("MyObj")
    ///     .field(Field::new("a", TypeRef::named(TypeRef::INT), |_| {
    ///         FieldFuture::new(async move { Ok(Some(Value::from(10))) })
    ///     }))
    ///     .field(Field::new("b", TypeRef::named(TypeRef::INT), |_| {
    ///         FieldFuture::new(async move { Ok(Some(Value::from(20))) })
    ///     }))
    ///     .field(Field::new("c", TypeRef::named(TypeRef::INT), |_| {
    ///         FieldFuture::new(async move { Ok(Some(Value::from(30))) })
    ///     }))
    ///     .key("a b")
    ///     .key("c");
    /// ```
    pub fn key(mut self, fields: impl Into<String>) -> Self {
        self.keys.push(Text::Owned(fields.into()));
        self
    }

    /// Make the entity unresolvable by the current subgraph
    ///
    /// Most commonly used to reference an entity without contributing fields.
    ///
    /// # Examples
    ///
    /// ```
    /// use graphql_turbo::{Value, dynamic::*};
    ///
    /// let obj = Object::new("MyObj")
    ///     .field(Field::new("a", TypeRef::named(TypeRef::INT), |_| {
    ///         FieldFuture::new(async move { Ok(Some(Value::from(10))) })
    ///     }))
    ///     .unresolvable("a");
    /// ```
    ///
    /// This references the `MyObj` entity with the key `a` that cannot be
    /// resolved by the current subgraph.
    pub fn unresolvable(mut self, fields: impl Into<String>) -> Self {
        self.resolvable = false;
        self.keys.push(Text::Owned(fields.into()));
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
        if let Some(interface) = &self.duplicate_interface {
            return Err(SchemaError::DuplicateInterface {
                at: self.name.to_string(),
                interface: interface.to_string(),
            });
        }
        // They are numbered.
        if u16::try_from(self.fields.len()).is_err() {
            return Err(SchemaError::TooManyFields {
                at: self.name.to_string(),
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
                    cache_control: field.cache_control,
                    external: field.external,
                    requires: field.requires.take(),
                    provides: field.provides.take(),
                    visible: field.visible,
                    shareable: field.shareable,
                    inaccessible: field.inaccessible,
                    tags: take(&mut field.tags),
                    override_from: field.override_from.take(),
                    compute_complexity: None,
                    dynamic_complexity: compute_complexity(
                        field.complexity.as_ref(),
                        &field.arguments,
                    ),
                    directive_invocations: to_meta_directive_invocation(take(
                        &mut field.directives,
                    )),
                    requires_scopes: take(&mut field.requires_scopes),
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
                cache_control: self.cache_control,
                extends: self.extends,
                shareable: self.shareable,
                resolvable: self.resolvable,
                keys: if !self.keys.is_empty() {
                    Some(take(&mut self.keys))
                } else {
                    None
                },
                visible: self.visible,
                inaccessible: self.inaccessible,
                interface_object: self.interface_object,
                tags: take(&mut self.tags),
                is_subscription: false,
                rust_typename: None,
                directive_invocations: to_meta_directive_invocation(take(&mut self.directives)),
                requires_scopes: take(&mut self.requires_scopes),
            },
        );

        for interface in &self.implements {
            registry.add_implements(self.name.clone(), interface.clone());
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::{Value, dynamic::*, value};

    #[tokio::test]
    async fn borrow_context() {
        struct MyObjData {
            value: i32,
        }

        let my_obj =
            Object::new("MyObj").field(Field::new("value", TypeRef::named(TypeRef::INT), |ctx| {
                FieldFuture::new(async move {
                    Ok(Some(Value::from(
                        ctx.parent_value.try_downcast_ref::<MyObjData>()?.value,
                    )))
                })
            }));

        let query = Object::new("Query").field(Field::new(
            "obj",
            TypeRef::named_nn(my_obj.type_name()),
            |ctx| {
                FieldFuture::new(async move {
                    Ok(Some(FieldValue::borrowed_any(
                        ctx.data_unchecked::<MyObjData>(),
                    )))
                })
            },
        ));

        let schema = Schema::build("Query", None, None)
            .register(query)
            .register(my_obj)
            .data(MyObjData { value: 123 })
            .finish()
            .unwrap();

        assert_eq!(
            schema
                .execute("{ obj { value } }")
                .await
                .into_result()
                .unwrap()
                .data,
            value!({
                "obj": {
                    "value": 123,
                }
            })
        );
    }
}
