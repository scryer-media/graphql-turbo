// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{
    collections::BTreeMap,
    fmt::{self, Debug, Formatter},
    ops::{Deref, DerefMut},
};

use serde_core::{Deserialize, Deserializer, Serialize, Serializer};

use crate::ConstValue;

type Map = BTreeMap<String, ConstValue>;

static EMPTY: Map = Map::new();

/// Extensions of a query.
///
/// This is a map from their names to their values. It is a pointer that is only set
/// if there are some, as each request has one of these and few have extensions.
#[derive(Clone, Default)]
pub struct Extensions(Option<Box<Map>>);

impl Debug for Extensions {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        (**self).fmt(f)
    }
}

impl PartialEq for Extensions {
    fn eq(&self, other: &Self) -> bool {
        **self == **other
    }
}

impl Eq for Extensions {}

impl Serialize for Extensions {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        (**self).serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Extensions {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let map = <Option<Map>>::deserialize(deserializer)?;
        Ok(map.unwrap_or_default().into())
    }
}

impl From<Map> for Extensions {
    fn from(map: Map) -> Self {
        Self((!map.is_empty()).then(|| Box::new(map)))
    }
}

impl From<Extensions> for Map {
    fn from(extensions: Extensions) -> Self {
        extensions.0.map(|map| *map).unwrap_or_default()
    }
}

impl Deref for Extensions {
    type Target = Map;

    fn deref(&self) -> &Map {
        self.0.as_deref().unwrap_or(&EMPTY)
    }
}

impl DerefMut for Extensions {
    fn deref_mut(&mut self) -> &mut Map {
        self.0.get_or_insert_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn none_are_as_an_empty_map() {
        let mut extensions = Extensions::default();
        assert_eq!(size_of_val(&extensions), size_of::<usize>());
        assert_eq!(extensions.get("a"), None);
        extensions.insert("a".to_string(), 1.into());
        assert_eq!(extensions["a"], ConstValue::from(1));
        assert_ne!(extensions, Extensions::default());
        extensions.remove("a");
        assert_eq!(extensions, Extensions::default());
        assert_eq!(Map::from(extensions), Map::new());
    }
}
