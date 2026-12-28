// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What a request takes is bounded by the limits of the schema and by its own length,
//! whatever it asks for.

#![cfg(feature = "resolvers")]

use futures_util::StreamExt;
use graphql_turbo::*;

#[allow(dead_code, unsafe_code)]
#[path = "support/counting.rs"]
mod counting;
#[path = "support/hostile.rs"]
mod hostile;
#[path = "support/hostile_schema.rs"]
mod hostile_schema;

use counting::{Cost, Start};
use hostile::{Document, Outcome, limits};
use hostile_schema::Work;

async fn run(document: &Document) -> (Vec<Response>, Cost, Work) {
    let work = Work::default();
    let schema = hostile_schema::schema();
    let request = document.request().data(work.clone());
    let start = Start::now();
    let responses = if document.is_subscription() {
        schema.execute_stream(request).collect().await
    } else {
        vec![schema.execute(request).await]
    };
    (responses, start.cost(), work)
}

/// How much of a response is not counted yet at most when it is found to be too long.
const UNCOUNTED: usize = 64 * 1024;

/// How many fields and items wait at once.
const WAITING: usize = 16 * 1024;

/// What a document may take.
struct Bounds {
    /// Of one response.
    bytes: usize,
    /// Of the errors of one response that has no data.
    refusal: usize,
    allocations: usize,
    /// The most memory at once.
    peak: usize,
    /// Of resolvers.
    calls: usize,
    /// The input values that resolvers get.
    values: usize,
}

impl Bounds {
    /// `answers` is how many responses there are. Only a subscription has more than one,
    /// and each of them has the limits for itself.
    fn of(document: &Document, answers: usize) -> Self {
        let len = document.len();
        // Only documents with this field have resolvers that wait.
        let waiting = if document.query.contains("later") {
            WAITING
        } else {
            0
        };
        // Work goes on until the text that is not counted yet is.
        let written = limits::RESPONSE_BYTES + UNCOUNTED;
        Self {
            // The limit is exact for the data. It is reached with one of the errors, and
            // the path of that is no longer than the document. The rest is for the error
            // that says so.
            bytes: written + len + 1_024,
            // An error of the validation has names from the document, which are cut off.
            refusal: (limits::VALIDATION_ERRORS + 1) * 512,
            // A few to start with. Then not more than one for each byte of the document,
            // two for each selection, one for each input value, and one for each 4 bytes
            // of the response.
            allocations: 100
                + len
                + answers * (2 * limits::SELECTIONS + limits::INPUT_VALUES + written / 4),
            // The document, which has 1 byte for what takes 64 here at most, the plan of
            // its selections, the input values, the text with room to grow, and the
            // futures of what waits.
            peak: 8 * 1_024
                + 64 * len
                + 256 * limits::SELECTIONS
                + 64 * limits::INPUT_VALUES
                + answers * 4 * written
                + 2_560 * waiting,
            // A field has 8 bytes of the response at least: a name of one letter, a value of
            // one, 4 of punctuation, and 2 for the object that it is in. So as many may wait
            // before there is any text. Then all fields of the object with the last of them
            // are begun, and one item in each list that it is in, which the document has.
            calls: answers * (written / 8) + if waiting > 0 { len } else { 0 },
            // What the request has itself is beyond the limit, once for its text and once
            // for its variables.
            values: answers * (limits::INPUT_VALUES + 2 * len),
        }
    }
}

/// Checks all that is true of any document.
#[track_caller]
fn check(document: &Document, responses: &[Response], cost: Cost, work: &Work) {
    let Document { shape, size, .. } = document;
    let what = format!("{shape}, {size}");
    let bounds = Bounds::of(document, responses.len());
    let at_most = |name: &str, is: usize, most: usize| {
        assert!(is <= most, "{what}: {is} {name}, and not {most}");
    };
    at_most("allocations", cost.allocations as usize, bounds.allocations);
    at_most("bytes at once", cost.peak as usize, bounds.peak);
    at_most("calls", work.calls(), bounds.calls);
    at_most("input values", work.values(), bounds.values);
    assert!(!responses.is_empty(), "{what}");
    for response in responses {
        let data = serde_json::to_string(&response.data).unwrap();
        let errors = serde_json::to_string(&response.errors).unwrap();
        // This one is without anything that is not counted.
        at_most("bytes of data", data.len(), limits::RESPONSE_BYTES);
        at_most("bytes", data.len() + errors.len(), bounds.bytes);
        if work.calls() == 0 {
            at_most("bytes of errors", errors.len(), bounds.refusal);
        }
        for error in &response.errors {
            // The only error that is not of the library is that of `Item::broken`.
            assert!(
                error.code.is_some() || error.message == "no",
                "{what}: {error:?}"
            );
        }
    }
}

/// How it ended, as the documents have it.
fn outcome(responses: &[Response]) -> Outcome {
    let mut errors = responses.iter().flat_map(|response| &response.errors);
    match errors.next() {
        None => Outcome::Data,
        Some(error) => error.code.map_or(Outcome::Broken, Outcome::Refused),
    }
}

#[tokio::test]
async fn a_document_takes_so_much_only() {
    let mut random = Vec::new();
    for document in hostile::documents() {
        let (responses, cost, work) = run(&document).await;
        check(&document, &responses, cost, &work);
        let is = outcome(&responses);
        if document.outcome == Outcome::Either {
            random.push(is);
        } else {
            let Document { shape, size, .. } = document;
            assert_eq!(is, document.outcome, "{shape}, {size}");
        }
    }
    // The random ones are of use only if a good part of them is resolved, and another is not.
    let resolved = random.iter().filter(|it| **it == Outcome::Data).count();
    assert!((75..225).contains(&resolved), "{resolved}");
}

/// What waits has no text yet, so it does not count towards the response. There are only so
/// many that do.
#[tokio::test]
async fn lists_that_wait_take_so_much_only() {
    for levels in [3, 4] {
        let document = hostile::waiting_lists(levels);
        let (responses, cost, work) = run(&document).await;
        check(&document, &responses, cost, &work);
        assert_eq!(outcome(&responses), document.outcome);
    }
}
