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

/// The types to prove it of: a `PhantomData` of one, or a tuple of such ones.
///
/// # Safety
///
/// It may only be implemented when all of the types are `Send`. `Sent` has no size
/// and is a [`Sent`] of each of these types, and of no other one.
pub unsafe trait AllSend {
    /// A tuple of the same form, with a [`Sent`] for each.
    type Sent;
}

// SAFETY: `T` is `Send`.
unsafe impl<T: Send> AllSend for PhantomData<T> {
    type Sent = Sent<T>;
}

macro_rules! all_send {
    ($($name:ident)*) => {
        all_send!(@ $($name)*);
    };
    (@) => {};
    (@ $first:ident $($name:ident)*) => {
        // SAFETY: it holds for each of these, so it does for all.
        unsafe impl<$first: AllSend, $($name: AllSend),*> AllSend for ($first, $($name,)*) {
            type Sent = ($first::Sent, $($name::Sent,)*);
        }
        all_send!(@ $($name)*);
    };
}
all_send!(T0 T1 T2 T3 T4 T5 T6 T7 T8 T9 T10 T11 T12 T13 T14 T15);

/// Proves that all of these types are `Send`.
#[must_use]
pub fn sent<T: AllSend>(_: T) -> T::Sent {
    const { assert!(size_of::<T::Sent>() == 0) };
    // SAFETY: there is a `T: AllSend`, so all of the types are `Send`, and that is
    // all that has to be so for a `Sent` of them. It has no size, so there are no
    // bytes that could be wrong.
    unsafe { std::mem::MaybeUninit::uninit().assume_init() }
}

/// Only says that `T` has to be `Send`, for an error that is where this is called.
pub const fn is_send<T: Send>(_: PhantomData<T>) {}

/// One proof for all of the types, and a [`Sent`] for each from it.
///
/// An error about a tuple does not say which of the types it is, so each is asked for
/// before that. That code is never reached: it only takes part in finding the types,
/// where what is known already costs nothing, and not in the checks after that. The
/// calls that ask are given with the types, as an error is where all of a call is. There
/// are none if the types are those of one method, where the proof itself is then.
#[doc(hidden)]
#[macro_export]
macro_rules! __prove_send {
    ($is_send:ident $($type:ident $($ask:expr)?,)*; $names:tt = $types:expr) => {
        $(let $type = ::std::marker::PhantomData;)*
        #[allow(unreachable_code)]
        loop {
            break;
            #[allow(unused_imports)]
            use $crate::resolver_utils::is_send as $is_send;
            $($($ask;)?)*
        }
        let $names = $crate::resolver_utils::sent($types);
    };
}

/// A future or a stream that is `Send`, where the compiler does not see that.
#[repr(transparent)]
pub(crate) struct Assured<F>(F);

// SAFETY: one is only made with a `Sent<F>`, so `F` is `Send`.
unsafe impl<F> Send for Assured<F> {}

impl<F> Assured<F> {
    pub(crate) const fn new(future: F, _: Sent<F>) -> Self {
        Self(future)
    }
}

impl<F: Future> Future for Assured<F> {
    type Output = F::Output;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<F::Output> {
        // SAFETY: the future is pinned as this is, which only gives it out like that.
        unsafe { self.map_unchecked_mut(|it| &mut it.0) }.poll(cx)
    }
}

impl<S: Stream> Stream for Assured<S> {
    type Item = S::Item;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<S::Item>> {
        // SAFETY: as for a future.
        unsafe { self.map_unchecked_mut(|it| &mut it.0) }.poll_next(cx)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.0.size_hint()
    }
}

/// What is not `Send` is an error, whichever of the methods it is in.
///
/// ```compile_fail,E0277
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
/// ```compile_fail,E0277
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
/// use graphql_turbo::resolver_utils::{Sent, sent};
/// let _: (Sent<i32>, Sent<Rc<i32>>) = sent((PhantomData, PhantomData));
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
/// ```compile_fail,E0277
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
/// ```compile_fail,E0277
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
        type One = PhantomData<i32>;
        type Pair = (One, PhantomData<String>);
        let ((a, b), (c,)): ((Sent<i32>, Sent<String>), (Sent<i32>,)) =
            sent((Pair::default(), (One::default(),)));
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
        let mut future = Box::pin(Assured::new(future, is));
        let mut cx = Context::from_waker(Waker::noop());
        assert_eq!(future.as_mut().poll(&mut cx), Poll::Ready(5));

        let held = shared.clone();
        let waits = async move {
            pending::<()>().await;
            drop(held);
        };
        let is = of(&waits);
        let mut waits = Box::pin(Assured::new(waits, is));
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
