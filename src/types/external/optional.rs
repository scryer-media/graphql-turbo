use std::{
    borrow::Cow,
    future::Future,
    pin::Pin,
    task::{Context, Poll},
};

use crate::{
    ContextSelectionSet, InputType, InputValueResult, JsonWriter, OutputType, Positioned,
    ServerResult, Value,
    parser::types::Field,
    registry,
    resolver_utils::{BoxColumn, Rows, WriteScope},
};

impl<T: InputType> InputType for Option<T> {
    type RawValueType = T::RawValueType;

    const TYPE_REF: registry::TypeRef =
        registry::TypeRef::new(&registry::TypeRefKind::Nullable(T::TYPE_REF));

    fn type_name() -> Cow<'static, str> {
        T::type_name()
    }

    fn qualified_type_name() -> String {
        T::type_name().to_string()
    }

    fn create_type_info(registry: &mut registry::Registry) -> String {
        T::create_type_info(registry);
        T::type_name().to_string()
    }

    fn parse(value: Option<Value>) -> InputValueResult<Self> {
        let Some(value) = not_null(value) else {
            return Ok(None);
        };
        match T::parse(Some(value)) {
            Ok(value) => Ok(Some(value)),
            Err(err) => Err(err.retyped()),
        }
    }

    fn to_value(&self) -> Value {
        match self {
            Some(value) => value.to_value(),
            None => Value::Null,
        }
    }

    fn as_raw_value(&self) -> Option<&Self::RawValueType> {
        match self {
            Some(value) => value.as_raw_value(),
            None => None,
        }
    }
}

impl<T: OutputType + Sync> OutputType for Option<T> {
    const TYPE_REF: registry::TypeRef =
        registry::TypeRef::new(&registry::TypeRefKind::Nullable(T::TYPE_REF));

    fn type_name() -> Cow<'static, str> {
        T::type_name()
    }

    fn qualified_type_name() -> String {
        T::type_name().to_string()
    }

    fn create_type_info(registry: &mut registry::Registry) -> String {
        T::create_type_info(registry);
        T::type_name().to_string()
    }

    const MAY_BATCH: bool = T::MAY_BATCH;

    fn batches(&self, scope: WriteScope<'_>, field: &Positioned<Field>) -> Option<bool> {
        self.as_ref()?.batches(scope, field)
    }

    fn resolve_rows<'a>(rows: Rows<'a, Self>) -> BoxColumn<'a> {
        T::resolve_rows(rows.some(Option::as_ref))
    }

    fn write_now(
        &self,
        scope: WriteScope<'_>,
        field: &Positioned<Field>,
        out: &mut JsonWriter,
    ) -> bool {
        match self {
            Some(inner) => inner.write_now(scope, field, out),
            None => {
                out.null();
                true
            }
        }
    }

    // Not an `async fn`, so `Option<T>` adds no state machine of its own around
    // `T`'s future, and types with the same future share this one.
    fn resolve<'a>(
        &'a self,
        ctx: &'a ContextSelectionSet<'a>,
        field: &'a Positioned<Field>,
    ) -> impl Future<Output = ServerResult<Value>> + Send + 'a {
        match self {
            Some(inner) => Nullable::Value {
                inner: OutputType::resolve(inner, ctx, field),
                ctx,
            },
            None => Nullable::Null,
        }
    }
}

pin_project_lite::pin_project! {
    /// The future of a nullable value.
    #[project = NullableProjection]
    enum Nullable<'a, F> {
        Value {
            #[pin]
            inner: F,
            ctx: &'a ContextSelectionSet<'a>,
        },
        Null,
    }
}

impl<F: Future<Output = ServerResult<Value>>> Future for Nullable<'_, F> {
    type Output = ServerResult<Value>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        match self.project() {
            NullableProjection::Value { inner, ctx } => null_on_error(ctx, inner.poll(cx)),
            NullableProjection::Null => Poll::Ready(Ok(Value::Null)),
        }
    }
}

/// The value unless it is `null` or left out.
#[inline(never)]
fn not_null(value: Option<Value>) -> Option<Value> {
    value.filter(|value| !matches!(value, Value::Null))
}

/// A nullable field's value: an error is recorded on the request and becomes
/// `null`. Not generic, so it is compiled once rather than once per type.
#[inline(never)]
fn null_on_error(
    ctx: &ContextSelectionSet<'_>,
    result: Poll<ServerResult<Value>>,
) -> Poll<ServerResult<Value>> {
    result.map(|result| {
        Ok(result.unwrap_or_else(|err| {
            ctx.add_error(err);
            Value::Null
        }))
    })
}

#[cfg(test)]
mod tests {
    use crate::InputType;

    #[test]
    fn test_optional_type() {
        assert_eq!(Option::<i32>::type_name(), "Int");
        assert_eq!(Option::<i32>::qualified_type_name(), "Int");
        assert_eq!(&Option::<i32>::type_name(), "Int");
        assert_eq!(&Option::<i32>::qualified_type_name(), "Int");
    }
}
