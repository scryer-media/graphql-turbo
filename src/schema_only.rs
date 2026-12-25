// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What is left of the execution of queries without the feature `resolvers`.

use std::{
    marker::PhantomData,
    pin::Pin,
    task::{Context, Poll},
};

use futures_core::stream::Stream;

use crate::{ErrorCode, InputType, InputValueError, InputValueResult, ServerError};

#[cfg(not(feature = "resolvers"))]
pub mod base64;
#[cfg(not(feature = "resolvers"))]
pub mod json_writer;

const MESSAGE: &str = "This program was built without the feature `resolvers` of graphql-turbo, \
    so it only knows the schema and executes nothing.";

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
