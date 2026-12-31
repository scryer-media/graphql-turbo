// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use super::{Directive, directive::to_meta_directive_invocation, insert};
use crate::{__private::map_for, hash::IndexMap};
use crate::{
    dynamic::SchemaError,
    registry::Text,
    registry::{
        Deprecation, EnumBuilder, FederationDirective, MetaEnumValue, Registry, SchemaCoordinate,
    },
};
use std::mem::take;

/// A GraphQL enum item
#[derive(Debug)]
pub struct EnumItem {
    pub(crate) visible: Option<fn(&crate::Context<'_>) -> bool>,
    pub(crate) name: Text,
    pub(crate) description: Option<Text>,
    pub(crate) deprecation: Deprecation,
    inaccessible: bool,
    tags: Vec<Text>,
    pub(crate) directives: Vec<Directive>,
}

impl<T: Into<String>> From<T> for EnumItem {
    #[inline]
    fn from(name: T) -> Self {
        EnumItem {
            visible: None,
            name: Text::Owned(name.into()),
            description: None,
            deprecation: Deprecation::NoDeprecated,
            inaccessible: false,
            tags: Vec::new(),
            directives: Vec::new(),
        }
    }
}

impl EnumItem {
    /// Create a new EnumItem
    #[inline]
    pub fn new(name: impl Into<String>) -> Self {
        name.into().into()
    }

    impl_set_description!();
    impl_set_visible!();
    impl_set_deprecation!();
    impl_set_inaccessible!();
    impl_set_tags!();
    impl_directive!();
}

/// A GraphQL enum type
#[derive(Debug)]
pub struct Enum {
    pub(crate) visible: Option<fn(&crate::Context<'_>) -> bool>,
    pub(crate) name: Text,
    pub(crate) description: Option<Text>,
    pub(crate) enum_values: IndexMap<Text, EnumItem>,
    /// The first name that was added twice.
    duplicate: Option<Text>,
    inaccessible: bool,
    tags: Vec<Text>,
    pub(crate) directives: Vec<Directive>,
    requires_scopes: Vec<Text>,
    federation: Vec<FederationDirective>,
}

impl Enum {
    /// Create a GraphqL enum type
    #[inline]
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            visible: None,
            name: Text::Owned(name.into()),
            description: None,
            enum_values: Default::default(),
            duplicate: None,
            inaccessible: false,
            tags: Vec::new(),
            directives: Vec::new(),
            requires_scopes: Vec::new(),
            federation: Vec::new(),
        }
    }

    impl_set_description!();
    impl_set_visible!();
    impl_directive!();
    impl_set_requires_scopes!();
    impl_set_authenticated_and_policy!();
    impl_set_cost!();

    /// Add an item
    #[inline]
    pub fn item(mut self, item: impl Into<EnumItem>) -> Self {
        let item = item.into();
        let name = item.name.clone();
        insert(&mut self.enum_values, &mut self.duplicate, name, item);
        self
    }

    /// Add items
    pub fn items(mut self, items: impl IntoIterator<Item = impl Into<EnumItem>>) -> Self {
        for item in items {
            self = self.item(item);
        }
        self
    }

    impl_set_inaccessible!();
    impl_set_tags!();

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
        let mut enum_values = map_for(self.enum_values.len());

        for item in self.enum_values.values_mut() {
            let name = item.name.clone();
            let mut meta = MetaEnumValue::described(take(&mut item.name), item.description.take());
            meta.set_deprecation(take(&mut item.deprecation));
            meta.set_visible(item.visible);
            meta.set_inaccessible(item.inaccessible);
            meta.set_tags(take(&mut item.tags));
            meta.set_directive_invocations(to_meta_directive_invocation(take(
                &mut item.directives,
            )));
            enum_values.insert(name, meta);
        }

        registry.types.insert(
            self.name.clone(),
            EnumBuilder::new(self.name.clone(), enum_values)
                .description(self.description.take())
                .visible(self.visible)
                .inaccessible(self.inaccessible)
                .tags(take(&mut self.tags))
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
    use crate::{Name, PathSegment, Pos, ServerError, Value, dynamic::*, value};

    #[tokio::test]
    async fn enum_type() {
        let my_enum = Enum::new("MyEnum").item("A").item("B");

        let query = Object::new("Query")
            .field(Field::new(
                "value",
                TypeRef::named_nn(my_enum.type_name()),
                |_| FieldFuture::new(async { Ok(Some(Value::from(Name::new("A")))) }),
            ))
            .field(
                Field::new("value2", TypeRef::named_nn(my_enum.type_name()), |ctx| {
                    FieldFuture::new(async move {
                        Ok(Some(FieldValue::value(Name::new(
                            ctx.args.try_get("input")?.enum_name()?,
                        ))))
                    })
                })
                .argument(InputValue::new(
                    "input",
                    TypeRef::named_nn(my_enum.type_name()),
                )),
            )
            .field(Field::new(
                "errValue",
                TypeRef::named_nn(my_enum.type_name()),
                |_| FieldFuture::new(async { Ok(Some(Value::from(Name::new("C")))) }),
            ));
        let schema = Schema::build("Query", None, None)
            .register(my_enum)
            .register(query)
            .finish()
            .unwrap();

        assert_eq!(
            schema
                .execute("{ value value2(input: B) }")
                .await
                .into_result()
                .unwrap()
                .data,
            value!({
                "value": "A",
                "value2": "B"
            })
        );

        assert_eq!(
            schema
                .execute("{ errValue }")
                .await
                .into_result()
                .unwrap_err(),
            vec![
                ServerError::coded(
                    crate::ErrorCode::InternalServerError,
                    "internal: invalid item for enum \"MyEnum\"",
                    Some(Pos { column: 3, line: 1 })
                )
                .with_path(vec![PathSegment::Field("errValue".to_owned())])
            ]
        );
    }
}
