// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use crate::{Request, dynamic::FieldValue};

/// GraphQL request for dynamic schema.
pub struct DynamicRequest {
    pub(crate) inner: Request,
    // Few requests have one, and it is as large as an eighth of all that a
    // request needs while it runs.
    pub(crate) root_value: Option<Box<FieldValue<'static>>>,
}

/// The value of a root that a request has none for.
pub(crate) static NULL_ROOT: FieldValue<'static> = FieldValue::NULL;

/// A trait for [`DynamicRequest`]
pub trait DynamicRequestExt {
    /// Specify the root value for the request
    fn root_value(self, value: FieldValue<'static>) -> DynamicRequest;
}

impl<T: Into<Request>> DynamicRequestExt for T {
    fn root_value(self, value: FieldValue<'static>) -> DynamicRequest {
        DynamicRequest {
            inner: self.into(),
            root_value: Some(Box::new(value)),
        }
    }
}

impl<T: Into<Request>> From<T> for DynamicRequest {
    fn from(req: T) -> Self {
        Self {
            inner: req.into(),
            root_value: None,
        }
    }
}
