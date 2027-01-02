// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

#![no_main]
//! The data is what a request has under `persistedQuery`.

use std::{
    fmt::{self, Formatter},
    sync::LazyLock,
};

use futures_util::FutureExt;
use graphql_turbo::{
    EmptyMutation, EmptySubscription, Object, Request, Schema,
    json::{self, ErrorKind},
    persisted_queries::{PersistedQueries, QueryHash},
};
use libfuzzer_sys::fuzz_target;
use serde::de::{Deserializer, IgnoredAny, MapAccess, Visitor};
use serde_json::Value;

struct Query;

#[Object]
impl Query {
    async fn value(&self) -> i32 {
        1
    }
}

const QUERY: &str = "{value}";

fn schema(mode: PersistedQueries) -> Schema<Query, EmptyMutation, EmptySubscription> {
    let schema = Schema::build(Query, EmptyMutation, EmptySubscription).persisted_queries(mode);
    schema.finish().unwrap()
}

static AUTOMATIC: LazyLock<Schema<Query, EmptyMutation, EmptySubscription>> =
    LazyLock::new(|| schema(PersistedQueries::Automatic { store: None }));

static ALLOWLIST: LazyLock<Schema<Query, EmptyMutation, EmptySubscription>> = LazyLock::new(|| {
    let schema = schema(PersistedQueries::Allowlist { ad_hoc: false });
    let id = QueryHash::of(QUERY);
    let manifest = format!(r#"{{"version":1,"operations":[{{"id":"{id}","body":"{QUERY}"}}]}}"#);
    let manifest = json::from_slice(manifest.as_bytes()).unwrap();
    schema.load_persisted_queries(manifest).unwrap();
    schema
});

/// The hash of the query, if the extension is as it should be.
fn hash(extension: &Value) -> Option<String> {
    let hash = extension.get("sha256Hash")?.as_str()?;
    let right = extension.get("version")?.as_i64() == Some(1)
        && hash.len() == 64
        && hash.chars().all(|digit| digit.is_ascii_hexdigit());
    right.then(|| hash.to_ascii_lowercase())
}

/// Whether an object has one of the two members more than once, for which it is refused.
/// `serde_json` takes the last one.
struct HasTwice;

impl<'de> Visitor<'de> for HasTwice {
    type Value = bool;

    fn expecting(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str("an object")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<bool, A::Error> {
        let (mut versions, mut hashes) = (0, 0);
        while let Some((name, IgnoredAny)) = map.next_entry::<String, _>()? {
            versions += usize::from(name == "version");
            hashes += usize::from(name == "sha256Hash");
        }
        Ok(versions > 1 || hashes > 1)
    }
}

fn has_twice(text: &str) -> bool {
    let mut deserializer = serde_json::Deserializer::from_str(text);
    // What is no object has none.
    (deserializer.deserialize_map(HasTwice)).unwrap_or(false)
}

fuzz_target!(|data: &[u8]| {
    // The tag puts the one hash that is known within reach.
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let known = QueryHash::of(QUERY).to_string();
    let text = text.replace("KNOWN", &known);
    let Ok(extension) = serde_json::from_str::<Value>(&text) else {
        return;
    };
    let hash = hash(&extension);
    let has_twice = has_twice(&text);
    let is_known = hash.as_deref() == Some(known.as_str());

    for with_text in [false, true] {
        let query = if with_text {
            r#""query":"{value}","#
        } else {
            ""
        };
        let body = format!(r#"{{{query}"extensions":{{"persistedQuery":{text}}}}}"#);
        for (automatic, schema) in [(true, &*AUTOMATIC), (false, &*ALLOWLIST)] {
            let request = match json::from_slice::<Request>(body.as_bytes()) {
                Ok(request) => {
                    assert!(!has_twice);
                    request
                }
                Err(err) => {
                    let is_right = match err.kind() {
                        ErrorKind::TooDeep => true,
                        ErrorKind::Structure => has_twice,
                        _ => false,
                    };
                    assert!(is_right, "{err:?}");
                    return;
                }
            };
            let expected = match (&hash, with_text) {
                (None, _) => Some("PERSISTED_QUERY_INVALID"),
                (Some(_), true) if !is_known => Some("PERSISTED_QUERY_HASH_MISMATCH"),
                (Some(_), false) if !is_known && automatic => Some("PERSISTED_QUERY_NOT_FOUND"),
                (Some(_), false) if !is_known => Some("PERSISTED_QUERY_NOT_IN_LIST"),
                _ => None,
            };
            let response = schema.execute(request).now_or_never().unwrap();
            let response = json::to_vec(&response).unwrap();
            let response = serde_json::from_slice::<Value>(&response).unwrap();
            let code = response["errors"][0]["extensions"]["code"].as_str();
            // A known hash alone is not registered before the text came once.
            if is_known && automatic && !with_text && code == Some("PERSISTED_QUERY_NOT_FOUND") {
                continue;
            }
            assert_eq!(code, expected);
        }
    }
});
