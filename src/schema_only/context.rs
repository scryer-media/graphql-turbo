// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What stands for `context` without the feature `resolvers`. Nothing makes a
//! context there, so none of what it can do has any code.

use std::{
    any::Any,
    convert::Infallible,
    fmt::{self, Debug, Formatter},
};

use graphql_turbo_value::Value as InputValue;

use crate::{
    InputType, InputValueError, Lookahead, Name, OneofObjectType, Pos, Positioned, Result,
    ServerError, ServerResult, Value,
    budget::Charged,
    parser::types::{ConstDirective, Directive, Field, SelectionSet},
};

#[path = "../context/data.rs"]
mod data;
#[path = "../context/names.rs"]
mod names;
#[path = "../context/path.rs"]
mod path;

pub use data::{Data, DataContext, SharedData};
pub(crate) use names::{find_field, position_of_field};
pub use path::{Parents, QueryPathNode, QueryPathSegment};

/// Context for `SelectionSet`
pub type ContextSelectionSet<'a> = ContextBase<'a, &'a Positioned<SelectionSet>>;

/// Context object for resolve field
pub type Context<'a> = ContextBase<'a, &'a Positioned<Field>>;

/// Context object for execute directive.
pub type ContextDirective<'a> = ContextBase<'a, &'a Positioned<Directive>>;

/// Query context.
///
/// Without the feature `resolvers` there is never one.
#[derive(Clone)]
pub struct ContextBase<'a, T> {
    /// The current path node being resolved.
    pub path_node: Option<QueryPathNode<'a>>,
    #[doc(hidden)]
    pub item: T,
    never: Infallible,
}

impl<'a, T> DataContext<'a> for ContextBase<'a, T> {
    fn data<D: Any + Send + Sync>(&self) -> Result<&'a D> {
        self.never()
    }

    fn data_unchecked<D: Any + Send + Sync>(&self) -> &'a D {
        self.never()
    }

    fn data_opt<D: Any + Send + Sync>(&self) -> Option<&'a D> {
        self.never()
    }
}

#[allow(missing_docs)]
impl<'a, T> ContextBase<'a, T> {
    /// There is no context to ask.
    pub(crate) const fn never(&self) -> ! {
        match self.never {}
    }

    #[doc(hidden)]
    pub fn with_field(
        &'a self,
        _field: &'a Positioned<Field>,
    ) -> ContextBase<'a, &'a Positioned<Field>> {
        self.never()
    }

    #[doc(hidden)]
    pub fn with_selection_set(
        &self,
        _selection_set: &'a Positioned<SelectionSet>,
    ) -> ContextBase<'a, &'a Positioned<SelectionSet>> {
        self.never()
    }

    #[doc(hidden)]
    pub fn set_error_path(&self, _error: ServerError) -> ServerError {
        self.never()
    }

    pub fn add_error(&self, _error: ServerError) {
        self.never()
    }

    pub fn data<D: Any + Send + Sync>(&self) -> Result<&'a D> {
        self.never()
    }

    pub fn data_unchecked<D: Any + Send + Sync>(&self) -> &'a D {
        self.never()
    }

    pub fn data_opt<D: Any + Send + Sync>(&self) -> Option<&'a D> {
        self.never()
    }

    #[doc(hidden)]
    #[must_use]
    pub fn with_index(&'a self, _idx: usize) -> ContextBase<'a, T>
    where
        T: Copy,
    {
        self.never()
    }
}

#[allow(missing_docs)]
impl<'a> ContextBase<'a, &'a Positioned<Field>> {
    #[doc(hidden)]
    pub fn arg_error<T: InputType>(&self, _name: &str, _err: InputValueError<T>) -> ServerError {
        self.never()
    }

    #[doc(hidden)]
    pub fn param_value<T: InputType>(
        &self,
        _name: &str,
        _default: Option<fn() -> T>,
    ) -> ServerResult<(Pos, T)> {
        self.never()
    }

    #[doc(hidden)]
    pub fn oneof_param_value<T: OneofObjectType>(&self) -> ServerResult<(Pos, T)> {
        self.never()
    }

    pub fn look_ahead(&self) -> Lookahead<'_> {
        self.never()
    }

    pub fn field(&self) -> SelectionField<'_> {
        self.never()
    }
}

impl<'a> ContextBase<'a, &'a Positioned<Directive>> {
    #[doc(hidden)]
    pub fn param_value<T: InputType>(
        &self,
        _name: &str,
        _default: Option<fn() -> T>,
    ) -> ServerResult<(Pos, T)> {
        self.never()
    }
}

/// Finds the value of a variable. No request has any here.
pub(crate) type FindVariable<'a, 'v> =
    dyn Fn(&str, Pos) -> Result<Option<(&'v Value, Charged)>, Box<ServerError>> + 'a;

/// Only a request has a literal with variables to resolve.
pub(crate) const fn resolve_input_value(
    _value: &InputValue,
    _pos: Pos,
    _variable: &FindVariable<'_, '_>,
    _charged: Charged,
) -> Result<Option<Value>, Box<ServerError>> {
    Ok(None)
}

/// Values that are written in a query are read with it. There is never one.
#[allow(unreachable_pub)]
pub enum QueryEnv {}

impl QueryEnv {
    pub(crate) const fn value_of(&self, _name: &str) -> Option<&Value> {
        match *self {}
    }
}

pub(crate) const fn copy_of_written(
    _value: &InputValue,
    env: &QueryEnv,
    _charged: Charged,
) -> Option<Value> {
    match *env {}
}

/// Selection field.
#[derive(Clone, Copy)]
pub struct SelectionField<'a> {
    _query: &'a (),
    never: Infallible,
}

#[allow(missing_docs)]
impl<'a> SelectionField<'a> {
    pub(crate) const fn never(&self) -> ! {
        match self.never {}
    }

    pub fn name(&self) -> &'a str {
        self.never()
    }

    pub fn alias(&self) -> Option<&'a str> {
        self.never()
    }

    pub fn directives(&self) -> ServerResult<Vec<ConstDirective>> {
        self.never()
    }

    pub fn arguments(&self) -> ServerResult<Vec<(Name, Value)>> {
        self.never()
    }

    pub fn selection_set(&self) -> impl Iterator<Item = SelectionField<'a>> + use<'a> {
        std::iter::from_fn(|| match self.never {})
    }
}

impl Debug for SelectionField<'_> {
    fn fmt(&self, _f: &mut Formatter<'_>) -> fmt::Result {
        self.never()
    }
}
