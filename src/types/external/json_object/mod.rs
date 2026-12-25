mod btreemap;
mod hashmap;

use std::sync::Arc;

use serde::Serialize;

use crate::{
    InputValueError, Name, Result, SerializerError, Value,
    registry::ScalarCheckFn,
    resolver_utils::{View, no_json},
    to_value,
};

/// The check of the scalar `JSONObject`, whatever is in the Rust type.
fn check() -> Option<ScalarCheckFn> {
    Some(Arc::new(|value| match value {
        Value::Object(_) => Ok(()),
        _ => Err(InputValueError::refused(&"not an object")),
    }))
}

/// What a map is as a value. An error if one of its values has no JSON.
fn value<'a, K: ToString + 'a, V: Serialize + 'a>(
    entries: impl Iterator<Item = (&'a K, &'a V)>,
) -> Result<Value> {
    let entries: std::result::Result<_, SerializerError> = entries
        .map(|(key, value)| Ok((Name::new(key.to_string()), to_value(value)?)))
        .collect();
    match entries {
        Ok(entries) => Ok(Value::Object(entries)),
        Err(err) => Err(no_json("JSONObject", err)),
    }
}

/// What a map is in a response.
fn view<'a, K: ToString + 'a, V: Serialize + 'a>(
    entries: impl Iterator<Item = (&'a K, &'a V)>,
) -> View<'static> {
    match value(entries) {
        Ok(value) => View::value(value),
        Err(err) => View::error(err),
    }
}
