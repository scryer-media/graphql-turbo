// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What a program puts into a schema or a request for its resolvers.

use std::{
    any::{Any, TypeId},
    fmt::{self, Debug, Formatter},
    ops::Deref,
    sync::Arc,
};

use rustc_hash::{FxBuildHasher, FxHashMap};

use crate::Result;

/// Data related functions of the context.
pub trait DataContext<'a> {
    /// Gets the global data defined in the `Context` or `Schema`.
    ///
    /// If both `Schema` and `Query` have the same data type, the data in the
    /// `Query` is obtained.
    ///
    /// # Errors
    ///
    /// Returns a `Error` if the specified type data does not exist.
    fn data<D: Any + Send + Sync>(&self) -> Result<&'a D>;

    /// Gets the global data defined in the `Context` or `Schema`.
    ///
    /// # Panics
    ///
    /// It will panic if the specified data type does not exist.
    fn data_unchecked<D: Any + Send + Sync>(&self) -> &'a D;

    /// Gets the global data defined in the `Context` or `Schema` or `None` if
    /// the specified type data does not exist.
    fn data_opt<D: Any + Send + Sync>(&self) -> Option<&'a D>;
}

/// Schema/Context data.
///
/// This is a type map, allowing you to store anything inside it.
#[derive(Default)]
pub struct Data(FxHashMap<TypeId, Box<dyn Any + Sync + Send>>);

impl Deref for Data {
    type Target = FxHashMap<TypeId, Box<dyn Any + Sync + Send>>;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl Data {
    /// Insert data.
    pub fn insert<D: Any + Send + Sync>(&mut self, data: D) {
        self.insert_boxed(TypeId::of::<D>(), Box::new(data));
    }

    /// Takes out what there is of a type, for [`insert_boxed`](Self::insert_boxed).
    #[cfg(feature = "dynamic-schema")]
    pub(crate) fn take(&mut self, ty: TypeId) -> Option<Box<dyn Any + Sync + Send>> {
        self.0.remove(&ty)
    }

    /// Compiled once, whatever is inserted.
    pub(crate) fn insert_boxed(&mut self, ty: TypeId, data: Box<dyn Any + Sync + Send>) {
        self.0.insert(ty, data);
    }

    #[inline(never)]
    pub(crate) fn merge(&mut self, other: Data) {
        self.0.extend(other.0);
    }
}

impl Debug for Data {
    fn fmt(&self, f: &mut Formatter) -> fmt::Result {
        f.debug_tuple("Data").finish()
    }
}

/// The data of a connection or a request, for all that runs for it. Most have
/// none, which takes no memory.
#[doc(hidden)]
#[derive(Clone, Default)]
pub struct SharedData(Option<Arc<Data>>);

impl SharedData {
    /// Whether there is anything to look for.
    #[inline]
    pub(crate) fn is_none(&self) -> bool {
        self.0.is_none()
    }
}

impl Deref for SharedData {
    type Target = Data;

    fn deref(&self) -> &Data {
        static NONE: Data = Data(FxHashMap::with_hasher(FxBuildHasher));
        self.0.as_deref().unwrap_or(&NONE)
    }
}

impl From<Data> for SharedData {
    fn from(data: Data) -> Self {
        Self((!data.is_empty()).then(|| Arc::new(data)))
    }
}

impl From<Arc<Data>> for SharedData {
    fn from(data: Arc<Data>) -> Self {
        Self((!data.is_empty()).then_some(data))
    }
}
