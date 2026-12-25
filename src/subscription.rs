#[cfg(any(feature = "resolvers", feature = "dynamic-schema"))]
use std::task::{self, Poll};
use std::{borrow::Cow, future::Future, pin::Pin};

use futures_util::stream::{Stream, StreamExt};
#[cfg(any(feature = "resolvers", feature = "dynamic-schema"))]
use futures_util::{future::BoxFuture, ready, stream::BoxStream};

#[cfg(any(feature = "resolvers", feature = "dynamic-schema"))]
use crate::Response;
use crate::{
    Context, Error, OutputType, ServerError, registry,
    registry::Registry,
    resolver_utils::{Output, Returned},
};

#[cfg(feature = "resolvers")]
mod run;

#[cfg(feature = "resolvers")]
pub(crate) use run::run_subscription;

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
pub fn subscribe<'a, F>(future: F) -> Subscribed<'a>
where
    F: Future + Send + 'a,
    F::Output: Stream + Send + 'a,
    <F::Output as Stream>::Item: OutputType + 'a,
{
    Subscribed(Start::Later(Box::pin(
        async move { Ok(messages(future.await)) },
    )))
}

/// The resolver returns a stream or an error.
#[doc(hidden)]
pub fn try_subscribe<'a, S, E, F>(future: F) -> Subscribed<'a>
where
    S: Stream + Send + 'a,
    S::Item: OutputType + 'a,
    E: Into<Error>,
    F: Future<Output = Result<S, E>> + Send + 'a,
{
    Subscribed(Start::Later(Box::pin(async move {
        match future.await {
            Ok(stream) => Ok(messages(stream)),
            Err(err) => Err(err.into()),
        }
    })))
}

/// What a request for a stream comes to, once it has been read and checked.
#[cfg(any(feature = "resolvers", feature = "dynamic-schema"))]
pub(crate) enum Begun {
    /// It has one response.
    Answered(Response),
    Subscribed(BoxStream<'static, Response>),
}

/// The responses to a request for a stream. The request and the future that reads it
/// are gone once there is a subscription, which may be there for days.
#[cfg(any(feature = "resolvers", feature = "dynamic-schema"))]
pub(crate) enum Responses {
    Beginning(BoxFuture<'static, Begun>),
    Subscribed(BoxStream<'static, Response>),
    Ended,
}

#[cfg(any(feature = "resolvers", feature = "dynamic-schema"))]
impl Stream for Responses {
    type Item = Response;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut task::Context<'_>) -> Poll<Option<Response>> {
        loop {
            match &mut *self {
                Self::Beginning(begin) => match ready!(begin.as_mut().poll(cx)) {
                    Begun::Answered(response) => {
                        *self = Self::Ended;
                        return Poll::Ready(Some(response));
                    }
                    Begun::Subscribed(responses) => *self = Self::Subscribed(responses),
                },
                Self::Subscribed(responses) => return responses.as_mut().poll_next(cx),
                Self::Ended => return Poll::Ready(None),
            }
        }
    }
}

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
