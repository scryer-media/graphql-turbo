// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::any::{Any, TypeId};

use crate::{QueryEnv, Request, dynamic::FieldValue};

/// GraphQL request for dynamic schema.
pub struct DynamicRequest {
    pub(crate) inner: Request,
}

/// The value of the root, which is among the data of a request that has one. So it goes
/// where the request goes, and no other request has room for it.
struct RootValue(FieldValue<'static>);

/// The value of the root for a request, which is null unless it has another one.
pub(crate) fn root_value(env: &QueryEnv) -> &FieldValue<'static> {
    static NULL: FieldValue<'static> = FieldValue::NULL;
    let value = env.extensions.data(&TypeId::of::<RootValue>());
    let value = value.and_then(|value| value.downcast_ref::<RootValue>());
    value.map_or(&NULL, |value| &value.0)
}

/// The value of the root while extensions have the request: they may answer with another
/// request or other data, and cannot name this.
pub(crate) struct KeptRoot(Option<Box<dyn Any + Send + Sync>>);

impl KeptRoot {
    pub(crate) fn take_from(request: &mut Request) -> Self {
        Self(request.data.take(TypeId::of::<RootValue>()))
    }

    pub(crate) fn put_into(self, request: &mut Request) {
        if let Some(value) = self.0 {
            request.data.insert_boxed(TypeId::of::<RootValue>(), value);
        }
    }
}

/// A trait for [`DynamicRequest`]
pub trait DynamicRequestExt {
    /// Specify the root value for the request
    fn root_value(self, value: FieldValue<'static>) -> DynamicRequest;
}

impl<T: Into<Request>> DynamicRequestExt for T {
    fn root_value(self, value: FieldValue<'static>) -> DynamicRequest {
        DynamicRequest {
            inner: self.into().data(RootValue(value)),
        }
    }
}

impl<T: Into<Request>> From<T> for DynamicRequest {
    fn from(req: T) -> Self {
        Self { inner: req.into() }
    }
}
