use std::borrow::Cow;

#[cfg(not(feature = "resolvers"))]
use crate::resolver_utils::Subscribed;
use crate::{Context, registry, registry::Registry};

#[cfg(feature = "resolvers")]
mod run;
#[cfg(feature = "resolvers")]
mod start;

#[cfg(feature = "resolvers")]
pub(crate) use run::run_subscription;
#[cfg(feature = "resolvers")]
pub(crate) use start::{Begun, Responses, RootSubscription};
#[cfg(feature = "resolvers")]
pub use start::{Subscribed, subscribe, try_subscribe};

/// A GraphQL subscription object
pub trait SubscriptionType: Send + Sync {
    /// Type the name.
    fn type_name() -> Cow<'static, str>;

    /// Qualified typename.
    fn qualified_type_name() -> registry::Text {
        crate::base::non_null(Self::type_name)
    }

    /// Create type information in the registry and return qualified typename.
    fn create_type_info(registry: &mut registry::Registry) -> registry::Text;

    /// This function returns true of type `EmptySubscription` only.
    #[doc(hidden)]
    fn is_empty() -> bool {
        false
    }

    /// Subscribes to a field.
    #[doc(hidden)]
    fn subscribe<'a>(&'a self, ctx: &'a Context<'a>) -> Subscribed<'a>;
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

    fn subscribe<'a>(&'a self, ctx: &'a Context<'a>) -> Subscribed<'a> {
        T::subscribe(self, ctx)
    }
}
