//! What is left of the execution of queries without the feature `resolvers`.

use std::{
    marker::PhantomData,
    pin::Pin,
    task::{Context, Poll},
};

use futures_util::stream::Stream;

use crate::{
    ErrorCode, InputType, InputValueError, InputValueResult, QueryEnv, ServerError,
    hash::HashSet,
    parser::types::{OperationType, Selection, SelectionSet},
    resolver_utils::{ContainerType, ObjectTable, Output, View},
};

const MESSAGE: &str = "This program was built without the feature `resolvers` of graphql-turbo, \
    so it only knows the schema and executes nothing.";

/// Whether the macros left out what executes a query.
pub(crate) const SCHEMA_ONLY: bool = !cfg!(feature = "resolvers");

/// The root that a query for the schema is resolved on. The one of the program does
/// not know its fields.
pub(crate) struct SchemaRoot;

impl ContainerType for SchemaRoot {
    fn table(&self) -> &'static ObjectTable {
        const { &ObjectTable::EMPTY }
    }
}

impl Output for SchemaRoot {
    fn view(&self) -> View<'_> {
        View::object(self)
    }
}

/// The body of every resolver. Only code of the program itself gets here, since the
/// library calls no resolver.
///
/// # Panics
///
/// Always.
#[cold]
#[track_caller]
pub fn schema_only() -> ! {
    panic!("{MESSAGE}")
}

/// The stream that a resolver returns instead of its own. There is never anything in it.
#[doc(hidden)]
#[must_use]
pub const fn pending<T>() -> Pending<T> {
    Pending(PhantomData)
}

/// See [`pending`].
#[doc(hidden)]
pub struct Pending<T>(PhantomData<fn() -> T>);

impl<T> Stream for Pending<T> {
    type Item = T;

    fn poll_next(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Option<T>> {
        Poll::Pending
    }
}

/// What reading an argument gives.
#[cold]
pub fn schema_only_input<T: InputType>() -> InputValueResult<T> {
    Err(InputValueError::custom(MESSAGE))
}

/// The error of all that is asked for beside the schema.
#[cold]
#[must_use]
pub fn schema_only_error() -> ServerError {
    ServerError::coded(ErrorCode::SchemaOnly, MESSAGE, None)
}

/// Refuses an operation unless it is a query for the schema and nothing else,
/// which needs no resolver of the program.
pub(crate) fn check(env: &QueryEnv) -> Result<(), ServerError> {
    let operation = &env.prepared.operation.node;
    if operation.ty == OperationType::Query
        && is_introspection(env, &operation.selection_set.node, &mut HashSet::default())
    {
        return Ok(());
    }
    Err(schema_only_error())
}

/// `seen` are the fragments that were looked at.
fn is_introspection<'a>(
    env: &'a QueryEnv,
    set: &'a SelectionSet,
    seen: &mut HashSet<&'a str>,
) -> bool {
    set.items.iter().all(|selection| match &selection.node {
        Selection::Field(field) => matches!(field.node.name.node.as_str(), "__schema" | "__type"),
        Selection::InlineFragment(fragment) => {
            is_introspection(env, &fragment.node.selection_set.node, seen)
        }
        Selection::FragmentSpread(spread) => {
            let name = &spread.node.fragment_name.node;
            match env.prepared.fragments.get(name) {
                Some(fragment) if seen.insert(name) => {
                    is_introspection(env, &fragment.node.selection_set.node, seen)
                }
                _ => true,
            }
        }
    })
}
