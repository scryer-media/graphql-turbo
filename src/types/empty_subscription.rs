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
        registry.create_subscription_type::<Self, _>(|_| {
            registry::ObjectBuilder::new("EmptySubscription", Default::default())
                .is_subscription(true)
                .rust_typename(std::any::type_name::<Self>())
                .build()
        })
    }

    fn is_empty() -> bool {
        true
    }

    fn subscribe<'a>(&'a self, _ctx: &'a Context<'a>) -> Subscribed<'a> {
        Subscribed::none()
    }
}
