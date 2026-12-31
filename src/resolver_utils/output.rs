// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What resolvers return, without its type.
//!
//! A type says what a value of it is with [`Output::view`]: a scalar, a list,
//! an object. Everything else works on that, so it is compiled here once and
//! not again for every type of a schema.

use std::{future::Future, pin::Pin, task::Poll};

use graphql_turbo_value::__private::within_room;

#[cfg(feature = "dynamic-schema")]
use crate::dynamic::NamedObject;
use crate::{
    Context, Error, ErrorCode, Guard, InputObjectType, InputType, JsonWriter, Name, Number,
    OutputType, ScalarType, ServerError, ServerResult, Value,
    base::ResolverError,
    budget::{Charged, HeldValues, TOO_LARGE},
    context::Argument,
    resolver_utils::{
        ContainerType, HeldObject, ObjectRef, Source, Supplied,
        container::RustObject,
        layout::{Shows, Slice},
        list::Items,
        not_finite,
        pinned::{Pinned, keep, pin, pin_waiter},
    },
    types::ShortScalar,
    validation::Limits,
};

/// A value that can go into a response. The derive macros implement it.
#[diagnostic::on_unimplemented(
    message = "`{Self}` is no GraphQL output type",
    label = "a field cannot return this",
    note = "derive `SimpleObject`, `Enum`, `Union`, `Interface` or `NewType` for it, or use `#[Object]` or `#[Scalar]`",
    note = "a type with `InputObject` is for arguments only: it can derive `SimpleObject` as well"
)]
pub trait Output: Send + Sync {
    /// How the library gets to the view without code for this type.
    #[doc(hidden)]
    const HELD: Shows<Self> = Shows::UNKNOWN;

    /// What the value is.
    ///
    /// It has a default for the types of the derive macros. Another type does not compile
    /// where it is used without it.
    ///
    #[cfg_attr(feature = "resolvers", doc = "```compile_fail,E0080")]
    #[cfg_attr(not(feature = "resolvers"), doc = "```ignore")]
    /// use graphql_turbo::Output;
    ///
    /// struct Number(i32);
    ///
    /// impl Output for Number {}
    ///
    /// # fn main() {
    /// Number(1).view();
    /// # }
    /// ```
    fn view(&self) -> View<'_> {
        super::layout::held_view(self)
    }

    /// The value, to be kept until it is in the response.
    #[doc(hidden)]
    fn into_returned<'a>(self) -> Returned<'a>
    where
        Self: Sized + 'a,
    {
        // The name of an enum is all there is to it, and is there for good.
        if const { Self::HELD.is_enum() } {
            let view = View {
                kind: match self.view().kind {
                    Kind::Enum(name) => Kind::Enum(name),
                    _ => Kind::Null,
                },
                nullable: false,
            };
            return Returned::view(view);
        }
        keep(self)
    }

    /// Whether it is an error, and not a value that may have one in it. A
    /// subscription ends with it.
    #[doc(hidden)]
    fn is_error(&self) -> bool
    where
        Self: Sized,
    {
        false
    }
}

/// [`Output`] as it can be a trait object.
pub(crate) trait Viewed: Send + Sync {
    fn viewed(&self) -> View<'_>;
}

impl<T: Output> Viewed for T {
    #[inline]
    fn viewed(&self) -> View<'_> {
        self.view()
    }
}

/// What a value is, and what is in it.
pub struct View<'a> {
    pub(super) kind: Kind<'a>,
    /// Whether an error in it turns it into `null`.
    pub(super) nullable: bool,
}

// With a byte for its kind, and nothing in it that is large: views are made and
// taken apart for each field.
#[repr(u8)]
pub(super) enum Kind<'a> {
    Null,
    Bool(bool),
    Int(i64),
    UInt(u64),
    /// An error unless it fits in an `Int`.
    WideInt(i64),
    WideUInt(u64),
    Float(f64),
    Str(&'a str),
    Enum(&'static str),
    Text(String),
    /// Of any size, as those of a custom scalar.
    Number(Number),
    Value(Box<Value>),
    Leaf(&'a dyn Leaf),
    /// A scalar that is in the view itself.
    Short(ShortScalar),
    Object(ObjectRef<'a>),
    OwnedObject(Box<dyn ContainerType + 'a>),
    /// With how many items it has.
    List(&'a dyn List, usize),
    Slice(Slice<'a>),
    Items(Vec<View<'a>>),
    /// Something that was made for this view.
    Owned(Pinned<dyn Viewed + 'a>),
    /// Another view, kept elsewhere.
    Borrowed(&'a View<'a>),
    Error(Box<Error>),
}

impl Kind<'_> {
    /// Whether there is something in it to drop.
    #[inline(always)]
    const fn owns(&self) -> bool {
        match self {
            Self::Null
            | Self::Bool(_)
            | Self::Int(_)
            | Self::UInt(_)
            | Self::WideInt(_)
            | Self::WideUInt(_)
            | Self::Float(_)
            | Self::Str(_)
            | Self::Enum(_)
            | Self::Leaf(_)
            | Self::Short(_)
            | Self::Object(_)
            | Self::List(..)
            | Self::Slice(_)
            | Self::Borrowed(_) => false,
            Self::Text(_)
            | Self::Number(_)
            | Self::Value(_)
            | Self::OwnedObject(_)
            | Self::Items(_)
            | Self::Owned(_)
            | Self::Error(_) => true,
        }
    }
}

// Where a pointer has 32 bits it is smaller.
const _: () = assert!(size_of::<View<'_>>() <= 40);

/// A scalar that knows its JSON.
#[doc(hidden)]
pub trait Leaf: Send + Sync {
    /// Writes it, unless there is no JSON for it. Then it is `false`, and
    /// nothing is written.
    fn write(&self, out: &mut JsonWriter) -> bool;
    fn value(&self) -> Result<Value, Error>;
}

impl<T: ScalarType + Sync> Leaf for T {
    fn write(&self, out: &mut JsonWriter) -> bool {
        self.try_write_json(out)
    }

    fn value(&self) -> Result<Value, Error> {
        self.try_to_value(None)
    }
}

/// A list whose items can be asked for in any order.
#[doc(hidden)]
pub trait List: Send + Sync {
    /// One of them. `index` is less than the length that [`View::list`] was given.
    fn at(&self, index: usize) -> View<'_>;
}

impl<'a> View<'a> {
    const fn of(kind: Kind<'a>) -> Self {
        Self {
            kind,
            nullable: false,
        }
    }

    /// `null`.
    #[must_use]
    pub const fn null() -> Self {
        Self::of(Kind::Null)
    }

    /// `true` or `false`.
    #[must_use]
    pub const fn bool(value: bool) -> Self {
        Self::of(Kind::Bool(value))
    }

    /// An `Int`.
    #[must_use]
    pub const fn int(value: i32) -> Self {
        Self::of(Kind::Int(value as i64))
    }

    /// An `Int` that comes from a wider number. An error unless it fits.
    #[must_use]
    pub const fn wide_int(value: i64) -> Self {
        Self::of(Kind::WideInt(value))
    }

    /// An `Int` that comes from an unsigned number. An error unless it fits.
    #[must_use]
    pub const fn wide_uint(value: u64) -> Self {
        Self::of(Kind::WideUInt(value))
    }

    /// A whole number of 64 bits, for a scalar that is not `Int`.
    #[must_use]
    pub const fn long(value: i64) -> Self {
        Self::of(Kind::Int(value))
    }

    /// The same without a sign.
    #[must_use]
    pub const fn ulong(value: u64) -> Self {
        Self::of(Kind::UInt(value))
    }

    /// The same view for `outer`, a scalar of another name than that of the type
    /// it is made of. The bounds of `Int` are not its own, and it knows what an
    /// error is about.
    #[doc(hidden)]
    #[must_use]
    pub fn renamed(self, outer: &'a dyn Leaf) -> Self {
        let kind = match self.kind {
            Kind::WideInt(value) => Kind::Int(value),
            Kind::WideUInt(value) => Kind::UInt(value),
            Kind::Float(value) if !value.is_finite() => Kind::Leaf(outer),
            Kind::Leaf(_) => Kind::Leaf(outer),
            kind => kind,
        };
        Self { kind, ..self }
    }

    /// A number with a fraction. An error unless it is finite.
    #[must_use]
    pub const fn float(value: f64) -> Self {
        Self::of(Kind::Float(value))
    }

    /// A string.
    #[must_use]
    pub const fn string(value: &'a str) -> Self {
        Self::of(Kind::Str(value))
    }

    /// The name of an enum value.
    #[must_use]
    pub const fn enumeration(name: &'static str) -> Self {
        Self::of(Kind::Enum(name))
    }

    /// Any value there is a [`Value`] for. An error if it is null, unless the view may be
    /// that, see [`View::nullable`].
    #[must_use]
    pub fn value(value: Value) -> Self {
        Self::of(match value {
            Value::Boolean(value) => Kind::Bool(value),
            Value::Number(value) => Kind::Number(value),
            Value::String(text) => Kind::Text(text),
            value => Kind::Value(Box::new(value)),
        })
    }

    /// A scalar.
    #[doc(hidden)]
    #[must_use]
    pub fn scalar(value: &'a dyn Leaf) -> Self {
        Self::of(Kind::Leaf(value))
    }

    /// A scalar that is short text, and is kept in the view.
    pub(crate) const fn short(value: ShortScalar) -> Self {
        Self::of(Kind::Short(value))
    }

    /// An object.
    #[doc(hidden)]
    #[must_use]
    pub fn object(value: &'a dyn ContainerType) -> Self {
        Self::of(Kind::Object(ObjectRef::Rust(RustObject::Dyn(value))))
    }

    /// An object that only holds its fields.
    #[doc(hidden)]
    #[must_use]
    pub fn plain(value: HeldObject<'a>) -> Self {
        Self::of(Kind::Object(ObjectRef::Rust(RustObject::Plain(value))))
    }

    /// An object behind a reference to a trait object, which cannot be turned
    /// into another one without this.
    #[doc(hidden)]
    #[must_use]
    pub fn object_ref<T: ContainerType + ?Sized>(value: &'a T) -> Self {
        Self::of(Kind::OwnedObject(Box::new(value)))
    }

    /// A list of `len` items.
    #[doc(hidden)]
    #[must_use]
    pub fn list(value: &'a dyn List, len: usize) -> Self {
        Self::of(Kind::List(value, len))
    }

    /// A list of items that are next to each other.
    #[must_use]
    pub fn slice<T: Output>(items: &'a [T]) -> Self {
        Self::of(Kind::Slice(Slice::new(items)))
    }

    /// An object of a dynamic schema.
    #[cfg(feature = "dynamic-schema")]
    pub(crate) const fn named(value: NamedObject<'a>) -> Self {
        Self::of(Kind::Object(ObjectRef::Named(value)))
    }

    /// What `value` is, which is made for this view and gone with it.
    #[cfg(feature = "dynamic-schema")]
    pub(crate) fn kept(value: impl Output + 'a) -> Self {
        keep(value).0
    }

    /// What has to be kept of the value that this shows, once the view is gone.
    #[cfg(feature = "dynamic-schema")]
    pub(crate) fn into_kept<'b>(self) -> ToKeep<'b> {
        let nullable = self.nullable;
        let kind = match self.kind {
            Kind::Null => Kind::Null,
            Kind::Bool(value) => Kind::Bool(value),
            Kind::Int(value) => Kind::Int(value),
            Kind::UInt(value) => Kind::UInt(value),
            Kind::Number(value) => Kind::Number(value),
            Kind::Text(text) => Kind::Text(text),
            Kind::Error(err) => Kind::Error(err),
            Kind::Str(_) => return ToKeep::Text { nullable },
            _ => return ToKeep::All,
        };
        ToKeep::Nothing(View { kind, nullable })
    }

    pub(super) const fn items_at(items: Slice<'a>) -> Self {
        Self::of(Kind::Slice(items))
    }

    /// The cursors of the first and the last edge, if this shows the edges of a
    /// connection. Nothing here knows the request, so each may be as long as a response is
    /// unless a schema says otherwise.
    pub(crate) fn ends_of_page(&self) -> Result<[Option<String>; 2], Error> {
        let Kind::Slice(edges) = self.kind else {
            return Ok([None, None]);
        };
        let most = Limits::DEFAULT.response_bytes;
        let cursor = |index| -> Result<_, Error> {
            let Kind::Object(edge) = edges.at(index).kind else {
                return Ok(None);
            };
            // Of the fields of an edge, the cursor is the second.
            match edge.held(1).kind {
                Kind::Leaf(cursor) => match within_room(most, || cursor.value())
                    .ok_or_else(|| Error::coded(ErrorCode::ResponseTooLarge, TOO_LARGE))??
                {
                    Value::String(cursor) => Ok(Some(cursor)),
                    _ => Ok(None),
                },
                _ => Ok(None),
            }
        };
        Ok([cursor(0)?, cursor(edges.len().saturating_sub(1))?])
    }

    /// A list of what other views show.
    pub fn items(items: impl Iterator<Item = View<'a>>) -> Self {
        Self::of(Kind::Items(items.collect()))
    }

    /// What `value` is, which is made for this view and gone with it.
    pub fn made<T: OutputType + 'a>(value: T) -> Self {
        value.into_returned().0
    }

    /// An error in place of a value.
    pub fn error(err: impl Into<Error>) -> Self {
        Self::of(Kind::Error(Box::new(err.into())))
    }

    /// The same view of a value that may be `null`: an error in it is reported,
    /// and it is `null`.
    #[must_use]
    pub fn nullable(self) -> Self {
        Self {
            nullable: true,
            ..self
        }
    }

    /// The same view, with what was made for it opened.
    pub(super) fn opened(&'a self) -> Self {
        let Kind::Owned(output) = &self.kind else {
            return Self::borrowed(self);
        };
        let inner = output.get().viewed();
        Self {
            nullable: inner.nullable || self.nullable,
            ..inner
        }
    }

    pub(super) fn borrowed(view: &'a View<'a>) -> Self {
        Self {
            nullable: view.nullable,
            kind: Kind::Borrowed(view),
        }
    }

    /// The object it is, if it is one that is kept elsewhere. An error if it is
    /// one.
    pub(crate) fn into_object(self) -> Result<Option<ObjectRef<'a>>, Error> {
        match self.kind {
            Kind::Object(object) => Ok(Some(object)),
            Kind::Error(err) => Err(*err),
            _ => Ok(None),
        }
    }

    /// The items of the list it is, however it is kept.
    pub(super) fn as_items(&self) -> Option<Items<'_>> {
        match &self.kind {
            Kind::List(list, len) => Some(Items::List(*list, *len)),
            Kind::Slice(items) => Some(Items::Slice(*items)),
            Kind::Items(items) => Some(Items::Views(items)),
            Kind::Borrowed(view) => view.as_items(),
            _ => None,
        }
    }

    /// The object it is, however it is kept.
    pub(crate) fn as_object(&self) -> Option<ObjectRef<'_>> {
        match &self.kind {
            Kind::Object(object) => Some(*object),
            Kind::OwnedObject(object) => Some(ObjectRef::Rust(RustObject::Dyn(&**object))),
            Kind::Borrowed(view) => view.as_object(),
            _ => None,
        }
    }
}

/// See [`View::into_kept`].
#[cfg(feature = "dynamic-schema")]
pub(crate) enum ToKeep<'a> {
    /// All there is to it is in the view.
    Nothing(View<'a>),
    /// It is a string.
    Text {
        nullable: bool,
    },
    All,
}

/// Whether an `Int` can be the number.
#[inline]
pub(super) const fn signed_fits(value: i64) -> bool {
    value == value as i32 as i64
}

/// Whether an `Int` can be the number.
#[inline]
pub(super) const fn unsigned_fits(value: u64) -> bool {
    value <= i32::MAX as u64
}

/// What a resolver returned.
#[doc(hidden)]
pub struct Returned<'a>(pub(super) View<'a>);

impl<'a> Returned<'a> {
    pub(super) const fn owned(output: Pinned<dyn Viewed + 'a>) -> Self {
        Self(View::of(Kind::Owned(output)))
    }

    /// Something that is kept elsewhere, or is in the view itself.
    #[must_use]
    pub const fn view(view: View<'a>) -> Self {
        Self(view)
    }

    /// A value, see [`View::value`].
    #[must_use]
    pub fn value(value: Value) -> Self {
        Self::view(View::value(value))
    }

    /// The same for the scalar `name`. See [`View::renamed`].
    #[doc(hidden)]
    #[must_use]
    pub fn renamed(self, name: &str) -> Self {
        let Self(view) = self;
        let kind = match view.kind {
            Kind::WideInt(value) => Kind::Int(value),
            Kind::WideUInt(value) => Kind::UInt(value),
            Kind::Float(value) if !value.is_finite() => {
                Kind::Error(Box::new(not_finite(name, value)))
            }
            kind => kind,
        };
        Self::view(View { kind, ..view })
    }

    /// See [`View::nullable`].
    #[must_use]
    pub fn nullable(self) -> Self {
        Self(self.0.nullable())
    }

    /// The value itself, if nothing has to be asked of it and its JSON has at most about
    /// `most` bytes.
    pub(super) fn into_value(self, most: usize) -> Result<Value, Self> {
        let Self(View { kind, nullable }) = self;
        // One that is null and must not be that is an error.
        let may_be = |value: &Value| nullable || !matches!(value, Value::Null);
        Ok(match kind {
            Kind::Null => Value::Null,
            Kind::Bool(value) => Value::Boolean(value),
            Kind::Int(value) => Value::from(value),
            Kind::UInt(value) => Value::from(value),
            Kind::WideInt(value) if signed_fits(value) => Value::from(value),
            Kind::WideUInt(value) if unsigned_fits(value) => Value::from(value),
            Kind::Float(value) if let Some(value) = Value::from_f64(value) => value,
            Kind::Str(value) => Value::from(value),
            Kind::Enum(name) => Value::Enum(Name::new(name)),
            Kind::Text(value) => Value::String(value),
            Kind::Number(value) => Value::Number(value),
            Kind::Value(value) if may_be(&value) => *value,
            Kind::Leaf(leaf)
                if let Some(Ok(value)) = within_room(most, || leaf.value())
                    && may_be(&value) =>
            {
                value
            }
            Kind::Short(scalar) if let Ok(value) = scalar.leaf().value() => value,
            kind => return Err(Self(View { kind, nullable })),
        })
    }

    /// What it is.
    pub(super) fn as_view(&self) -> View<'_> {
        self.0.opened()
    }
}

/// What a resolver returned, or why there is nothing.
pub(crate) type Outcome<'a> = Result<Returned<'a>, Error>;

/// A future whose result has a type of its own, and is given without it.
///
/// Every resolver's future is one, so that no other future has to be made
/// around it, with its own code. `Kind` tells the blanket implementations apart.
///
/// That it is `Send` is proven once for all resolvers of an object, and not here:
/// the compiler would go through all that is in the future again for every use of an
/// implementation.
pub(crate) trait Wait<'a, Kind> {
    fn poll_returned(self: Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> Poll<Outcome<'a>>;
}

/// Such a future. Who makes one knows that it is `Send`.
pub(crate) type Waiter<'a, Kind> = dyn Wait<'a, Kind> + Send + 'a;

/// It gives a value.
pub(super) enum Sure {}
/// It gives a value or an error.
pub(crate) enum Fallible {}

impl<'a, T, F> Wait<'a, Sure> for F
where
    T: OutputType + 'a,
    F: Future<Output = T>,
{
    fn poll_returned(self: Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> Poll<Outcome<'a>> {
        polled(self.poll(cx))
    }
}

impl<'a, T, E, F> Wait<'a, Fallible> for F
where
    T: OutputType + 'a,
    E: Into<Error>,
    F: Future<Output = Result<T, E>>,
{
    fn poll_returned(self: Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> Poll<Outcome<'a>> {
        try_polled(self.poll(cx))
    }
}

/// The future of a resolver, or of a guard.
pub(super) struct Waiting<'a>(Waits<'a>);

enum Waits<'a> {
    Sure(Pinned<Waiter<'a, Sure>>),
    Fallible(Pinned<Waiter<'a, Fallible>>),
    Guard(Pinned<dyn Future<Output = crate::Result<()>> + Send + 'a>),
}

/// The future of a resolver with what it holds of its arguments. It is asked as one that may
/// fail: few wait and have some, so there is nothing to look at for the others.
struct HoldsValues<'a> {
    /// Dropped before what it holds is given back.
    future: Waiting<'a>,
    held: HeldValues<'a>,
}

impl<'a> Waiting<'a> {
    /// Counts what was read for it, until it is dropped. It is of a resolver that was just
    /// called, or that has just been polled for the first time.
    #[cold]
    #[inline(never)]
    pub(super) fn holds(self, ctx: &'a Context<'a>) -> Self {
        let held = ctx.query_env.hold_values();
        if held.is_empty() {
            return self;
        }
        self.may_hold(held)
    }

    /// The same for one that may read more while it is polled.
    fn may_hold(self, held: HeldValues<'a>) -> Self {
        Self(Waits::Fallible(pin_waiter(HoldsValues {
            future: self,
            held,
        })))
    }
}

impl<'a> Wait<'a, Fallible> for HoldsValues<'a> {
    fn poll_returned(
        mut self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> Poll<Outcome<'a>> {
        let Self { future, held } = &mut *self;
        held.during(|| Pin::new(future).poll(cx))
    }
}

impl<'a> Future for Waiting<'a> {
    type Output = Outcome<'a>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> Poll<Outcome<'a>> {
        match &mut self.0 {
            Waits::Sure(future) => future.as_mut().poll_returned(cx),
            Waits::Fallible(future) => future.as_mut().poll_returned(cx),
            Waits::Guard(future) => future
                .as_mut()
                .poll(cx)
                .map_ok(|()| Returned::view(View::null())),
        }
    }
}

/// What became of calling a resolver. The code the macros generate makes these.
#[doc(hidden)]
pub struct Call<'a>(Called<'a>);

enum Called<'a> {
    Now(Result<Returned<'a>, Error>),
    Later(Waiting<'a>),
    /// It was not called, as something was wrong with an argument.
    Failed(Box<ServerError>),
}

impl<'a> Call<'a> {
    /// Asks a guard. What this is when the guard agrees does not matter.
    pub fn guard(guard: impl Guard + Send + Sync + 'a, ctx: &'a Context<'a>) -> Self {
        Self::check(async move { guard.check(ctx).await })
    }

    /// Asks a guard that uses arguments, which has to be in the future then.
    pub fn check(guard: impl Future<Output = crate::Result<()>> + Send + 'a) -> Self {
        Self(Called::Later(Waiting(Waits::Guard(pin(guard)))))
    }

    #[inline]
    pub(super) fn waits_sure(future: Pinned<Waiter<'a, Sure>>) -> Self {
        Self(Called::Later(Waiting(Waits::Sure(future))))
    }

    #[inline]
    pub(crate) fn waits_fallible(future: Pinned<Waiter<'a, Fallible>>) -> Self {
        Self(Called::Later(Waiting(Waits::Fallible(future))))
    }

    /// Calls a resolver that takes arguments. What it has read is given back when it is done.
    pub(super) fn holding(ctx: &'a Context<'a>, call: impl FnOnce() -> Self) -> Self {
        ctx.query_env.begin_values();
        match call().0 {
            Called::Later(future) => Self(Called::Later(future.holds(ctx))),
            called => Self(called),
        }
    }

    /// The same for its guard, which may read some of them, and does so when it is polled.
    pub(super) fn guard_holding(ctx: &'a Context<'a>, call: impl FnOnce() -> Self) -> Self {
        ctx.query_env.begin_values();
        match call().0 {
            Called::Later(future) => {
                let held = ctx.query_env.hold_values();
                Self(Called::Later(future.may_hold(held)))
            }
            called => Self(called),
        }
    }

    /// What is to be in the response is there.
    #[cfg(feature = "dynamic-schema")]
    pub(crate) const fn returned_now(outcome: Outcome<'a>) -> Self {
        Self(Called::Now(outcome))
    }

    /// Waits for a guard, and tells whether it agrees.
    pub(crate) async fn agrees(self) -> crate::Result<()> {
        match self.0 {
            Called::Now(result) => result.map(drop),
            Called::Later(future) => future.await.map(drop),
            // A guard reads no argument here, so nothing was wrong with one.
            Called::Failed(err) => Err(Error::new(err.message)),
        }
    }

    /// An argument could not be read.
    #[must_use]
    pub fn fail(err: ServerError) -> Self {
        Self::stop(Box::new(err))
    }

    /// The same for what [`args`](super::args) and [`arg_or`] give.
    #[must_use]
    pub const fn stop(err: Box<ServerError>) -> Self {
        Self(Called::Failed(err))
    }

    /// There is a guard and it is not here, so nothing gets past it.
    #[must_use]
    pub fn refuse(ctx: &Context<'_>) -> Self {
        Self::fail(ServerError::coded(
            ErrorCode::InternalServerError,
            "Forbidden",
            Some(ctx.item.pos),
        ))
    }

    /// There is no such resolver.
    #[must_use]
    pub fn none() -> Self {
        Self(Called::Now(Ok(Returned::view(View::null()))))
    }

    /// What the resolver returned, if it is there.
    pub(super) const fn view(&self) -> Option<&View<'a>> {
        match self.returned() {
            Some(Returned(view)) => Some(view),
            None => None,
        }
    }

    /// The same, with what tells how it is written.
    #[inline]
    pub(super) const fn returned(&self) -> Option<&Returned<'a>> {
        match &self.0 {
            Called::Now(Ok(returned)) => Some(returned),
            _ => None,
        }
    }

    /// The future of the resolver, if there is one.
    #[inline]
    pub(super) fn waiting(&mut self) -> Option<&mut Waiting<'a>> {
        match &mut self.0 {
            Called::Later(future) => Some(future),
            _ => None,
        }
    }

    /// The same, taken out of it.
    #[inline]
    pub(super) fn into_waiting(self) -> Option<Waiting<'a>> {
        match self.0 {
            Called::Later(future) => Some(future),
            _ => None,
        }
    }

    /// Drops it once what it gave is written. What the compiler makes for that is code for
    /// everything that may be in it, which it calls or repeats as it likes. Nearly always
    /// there is nothing to drop, or the object that the resolver made.
    #[inline(always)]
    pub(super) fn done(self) {
        #[cold]
        #[inline(never)]
        fn drop_other(_: Called<'_>) {}

        match self.0 {
            Called::Now(Ok(Returned(view))) if !view.kind.owns() => std::mem::forget(view),
            // Not with the others, which are moved for the call and told apart once more.
            Called::Now(Ok(Returned(View {
                kind: Kind::Owned(output),
                ..
            }))) => drop(output),
            other => drop_other(other),
        }
    }

    /// What there is to wait for.
    pub(super) fn start(self, ctx: &Context<'_>) -> ServerResult<Started<'a>> {
        match self.0 {
            Called::Now(result) => Ok(Started::Returned(result)),
            Called::Later(future) => Ok(Started::Waits(future)),
            Called::Failed(err) => Err(ctx.complete_error_path(*err)),
        }
    }

    /// Waits for the resolver.
    pub(crate) async fn wait(self, ctx: &Context<'_>) -> ServerResult<Returned<'a>> {
        let result = match self.start(ctx)? {
            Started::Returned(result) => result,
            Started::Waits(future) => future.await,
        };
        result.map_err(|err| resolver_error(ctx, err))
    }
}

/// A resolver that was called.
pub(super) enum Started<'a> {
    Returned(Result<Returned<'a>, Error>),
    Waits(Waiting<'a>),
}

#[cold]
pub(super) fn resolver_error(ctx: &Context<'_>, err: Error) -> ServerError {
    ctx.set_error_path(err.into_server_error(ctx.item.pos))
}

// These are not functions of `Call`: when one is called through a type, the
// compiler goes over what it demands of the future a second time.

/// The resolver returned a value.
#[doc(hidden)]
pub fn now<'a, T: OutputType + 'a>(value: T) -> Call<'a> {
    Call(Called::Now(Ok(value.into_returned())))
}

/// The resolver returned a value or an error.
#[doc(hidden)]
pub fn try_now<'a, T: OutputType + 'a, E: ResolverError>(result: Result<T, E>) -> Call<'a> {
    Call(Called::Now(match result {
        Ok(value) => Ok(value.into_returned()),
        Err(err) => Err(err.into()),
    }))
}

/// `View::object`, for the code the macros generate.
#[doc(hidden)]
pub fn object<'a>(value: &'a dyn ContainerType) -> View<'a> {
    View::object(value)
}

/// An argument that has a default. `None` if the query leaves it out.
#[doc(hidden)]
#[expect(
    clippy::question_mark,
    reason = "`?` is one more function for each type"
)]
pub fn arg_or<T: InputType>(ctx: &Context<'_>, name: &str) -> Result<Option<T>, Box<ServerError>> {
    let values = ctx.values();
    let mut argument = Argument::new(ctx.item.pos);
    let mut value = match ctx.argument(&values, name, &mut argument) {
        Ok(value) => value,
        Err(err) => return Err(err),
    };
    // The default takes as much room as a value that is given.
    if let Some(err) = value.spend_room(size_of::<T>(), 1) {
        return Err(argument.refused(err));
    }
    if argument.is_absent() {
        return Ok(None);
    }
    match T::read_value(&mut value) {
        Ok(value) => Ok(Some(value)),
        Err(err) => Err(argument.refused(err)),
    }
}

/// The arguments of a field as the fields of one input object, which is an argument with
/// `flatten`. After [`begin_args`](super::layout::begin_args).
#[doc(hidden)]
pub fn flat_arg<T: InputObjectType>(ctx: &Context<'_>) -> Result<T, Box<ServerError>> {
    let (values, arguments) = (ctx.values(), ctx.flat_arguments());
    let mut rules = Argument::default();
    rules.enter(ctx.input_rules());
    // Each argument counts when it is found.
    let from = Source::Arguments(&arguments);
    let mut value = Supplied::new(from, &values, Charged::ELSEWHERE);
    let read = match value.spend_argument(size_of::<T>()) {
        None => T::read_value(&mut value),
        Some(err) => Err(err),
    };
    drop(value);
    match read {
        Ok(value) => match arguments.into_error() {
            None => Ok(value),
            Some(err) => Err(err),
        },
        Err(err) => Err(arguments.refused(err, ctx.item.pos)),
    }
}

// One function each for a type, and no more: every function of a type that these call
// is there once for each type too.

fn polled<'a, T: OutputType + 'a>(value: Poll<T>) -> Poll<Outcome<'a>> {
    match value {
        Poll::Ready(value) => gave(value.into_returned()),
        Poll::Pending => Poll::Pending,
    }
}

fn try_polled<'a, T: OutputType + 'a, E: Into<Error>>(
    result: Poll<Result<T, E>>,
) -> Poll<Outcome<'a>> {
    match result {
        Poll::Ready(Ok(value)) => gave(value.into_returned()),
        Poll::Ready(Err(err)) => failed(err),
        Poll::Pending => Poll::Pending,
    }
}

/// There once, whatever the type was.
#[inline]
fn gave(value: Returned<'_>) -> Poll<Outcome<'_>> {
    Poll::Ready(Ok(value))
}

/// There once for a type of error.
#[inline]
fn failed<'a, E: Into<Error>>(err: E) -> Poll<Outcome<'a>> {
    Poll::Ready(Err(err.into()))
}
