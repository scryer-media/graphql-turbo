// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::borrow::Cow;

use crate::{
    ObjectType, Output, OutputType, registry,
    registry::MetaTypeId,
    resolver_utils::{ContainerType, ObjectName, ObjectTable, View},
};

/// Empty mutation
///
/// Only the parameters used to construct the Schema, representing an
/// unconfigured mutation.
///
/// # Examples
///
/// ```rust
/// use graphql_turbo::*;
///
/// struct Query;
///
/// #[Object]
/// impl Query {
///     async fn value(&self) -> i32 {
///         // A GraphQL Object type must define one or more fields.
///         100
///     }
/// }
///
/// let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
/// ```
#[derive(Default, Copy, Clone)]
pub struct EmptyMutation;

impl ContainerType for EmptyMutation {
    fn table(&self) -> &'static ObjectTable {
        const {
            &ObjectTable {
                name: ObjectName::Static("EmptyMutation"),
                ..ObjectTable::EMPTY
            }
        }
    }
}

impl Output for EmptyMutation {
    fn view(&self) -> View<'_> {
        View::object(self)
    }
}

impl OutputType for EmptyMutation {
    fn type_name() -> Cow<'static, str> {
        Cow::Borrowed("EmptyMutation")
    }

    fn create_type_info(registry: &mut registry::Registry) -> registry::Text {
        registry.create_output_type::<Self, _>(MetaTypeId::Object, |_| registry::MetaType::Object {
            name: "EmptyMutation".into(),
            description: None,
            fields: Default::default(),
            cache_control: Default::default(),
            extends: false,
            shareable: false,
            resolvable: true,
            keys: None,
            visible: None,
            inaccessible: false,
            interface_object: false,
            tags: Default::default(),
            is_subscription: false,
            rust_typename: Some(std::any::type_name::<Self>()),
            directive_invocations: Default::default(),
            requires_scopes: Default::default(),
        })
    }
}

impl ObjectType for EmptyMutation {
    fn is_empty() -> bool {
        true
    }
}
