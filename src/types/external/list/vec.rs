use std::borrow::Cow;
use std::future::Future;

use super::{list_qualified_type_name, list_type_info, list_type_name, parse_list};
use crate::{
    ContextSelectionSet, InputType, InputValueResult, JsonWriter, OutputType, Positioned,
    ServerResult, Value,
    parser::types::Field,
    registry,
    resolver_utils::{WriteScope, resolve_list, write_list_now},
};

impl<T: InputType> InputType for Vec<T> {
    type RawValueType = Self;

    const TYPE_REF: registry::TypeRef =
        registry::TypeRef::new(&registry::TypeRefKind::List(T::TYPE_REF));

    fn type_name() -> Cow<'static, str> {
        list_type_name(T::qualified_type_name)
    }

    fn qualified_type_name() -> String {
        list_qualified_type_name(T::qualified_type_name)
    }

    fn create_type_info(registry: &mut registry::Registry) -> String {
        list_type_info(registry, T::create_type_info, T::qualified_type_name)
    }

    fn parse(value: Option<Value>) -> InputValueResult<Self> {
        let mut items = Self::new();
        parse_list(value, |item| items.push(item))?;
        Ok(items)
    }

    fn to_value(&self) -> Value {
        Value::List(self.iter().map(InputType::to_value).collect())
    }

    fn as_raw_value(&self) -> Option<&Self::RawValueType> {
        Some(self)
    }
}

impl<T: OutputType> OutputType for Vec<T> {
    const TYPE_REF: registry::TypeRef =
        registry::TypeRef::new(&registry::TypeRefKind::List(T::TYPE_REF));

    fn type_name() -> Cow<'static, str> {
        list_type_name(T::qualified_type_name)
    }

    fn qualified_type_name() -> String {
        list_qualified_type_name(T::qualified_type_name)
    }

    fn create_type_info(registry: &mut registry::Registry) -> String {
        list_type_info(registry, T::create_type_info, T::qualified_type_name)
    }

    fn write_now(
        &self,
        scope: WriteScope<'_>,
        field: &Positioned<Field>,
        out: &mut JsonWriter,
    ) -> bool {
        write_list_now(self, scope, field, out)
    }

    fn resolve<'a>(
        &'a self,
        ctx: &'a ContextSelectionSet<'a>,
        field: &'a Positioned<Field>,
    ) -> impl Future<Output = ServerResult<Value>> + Send + 'a {
        resolve_list(ctx, field, self, Some(self.len()))
    }
}
