// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What stands for `resolver_utils` without the feature `resolvers`: the same names
//! for the code that the macros and the programs have, and nothing behind them. A
//! [`View`] does not know what it shows, as nobody asks.

use std::{any::Any, borrow::Cow, future::Future, marker::PhantomData};

use crate::{
    Context, Error, Guard, InputObjectType, InputType, JsonWriter, Name, OutputType, ServerError,
    ServerResult, Value, base::ResolverError, hash::IndexMap, types::ShortScalar,
};

#[path = "../resolver_utils/enum.rs"]
mod r#enum;
#[path = "../resolver_utils/field_return.rs"]
mod field_return;
#[path = "../resolver_utils/input.rs"]
mod input;
#[path = "../resolver_utils/layout/mod.rs"]
#[allow(unsafe_code)]
pub(crate) mod layout;
#[path = "../resolver_utils/scalar.rs"]
mod scalar;
#[path = "../resolver_utils/supplied.rs"]
#[allow(dead_code)]
mod supplied;

pub(crate) use r#enum::enum_name_value;
pub use r#enum::{EnumType, enum_value, parse_enum};
pub(crate) use layout::{HeldObject, Shown};
pub(crate) use macros::*;
pub use scalar::ScalarType;
pub(crate) use scalar::not_finite;
pub(crate) use supplied::Source;

/// What the macros name of this module, for [`__private`](crate::__private).
pub(crate) mod macros {
    pub use futures_core::Stream;

    pub use super::{
        BorrowedText, Call, ContainerType, List, ObjectName, ObjectRef, ObjectTable, Output,
        Returned, Subscribed, View, arg, arg_or, batch_objects, entity_param,
        r#enum::{EnumTable, EnumType, enum_name, enum_ref, enum_value},
        field_return::returns,
        first_text, first_text_opt, first_text_opt_or, first_text_or, flat_arg, has_keys,
        input::{InputFieldValue, input_field, input_object, input_object_value, table_value},
        later,
        layout::{HeldColumns, ReadColumns, Reads, Shows, from_read, rejected},
        now, object,
        scalar::{ScalarType, no_json},
        supplied::{Supplied, read_scalar},
        text, text_opt, text_opt_or, text_or, try_later, try_now,
    };
    pub use crate::{
        error::InputErrorParts,
        parser::__private::plan::Asked,
        schema_only::{pending, schema_only, schema_only_error, schema_only_input},
        subscription::SubscriptionTable,
    };

    /// What the macros need of `std`, whose name may be that of another crate where they
    /// are used.
    pub mod mem {
        pub use std::{
            concat,
            mem::{MaybeUninit, align_of},
            module_path,
            option::Option,
            stringify,
        };
    }
}

/// A value that can go into a response. The derive macros implement it.
pub trait Output: Send + Sync {
    /// How the library gets to the view without code for this type.
    #[doc(hidden)]
    const HELD: Shows<Self> = Shows::UNKNOWN;

    /// What the value is.
    fn view(&self) -> View<'_> {
        View::null()
    }

    #[doc(hidden)]
    fn into_returned<'a>(self) -> Returned<'a>
    where
        Self: Sized + 'a,
    {
        Returned::view(View::null())
    }

    #[doc(hidden)]
    fn is_error(&self) -> bool
    where
        Self: Sized,
    {
        false
    }
}

/// What a value is.
pub struct View<'a> {
    of: PhantomData<&'a ()>,
}

pub(crate) mod output {
    /// An [`Output`](super::Output) of any type, whose view nobody asks for.
    pub(crate) trait Viewed: Send + Sync {}

    impl<T: super::Output> Viewed for T {}
}

/// What a resolver returned.
#[doc(hidden)]
pub struct Returned<'a>(PhantomData<&'a ()>);

/// What became of calling a resolver.
#[doc(hidden)]
pub struct Call<'a>(PhantomData<&'a ()>);

/// What became of subscribing to a field.
#[doc(hidden)]
#[must_use]
pub struct Subscribed<'a>(PhantomData<&'a ()>);

#[allow(missing_docs)]
impl<'a> View<'a> {
    #[must_use]
    pub const fn null() -> Self {
        Self { of: PhantomData }
    }

    #[must_use]
    pub const fn bool(_value: bool) -> Self {
        Self::null()
    }

    #[must_use]
    pub const fn int(_value: i32) -> Self {
        Self::null()
    }

    #[must_use]
    pub const fn wide_int(_value: i64) -> Self {
        Self::null()
    }

    #[must_use]
    pub const fn wide_uint(_value: u64) -> Self {
        Self::null()
    }

    #[must_use]
    pub const fn long(_value: i64) -> Self {
        Self::null()
    }

    #[must_use]
    pub const fn ulong(_value: u64) -> Self {
        Self::null()
    }

    #[doc(hidden)]
    #[must_use]
    pub const fn renamed<T: ?Sized>(self, _outer: &'a T) -> Self {
        self
    }

    #[must_use]
    pub const fn float(_value: f64) -> Self {
        Self::null()
    }

    #[must_use]
    pub const fn string(_value: &'a str) -> Self {
        Self::null()
    }

    #[must_use]
    pub const fn plain(_value: HeldObject<'a>) -> Self {
        Self::null()
    }

    #[must_use]
    pub const fn slice<T: Output>(_items: &'a [T]) -> Self {
        Self::null()
    }

    #[must_use]
    pub const fn enumeration(_name: &'static str) -> Self {
        Self::null()
    }

    #[must_use]
    pub fn value(_value: Value) -> Self {
        Self::null()
    }

    #[doc(hidden)]
    #[must_use]
    pub const fn scalar<T: ?Sized>(_value: &'a T) -> Self {
        Self::null()
    }

    pub(crate) const fn short(_value: ShortScalar) -> Self {
        Self::null()
    }

    #[doc(hidden)]
    #[must_use]
    pub const fn object<T: ?Sized>(_value: &'a T) -> Self {
        Self::null()
    }

    #[doc(hidden)]
    #[must_use]
    pub const fn object_ref<T: ?Sized>(_value: &'a T) -> Self {
        Self::null()
    }

    #[doc(hidden)]
    #[must_use]
    pub const fn list<T: ?Sized>(_value: &'a T, _len: usize) -> Self {
        Self::null()
    }

    pub fn items(_items: impl Iterator<Item = View<'a>>) -> Self {
        Self::null()
    }

    pub fn made<T: OutputType + 'a>(_value: T) -> Self {
        Self::null()
    }

    pub fn error(_err: impl Into<Error>) -> Self {
        Self::null()
    }

    #[must_use]
    pub const fn nullable(self) -> Self {
        self
    }
}

#[allow(missing_docs)]
impl<'a> Returned<'a> {
    #[must_use]
    pub const fn view(_view: View<'a>) -> Self {
        Self(PhantomData)
    }

    #[must_use]
    pub fn value(_value: Value) -> Self {
        Self(PhantomData)
    }

    #[doc(hidden)]
    #[must_use]
    pub const fn renamed(self, _name: &str) -> Self {
        self
    }

    #[must_use]
    pub const fn nullable(self) -> Self {
        self
    }
}

impl<'a> Call<'a> {
    #[must_use]
    pub const fn none() -> Self {
        Self(PhantomData)
    }

    pub fn guard(_guard: impl Guard + Send + Sync + 'a, _ctx: &'a Context<'a>) -> Self {
        Self::none()
    }

    pub fn check(_guard: impl Future<Output = crate::Result<()>> + Send + 'a) -> Self {
        Self::none()
    }

    #[must_use]
    pub fn fail(_err: ServerError) -> Self {
        Self::none()
    }

    #[must_use]
    pub fn stop(_err: Box<ServerError>) -> Self {
        Self::none()
    }

    #[must_use]
    pub const fn refuse(_ctx: &Context<'_>) -> Self {
        Self::none()
    }
}

impl Subscribed<'_> {
    pub const fn none() -> Self {
        Self(PhantomData)
    }

    pub fn fail(_err: ServerError) -> Self {
        Self::none()
    }

    pub fn stop(_err: Box<ServerError>) -> Self {
        Self::none()
    }
}

/// A scalar that knows its JSON.
#[doc(hidden)]
pub trait Leaf: Send + Sync {
    fn write(&self, out: &mut JsonWriter) -> bool;
    fn value(&self) -> Result<Value, Error>;
}

/// A list whose items can be asked for in any order.
#[doc(hidden)]
pub trait List: Send + Sync {
    fn at(&self, index: usize) -> View<'_>;
}

#[doc(hidden)]
pub fn now<'a, T: OutputType + 'a>(_value: T) -> Call<'a> {
    Call::none()
}

#[doc(hidden)]
pub fn try_now<'a, T: OutputType + 'a, E: ResolverError>(_result: Result<T, E>) -> Call<'a> {
    Call::none()
}

#[doc(hidden)]
pub fn later<'a, F>(_future: F) -> Call<'a>
where
    F: Future + Send + 'a,
    F::Output: OutputType + 'a,
{
    Call::none()
}

#[doc(hidden)]
pub fn try_later<'a, T, E, F>(_future: F) -> Call<'a>
where
    T: OutputType + 'a,
    E: ResolverError + 'a,
    F: Future<Output = Result<T, E>> + Send + 'a,
{
    Call::none()
}

#[doc(hidden)]
pub const fn object<T: ?Sized>(_value: &T) -> View<'_> {
    View::null()
}

#[doc(hidden)]
pub fn arg<T: InputType>(ctx: &Context<'_>, _name: &str) -> Result<T, Box<ServerError>> {
    ctx.never()
}

#[doc(hidden)]
pub fn arg_or<T: InputType>(ctx: &Context<'_>, _name: &str) -> Result<Option<T>, Box<ServerError>> {
    ctx.never()
}

#[doc(hidden)]
pub fn flat_arg<T: InputObjectType>(ctx: &Context<'_>) -> Result<T, Box<ServerError>> {
    ctx.never()
}

macro_rules! readers {
    ($text:ident, $text_or:ident, $text_opt:ident, $text_opt_or:ident) => {
        #[doc(hidden)]
        pub fn $text<'a>(ctx: &Context<'a>, _name: &str) -> Result<&'a str, Box<ServerError>> {
            ctx.never()
        }

        #[doc(hidden)]
        pub fn $text_or<'a>(
            ctx: &Context<'a>,
            _name: &str,
        ) -> Result<Option<&'a str>, Box<ServerError>> {
            ctx.never()
        }

        #[doc(hidden)]
        pub fn $text_opt<'a>(
            ctx: &Context<'a>,
            _name: &str,
        ) -> Result<Option<&'a str>, Box<ServerError>> {
            ctx.never()
        }

        #[doc(hidden)]
        #[allow(clippy::option_option)]
        pub fn $text_opt_or<'a>(
            ctx: &Context<'a>,
            _name: &str,
        ) -> Result<Option<Option<&'a str>>, Box<ServerError>> {
            ctx.never()
        }
    };
}

readers!(first_text, first_text_or, first_text_opt, first_text_opt_or);
readers!(text, text_or, text_opt, text_opt_or);

/// What the validators of such an argument look at.
#[doc(hidden)]
pub trait BorrowedText {
    fn text(&self) -> Option<&str>;
}

impl BorrowedText for &str {
    fn text(&self) -> Option<&str> {
        Some(self)
    }
}

impl BorrowedText for Cow<'_, str> {
    fn text(&self) -> Option<&str> {
        Some(self)
    }
}

impl<T: BorrowedText> BorrowedText for Option<T> {
    fn text(&self) -> Option<&str> {
        self.as_ref().and_then(T::text)
    }
}

#[doc(hidden)]
#[must_use]
pub fn has_keys(params: &IndexMap<Name, Value>, names: &[&str]) -> bool {
    names.iter().all(|name| params.contains_key(*name))
}

#[doc(hidden)]
pub fn entity_param<T: InputType>(
    _params: &IndexMap<Name, Value>,
    _name: &str,
    ctx: &Context<'_>,
) -> ServerResult<T> {
    ctx.never()
}

#[doc(hidden)]
pub fn batch_objects<'a, T: 'static>(object: &'a T, _objects: &'a [ObjectRef<'a>]) -> Vec<&'a T> {
    vec![object]
}

/// A GraphQL object, without its type.
#[doc(hidden)]
pub trait ContainerType: Send + Sync {
    #[doc(hidden)]
    fn table(&self) -> &'static ObjectTable {
        const EMPTY: &ObjectTable = &ObjectTable::EMPTY;
        EMPTY
    }

    #[doc(hidden)]
    fn held(&self, _slot: u16) -> View<'_> {
        View::null()
    }

    #[doc(hidden)]
    fn call<'a>(&'a self, _slot: u16, _ctx: &'a Context<'a>) -> Call<'a> {
        Call::none()
    }

    #[doc(hidden)]
    fn guard<'a>(&'a self, _slot: u16, _ctx: &'a Context<'a>) -> Call<'a> {
        Call::none()
    }

    #[doc(hidden)]
    fn batch<'a>(
        &'a self,
        _slot: u16,
        _objects: &'a [ObjectRef<'a>],
        _ctx: &'a Context<'a>,
    ) -> Call<'a> {
        Call::none()
    }

    #[doc(hidden)]
    fn as_any(&self) -> Option<&dyn Any> {
        None
    }

    #[doc(hidden)]
    fn part(&self, _number: u16) -> View<'_> {
        View::null()
    }

    #[doc(hidden)]
    fn flattened<'a>(&'a self, _number: u16, _ctx: &'a Context<'a>) -> Call<'a> {
        Call::none()
    }

    #[doc(hidden)]
    fn find_entity<'a>(
        &'a self,
        _ctx: &'a Context<'a>,
        _typename: &str,
        _params: &'a IndexMap<Name, Value>,
    ) -> Option<(Call<'a>, bool)> {
        None
    }
}

impl<T: ContainerType + ?Sized> ContainerType for &T {
    fn table(&self) -> &'static ObjectTable {
        T::table(self)
    }
}

/// An object of any type.
#[doc(hidden)]
#[derive(Clone, Copy)]
pub enum ObjectRef<'a> {
    Plain(HeldObject<'a>),
    Dyn(&'a dyn ContainerType),
}

/// The fields of an object type, by how their values are had.
#[doc(hidden)]
#[derive(Clone, Copy)]
pub struct ObjectTable {
    pub name: ObjectName,
    pub serial: bool,
    pub held: &'static [&'static str],
    pub fields: HeldColumns,
    pub calls: &'static [&'static str],
    pub now: u16,
    pub batches: &'static [&'static str],
    pub object_guard: Asked,
    pub skips: &'static [u16],
    pub guards: &'static [u16],
    pub guards_once: &'static [u16],
    pub parts: u16,
    pub flattened: u16,
    pub complex: Option<&'static ObjectTable>,
}

/// The name of an object type.
#[doc(hidden)]
#[derive(Clone, Copy)]
pub enum ObjectName {
    Static(&'static str),
    Listed(&'static str),
    Code(fn() -> Cow<'static, str>),
}

impl ObjectName {
    fn get(self) -> Cow<'static, str> {
        match self {
            Self::Static(name) => Cow::Borrowed(name),
            Self::Listed(name) => Cow::Borrowed(crate::registry::name_in_list(name)),
            Self::Code(name) => name(),
        }
    }
}

impl ObjectTable {
    /// An object without fields.
    pub const EMPTY: Self = Self {
        name: ObjectName::Static(""),
        serial: false,
        held: &[],
        fields: HeldColumns::NONE,
        calls: &[],
        now: 0,
        batches: &[],
        object_guard: Asked::No,
        skips: &[],
        guards: &[],
        guards_once: &[],
        parts: 0,
        flattened: 0,
        complex: None,
    };
}
