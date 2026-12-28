// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The extensions of a request on their way in and out, where the hash of a query
//! is apart from the others.

use std::fmt::{self, Formatter};

use serde_core::{
    Deserialize, Deserializer, Serialize, Serializer,
    de::{
        Error, IntoDeserializer, MapAccess, SeqAccess, Visitor,
        value::{MapAccessDeserializer, SeqAccessDeserializer},
    },
    ser::{SerializeMap, SerializeStruct},
};

use super::{EXTENSION, QueryHash};
use crate::{Extensions, Request, Value, members::read_members};

/// What a request has in `extensions`.
#[derive(Default)]
pub(crate) struct Received {
    hash: Option<QueryHash>,
    others: Extensions,
}

impl Received {
    /// Reads what nearly every client sends to name a query by its hash, and
    /// nothing else. That takes no reader of JSON.
    pub(crate) fn only_hash(text: &str) -> Option<Self> {
        let hash = text
            .strip_prefix(r#"{"persistedQuery":{"version":1,"sha256Hash":""#)?
            .strip_suffix(r#""}}"#)?;
        Some(Self {
            hash: Some(hash.parse().ok()?),
            others: Extensions::default(),
        })
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.hash.is_none() && self.others.is_empty()
    }

    pub(crate) fn put_into(self, request: &mut Request) {
        request.persisted_query = self.hash;
        request.extensions = self.others;
    }
}

impl<'de> Deserialize<'de> for Received {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_option(ReceivedVisitor)
    }
}

struct ReceivedVisitor;

impl<'de> Visitor<'de> for ReceivedVisitor {
    type Value = Received;

    fn expecting(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str("a map")
    }

    fn visit_unit<E>(self) -> Result<Received, E> {
        Ok(Received::default())
    }

    fn visit_none<E>(self) -> Result<Received, E> {
        Ok(Received::default())
    }

    fn visit_some<D: Deserializer<'de>>(self, deserializer: D) -> Result<Received, D::Error> {
        deserializer.deserialize_map(self)
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Received, A::Error> {
        let mut received = Received::default();
        while let Some(name) = map.next_key()? {
            match name {
                Name::PersistedQuery => match map.next_value::<Extension>()?.0 {
                    Asked::Hash(hash) => {
                        if !received.others.is_empty() {
                            received.others.remove(EXTENSION);
                        }
                        received.hash = Some(hash);
                    }
                    Asked::Other(value) => {
                        received.others.insert(EXTENSION.to_string(), value);
                        received.hash = None;
                    }
                },
                Name::Other(name) => {
                    received.others.insert(name, map.next_value()?);
                }
            }
        }
        Ok(received)
    }
}

/// The name of an extension.
enum Name {
    PersistedQuery,
    Other(String),
}

impl<'de> Deserialize<'de> for Name {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct NameVisitor;

        impl Visitor<'_> for NameVisitor {
            type Value = Name;

            fn expecting(&self, f: &mut Formatter<'_>) -> fmt::Result {
                f.write_str("a string")
            }

            fn visit_str<E>(self, name: &str) -> Result<Name, E> {
                Ok(match name {
                    EXTENSION => Name::PersistedQuery,
                    _ => Name::Other(name.to_string()),
                })
            }
        }

        deserializer.deserialize_str(NameVisitor)
    }
}

/// The hash that a request asks for, or any other value as it is.
enum Asked {
    Hash(QueryHash),
    Other(Value),
}

/// The value of the extension `persistedQuery`.
struct Extension(Asked);

impl<'de> Deserialize<'de> for Extension {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let visitor = AskedVisitor { member: false };
        deserializer.deserialize_any(visitor).map(Self)
    }
}

/// The value of `sha256Hash` in it.
struct Digest(Asked);

impl<'de> Deserialize<'de> for Digest {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let visitor = AskedVisitor { member: true };
        deserializer.deserialize_any(visitor).map(Self)
    }
}

/// The hash in a value of the extension that was made in the program.
pub(super) fn hash_of(extension: &Value) -> Option<QueryHash> {
    let Value::Object(fields) = extension else {
        return None;
    };
    let hash = match fields.get("sha256Hash")? {
        Value::String(text) => text.parse().ok()?,
        _ => return None,
    };
    is_version(fields.get("version")?).then_some(hash)
}

/// Whether this is the version of the extension that there is.
fn is_version(version: &Value) -> bool {
    matches!(version, Value::Number(version) if version.as_i64() == Some(1))
}

/// Reads the hash where it is in the text of the request.
struct AskedVisitor {
    /// Whether this is the member of the object with the hash.
    member: bool,
}

/// Values that are kept as they are.
macro_rules! others {
    ($($visit:ident: $ty:ty),*) => {
        $(fn $visit<E: Error>(self, value: $ty) -> Result<Asked, E> {
            Value::deserialize(value.into_deserializer()).map(Asked::Other)
        })*
    };
}

impl<'de> Visitor<'de> for AskedVisitor {
    type Value = Asked;

    fn expecting(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str("a value")
    }

    others!(visit_bool: bool, visit_i64: i64, visit_u64: u64, visit_f64: f64);

    fn visit_str<E>(self, text: &str) -> Result<Asked, E> {
        Ok(match text.parse() {
            Ok(hash) if self.member => Asked::Hash(hash),
            _ => Asked::Other(text.into()),
        })
    }

    fn visit_unit<E>(self) -> Result<Asked, E> {
        Ok(Asked::Other(Value::Null))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, list: A) -> Result<Asked, A::Error> {
        Value::deserialize(SeqAccessDeserializer::new(list)).map(Asked::Other)
    }

    fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Asked, A::Error> {
        if self.member {
            return Value::deserialize(MapAccessDeserializer::new(map)).map(Asked::Other);
        }

        let fields = read_members!(MapAccessDeserializer::new(map), "a persisted query", {
            version = "version": Value,
            hash = "sha256Hash": Digest,
        })?;
        let hash = fields.hash.map(|digest| digest.0);
        Ok(match (fields.version.unwrap_or_default(), hash) {
            (version, Some(Asked::Hash(hash))) if is_version(&version) => Asked::Hash(hash),
            // Something is wrong with it, and it is refused later.
            (version, hash) => {
                let hash = match hash {
                    Some(Asked::Hash(hash)) => hash.to_string().into(),
                    Some(Asked::Other(value)) => value,
                    None => Value::Null,
                };
                Asked::Other(crate::value!({ "version": version, "sha256Hash": hash }))
            }
        })
    }
}

/// What a client sends as the extension `persistedQuery`.
struct SentHash(QueryHash);

impl Serialize for SentHash {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut fields = serializer.serialize_struct("PersistedQuery", 2)?;
        fields.serialize_field("version", &1)?;
        fields.serialize_field("sha256Hash", &self.0.to_string())?;
        fields.end()
    }
}

/// The extensions of a request with the hash among them, as they came in.
pub(crate) struct Sent<'a>(pub(crate) &'a Request);

impl Serialize for Sent<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let Request {
            persisted_query,
            extensions,
            ..
        } = self.0;
        let mut map = serializer.serialize_map(None)?;
        if let Some(hash) = persisted_query {
            map.serialize_entry(EXTENSION, &SentHash(*hash))?;
        }
        for (name, value) in extensions.iter() {
            if persisted_query.is_none() || name != EXTENSION {
                map.serialize_entry(name, value)?;
            }
        }
        map.end()
    }
}

#[cfg(test)]
mod tests {
    use graphql_turbo_value::json;

    use super::*;
    use crate::value;

    const HASH: &str = "4da6b654ee580321f9b48403d001a58c0d1601d0e6699fe6717173bb0cb0e6ea";

    fn read(extensions: &str) -> Request {
        json::from_str(&format!(r#"{{"query":"{{a}}","extensions":{extensions}}}"#)).unwrap()
    }

    #[test]
    fn a_hash_is_apart_from_the_others() {
        let hash = HASH.parse().ok();
        for text in [
            format!(r#"{{"a":[1],"persistedQuery":{{"version":1,"sha256Hash":"{HASH}"}}}}"#),
            format!(
                r#"{{"persistedQuery":{{"other":{{}},"sha256Hash":"{HASH}","version":1}},"a":[1]}}"#
            ),
        ] {
            let request = read(&text);
            assert_eq!(request.persisted_query, hash);
            assert_eq!(request.extensions.len(), 1);
            assert_eq!(request.extensions["a"], value!([1]));
            // It is sent on as it came.
            let again: Request = json::from_str(&json::to_string(&request).unwrap()).unwrap();
            assert_eq!(again.persisted_query, hash);
            assert_eq!(again.extensions, request.extensions);
        }
    }

    #[test]
    fn a_hash_alone_is_read_as_json_would_be() {
        for (text, is_read) in [
            (
                format!(r#"{{"persistedQuery":{{"version":1,"sha256Hash":"{HASH}"}}}}"#),
                true,
            ),
            (
                format!(r#"{{"persistedQuery":{{"version":2,"sha256Hash":"{HASH}"}}}}"#),
                false,
            ),
            (
                format!(r#"{{"persistedQuery":{{"version":1,"sha256Hash":"{HASH}0"}}}}"#),
                false,
            ),
            (
                format!(r#"{{"persistedQuery":{{"version":1,"sha256Hash":"{HASH}"}},"a":1}}"#),
                false,
            ),
            (
                format!(
                    r#"{{"persistedQuery":{{"version":1,"sha256Hash":"\\{}"}}}}"#,
                    &HASH[1..]
                ),
                false,
            ),
        ] {
            let Some(received) = Received::only_hash(&text) else {
                assert!(!is_read, "{text}");
                continue;
            };
            assert!(is_read, "{text}");
            let from_json: Received = json::from_str(&text).unwrap();
            assert_eq!(received.hash, from_json.hash);
            assert!(received.others.is_empty() && from_json.others.is_empty());
        }
    }

    #[test]
    fn what_has_another_form_stays() {
        for (extension, value) in [
            ("null", value!(null)),
            ("true", value!(true)),
            ("1", value!(1)),
            ("-1", value!(-1)),
            ("1.5", value!(1.5)),
            (r#""a""#, value!("a")),
            // The hash has to be in the object.
            (&format!("\"{HASH}\""), value!(HASH)),
            (r#"[1,{"a":2}]"#, value!([1, { "a": 2 }])),
            ("{}", value!({ "version": null, "sha256Hash": null })),
            (
                &format!(r#"{{"version":2,"sha256Hash":"{HASH}"}}"#),
                value!({ "version": 2, "sha256Hash": HASH }),
            ),
            (
                r#"{"version":1,"sha256Hash":{"a":"b"}}"#,
                value!({ "version": 1, "sha256Hash": { "a": "b" } }),
            ),
            (
                r#"{"version":1,"sha256Hash":["0"]}"#,
                value!({ "version": 1, "sha256Hash": ["0"] }),
            ),
            (
                r#"{"version":1,"sha256Hash":"0"}"#,
                value!({ "version": 1, "sha256Hash": "0" }),
            ),
        ] {
            let request = read(&format!(r#"{{"persistedQuery":{extension}}}"#));
            assert_eq!(request.persisted_query, None, "{extension}");
            assert_eq!(request.extensions[EXTENSION], value, "{extension}");
        }
        let request = read("null");
        assert_eq!(request.persisted_query, None);
        assert!(request.extensions.is_empty());
        let err = json::from_str::<Request>(r#"{"query":"{a}","extensions":[]}"#).unwrap_err();
        assert_eq!(err.kind(), json::ErrorKind::Structure);
    }
}
