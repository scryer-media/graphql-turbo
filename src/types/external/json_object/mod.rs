mod btreemap;
mod hashmap;

use serde::Serialize;

use crate::{
    Name, SerializerError, Value,
    resolver_utils::{View, no_json},
    to_value,
};

/// What a map is in a response. An error if one of its values has no JSON.
fn view<'a, K: ToString + 'a, V: Serialize + 'a>(
    entries: impl Iterator<Item = (&'a K, &'a V)>,
) -> View<'static> {
    let entries: Result<_, SerializerError> = entries
        .map(|(key, value)| Ok((Name::new(key.to_string()), to_value(value)?)))
        .collect();
    match entries {
        Ok(entries) => View::value(Value::Object(entries)),
        Err(err) => View::error(no_json("JSONObject", err)),
    }
}
