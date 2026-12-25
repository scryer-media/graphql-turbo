//! The names of `futures_util` that a subscription has outside of its resolvers.

pub use stream::{Stream, StreamExt};

/// The streams.
pub mod stream {
    use std::{
        marker::PhantomData,
        pin::Pin,
        task::{Context, Poll},
    };

    pub use futures_core::stream::{BoxStream, Stream};

    /// Only the names, for the `use` of a program: the resolvers that call them
    /// are not compiled.
    pub trait StreamExt: Stream {
        /// The stream in a box.
        fn boxed<'a>(self) -> BoxStream<'a, Self::Item>
        where
            Self: Sized + Send + 'a,
        {
            Box::pin(self)
        }
    }

    impl<S: Stream + ?Sized> StreamExt for S {}

    /// A stream without items.
    #[must_use]
    pub struct Empty<T>(PhantomData<fn() -> T>);

    impl<T> Stream for Empty<T> {
        type Item = T;

        fn poll_next(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Option<T>> {
            Poll::Ready(None)
        }
    }

    /// A stream without items.
    pub const fn empty<T>() -> Empty<T> {
        Empty(PhantomData)
    }

    /// A stream that never yields.
    #[must_use]
    pub struct Pending<T>(PhantomData<fn() -> T>);

    impl<T> Stream for Pending<T> {
        type Item = T;

        fn poll_next(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Option<T>> {
            Poll::Pending
        }
    }

    /// A stream that never yields.
    pub const fn pending<T>() -> Pending<T> {
        Pending(PhantomData)
    }

    /// As nothing polls a stream, this one has nothing to say.
    pub fn unfold<T, Fut, Item>(_init: T, _next: impl FnMut(T) -> Fut) -> Pending<Item>
    where
        Fut: Future<Output = Option<(Item, T)>>,
    {
        pending()
    }
}
