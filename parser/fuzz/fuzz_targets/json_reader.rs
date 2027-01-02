// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

#![no_main]
//! What reads the JSON of a request, against `serde_json`: a value by itself, and the body
//! of a request or of a list of them. See `client_message` for what comes from a websocket.

use std::fmt::Debug;

use futures_util::FutureExt;
use graphql_turbo::{
    BatchRequest, ParseRequestError, Value,
    http::{RequestOptions, receive_batch_json, receive_json},
    json::{self, ErrorKind, Limited, Reader},
};
use libfuzzer_sys::fuzz_target;
use serde::de::IgnoredAny;

/// How many values there may be: any number, and so few that many texts have more.
const MOST: [usize; 2] = [usize::MAX, 12];

/// How many requests a list may have.
const BATCH: usize = 3;

/// A value alone. The reader takes what the library takes, as the same, and nothing else.
/// This is where it is seen if the reader refuses too much: a body that it refuses is read
/// by the library, which is slower and looks the same.
fn check_value(data: &[u8], most: usize) {
    let reader = Reader::new(data, most);
    let own = reader.as_ref().and_then(Reader::parse::<Value>);
    let library = Limited::from_slice(data, most).ok();
    let library = library.and_then(|text| text.parse::<Value>().ok());
    assert_eq!(own, library);

    // To read past it is to look at it just the same.
    let skipped = reader.as_ref().and_then(Reader::parse::<IgnoredAny>);
    assert_eq!(skipped.is_some(), own.is_some());
}

/// What a request is, without how it is kept.
fn shown(request: &impl Debug) -> String {
    format!("{request:?}")
}

/// The body of a request, which is what `serde_json` makes of it, or refused for the same.
fn check_body(data: &[u8]) {
    let options = RequestOptions::default().max_json_values(usize::MAX);
    let received = receive_batch_json(data, &options.max_batch_size(usize::MAX))
        .now_or_never()
        .unwrap();
    match (&received, json::from_slice::<BatchRequest>(data)) {
        (Ok(received), Ok(expected)) => assert_eq!(shown(received), shown(&expected)),
        (Err(received), Err(expected)) => {
            let why = match received {
                ParseRequestError::InvalidRequest(why) => {
                    assert_ne!(expected.kind(), ErrorKind::Structure);
                    why
                }
                ParseRequestError::NotARequest(why) => {
                    assert_eq!(expected.kind(), ErrorKind::Structure);
                    why
                }
                other => panic!("{other:?} and not {expected:?}"),
            };
            let why = why.downcast_ref::<json::Error>().unwrap();
            assert_eq!(*why, expected);
        }
        (received, expected) => panic!("{received:?} and not {expected:?}"),
    }

    // One alone is the same, and a list is refused there.
    let alone = receive_json(data).now_or_never().unwrap();
    if let Ok(BatchRequest::Single(request)) = &received {
        match alone {
            Ok(alone) => assert_eq!(shown(&alone), shown(request)),
            Err(err) => assert!(
                matches!(err, ParseRequestError::TooManyValues(_)),
                "{err:?}"
            ),
        }
    } else {
        assert!(alone.is_err());
    }

    // With limits it is the same request, or none.
    for most in MOST {
        let options = RequestOptions::default()
            .max_json_values(most)
            .max_batch_size(BATCH);
        let limited = receive_batch_json(data, &options).now_or_never().unwrap();
        match (limited, &received) {
            (Ok(limited), Ok(received)) => {
                assert_eq!(shown(&limited), shown(received));
                assert!(limited.iter().count() <= BATCH);
            }
            (Ok(limited), Err(err)) => panic!("{limited:?}, and without limits {err:?}"),
            (Err(ParseRequestError::TooManyValues(_)), _) => assert_ne!(most, usize::MAX),
            (Err(err), Ok(received)) => {
                assert!(
                    matches!(err, ParseRequestError::BatchTooLarge(_)),
                    "{err:?}"
                );
                assert!(received.iter().count() > BATCH);
            }
            (Err(_), Err(_)) => {}
        }
    }
}

fuzz_target!(|data: &[u8]| {
    for most in MOST {
        check_value(data, most);
    }
    check_body(data);
});
