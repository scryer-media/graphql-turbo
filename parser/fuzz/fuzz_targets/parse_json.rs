// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

#![no_main]
use graphql_turbo::{
    BatchRequest, Rendered, Request, Value,
    json::{self, ErrorKind},
};
use libfuzzer_sys::fuzz_target;
use serde::de::IgnoredAny;

fuzz_target!(|data: &[u8]| {
    let value = json::from_slice::<Value>(data);

    // `serde_json` on its own agrees, but for the limit on the depth.
    match serde_json::from_slice::<Value>(data) {
        Ok(expected) => match &value {
            Ok(value) => assert_eq!(*value, expected),
            Err(err) => assert_eq!(err.kind(), ErrorKind::TooDeep),
        },
        Err(_) => assert!(value.is_err()),
    }

    // So does the scanner that finds out what is wrong and where.
    if let Ok(text) = std::str::from_utf8(data) {
        assert_eq!(
            Rendered::from_json(text)
                .map(drop)
                .map_err(|err| err.kind()),
            value.as_ref().map(drop).map_err(|err| err.kind())
        );
    }

    // What nothing reads may have strings and numbers that stand for nothing, but
    // it is UTF-8. `serde_json` does not look there.
    match json::from_slice::<IgnoredAny>(data) {
        Ok(_) => {
            assert!(std::str::from_utf8(data).is_ok());
            serde_json::from_slice::<IgnoredAny>(data).unwrap();
        }
        Err(err) => {
            assert!(value.is_err());
            assert!(
                err.kind() == ErrorKind::TooDeep
                    || std::str::from_utf8(data).is_err()
                    || serde_json::from_slice::<IgnoredAny>(data).is_err()
            );
        }
    }

    if let Ok(value) = value {
        let mut text = Vec::new();
        value.write_json(&mut text);
        assert_eq!(json::from_slice::<Value>(&text), Ok(value));
    }

    let request = json::from_slice::<Request>(data).is_ok();
    let batch = json::from_slice::<BatchRequest>(data);
    assert_eq!(request, matches!(batch, Ok(BatchRequest::Single(_))));
});
