// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

#![no_main]
//! The data is what a request has under `persistedQuery`.

use std::sync::LazyLock;

use futures_util::FutureExt;
use graphql_turbo::{
    EmptyMutation, EmptySubscription, Object, Request, Schema,
    json::{self, ErrorKind},
    persisted_queries::{PersistedQueries, QueryHash},
};
use libfuzzer_sys::fuzz_target;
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
                Ok(request) => request,
                Err(err) => {
                    assert_eq!(err.kind(), ErrorKind::TooDeep);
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
