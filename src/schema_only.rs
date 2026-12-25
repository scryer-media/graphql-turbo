//! What is left of the execution of queries without the feature `resolvers`.

use crate::{ErrorCode, InputType, InputValueError, InputValueResult, ServerError};

#[cfg(not(feature = "resolvers"))]
pub mod base64;
#[cfg(not(feature = "resolvers"))]
pub mod futures_util;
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
