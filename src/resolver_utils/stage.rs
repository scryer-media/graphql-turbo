// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! How far the futures of the library are.
//!
//! The text of an object, a list or a field may be there before all of it is done: then the
//! rest is for a later response. Such a future waits as well, and whoever polled it gets a
//! [`Waited`], which is to be asked for the text. It is polled like this afterwards:
//!
//! - [`Rest::announce`] is once the text has its place. The future tells the client what is
//!   still to come from it. If it is dropped before, as something around it is null, the
//!   client was never told.
//! - [`Announced::poll_rest`] is as for any other that waits. What it comes to is sent.
//!
//! A [`Staged`] is no [`Future`], so whoever polls one has to say what becomes of its text.
//! Without the feature `incremental-delivery` there is no [`Stays`], and no code for any of
//! this.
//!
//! The [`Waited`] is there before the poll, so that what the poll gives is a [`Poll`] and
//! nothing more: its frame is on the stack below all that is in the value. What is to be done with a text is in functions of its own, which
//! are called once the poll is over.

use std::{
    future::{Future, poll_fn},
    marker::PhantomData,
    pin::Pin,
    task::{Context, Poll},
};

use futures_util::future::BoxFuture;

use crate::{
    ServerResult, Value,
    context::QueryEnv,
    resolver_utils::{pinned::Pinned, rows::Column},
};
#[cfg(feature = "incremental-delivery")]
use crate::{
    budget::HeldMemory,
    resolver_utils::{later::Counted, pin},
};

/// Says that a future gave its text and is not done. Only [`Waited::text`] gives one.
#[cfg(feature = "incremental-delivery")]
pub(crate) struct Stays(());

/// Nothing does.
#[cfg(not(feature = "incremental-delivery"))]
pub(crate) enum Stays {}

/// A text that goes to whoever polls the future it is from.
#[cfg(feature = "incremental-delivery")]
pub(crate) enum Early {
    Value(Value),
    /// The values that a field has in many objects.
    Column(Column),
}

/// What there may be a text of.
pub(crate) trait Text: Default {
    #[cfg(feature = "incremental-delivery")]
    fn into_early(self) -> Early;
    #[cfg(feature = "incremental-delivery")]
    fn from_early(early: Early) -> Option<Self>;
    /// Whether nothing can be left of it.
    fn is_null(&self) -> bool;
}

impl Text for Value {
    #[cfg(feature = "incremental-delivery")]
    fn into_early(self) -> Early {
        Early::Value(self)
    }

    #[cfg(feature = "incremental-delivery")]
    fn from_early(early: Early) -> Option<Self> {
        match early {
            Early::Value(value) => Some(value),
            Early::Column(_) => None,
        }
    }

    fn is_null(&self) -> bool {
        matches!(self, Self::Null)
    }
}

/// The text of a field, `None` if it has no value.
impl Text for Option<Value> {
    #[cfg(feature = "incremental-delivery")]
    fn into_early(self) -> Early {
        Early::Value(self.unwrap_or_default())
    }

    #[cfg(feature = "incremental-delivery")]
    fn from_early(early: Early) -> Option<Self> {
        Value::from_early(early).map(Some)
    }

    fn is_null(&self) -> bool {
        self.as_ref().is_none_or(Text::is_null)
    }
}

impl Text for Column {
    #[cfg(feature = "incremental-delivery")]
    fn into_early(self) -> Early {
        Early::Column(self)
    }

    #[cfg(feature = "incremental-delivery")]
    fn from_early(early: Early) -> Option<Self> {
        match early {
            Early::Column(column) => Some(column),
            Early::Value(_) => None,
        }
    }

    fn is_null(&self) -> bool {
        false
    }
}

/// What a [`Staged`] ends with, which it may have the text of before.
pub(crate) trait Gives {
    type Text: Text;

    #[cfg(feature = "incremental-delivery")]
    fn of(text: Self::Text) -> Self;
}

impl Gives for ServerResult<Value> {
    type Text = Value;

    #[cfg(feature = "incremental-delivery")]
    fn of(text: Value) -> Self {
        Ok(text)
    }
}

impl Gives for ServerResult<Option<Value>> {
    type Text = Value;

    #[cfg(feature = "incremental-delivery")]
    fn of(text: Value) -> Self {
        Ok(Some(text))
    }
}

impl Gives for Column {
    type Text = Self;

    #[cfg(feature = "incremental-delivery")]
    fn of(text: Self) -> Self {
        text
    }
}

/// Whether anything of a request may have its text before it is done. Few requests leave
/// anything for later, so this is at one glance.
#[inline(always)]
pub(crate) fn may_have_text(env: &QueryEnv) -> bool {
    #[cfg(feature = "incremental-delivery")]
    return env.later().is_some();
    #[cfg(not(feature = "incremental-delivery"))]
    {
        let _ = env;
        false
    }
}

/// Something that is polled with [`Waited`] at hand.
pub(crate) trait ToPoll {
    type Output;
    type Future: Future<Output = Self::Output> + Unpin;

    /// The future to poll once, and what is to be asked for the text if it waits after that.
    fn to_poll(&mut self) -> (&mut Self::Future, Waited<Self::Output>);
}

/// Something is polled, and was not asked yet whether its text is there. If it waits, that is
/// to be done before anything else is polled, or the text is lost. If it is done,
/// [there is nothing to ask for](Waited::done).
///
/// So this is not to be dropped: with debug assertions that is a panic, whether or not there
/// is a text. Without them it is nothing.
#[must_use]
pub(crate) struct Waited<T>(PhantomData<fn() -> T>);

const _: () = assert!(size_of::<Waited<Column>>() == 0);

#[cfg(all(feature = "incremental-delivery", debug_assertions))]
impl<T> Drop for Waited<T> {
    fn drop(&mut self) {
        // Whatever panicked is what is to be seen.
        debug_assert!(
            std::thread::panicking(),
            "something that waits was not asked for its text"
        );
    }
}

impl<T> Waited<T> {
    #[cfg(test)]
    pub(crate) const fn new() -> Self {
        Self(PhantomData)
    }

    /// Says that there is nothing to ask for.
    #[inline(always)]
    pub(crate) const fn done(self) {
        // Nothing else has a `Drop`.
        #[cfg(all(feature = "incremental-delivery", debug_assertions))]
        std::mem::forget(self);
    }

    /// Whether it is to be asked for its text at all, see [`may_have_text`].
    #[inline(always)]
    pub(crate) fn may_have_text(self, env: &QueryEnv) -> Option<Self> {
        if may_have_text(env) {
            return Some(self);
        }
        self.done();
        None
    }

    /// Its text. `None` if it only waits.
    #[cold]
    #[inline(never)]
    pub(crate) fn text(self, env: &QueryEnv) -> Option<(T, Stays)>
    where
        T: Gives,
    {
        self.done();
        #[cfg(feature = "incremental-delivery")]
        return env
            .later()
            .and_then(super::outbox::Outbox::take_early)
            .map(|text| (T::of(text), Stays(())));
        #[cfg(not(feature = "incremental-delivery"))]
        {
            let _ = env;
            None
        }
    }
}

/// A future of the library.
pub(crate) struct Staged<P>(P);

impl<P> Staged<P>
where
    P: Future<Output: Gives>,
{
    #[inline]
    pub(crate) const fn new(future: P) -> Self {
        Self(future)
    }

    /// The future as a part of another one of the library that gives what this one does.
    /// Its text is that of the other one.
    #[inline]
    pub(crate) fn inside(self) -> P {
        self.0
    }

    /// What is to be done with it after its text was taken.
    #[inline]
    pub(crate) fn rest(self, stays: Stays) -> Rest<P> {
        Rest {
            future: self.0,
            _stays: stays,
        }
    }
}

impl<P> Staged<P>
where
    P: Future<Output: Gives> + Unpin,
{
    /// Waits for its text, or its value.
    pub(crate) async fn first(mut self, env: &QueryEnv) -> (P::Output, Option<Rest<P>>) {
        let (value, stays) = poll_fn(|cx| {
            let (future, waited) = self.to_poll();
            if let Poll::Ready(value) = Pin::new(future).poll(cx) {
                waited.done();
                return Poll::Ready((value, None));
            }
            let text = waited.may_have_text(env).and_then(|it| it.text(env));
            text.map_or(Poll::Pending, |(value, stays)| {
                Poll::Ready((value, Some(stays)))
            })
        })
        .await;
        (value, stays.map(|stays| self.rest(stays)))
    }
}

impl<P> ToPoll for Staged<P>
where
    P: Future<Output: Gives> + Unpin,
{
    type Output = P::Output;
    type Future = P;

    #[inline(always)]
    fn to_poll(&mut self) -> (&mut P, Waited<P::Output>) {
        (&mut self.0, Waited(PhantomData))
    }
}

/// A future whose text was taken. The client was not told yet what is to come from it.
#[must_use]
pub(crate) struct Rest<P> {
    future: P,
    _stays: Stays,
}

#[cfg(feature = "incremental-delivery")]
impl<P> Rest<P> {
    /// The same for a list of different ones.
    pub(super) fn any<'a>(self, env: &'a QueryEnv) -> Rest<Left<'a>>
    where
        P: Into<AnyLeft<'a>>,
    {
        Rest {
            future: Left::new(env, self.future.into()),
            _stays: self._stays,
        }
    }
}

impl<P: Future + Unpin> Rest<P> {
    /// Lets it tell the client. `None` if there is nothing left.
    pub(crate) fn announce(mut self, cx: &mut Context<'_>) -> Option<Announced<P>> {
        let polled = Pin::new(&mut self.future).poll(cx);
        polled.is_pending().then_some(Announced(self.future))
    }

    /// Lets it tell the client, and goes on with it.
    pub(super) async fn run(self) {
        let mut rest = Some(self);
        let announced = poll_fn(|cx| {
            let rest = rest.take();
            Poll::Ready(rest.and_then(|rest| rest.announce(cx)))
        });
        if let Some(announced) = announced.await {
            announced.run().await;
        }
    }

    /// Gives the text to whoever polls this, and goes on with what is left. The text may be
    /// another one by now. If it is null, there is nothing for the rest to be in.
    pub(super) async fn goes_on<T: Text>(self, env: &QueryEnv, text: T) -> T {
        if text.is_null() {
            return text;
        }
        give(env, text).await;
        self.run().await;
        T::default()
    }
}

/// A future of which the client knows what is to come.
#[must_use]
pub(crate) struct Announced<P>(P);

/// The client has its text already, so it is polled for what it sends.
impl<P: Future + Unpin> ToPoll for Announced<P> {
    type Output = P::Output;
    type Future = P;

    #[inline(always)]
    fn to_poll(&mut self) -> (&mut P, Waited<P::Output>) {
        (&mut self.0, Waited(PhantomData))
    }
}

impl<P: Future + Unpin> Announced<P> {
    /// It is not to be polled again once it is done.
    pub(crate) fn poll_rest(&mut self, cx: &mut Context<'_>) -> Poll<()> {
        Pin::new(&mut self.0).poll(cx).map(drop)
    }

    /// Goes on with it once the client has what it was told of.
    pub(super) async fn run(mut self) {
        step_aside().await;
        poll_fn(|cx| self.poll_rest(cx)).await;
    }
}

/// Leaves the text for whoever polls this, and waits for the next poll, which is the one of
/// [`Rest::announce`].
pub(super) async fn give<T: Text>(env: &QueryEnv, text: T) {
    leave(env, text);
    let mut is_over = false;
    poll_fn(|_| {
        if std::mem::replace(&mut is_over, true) {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    })
    .await;
}

/// The same for a poll that is to say then that it waits.
#[inline]
pub(super) fn leave<T: Text>(env: &QueryEnv, text: T) {
    #[cfg(feature = "incremental-delivery")]
    if let Some(outbox) = env.later() {
        outbox.leave_early(text);
    }
    #[cfg(not(feature = "incremental-delivery"))]
    let _ = (env, text);
}

/// Waits for one poll, and asks for it. What the client was just told of goes out before
/// anything that comes of it. Whoever polls this may only poll what was woken, as
/// [`Turns`](crate::budget::turns::Turns) does with many side by side.
pub(super) async fn step_aside() {
    let mut is_over = false;
    poll_fn(|cx| {
        if std::mem::replace(&mut is_over, true) {
            return Poll::Ready(());
        }
        cx.waker().wake_by_ref();
        Poll::Pending
    })
    .await;
}

/// What a field or an item goes on with after its hooks.
#[cfg(feature = "incremental-delivery")]
type GoesOn<'e> = Pinned<dyn Future<Output = ()> + Send + 'e>;

/// The future of a field or an item as its hooks see it: it is done once the text is there.
/// This is the only way from a [`Staged`] to a [`Future`] that others may wait for. Only what
/// [may have a text](may_have_text) needs it.
#[cfg(feature = "incremental-delivery")]
pub(super) struct Until<'e, P> {
    env: &'e QueryEnv,
    future: Staged<P>,
    stays: Option<Stays>,
}

#[cfg(feature = "incremental-delivery")]
impl<'e, P> Until<'e, P>
where
    P: Future<Output: Gives> + Unpin,
{
    pub(super) const fn new(env: &'e QueryEnv, future: P) -> Self {
        Self {
            env,
            future: Staged::new(future),
            stays: None,
        }
    }

    /// What is left once the hooks are done, which made this of the text. It gives the
    /// text to whoever polls the field or the item, for which nothing else is to come: what
    /// it ends with is not looked at. The future has `boxed` bytes that are not in the one
    /// of the field or the item.
    // Made here, as the frame that it is awaited in is there while the hooks run.
    #[inline(never)]
    pub(super) fn goes_on<T>(self, made: &mut ServerResult<T>, boxed: usize) -> Option<GoesOn<'e>>
    where
        P: Send + 'e,
        T: Text + Send + 'e,
    {
        let Self {
            env, future, stays, ..
        } = self;
        let rest = future.rest(stays?);
        let text = made.as_mut().ok().filter(|text| !text.is_null())?;
        let text = std::mem::take(text);
        let rest = async move {
            rest.goes_on(env, text).await;
        };
        Some(pin(Counted::new(env, boxed, rest)))
    }
}

#[cfg(feature = "incremental-delivery")]
impl<P> Until<'_, P> {
    /// The value for the hooks, if there is a text.
    #[inline(never)]
    fn text(
        &mut self,
        waited: Waited<ServerResult<Option<Value>>>,
    ) -> Poll<ServerResult<Option<Value>>> {
        let Some((value, stays)) = waited.text(self.env) else {
            return Poll::Pending;
        };
        self.stays = Some(stays);
        Poll::Ready(value)
    }
}

#[cfg(feature = "incremental-delivery")]
impl<P> Future for Until<'_, P>
where
    P: Future<Output = ServerResult<Option<Value>>> + Unpin,
{
    type Output = P::Output;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<P::Output> {
        if self.stays.is_some() {
            // It gave its text.
            return Poll::Ready(Ok(None));
        }
        let (future, waited) = self.future.to_poll();
        let polled = Pin::new(future).poll(cx);
        if polled.is_pending() {
            return self.text(waited);
        }
        waited.done();
        polled
    }
}

/// What is left of a request in one place. The request counts its memory as long as it is
/// there: nobody waits for it, so there may be one for each item of a long list.
#[cfg(feature = "incremental-delivery")]
pub(crate) struct Left<'a> {
    /// Dropped before it is given back.
    future: AnyLeft<'a>,
    _memory: HeldMemory<'a>,
}

#[cfg(feature = "incremental-delivery")]
impl<'a> Left<'a> {
    /// It is in a list with others, which may have room for twice as many, and goes from one
    /// to the next.
    const PLACE: usize = 3 * size_of::<Self>();

    fn new(env: &'a QueryEnv, mut future: AnyLeft<'a>) -> Self {
        let _memory = env.requested().hold_all(future.size() + Self::PLACE);
        Self { future, _memory }
    }
}

#[cfg(feature = "incremental-delivery")]
impl Future for Left<'_> {
    type Output = ();

    #[inline]
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        Pin::new(&mut self.future).poll(cx)
    }
}

/// Any future that may be left, of which only what it sends matters.
pub(crate) enum AnyLeft<'a> {
    Value(Pinned<dyn Future<Output = ServerResult<Value>> + Send + 'a>),
    Field(Pinned<dyn Future<Output = ServerResult<Option<Value>>> + Send + 'a>),
    Entity(BoxFuture<'a, ServerResult<Value>>),
    Column(BoxFuture<'a, Column>),
    /// A part, whose text goes to the client.
    #[cfg(feature = "incremental-delivery")]
    Part(Pinned<dyn Future<Output = ()> + Send + 'a>),
}

#[cfg(feature = "incremental-delivery")]
impl AnyLeft<'_> {
    /// How much memory it takes itself.
    fn size(&mut self) -> usize {
        match self {
            Self::Value(future) => size_of_val(&*future.as_mut()),
            Self::Field(future) => size_of_val(&*future.as_mut()),
            Self::Entity(future) => size_of_val(&**future),
            Self::Column(future) => size_of_val(&**future),
            Self::Part(future) => size_of_val(&*future.as_mut()),
        }
    }
}

impl Future for AnyLeft<'_> {
    type Output = ();

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        match self.get_mut() {
            Self::Value(future) => future.as_mut().poll(cx).map(drop),
            Self::Field(future) => future.as_mut().poll(cx).map(drop),
            Self::Entity(future) => future.as_mut().poll(cx).map(drop),
            Self::Column(future) => future.as_mut().poll(cx).map(drop),
            #[cfg(feature = "incremental-delivery")]
            Self::Part(future) => future.as_mut().poll(cx),
        }
    }
}

#[cfg(feature = "incremental-delivery")]
impl<'a> Announced<Left<'a>> {
    /// For a part that the client was told of already.
    pub(super) fn part(
        env: &'a QueryEnv,
        part: Pinned<dyn Future<Output = ()> + Send + 'a>,
    ) -> Self {
        Self(Left::new(env, AnyLeft::Part(part)))
    }
}

impl<'a> From<Pinned<dyn Future<Output = ServerResult<Value>> + Send + 'a>> for AnyLeft<'a> {
    fn from(future: Pinned<dyn Future<Output = ServerResult<Value>> + Send + 'a>) -> Self {
        Self::Value(future)
    }
}

impl<'a> From<Pinned<dyn Future<Output = ServerResult<Option<Value>>> + Send + 'a>>
    for AnyLeft<'a>
{
    fn from(future: Pinned<dyn Future<Output = ServerResult<Option<Value>>> + Send + 'a>) -> Self {
        Self::Field(future)
    }
}

impl<'a> From<BoxFuture<'a, ServerResult<Value>>> for AnyLeft<'a> {
    fn from(future: BoxFuture<'a, ServerResult<Value>>) -> Self {
        Self::Entity(future)
    }
}

impl<'a> From<BoxFuture<'a, Column>> for AnyLeft<'a> {
    fn from(future: BoxFuture<'a, Column>) -> Self {
        Self::Column(future)
    }
}

/// What is left of several, each with what tells which one it is. Few requests have any, so
/// it takes a pointer, and nothing without the feature.
pub(crate) struct Rests<'a, K = ()> {
    #[cfg(feature = "incremental-delivery")]
    all: Option<Box<All<'a, K>>>,
    of: PhantomData<fn() -> (K, &'a ())>,
}

#[cfg(feature = "incremental-delivery")]
struct All<'a, K> {
    rests: Vec<(K, Rest<Left<'a>>)>,
    whole: Option<Whole<'a>>,
}

/// All that is left to do for what gave its text.
#[cfg(feature = "incremental-delivery")]
pub(super) type Whole<'a> = Pinned<dyn Future<Output = ()> + Send + 'a>;

#[cfg(feature = "incremental-delivery")]
impl<K> Default for All<'_, K> {
    fn default() -> Self {
        Self {
            rests: Vec::new(),
            whole: None,
        }
    }
}

impl<K> Default for Rests<'_, K> {
    #[inline]
    fn default() -> Self {
        Self::new()
    }
}

impl<'a, K> Rests<'a, K> {
    #[inline]
    pub(crate) const fn new() -> Self {
        Self {
            #[cfg(feature = "incremental-delivery")]
            all: None,
            of: PhantomData,
        }
    }

    pub(crate) fn push<P: Into<AnyLeft<'a>>>(&mut self, env: &'a QueryEnv, key: K, rest: Rest<P>) {
        #[cfg(feature = "incremental-delivery")]
        self.all
            .get_or_insert_default()
            .rests
            .push((key, rest.any(env)));
        #[cfg(not(feature = "incremental-delivery"))]
        {
            let _ = (env, key);
            match rest._stays {}
        }
    }

    #[inline]
    pub(crate) const fn is_empty(&self) -> bool {
        #[cfg(feature = "incremental-delivery")]
        return self.all.is_none();
        #[cfg(not(feature = "incremental-delivery"))]
        true
    }

    /// Lets go of what it borrows, once there is nothing in it.
    #[inline]
    pub(super) fn end(self) {
        debug_assert!(self.is_empty());
    }

    #[cfg(feature = "incremental-delivery")]
    pub(super) fn into_all(self) -> impl Iterator<Item = (K, Rest<Left<'a>>)> {
        self.all.into_iter().flat_map(|all| all.rests)
    }

    /// Puts what goes on with all of them where they were. An object has one place for both,
    /// as there may be very many that wait.
    #[cfg(feature = "incremental-delivery")]
    pub(super) fn set_whole(&mut self, whole: Whole<'a>) {
        self.all.get_or_insert_default().whole = Some(whole);
    }

    /// What [`set_whole`](Self::set_whole) was given.
    #[cfg(feature = "incremental-delivery")]
    pub(super) fn whole(&mut self) -> Option<&mut Whole<'a>> {
        self.all.as_mut()?.whole.as_mut()
    }
}

#[cfg(all(test, debug_assertions, feature = "incremental-delivery"))]
mod tests {
    use super::*;

    /// A poller that does not look at what waits.
    fn forgets(future: &mut Staged<BoxFuture<'_, ServerResult<Value>>>) -> Poll<()> {
        let mut cx = Context::from_waker(std::task::Waker::noop());
        let (future, waited) = future.to_poll();
        let Poll::Ready(_) = Pin::new(future).poll(&mut cx) else {
            return Poll::Pending;
        };
        waited.done();
        Poll::Ready(())
    }

    #[test]
    fn a_poller_that_is_done_has_nothing_to_ask() {
        let mut future = Staged::new(Box::pin(async { Ok(Value::Null) }) as BoxFuture<'_, _>);
        assert!(forgets(&mut future).is_ready());
    }

    #[test]
    #[should_panic(expected = "something that waits was not asked for its text")]
    fn a_poller_that_forgets_the_text_panics() {
        let mut future = Staged::new(Box::pin(std::future::pending()) as BoxFuture<'_, _>);
        let _ = forgets(&mut future);
    }

    /// What panicked first is what is seen, and the process goes on.
    #[test]
    #[should_panic(expected = "the resolver")]
    fn a_panic_is_not_covered_by_another_one() {
        let _waited = Waited::<ServerResult<Value>>(PhantomData);
        panic!("the resolver");
    }
}
