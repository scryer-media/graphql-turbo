// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::borrow::Cow;

#[cfg(not(feature = "resolvers"))]
use crate::resolver_utils::Subscribed;
#[cfg(feature = "resolvers")]
use crate::subscription::Subscribed;
use crate::{Context, SubscriptionType, registry};

/// Empty subscription
///
/// Only the parameters used to construct the Schema, representing an
/// unconfigured subscription.
#[derive(Default, Copy, Clone)]
pub struct EmptySubscription;

impl SubscriptionType for EmptySubscription {
    fn type_name() -> Cow<'static, str> {
        Cow::Borrowed("EmptySubscription")
    }

    fn create_type_info(registry: &mut registry::Registry) -> registry::Text {
        registry.create_subscription_type::<Self, _>(|_| registry::MetaType::Object {
            name: "EmptySubscription".into(),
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
            is_subscription: true,
            rust_typename: Some(std::any::type_name::<Self>()),
            directive_invocations: Default::default(),
            requires_scopes: Default::default(),
        })
    }

    fn is_empty() -> bool {
        true
    }

    fn subscribe<'a>(&'a self, _ctx: &'a Context<'a>) -> Subscribed<'a> {
        Subscribed::none()
    }
}
