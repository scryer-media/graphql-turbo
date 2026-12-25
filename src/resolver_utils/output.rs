//! What resolvers return, without its type.
//!
//! A type says what a value of it is with [`Output::view`]: a scalar, a list,
//! an object. Everything else works on that, so it is compiled here once and
//! not again for every type of a schema.

use std::{future::Future, pin::Pin, task::Poll};

use crate::{
    Context, Error, Guard, InputType, JsonWriter, Name, OutputType, ScalarType, ServerError,
    ServerResult, Value, resolver_utils::ContainerType,
};

/// A value that can go into a response. The derive macros implement it.
pub trait Output: Send + Sync {
    /// What the value is.
    fn view(&self) -> View<'_>;

    /// The value, to be kept until it is in the response.
    #[doc(hidden)]
    fn into_returned<'a>(self) -> Returned<'a>
    where
        Self: Sized + 'a,
    {
        Returned(Kept::Boxed {
            output: Box::new(self),
            nullable: false,
        })
    }
}

/// What a value is, and what is in it.
pub struct View<'a> {
    pub(super) kind: Kind<'a>,
    /// Whether an error in it turns it into `null`.
    pub(super) nullable: bool,
}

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
    Value(Value),
    Leaf(&'a dyn Leaf),
    Object(&'a dyn ContainerType),
    OwnedObject(Box<dyn ContainerType + 'a>),
    List(&'a dyn List),
    Items(Vec<View<'a>>),
    /// Something that was made for this view.
    Owned(Box<dyn Output + 'a>),
    /// Another view, kept elsewhere.
    Borrowed(&'a View<'a>),
    Error(Box<Error>),
}

/// A scalar that knows its JSON.
#[doc(hidden)]
pub trait Leaf: Send + Sync {
    fn write(&self, out: &mut JsonWriter);
    fn value(&self) -> Value;
}

impl<T: ScalarType + Sync> Leaf for T {
    fn write(&self, out: &mut JsonWriter) {
        self.write_json(out);
    }

    fn value(&self) -> Value {
        self.to_value()
    }
}

/// A list whose items can be asked for in any order.
#[doc(hidden)]
pub trait List: Send + Sync {
    fn len(&self) -> usize;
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

    /// The same view for a scalar of another name than that of the type it is
    /// made of. The bounds of `Int` are not its own.
    #[doc(hidden)]
    #[must_use]
    pub fn renamed(self) -> Self {
        let kind = match self.kind {
            Kind::WideInt(value) => Kind::Int(value),
            Kind::WideUInt(value) => Kind::UInt(value),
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

    /// Any value there is a [`Value`] for.
    #[must_use]
    pub const fn value(value: Value) -> Self {
        Self::of(Kind::Value(value))
    }

    /// A scalar.
    #[must_use]
    pub fn scalar(value: &'a dyn Leaf) -> Self {
        Self::of(Kind::Leaf(value))
    }

    /// An object.
    #[must_use]
    pub fn object(value: &'a dyn ContainerType) -> Self {
        Self::of(Kind::Object(value))
    }

    /// An object behind a reference to a trait object, which cannot be turned
    /// into another one without this.
    #[doc(hidden)]
    #[must_use]
    pub fn object_ref<T: ContainerType + ?Sized>(value: &'a T) -> Self {
        Self::of(Kind::OwnedObject(Box::new(value)))
    }

    /// A list.
    #[doc(hidden)]
    #[must_use]
    pub fn list(value: &'a dyn List) -> Self {
        Self::of(Kind::List(value))
    }

    /// A list of what other views show.
    pub fn items(items: impl Iterator<Item = View<'a>>) -> Self {
        Self::of(Kind::Items(items.collect()))
    }

    /// What `value` is, which is made for this view and gone with it.
    pub fn made<T: OutputType + 'a>(value: T) -> Self {
        let Returned(kept) = value.into_returned();
        match kept {
            Kept::View(view) => view,
            Kept::Boxed { output, nullable } => Self {
                kind: Kind::Owned(output),
                nullable,
            },
        }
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

    pub(super) fn borrowed(view: &'a View<'a>) -> Self {
        Self {
            nullable: view.nullable,
            kind: Kind::Borrowed(view),
        }
    }

    /// The object it is, if it is one that is kept elsewhere. An error if it is
    /// one.
    pub(crate) fn into_object(self) -> Result<Option<&'a dyn ContainerType>, Error> {
        match self.kind {
            Kind::Object(object) => Ok(Some(object)),
            Kind::Error(err) => Err(*err),
            _ => Ok(None),
        }
    }

    /// The object it is, however it is kept.
    pub(crate) fn as_object(&self) -> Option<&dyn ContainerType> {
        match &self.kind {
            Kind::Object(object) => Some(*object),
            Kind::OwnedObject(object) => Some(&**object),
            Kind::Borrowed(view) => view.as_object(),
            _ => None,
        }
    }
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
pub struct Returned<'a>(pub(super) Kept<'a>);

pub(super) enum Kept<'a> {
    /// It shows something that is kept elsewhere, or has it inside.
    View(View<'a>),
    Boxed {
        output: Box<dyn Output + 'a>,
        nullable: bool,
    },
}

impl<'a> Returned<'a> {
    /// Something that is kept elsewhere, or is in the view itself.
    #[must_use]
    pub const fn view(view: View<'a>) -> Self {
        Self(Kept::View(view))
    }

    /// A value.
    #[must_use]
    pub const fn value(value: Value) -> Self {
        Self::view(View::value(value))
    }

    /// See [`View::renamed`].
    #[doc(hidden)]
    #[must_use]
    pub fn renamed(self) -> Self {
        Self(match self.0 {
            Kept::View(view) => Kept::View(view.renamed()),
            kept => kept,
        })
    }

    /// See [`View::nullable`].
    #[must_use]
    pub fn nullable(self) -> Self {
        Self(match self.0 {
            Kept::View(view) => Kept::View(view.nullable()),
            Kept::Boxed { output, .. } => Kept::Boxed {
                output,
                nullable: true,
            },
        })
    }

    /// The value itself, if nothing has to be asked of it.
    pub(super) fn into_value(self) -> Result<Value, Self> {
        let Self(Kept::View(View { kind, nullable })) = self else {
            return Err(self);
        };
        Ok(match kind {
            Kind::Null => Value::Null,
            Kind::Bool(value) => Value::Boolean(value),
            Kind::Int(value) => Value::from(value),
            Kind::UInt(value) => Value::from(value),
            Kind::WideInt(value) if signed_fits(value) => Value::from(value),
            Kind::WideUInt(value) if unsigned_fits(value) => Value::from(value),
            Kind::Float(value) if value.is_finite() => Value::from(value),
            Kind::Str(value) => Value::from(value),
            Kind::Enum(name) => Value::Enum(Name::new(name)),
            Kind::Value(value) => value,
            Kind::Leaf(leaf) => leaf.value(),
            kind => return Err(Self(Kept::View(View { kind, nullable }))),
        })
    }

    /// What it is.
    pub(super) fn as_view(&self) -> View<'_> {
        match &self.0 {
            Kept::View(view) => View::borrowed(view),
            Kept::Boxed { output, nullable } => {
                let view = output.view();
                View {
                    nullable: *nullable || view.nullable,
                    ..view
                }
            }
        }
    }
}

pub(super) type BoxReturned<'a> =
    Pin<Box<dyn Future<Output = Result<Returned<'a>, Error>> + Send + 'a>>;

/// What became of calling a resolver. The code the macros generate makes these.
#[doc(hidden)]
pub struct Call<'a>(Called<'a>);

enum Called<'a> {
    Now(Result<Returned<'a>, Error>),
    Later(BoxReturned<'a>),
    /// It was not called, as something was wrong with an argument.
    Failed(Box<ServerError>),
}

impl<'a> Call<'a> {
    /// Asks a guard. What this is when the guard agrees does not matter.
    pub fn guard(guard: impl Guard + Send + Sync + 'a, ctx: &'a Context<'a>) -> Self {
        Self(Called::Later(Box::pin(async move {
            guard.check(ctx).await?;
            Ok(Returned::view(View::null()))
        })))
    }

    /// Asks a guard that uses arguments, which has to be in the future then.
    pub fn check(guard: impl Future<Output = crate::Result<()>> + Send + 'a) -> Self {
        Self(Called::Later(Box::pin(async move {
            guard.await?;
            Ok(Returned::view(View::null()))
        })))
    }

    /// An argument could not be read.
    #[must_use]
    pub fn fail(err: ServerError) -> Self {
        Self(Called::Failed(Box::new(err)))
    }

    /// There is a guard and it is not here, so nothing gets past it.
    #[must_use]
    pub fn refuse(ctx: &Context<'_>) -> Self {
        Self::fail(ServerError::new("Forbidden", Some(ctx.item.pos)))
    }

    /// There is no such resolver.
    #[must_use]
    pub fn none() -> Self {
        Self(Called::Now(Ok(Returned::view(View::null()))))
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
    pub(super) async fn wait(self, ctx: &Context<'_>) -> ServerResult<Returned<'a>> {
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
    Waits(BoxReturned<'a>),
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
    Call(Called::Now(returned(value)))
}

/// The resolver returned a value or an error.
#[doc(hidden)]
pub fn try_now<'a, T: OutputType + 'a, E: Into<Error>>(result: Result<T, E>) -> Call<'a> {
    Call(Called::Now(try_returned(result)))
}

/// The resolver returned a future.
#[doc(hidden)]
pub fn later<'a, T, F>(future: F) -> Call<'a>
where
    T: OutputType + 'a,
    F: Future<Output = T> + Send + 'a,
{
    Call(Called::Later(Box::pin(Later {
        future,
        returned: polled,
    })))
}

/// The resolver returned a future that may fail.
#[doc(hidden)]
pub fn try_later<'a, T, E, F>(future: F) -> Call<'a>
where
    T: OutputType + 'a,
    E: Into<Error>,
    F: Future<Output = Result<T, E>> + Send + 'a,
{
    Call(Called::Later(Box::pin(Later {
        future,
        returned: try_polled,
    })))
}

/// [`View::object`], for the code the macros generate.
#[doc(hidden)]
pub fn object<'a>(value: &'a dyn ContainerType) -> View<'a> {
    View::object(value)
}

/// An argument of a field.
#[doc(hidden)]
pub fn arg<T: InputType>(ctx: &Context<'_>, name: &str) -> ServerResult<T> {
    ctx.arg(name)
}

/// An argument that has a default. `None` if the query leaves it out.
#[doc(hidden)]
pub fn arg_or<T: InputType>(ctx: &Context<'_>, name: &str) -> ServerResult<Option<T>> {
    ctx.arg_or(name)
}

pin_project_lite::pin_project! {
    /// A resolver's future, which gives what it returns without its type.
    struct Later<'a, F: Future> {
        #[pin]
        future: F,
        // One per type that is returned. It takes what the future's poll gives
        // as it is, so that there is next to no code per resolver.
        returned: fn(Poll<F::Output>) -> Poll<Result<Returned<'a>, Error>>,
    }
}

impl<'a, F: Future> Future for Later<'a, F> {
    type Output = Result<Returned<'a>, Error>;

    fn poll(self: Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> Poll<Self::Output> {
        let this = self.project();
        (this.returned)(this.future.poll(cx))
    }
}

fn returned<'a, T: OutputType + 'a>(value: T) -> Result<Returned<'a>, Error> {
    Ok(value.into_returned())
}

fn polled<'a, T: OutputType + 'a>(value: Poll<T>) -> Poll<Result<Returned<'a>, Error>> {
    // `map` is one more function for each type.
    match value {
        Poll::Ready(value) => Poll::Ready(returned(value)),
        Poll::Pending => Poll::Pending,
    }
}

fn try_polled<'a, T: OutputType + 'a, E: Into<Error>>(
    result: Poll<Result<T, E>>,
) -> Poll<Result<Returned<'a>, Error>> {
    match result {
        Poll::Ready(result) => Poll::Ready(try_returned(result)),
        Poll::Pending => Poll::Pending,
    }
}

fn try_returned<'a, T: OutputType + 'a, E: Into<Error>>(
    result: Result<T, E>,
) -> Result<Returned<'a>, Error> {
    match result {
        Ok(value) => Ok(value.into_returned()),
        Err(err) => Err(err.into()),
    }
}
