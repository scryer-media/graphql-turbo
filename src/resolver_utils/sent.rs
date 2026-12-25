// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! One proof that all the futures of an object may go to another thread.
//!
//! A future is `Send` if all that it holds while it waits is, and the compiler
//! goes through all of that. The resolvers of an object hold much the same, such
//! as the application, and with a proof for each future the compiler goes through
//! that again for every field. So the code for an object asks for one proof, of
//! all its futures together, and has a [`Sent`] for each of them from it.
//!
//! What ties a [`Sent`] to a future is its type. The code for an object never says
//! what the types of the futures are: the compiler takes them from the calls of the
//! resolvers, which are in the same function. There is no other call that they could
//! be for, and no `unsafe` in that code.

use std::{
    future::Future,
    marker::PhantomData,
    pin::Pin,
    task::{Context, Poll},
};

use futures_util::stream::Stream;

/// There was a proof that `T` is `Send`.
///
/// It is only made in here. It is for `T` alone and not for a subtype of it or a
/// supertype, as one with another lifetime need not be `Send` too.
pub struct Sent<T>(PhantomData<fn(T) -> T>);

impl<T> Clone for Sent<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for Sent<T> {}

/// Proves that `T` is `Send`.
#[must_use]
pub const fn sent<T: Send>(_: PhantomData<T>) -> Sent<T> {
    Sent(PhantomData)
}

// It is one bound, on a tuple of them. A tuple is `Send` only if each part of it is, and
// nobody can say otherwise for a tuple. With a bound for each type the compiler goes
// through what they all hold again for every one. What it costs is that an error is about
// the first type that is not `Send`: it says which method that is of, and what it holds.
macro_rules! all_sent {
    ($($function:ident($($name:ident)*))*) => {$(
        /// Proves that all of these types are `Send`.
        #[allow(clippy::too_many_arguments)]
        #[must_use]
        pub const fn $function<$($name),*>($(_: PhantomData<$name>),*) -> ($(Sent<$name>,)*)
        where
            ($($name,)*): Send,
        {
            ($(Sent::<$name>(PhantomData),)*)
        }
    )*};
}
all_sent! {
    sent_1(T0)
    sent_2(T0 T1)
    sent_3(T0 T1 T2)
    sent_4(T0 T1 T2 T3)
    sent_5(T0 T1 T2 T3 T4)
    sent_6(T0 T1 T2 T3 T4 T5)
    sent_7(T0 T1 T2 T3 T4 T5 T6)
    sent_8(T0 T1 T2 T3 T4 T5 T6 T7)
    sent_9(T0 T1 T2 T3 T4 T5 T6 T7 T8)
    sent_10(T0 T1 T2 T3 T4 T5 T6 T7 T8 T9)
    sent_11(T0 T1 T2 T3 T4 T5 T6 T7 T8 T9 T10)
    sent_12(T0 T1 T2 T3 T4 T5 T6 T7 T8 T9 T10 T11)
    sent_13(T0 T1 T2 T3 T4 T5 T6 T7 T8 T9 T10 T11 T12)
    sent_14(T0 T1 T2 T3 T4 T5 T6 T7 T8 T9 T10 T11 T12 T13)
    sent_15(T0 T1 T2 T3 T4 T5 T6 T7 T8 T9 T10 T11 T12 T13 T14)
    sent_16(T0 T1 T2 T3 T4 T5 T6 T7 T8 T9 T10 T11 T12 T13 T14 T15)
}

/// A [`Sent`] for each of the variables, of the same name, from as few proofs as there can
/// be. What a proof is called with has the same variables a second time, with the place in
/// the source where an error about them is.
#[doc(hidden)]
#[macro_export]
macro_rules! __prove_send {
    ($($sent:ident $types:tt $($type:ident)*;)*) => {$(
        $(let $type = ::std::marker::PhantomData;)*
        let ($($type,)*) = $crate::resolver_utils::$sent $types;
    )*};
}

/// A stream that is `Send`, where the compiler does not see that.
#[repr(transparent)]
pub(crate) struct Assured<S>(S);

// SAFETY: one is only made with a `Sent<S>`, so `S` is `Send`.
unsafe impl<S> Send for Assured<S> {}

impl<S> Assured<S> {
    pub(crate) const fn new(stream: S, _: Sent<S>) -> Self {
        Self(stream)
    }
}

impl<S: Stream> Stream for Assured<S> {
    type Item = S::Item;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<S::Item>> {
        // SAFETY: the stream is pinned as this is, which only gives it out like that.
        unsafe { self.map_unchecked_mut(|it| &mut it.0) }.poll_next(cx)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.0.size_hint()
    }
}

/// A future that is `Send`, where the compiler does not see that, and what to make of its
/// output. As an `async` block around the future it would be a state machine of its own.
pub(crate) struct AssuredThen<F: Future, S, R> {
    future: F,
    then: fn(F::Output, Sent<S>) -> R,
    is: Sent<S>,
}

// SAFETY: one is only made with a `Sent<F>`, so `F` is `Send`. The others hold nothing.
unsafe impl<F: Future, S, R> Send for AssuredThen<F, S, R> {}

impl<F: Future, S, R> AssuredThen<F, S, R> {
    pub(crate) const fn new(
        future: F,
        (_, is): (Sent<F>, Sent<S>),
        then: fn(F::Output, Sent<S>) -> R,
    ) -> Self {
        Self { future, then, is }
    }
}

impl<F: Future, S, R> Future for AssuredThen<F, S, R> {
    type Output = R;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<R> {
        // SAFETY: nothing is moved out of it.
        let this = unsafe { self.get_unchecked_mut() };
        // SAFETY: the future is pinned as this is, which only gives it out like that.
        let future = unsafe { Pin::new_unchecked(&mut this.future) };
        match future.poll(cx) {
            Poll::Ready(output) => Poll::Ready((this.then)(output, this.is)),
            Poll::Pending => Poll::Pending,
        }
    }
}

/// What is not `Send` is an error, whichever of the methods it is in.
///
/// ```compile_fail
/// use graphql_turbo::*;
/// struct Query;
/// #[Object]
/// impl Query {
///     async fn number(&self) -> i32 {
///         let number = std::rc::Rc::new(1);
///         std::future::ready(()).await;
///         *number
///     }
/// }
/// ```
///
/// A lock that is held for that long.
///
/// ```compile_fail
/// use graphql_turbo::*;
/// struct Query(std::sync::Mutex<i32>);
/// #[Object]
/// impl Query {
///     async fn number(&self) -> Result<i32> {
///         let number = self.0.lock().unwrap();
///         std::future::ready(()).await;
///         Ok(*number)
///     }
/// }
/// ```
///
/// What it borrows from itself is not `Sync`.
///
/// ```compile_fail
/// use graphql_turbo::*;
/// struct Query;
/// #[Object]
/// impl Query {
///     async fn number(&self) -> i32 {
///         let number = std::cell::Cell::new(1);
///         let borrowed = &number;
///         std::future::ready(()).await;
///         borrowed.get()
///     }
/// }
/// ```
///
/// An argument that is not `Send`. The first one says that the type is as it should be
/// otherwise.
///
/// ```
/// use graphql_turbo::*;
/// struct Number(#[allow(dead_code)] std::sync::Arc<i32>);
/// #[Scalar]
/// impl ScalarType for Number {
///     fn parse(_: Value) -> InputValueResult<Self> { Ok(Self(std::sync::Arc::new(1))) }
///     fn to_value(&self) -> Value { Value::Null }
/// }
/// struct Query;
/// #[Object]
/// impl Query {
///     async fn number(&self, number: Number) -> i32 {
///         std::future::ready(()).await;
///         drop(number);
///         1
///     }
/// }
/// ```
///
/// ```compile_fail,E0277
/// use graphql_turbo::*;
/// struct Number(#[allow(dead_code)] std::rc::Rc<i32>);
/// #[Scalar]
/// impl ScalarType for Number {
///     fn parse(_: Value) -> InputValueResult<Self> { Ok(Self(std::rc::Rc::new(1))) }
///     fn to_value(&self) -> Value { Value::Null }
/// }
/// struct Query;
/// #[Object]
/// impl Query {
///     async fn number(&self, number: Number) -> i32 {
///         std::future::ready(()).await;
///         drop(number);
///         1
///     }
/// }
/// ```
///
/// One of twenty, with others on both sides of it.
///
/// ```
/// use graphql_turbo::*;
/// struct Query;
/// type Shared = std::sync::Arc<i32>;
/// #[Object]
/// impl Query {
///     async fn a(&self) -> i32 { 1 }
///     async fn b(&self) -> i32 { 1 }
///     async fn c(&self) -> i32 { 1 }
///     async fn d(&self) -> i32 { 1 }
///     async fn e(&self) -> i32 { 1 }
///     async fn f(&self) -> i32 { 1 }
///     async fn g(&self) -> i32 { 1 }
///     async fn h(&self) -> i32 { 1 }
///     async fn i(&self) -> i32 { 1 }
///     async fn j(&self) -> i32 { 1 }
///     async fn k(&self) -> i32 { 1 }
///     async fn l(&self) -> i32 { 1 }
///     async fn m(&self) -> i32 { 1 }
///     async fn n(&self) -> i32 { 1 }
///     async fn o(&self) -> i32 { 1 }
///     async fn p(&self) -> i32 { 1 }
///     async fn q(&self) -> i32 { 1 }
///     async fn r(&self) -> i32 { let it = Shared::new(1); std::future::ready(()).await; *it }
///     async fn s(&self) -> i32 { 1 }
///     async fn t(&self) -> i32 { 1 }
/// }
/// ```
///
/// ```compile_fail
/// use graphql_turbo::*;
/// struct Query;
/// type Shared = std::rc::Rc<i32>;
/// #[Object]
/// impl Query {
///     async fn a(&self) -> i32 { 1 }
///     async fn b(&self) -> i32 { 1 }
///     async fn c(&self) -> i32 { 1 }
///     async fn d(&self) -> i32 { 1 }
///     async fn e(&self) -> i32 { 1 }
///     async fn f(&self) -> i32 { 1 }
///     async fn g(&self) -> i32 { 1 }
///     async fn h(&self) -> i32 { 1 }
///     async fn i(&self) -> i32 { 1 }
///     async fn j(&self) -> i32 { 1 }
///     async fn k(&self) -> i32 { 1 }
///     async fn l(&self) -> i32 { 1 }
///     async fn m(&self) -> i32 { 1 }
///     async fn n(&self) -> i32 { 1 }
///     async fn o(&self) -> i32 { 1 }
///     async fn p(&self) -> i32 { 1 }
///     async fn q(&self) -> i32 { 1 }
///     async fn r(&self) -> i32 { let it = Shared::new(1); std::future::ready(()).await; *it }
///     async fn s(&self) -> i32 { 1 }
///     async fn t(&self) -> i32 { 1 }
/// }
/// ```
///
/// One that is `Send` for `'static` only, with something shorter in it.
///
/// ```compile_fail
/// use graphql_turbo::*;
/// struct Held<'a>(#[allow(dead_code)] &'a i32, *const ());
/// unsafe impl Send for Held<'static> {}
/// struct Query(i32);
/// #[Object]
/// impl Query {
///     async fn number(&self) -> i32 {
///         let held = Held(&self.0, std::ptr::null());
///         std::future::ready(()).await;
///         *held.0
///     }
/// }
/// ```
///
/// A `Sent` is not one of another type, and nothing outside of the library makes one.
///
/// ```compile_fail,E0308
/// use std::{marker::PhantomData, rc::Rc};
/// use graphql_turbo::resolver_utils::{Sent, sent};
/// let _: Sent<Rc<i32>> = sent(PhantomData::<i32>);
/// ```
///
/// ```compile_fail,E0277
/// use std::{marker::PhantomData, rc::Rc};
/// use graphql_turbo::resolver_utils::{Sent, sent_2};
/// let _: (Sent<i32>, Sent<Rc<i32>>) = sent_2(PhantomData, PhantomData);
/// ```
///
/// ```compile_fail,E0423
/// use std::{marker::PhantomData, rc::Rc};
/// use graphql_turbo::resolver_utils::Sent;
/// let _: Sent<Rc<i32>> = Sent(PhantomData);
/// ```
///
/// Neither the one of a subtype nor that of a supertype.
///
/// ```compile_fail
/// use graphql_turbo::resolver_utils::Sent;
/// fn shorter<'a>(it: Sent<&'static i32>, _: &'a i32) -> Sent<&'a i32> { it }
/// ```
///
/// ```compile_fail
/// use graphql_turbo::resolver_utils::Sent;
/// fn shorter<'a>(it: Sent<fn(&'a i32)>, _: &'a i32) -> Sent<fn(&'static i32)> { it }
/// ```
///
/// The same for subscriptions: the future, and the stream.
///
/// ```
/// use graphql_turbo::{*, futures_util::stream::{self, Stream, StreamExt}};
/// type Shared = std::sync::Arc<i32>;
/// struct Subscription;
/// #[Subscription]
/// impl Subscription {
///     async fn future(&self) -> impl Stream<Item = i32> + use<> {
///         let it = Shared::new(1);
///         std::future::ready(()).await;
///         stream::iter([*it])
///     }
///     async fn stream(&self) -> Result<impl Stream<Item = i32> + use<>> {
///         let it = Shared::new(1);
///         Ok(stream::iter([1]).map(move |number| number + *it))
///     }
/// }
/// ```
///
/// ```compile_fail
/// use graphql_turbo::{*, futures_util::stream::{self, Stream, StreamExt}};
/// type Shared = std::rc::Rc<i32>;
/// struct Subscription;
/// #[Subscription]
/// impl Subscription {
///     async fn future(&self) -> impl Stream<Item = i32> + use<> {
///         let it = Shared::new(1);
///         std::future::ready(()).await;
///         stream::iter([*it])
///     }
/// }
/// ```
///
/// ```compile_fail,E0277
/// use graphql_turbo::{*, futures_util::stream::{self, Stream, StreamExt}};
/// type Shared = std::rc::Rc<i32>;
/// struct Subscription;
/// #[Subscription]
/// impl Subscription {
///     async fn stream(&self) -> Result<impl Stream<Item = i32> + use<>> {
///         let it = Shared::new(1);
///         Ok(stream::iter([1]).map(move |number| number + *it))
///     }
/// }
/// ```
///
/// And for those with a proof of their own: with a guard on it, and where there is a
/// `cfg`.
///
/// ```compile_fail
/// use graphql_turbo::*;
/// struct Query;
/// #[Object]
/// impl Query {
///     #[cfg(not(nothing))]
///     async fn number(&self) -> i32 {
///         let number = std::rc::Rc::new(1);
///         std::future::ready(()).await;
///         *number
///     }
/// }
/// ```
#[cfg(all(doctest, feature = "resolvers"))]
struct Fails;

#[cfg(test)]
mod tests {
    use std::{
        future::{pending, ready},
        marker::PhantomData,
        sync::Arc,
        task::Waker,
    };

    use futures_util::stream::{self, StreamExt};

    use super::*;

    fn of<T: Send>(_: &T) -> Sent<T> {
        sent(PhantomData)
    }

    #[test]
    fn many_at_once() {
        let (a, b): (Sent<i32>, Sent<String>) = sent_2(PhantomData, PhantomData);
        let (c,): (Sent<i32>,) = sent_1(PhantomData);
        let _ = (a, b, c);
        assert_eq!(size_of::<(Sent<i32>, (Sent<String>, Sent<[u8; 100]>))>(), 0);
    }

    #[test]
    fn a_future_and_a_stream() {
        let shared = Arc::new(5);
        let held = shared.clone();
        let future = async move {
            ready(()).await;
            *held
        };
        let is = of(&future);
        let mut future = Box::pin(AssuredThen::new(future, (is, of(&())), |it, _| it));
        let mut cx = Context::from_waker(Waker::noop());
        assert_eq!(future.as_mut().poll(&mut cx), Poll::Ready(5));

        let held = shared.clone();
        let waits = async move {
            pending::<()>().await;
            drop(held);
        };
        let is = of(&waits);
        let mut waits = Box::pin(AssuredThen::new(waits, (is, of(&())), |it, _| it));
        assert!(waits.as_mut().poll(&mut cx).is_pending());
        assert_eq!(Arc::strong_count(&shared), 2);
        drop(waits);
        assert_eq!(Arc::strong_count(&shared), 1);

        let numbers = stream::iter([1, 2, 3]).map(move |it| it + *shared);
        let is = of(&numbers);
        let mut numbers = Assured::new(numbers, is);
        assert_eq!(numbers.size_hint(), (3, Some(3)));
        assert_eq!(numbers.poll_next_unpin(&mut cx), Poll::Ready(Some(6)));
        assert_eq!(numbers.size_hint(), (2, Some(2)));
    }
}
