// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use crate::{Error, ErrorCode};

/// Why a [`DataLoader`](super::DataLoader) has no values.
///
/// It is no [`std::error::Error`], so that `?` in a resolver can keep the error of
/// the loader, or the code of a load that has none.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadError<E> {
    /// The [`Loader`](super::Loader) returned this error.
    Loader(E),
    /// The load ended without a result: the runtime refused or dropped its
    /// task, the loader panicked, or it did not return one value for each key.
    NotLoaded,
}

impl<E> LoadError<E> {
    /// The error of the loader, if that is what it is.
    pub fn into_loader_error(self) -> Option<E> {
        match self {
            LoadError::Loader(err) => Some(err),
            LoadError::NotLoaded => None,
        }
    }
}

/// An error of a loader is what `?` makes of it. If the load ended without a result,
/// the code is [`ErrorCode::DataNotLoaded`].
impl<E: Into<Error>> From<LoadError<E>> for Error {
    fn from(err: LoadError<E>) -> Self {
        match err {
            LoadError::Loader(err) => err.into(),
            LoadError::NotLoaded => {
                Error::coded(ErrorCode::DataNotLoaded, "The data was not loaded")
            }
        }
    }
}
