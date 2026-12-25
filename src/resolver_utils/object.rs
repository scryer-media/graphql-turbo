use indexmap::IndexMap;

use crate::{
    Context, InputType, Name, ServerError, ServerResult, Value, resolver_utils::ContainerType,
};

/// The name and the keys in a representation of an entity.
pub(crate) fn find_entity_params<'a>(
    ctx: &'a Context<'a>,
    params: &'a Value,
) -> ServerResult<Option<(&'a IndexMap<Name, Value>, &'a str)>> {
    let params = match params {
        Value::Object(params) => params,
        _ => return Ok(None),
    };
    let typename = if let Some(Value::String(typename)) = params.get("__typename") {
        typename
    } else {
        return Err(ServerError::new(
            r#""__typename" must be an existing string."#,
            Some(ctx.item.pos),
        ));
    };
    Ok(Some((params, typename.as_str())))
}

/// The value of one of an entity's keys, if it is there and of its type.
#[doc(hidden)]
pub fn entity_key<T: InputType>(params: &IndexMap<Name, Value>, name: &str) -> Option<T> {
    T::parse(Some(params.get(name)?.clone())).ok()
}

/// A value that finding an entity needs beyond its keys.
#[doc(hidden)]
pub fn entity_requires<T: InputType>(
    params: &IndexMap<Name, Value>,
    name: &str,
    ctx: &Context<'_>,
) -> ServerResult<T> {
    T::parse(params.get(name).cloned()).map_err(|err| err.into_server_error(ctx.item.pos))
}

/// The objects a resolver for many of them is called with, with their type: all
/// of `objects`, or only `object` when there are none.
#[doc(hidden)]
pub fn batch_objects<'a, T: 'static>(
    object: &'a T,
    objects: &'a [&'a dyn ContainerType],
) -> Vec<&'a T> {
    if objects.is_empty() {
        return vec![object];
    }
    objects
        .iter()
        .filter_map(|object| object.as_any()?.downcast_ref())
        .collect()
}
