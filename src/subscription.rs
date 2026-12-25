use std::{borrow::Cow, future::Future, pin::Pin};

use futures_util::stream::{Stream, StreamExt};

use crate::{
    Context, Error, OutputType, Response, ServerError, registry,
    registry::Registry,
    resolver_utils::{Assured, Output, Returned, Sent},
};

#[cfg(feature = "resolvers")]
mod run;

#[cfg(feature = "resolvers")]
pub(crate) use run::collect_subscription_streams;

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

    /// Subscribes to a field.
    #[doc(hidden)]
    fn subscribe<'a>(&'a self, ctx: &'a Context<'a>) -> Subscribed<'a>;
}

type Messages<'a> = Pin<Box<dyn Stream<Item = Message<'a>> + Send + 'a>>;

struct Message<'a> {
    /// Whether it is an error of the stream, which ends with it.
    is_last: bool,
    value: Returned<'a>,
}

/// What became of subscribing to a field. The code the macros generate makes
/// these.
#[doc(hidden)]
#[must_use]
pub struct Subscribed<'a>(Start<'a>);

enum Start<'a> {
    /// There is no such field.
    Unknown,
    /// Something was wrong with an argument.
    Failed(Box<ServerError>),
    Later(Pin<Box<dyn Future<Output = Result<Messages<'a>, Error>> + Send + 'a>>),
}

impl<'a> Subscribed<'a> {
    /// There is no such field.
    pub const fn none() -> Self {
        Self(Start::Unknown)
    }

    /// Whether there is no such field.
    #[must_use]
    pub const fn is_none(&self) -> bool {
        matches!(self.0, Start::Unknown)
    }

    /// An argument could not be read.
    pub fn fail(err: ServerError) -> Self {
        Self::stop(Box::new(err))
    }

    /// The same for an error that is boxed already.
    pub const fn stop(err: Box<ServerError>) -> Self {
        Self(Start::Failed(err))
    }
}

fn messages<'a, S>(stream: S) -> Messages<'a>
where
    S: Stream + Send + 'a,
    S::Item: OutputType + 'a,
{
    Box::pin(stream.map(|item| Message {
        is_last: item.is_error(),
        value: item.into_returned(),
    }))
}

/// The resolver returns a stream.
#[doc(hidden)]
pub fn subscribe<'a, S, F>((future_is, stream_is): (Sent<F>, Sent<S>), future: F) -> Subscribed<'a>
where
    S: Stream + 'a,
    S::Item: OutputType + 'a,
    F: Future<Output = S> + 'a,
{
    let future = Assured::new(future, future_is);
    Subscribed(Start::Later(Box::pin(async move {
        Ok(messages(Assured::new(future.await, stream_is)))
    })))
}

/// The resolver returns a stream or an error.
#[doc(hidden)]
pub fn try_subscribe<'a, S, E, F>(
    (future_is, stream_is): (Sent<F>, Sent<S>),
    future: F,
) -> Subscribed<'a>
where
    S: Stream + 'a,
    S::Item: OutputType + 'a,
    E: Into<Error>,
    F: Future<Output = Result<S, E>> + 'a,
{
    let future = Assured::new(future, future_is);
    Subscribed(Start::Later(Box::pin(async move {
        match future.await {
            Ok(stream) => Ok(messages(Assured::new(stream, stream_is))),
            Err(err) => Err(err.into()),
        }
    })))
}

pub(crate) type BoxFieldStream<'a> = Pin<Box<dyn Stream<Item = Response> + 'a + Send>>;

/// A subscription object, without its type. A schema holds its root as this.
pub(crate) trait RootSubscription: Send + Sync {
    fn type_name(&self) -> Cow<'static, str>;

    fn is_empty(&self) -> bool;

    fn subscribe<'a>(&'a self, ctx: &'a Context<'a>) -> Subscribed<'a>;
}

impl<T: SubscriptionType> RootSubscription for T {
    fn type_name(&self) -> Cow<'static, str> {
        T::type_name()
    }

    fn is_empty(&self) -> bool {
        T::is_empty()
    }

    fn subscribe<'a>(&'a self, ctx: &'a Context<'a>) -> Subscribed<'a> {
        SubscriptionType::subscribe(self, ctx)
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

    fn subscribe<'a>(&'a self, ctx: &'a Context<'a>) -> Subscribed<'a> {
        T::subscribe(self, ctx)
    }
}
