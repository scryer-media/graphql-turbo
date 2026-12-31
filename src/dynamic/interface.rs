// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use super::{
    Directive,
    directive::to_meta_directive_invocation,
    field_parts::{FieldParts, Registered, register_fields},
    insert,
};
use crate::hash::{IndexMap, IndexSet};
use crate::{
    dynamic::{InputValue, SchemaError, TypeRef},
    registry::Text,
    registry::{FederationDirective, InterfaceBuilder, Registry, SchemaCoordinate},
};
use std::mem::take;

/// A GraphQL interface field type
///
/// # Examples
///
/// ```
/// use graphql_turbo::{dynamic::*, value, Value};
///
/// let obj_a = Object::new("MyObjA")
///     .implement("MyInterface")
///     .field(Field::new("a", TypeRef::named_nn(TypeRef::INT), |_| {
///         FieldFuture::new(async { Ok(Some(Value::from(100))) })
///     }))
///     .field(Field::new("b", TypeRef::named_nn(TypeRef::INT), |_| {
///         FieldFuture::new(async { Ok(Some(Value::from(200))) })
///     }));
///
/// let obj_b = Object::new("MyObjB")
///     .implement("MyInterface")
///     .field(Field::new("a", TypeRef::named_nn(TypeRef::INT), |_| {
///         FieldFuture::new(async { Ok(Some(Value::from(300))) })
///     }))
///     .field(Field::new("c", TypeRef::named_nn(TypeRef::INT), |_| {
///         FieldFuture::new(async { Ok(Some(Value::from(400))) })
///     }));
///
/// let interface = Interface::new("MyInterface").field(InterfaceField::new("a", TypeRef::named_nn(TypeRef::INT)));
///
/// let query = Object::new("Query")
///     .field(Field::new("valueA", TypeRef::named_nn(interface.type_name()), |_| {
///         FieldFuture::new(async {
///             Ok(Some(FieldValue::with_type(FieldValue::NULL, "MyObjA")))
///         })
///     }))
///     .field(Field::new("valueB", TypeRef::named_nn(interface.type_name()), |_| {
///         FieldFuture::new(async {
///             Ok(Some(FieldValue::with_type(FieldValue::NULL, "MyObjB")))
///         })
///     }));
///
/// # tokio::runtime::Runtime::new().unwrap().block_on(async move {
///
/// let schema = Schema::build(query.type_name(), None, None)
///     .register(obj_a)
///     .register(obj_b)
///     .register(interface)
///     .register(query)
///     .finish()?;
///
/// let query = r#"
///     fragment A on MyObjA { b }
///
///     fragment B on MyObjB { c }
///
///     {
///         valueA { a ...A ...B }
///         valueB { a ...A ...B }
///     }
/// "#;
///
/// assert_eq!(
///     schema.execute(query).await.into_result().unwrap().data,
///     value!({
///         "valueA": {
///             "a": 100,
///             "b": 200,
///         },
///         "valueB": {
///             "a": 300,
///             "c": 400,
///         }
///     })
/// );
///
/// # Ok::<_, SchemaError>(())
/// # }).unwrap();
/// ```
#[derive(Debug)]
pub struct InterfaceField {
    pub(crate) parts: FieldParts,
}

impl InterfaceField {
    /// Create a GraphQL interface field type
    pub fn new(name: impl Into<String>, ty: impl Into<TypeRef>) -> Self {
        Self {
            parts: FieldParts::new(name.into(), ty.into()),
        }
    }

    impl_field_parts!();
    impl_federated_field_parts!();
}

/// A GraphQL interface type
#[derive(Debug)]
pub struct Interface {
    pub(crate) visible: Option<fn(&crate::Context<'_>) -> bool>,
    pub(crate) name: Text,
    pub(crate) description: Option<Text>,
    pub(crate) fields: IndexMap<Text, InterfaceField>,
    pub(crate) implements: IndexSet<Text>,
    /// The first name that was added twice.
    duplicate: Option<Text>,
    /// The first interface that was added twice.
    duplicate_interface: Option<Text>,
    keys: Vec<Text>,
    extends: bool,
    inaccessible: bool,
    tags: Vec<Text>,
    pub(crate) directives: Vec<Directive>,
    requires_scopes: Vec<Text>,
    federation: Vec<FederationDirective>,
}

impl Interface {
    /// Create a GraphQL interface type
    #[inline]
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            visible: None,
            name: Text::Owned(name.into()),
            description: None,
            fields: Default::default(),
            implements: Default::default(),
            duplicate: None,
            duplicate_interface: None,
            keys: Vec::new(),
            extends: false,
            inaccessible: false,
            tags: Vec::new(),
            directives: Vec::new(),
            requires_scopes: Vec::new(),
            federation: Vec::new(),
        }
    }

    impl_set_description!();
    impl_set_visible!();
    impl_set_extends!();
    impl_set_inaccessible!();
    impl_set_tags!();
    impl_directive!();
    impl_set_requires_scopes!();
    impl_set_authenticated_and_policy!();
    impl_set_context!();

    /// Add a field to the interface type
    #[inline]
    pub fn field(mut self, field: InterfaceField) -> Self {
        let name = field.parts.name.clone();
        insert(&mut self.fields, &mut self.duplicate, name, field);
        self
    }

    /// Add an implement to the interface type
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
    /// See also: [`Object::key`](crate::dynamic::Object::key)
    pub fn key(mut self, fields: impl Into<String>) -> Self {
        self.keys.push(Text::Owned(fields.into()));
        self
    }

    /// Returns the type name
    #[inline]
    pub fn type_name(&self) -> &str {
        &self.name
    }

    pub(crate) fn register(&mut self, registry: &mut Registry) -> Result<(), SchemaError> {
        if let Some(interface) = &self.duplicate_interface {
            return Err(SchemaError::DuplicateInterface {
                at: self.name.to_string(),
                interface: interface.to_string(),
            });
        }
        for field in self.fields.values() {
            let mut arguments = field.parts.arguments.values();
            if let Some(argument) = arguments.find(|argument| argument.has_guard()) {
                return Err(SchemaError::GuardOnInterface {
                    at: SchemaCoordinate::Type(&self.name)
                        .member(&field.parts.name)
                        .argument(&argument.name)
                        .to_string(),
                });
            }
        }
        let fields = self
            .fields
            .values_mut()
            .map(|field| Registered::from(&mut field.parts));
        let fields = register_fields(&self.name, self.duplicate.as_ref(), fields)?;

        registry.types.insert(
            self.name.clone(),
            InterfaceBuilder::new(self.name.clone(), fields)
                .description(self.description.take())
                .extends(self.extends)
                .keys(take(&mut self.keys))
                .visible(self.visible)
                .inaccessible(self.inaccessible)
                .tags(take(&mut self.tags))
                .directive_invocations(to_meta_directive_invocation(take(&mut self.directives)))
                .requires_scopes(take(&mut self.requires_scopes))
                .federation(take(&mut self.federation).into())
                .build(),
        );

        for interface in &self.implements {
            registry.add_implements(self.name.clone(), interface.clone());
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use graphql_turbo_parser::Pos;

    use crate::{PathSegment, ServerError, Value, dynamic::*, value};

    #[tokio::test]
    async fn basic_interface() {
        let obj_a = Object::new("MyObjA")
            .implement("MyInterface")
            .field(Field::new("a", TypeRef::named(TypeRef::INT), |_| {
                FieldFuture::new(async { Ok(Some(Value::from(100))) })
            }))
            .field(Field::new("b", TypeRef::named(TypeRef::INT), |_| {
                FieldFuture::new(async { Ok(Some(Value::from(200))) })
            }));

        let obj_b = Object::new("MyObjB")
            .implement("MyInterface")
            .field(Field::new("a", TypeRef::named(TypeRef::INT), |_| {
                FieldFuture::new(async { Ok(Some(Value::from(300))) })
            }))
            .field(Field::new("c", TypeRef::named(TypeRef::INT), |_| {
                FieldFuture::new(async { Ok(Some(Value::from(400))) })
            }));

        let interface = Interface::new("MyInterface")
            .field(InterfaceField::new("a", TypeRef::named(TypeRef::INT)));

        let query = Object::new("Query")
            .field(Field::new(
                "valueA",
                TypeRef::named_nn(interface.type_name()),
                |_| FieldFuture::new(async { Ok(Some(FieldValue::NULL.with_type("MyObjA"))) }),
            ))
            .field(Field::new(
                "valueB",
                TypeRef::named_nn(interface.type_name()),
                |_| FieldFuture::new(async { Ok(Some(FieldValue::NULL.with_type("MyObjB"))) }),
            ));

        let schema = Schema::build(query.type_name(), None, None)
            .register(obj_a)
            .register(obj_b)
            .register(interface)
            .register(query)
            .finish()
            .unwrap();

        let query = r#"
        fragment A on MyObjA {
            b
        }

        fragment B on MyObjB {
            c
        }

        {
            valueA { __typename a ...A ...B }
            valueB { __typename a ...A ...B }
        }
        "#;
        assert_eq!(
            schema.execute(query).await.into_result().unwrap().data,
            value!({
                "valueA": {
                    "__typename": "MyObjA",
                    "a": 100,
                    "b": 200,
                },
                "valueB": {
                    "__typename": "MyObjB",
                    "a": 300,
                    "c": 400,
                }
            })
        );
    }

    #[tokio::test]
    async fn does_not_implement() {
        let obj_a = Object::new("MyObjA")
            .field(Field::new("a", TypeRef::named(TypeRef::INT), |_| {
                FieldFuture::new(async { Ok(Some(Value::from(100))) })
            }))
            .field(Field::new("b", TypeRef::named(TypeRef::INT), |_| {
                FieldFuture::new(async { Ok(Some(Value::from(200))) })
            }));

        let interface = Interface::new("MyInterface")
            .field(InterfaceField::new("a", TypeRef::named(TypeRef::INT)));

        let query = Object::new("Query").field(Field::new(
            "valueA",
            TypeRef::named_nn(interface.type_name()),
            |_| FieldFuture::new(async { Ok(Some(FieldValue::NULL.with_type("MyObjA"))) }),
        ));

        let schema = Schema::build(query.type_name(), None, None)
            .register(obj_a)
            .register(interface)
            .register(query)
            .finish()
            .unwrap();

        let query = r#"
        {
            valueA { a }
        }
        "#;
        assert_eq!(
            schema.execute(query).await.into_result().unwrap_err(),
            vec![
                ServerError::coded(
                    crate::ErrorCode::InternalServerError,
                    "internal: object \"MyObjA\" does not implement interface \"MyInterface\"",
                    Some(Pos {
                        column: 13,
                        line: 3
                    })
                )
                .with_path(vec![PathSegment::Field("valueA".to_owned())])
            ]
        );
    }
    #[tokio::test]
    async fn query_type_condition() {
        struct MyObjA;
        let obj_a = Object::new("MyObjA")
            .implement("MyInterface")
            .field(Field::new("a", TypeRef::named(TypeRef::INT), |_| {
                FieldFuture::new(async { Ok(Some(Value::from(100))) })
            }))
            .field(Field::new("b", TypeRef::named(TypeRef::INT), |_| {
                FieldFuture::new(async { Ok(Some(Value::from(200))) })
            }));
        let interface = Interface::new("MyInterface")
            .field(InterfaceField::new("a", TypeRef::named(TypeRef::INT)));
        let query = Object::new("Query");
        let query = query.field(Field::new(
            "valueA",
            TypeRef::named_nn(obj_a.type_name()),
            |_| FieldFuture::new(async { Ok(Some(FieldValue::owned_any(MyObjA))) }),
        ));
        let schema = Schema::build(query.type_name(), None, None)
            .register(obj_a)
            .register(interface)
            .register(query)
            .finish()
            .unwrap();
        let query = r#"
        {
            valueA { __typename
            b
            ... on MyInterface { a } }
        }
        "#;
        assert_eq!(
            schema.execute(query).await.into_result().unwrap().data,
            value!({
                "valueA": {
                    "__typename": "MyObjA",
                    "b": 200,
                    "a": 100,
                }
            })
        );
    }
}
