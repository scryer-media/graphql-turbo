// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::borrow::Cow;

#[cfg(not(feature = "resolvers"))]
use crate::resolver_utils::Subscribed;
use crate::{Context, registry, registry::Registry, resolver_utils::Call};

#[cfg(feature = "resolvers")]
mod ahead;
#[cfg(feature = "resolvers")]
mod run;
#[cfg(all(feature = "resolvers", feature = "shared-subscriptions"))]
mod shared;
#[cfg(feature = "resolvers")]
mod start;
mod table;

pub use table::SubscriptionTable;

#[cfg(feature = "resolvers")]
pub(crate) use ahead::MOST_AT_ONCE;
#[cfg(feature = "resolvers")]
pub(crate) use run::run_subscription;
#[cfg(all(feature = "resolvers", feature = "shared-subscriptions"))]
pub(crate) use shared::{Payload, check_shared};
#[cfg(feature = "resolvers")]
pub(crate) use start::{Begun, Responses, RootSubscription, Typed};
#[cfg(feature = "dynamic-schema")]
pub(crate) use start::{EventKind, Message, Start, Started};
#[cfg(all(feature = "dynamic-schema", feature = "shared-subscriptions"))]
pub(crate) use start::{Messages, shared};
#[cfg(feature = "resolvers")]
pub use start::{NotStarted, Subscribed, subscribe, subscribe_guarded, try_subscribe};
#[cfg(all(feature = "resolvers", feature = "shared-subscriptions"))]
pub use start::{subscribe_guarded_shared, subscribe_shared, try_subscribe_shared};

/// A GraphQL subscription object
pub trait SubscriptionType: Send + Sync {
    /// The name of the type.
    ///
    /// This and [`create_type_info`](Self::create_type_info) have a default for the
    /// types of the macros, which have a table. Another type does not compile where
    /// it is used without them.
    fn type_name() -> Cow<'static, str> {
        Cow::Borrowed(const { Self::TYPE_REF.table_name() })
    }

    /// Qualified typename.
    fn qualified_type_name() -> registry::Text {
        crate::base::non_null(Self::type_name)
    }

    /// Create type information in the registry and return qualified typename.
    fn create_type_info(registry: &mut registry::Registry) -> registry::Text {
        registry.create_type_by_ref(const { Self::TYPE_REF.with_table() })
    }

    /// Where the tables of the macros find this type: its own table, or
    /// `create_type_info`.
    #[doc(hidden)]
    const TYPE_REF: registry::TypeRef = registry::TypeRef::new(
        const { &registry::TypeTable::code_object(<Self as SubscriptionType>::create_type_info) },
    );

    /// This function returns true of type `EmptySubscription` only.
    #[doc(hidden)]
    fn is_empty() -> bool {
        false
    }

    /// The names of its own fields by their slots.
    #[doc(hidden)]
    const NAMES: &'static [&'static str] = &[];

    /// All fields by their slots.
    #[doc(hidden)]
    const FIELDS: SubscriptionTable = SubscriptionTable::new(Self::NAMES);

    /// Asks the guard of the type that has the field with this slot of
    /// [`FIELDS`](Self::FIELDS), if they say that there is one for it.
    #[doc(hidden)]
    fn guard<'a>(&'a self, _slot: u16, ctx: &'a Context<'a>) -> Call<'a> {
        Call::refuse(ctx)
    }

    /// Subscribes to the field with this slot of [`FIELDS`](Self::FIELDS).
    #[doc(hidden)]
    fn subscribe<'a>(&'a self, _slot: u16, _ctx: &'a Context<'a>) -> Subscribed<'a> {
        Subscribed::none()
    }
}

impl<T: SubscriptionType> SubscriptionType for &T {
    fn type_name() -> Cow<'static, str> {
        T::type_name()
    }

    fn qualified_type_name() -> registry::Text {
        T::qualified_type_name()
    }

    fn create_type_info(registry: &mut Registry) -> registry::Text {
        T::create_type_info(registry)
    }

    fn is_empty() -> bool {
        T::is_empty()
    }

    const FIELDS: SubscriptionTable = T::FIELDS;

    fn guard<'a>(&'a self, slot: u16, ctx: &'a Context<'a>) -> Call<'a> {
        T::guard(self, slot, ctx)
    }

    fn subscribe<'a>(&'a self, slot: u16, ctx: &'a Context<'a>) -> Subscribed<'a> {
        T::subscribe(self, slot, ctx)
    }
}
