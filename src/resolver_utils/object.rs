// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use crate::hash::IndexMap;
use crate::{
    Context, ErrorCode, InputType, Name, ServerError, ServerResult, Value,
    budget::Charged,
    context::Argument,
    resolver_utils::{ObjectRef, Source, Supplied},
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
        return Err(ServerError::coded(
            ErrorCode::BadUserInput,
            r#""__typename" must be an existing string."#,
            Some(ctx.item.pos),
        ));
    };
    Ok(Some((params, typename.as_str())))
}

/// Whether a representation of an entity has all of these keys.
#[doc(hidden)]
#[must_use]
pub fn has_keys(params: &IndexMap<Name, Value>, names: &[&str]) -> bool {
    names.iter().all(|name| params.contains_key(*name))
}

/// The value of a key of an entity, or of something else that finding it needs.
#[doc(hidden)]
pub fn entity_param<T: InputType>(
    params: &IndexMap<Name, Value>,
    name: &str,
    ctx: &Context<'_>,
) -> ServerResult<T> {
    ctx.schema_env.registry.input_guards.learn::<T>();
    let values = ctx.values();
    let value = params.get(name).map_or(Source::Absent, Source::Lent);
    // It counted as part of the argument that has the entity.
    let value = Ok(Supplied::new(value, &values, Charged::ELSEWHERE));
    let mut argument = Argument::new(ctx.item.pos);
    argument.enter(ctx.input_rules());
    argument.parse(value, None).map(|(_, value)| value)
}

/// The objects a resolver for many of them is called with, with their type: all
/// of `objects`, or only `object` when there are none.
#[doc(hidden)]
pub fn batch_objects<'a, T: 'static>(object: &'a T, objects: &'a [ObjectRef<'a>]) -> Vec<&'a T> {
    if objects.is_empty() {
        return vec![object];
    }
    objects
        .iter()
        .filter_map(|object| object.as_any()?.downcast_ref())
        .collect()
}
