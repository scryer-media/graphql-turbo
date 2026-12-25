// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

mod btreemap;
mod hashmap;

use std::{any::type_name, collections::BTreeMap, sync::Arc};

use serde_core::Serialize;

use crate::{
    InputValueError, Name, Result, SerializerError, Value,
    registry::MetaType,
    resolver_utils::{View, no_json},
    to_value,
};

/// The type that stands for all maps in the registry, as they are one scalar.
type AnyObject = BTreeMap<String, Value>;

fn json_object() -> MetaType {
    MetaType::Scalar {
        name: "JSONObject".into(),
        description: Some("A scalar that can represent any JSON Object value.".into()),
        check: Some(Arc::new(|value| match value {
            Value::Object(_) => Ok(()),
            _ => Err(InputValueError::refused(&"not an object")),
        })),
        visible: None,
        inaccessible: false,
        tags: Vec::new(),
        specified_by_url: None,
        directive_invocations: Vec::new(),
        requires_scopes: Vec::new(),
        rust_typename: Some(type_name::<AnyObject>()),
    }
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
