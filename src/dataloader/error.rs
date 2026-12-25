use std::fmt::{self, Display, Formatter};

/// Why a [`DataLoader`](super::DataLoader) has no values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadError<E> {
    /// The [`Loader`](super::Loader) returned this error.
    Loader(E),
    /// The load ended without a result: the runtime refused or dropped its
    /// task, or the loader panicked.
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

const NOT_LOADED: &str = "The data was not loaded";

impl<E: Display> Display for LoadError<E> {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            LoadError::Loader(err) => err.fmt(f),
            LoadError::NotLoaded => f.write_str(NOT_LOADED),
        }
    }
}

impl<E: std::error::Error> std::error::Error for LoadError<E> {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            LoadError::Loader(err) => err.source(),
            LoadError::NotLoaded => None,
        }
    }
}

/// An [`Error`](crate::Error) of a loader is passed on with its extensions.
impl From<LoadError<crate::Error>> for crate::Error {
    fn from(err: LoadError<crate::Error>) -> Self {
        match err {
            LoadError::Loader(err) => err,
            LoadError::NotLoaded => {
                crate::Error::coded(crate::ErrorCode::DataNotLoaded, NOT_LOADED)
            }
        }
    }
}
