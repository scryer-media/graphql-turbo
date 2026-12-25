use crate::{Request, dynamic::FieldValue};

/// GraphQL request for dynamic schema.
pub struct DynamicRequest {
    pub(crate) inner: Request,
    // Few requests have one, and it is as large as an eighth of all that a
    // request needs while it runs.
    root_value: Option<Box<FieldValue<'static>>>,
}

impl DynamicRequest {
    pub(crate) fn root_value(&self) -> &FieldValue<'static> {
        or_null(self.root_value.as_deref())
    }

    /// The root value alone, for what outlives the request.
    pub(crate) fn into_root_value(self) -> Option<Box<FieldValue<'static>>> {
        self.root_value
    }
}

pub(crate) fn or_null<'a>(root_value: Option<&'a FieldValue<'static>>) -> &'a FieldValue<'static> {
    static NULL: FieldValue<'static> = FieldValue::NULL;
    root_value.unwrap_or(&NULL)
}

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
