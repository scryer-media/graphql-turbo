// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! A document that passed with the limits of one mode says nothing about those of another.

use futures_util::FutureExt;

use super::*;
use crate::{
    EmptyMutation, EmptySubscription, Object, Request, Response, Schema, SchemaBuilder,
    parser::parse_query,
    validation::{Limits, limit_tests::set_limits},
    value,
};

/// The two orders in which a document can come to be used with the limits of both.
const ORDERS: [[LimitMode; 2]; 2] = [
    [LimitMode::Strict, LimitMode::SafeMax],
    [LimitMode::SafeMax, LimitMode::Strict],
];

type Refusal = Result<(), Vec<(Option<ErrorCode>, Option<ConstValue>)>>;

struct Query;

#[Object(internal)]
impl Query {
    async fn value(&self) -> i32 {
        1
    }
}

fn build() -> SchemaBuilder<Query, EmptyMutation, EmptySubscription> {
    Schema::build(Query, EmptyMutation, EmptySubscription).document_cache(Default::default())
}

/// The code and the `limit` of each error of a request.
fn refusal(response: Response) -> Refusal {
    if response.errors.is_empty() {
        return Ok(());
    }
    let errors = response.errors.into_iter();
    Err(errors
        .map(|err| {
            let limit = err.extensions().get("limit");
            (err.code, limit.cloned())
        })
        .collect())
}

fn refused(code: ErrorCode, limit: usize) -> Refusal {
    Err(vec![(Some(code), Some(value!(limit)))])
}

/// Sends a request that is marked with a mode, which has these limits.
fn send(
    schema: &mut Schema<Query, EmptyMutation, EmptySubscription>,
    request: impl Into<Request>,
    mode: LimitMode,
    limits: Limits,
) -> Refusal {
    set_limits(schema, mode, limits);
    let request = request.into().limit_mode(mode);
    refusal(schema.execute(request).now_or_never().unwrap())
}

fn no_comparisons() -> Limits {
    Limits {
        comparisons: 1,
        ..Limits::default()
    }
}

fn one_selection() -> Limits {
    Limits {
        selections: 1,
        ..Limits::default()
    }
}

#[test]
fn a_document_is_checked_with_the_limits_that_it_did_not_pass() {
    let query = "{ value value }";
    let few_items = Limits {
        document_items: 2,
        ..Limits::default()
    };
    for [first, second] in ORDERS {
        for (tight, code, limit) in [
            // Of the rules, of the costs, and of the parser.
            (no_comparisons(), ErrorCode::TooManyFieldComparisons, 1),
            (one_selection(), ErrorCode::TooManySelections, 1),
            (few_items, ErrorCode::TooManyDocumentItems, 2),
        ] {
            let mut schema = build().finish().unwrap();
            let mut send = |mode, limits| send(&mut schema, query, mode, limits);
            assert_eq!(send(first, Limits::default()), Ok(()));
            // That it was refused is not remembered as if it had passed.
            for _ in 0..2 {
                assert_eq!(send(second, tight), refused(code, limit), "{second:?}");
            }
            assert_eq!(send(first, Limits::default()), Ok(()));
            assert_eq!(send(second, Limits::default()), Ok(()));
        }
    }
}

/// With limits that would refuse it, so that it shows whether they are checked again.
#[test]
fn a_document_that_passed_both_is_checked_for_neither() {
    for [first, second] in ORDERS {
        let mut schema = build().finish().unwrap();
        let mut send = |mode, limits| send(&mut schema, "{ value value }", mode, limits);
        assert_eq!(send(first, Limits::default()), Ok(()));
        assert_eq!(send(first, Limits::default()), Ok(()));
        assert_eq!(send(second, Limits::default()), Ok(()));
        for mode in [first, second] {
            assert_eq!(send(mode, no_comparisons()), Ok(()));
            assert_eq!(send(mode, one_selection()), Ok(()));
        }
    }
}

#[test]
fn the_operations_of_a_document_pass_one_by_one() {
    // Each has one field that is asked for twice. What runs is counted in any case.
    let query = "query A { value value } query B { b: value b: value }";
    let named = |name: &str| Request::new(query).operation_name(name);
    let too_many = || refused(ErrorCode::TooManySelections, 1);
    for [first, second] in ORDERS {
        let mut schema = build().finish().unwrap();
        let mut send = |name, mode, limits| send(&mut schema, named(name), mode, limits);
        // The costs of an operation are kept from the second time on.
        for _ in 0..2 {
            assert_eq!(send("A", first, Limits::default()), Ok(()));
            assert_eq!(send("B", second, Limits::default()), Ok(()));
        }
        assert_eq!(send("A", first, one_selection()), Ok(()));
        assert_eq!(send("B", second, one_selection()), Ok(()));
        assert_eq!(send("B", first, one_selection()), too_many());
        assert_eq!(send("A", second, one_selection()), too_many());
    }
}

#[test]
fn a_document_that_was_not_kept_for_its_limits_is_parsed_with_others() {
    for [first, second] in ORDERS {
        let mut schema = build().finish().unwrap();
        let mut send = |mode, limits| send(&mut schema, "{ value value }", mode, limits);
        let too_many = refused(ErrorCode::TooManyFieldComparisons, 1);
        assert_eq!(send(first, no_comparisons()), too_many);
        assert_eq!(send(second, Limits::default()), Ok(()));
        assert_eq!(send(first, no_comparisons()), too_many);
    }
}

#[cfg(feature = "persisted-queries")]
mod persisted {
    use super::*;
    use crate::persisted_queries::{
        PersistedOperation, PersistedQueries, PersistedQueryManifest, QueryHash,
    };

    const QUERY: &str = "{ value value }";

    /// A request for [`QUERY`] by its hash, with this text.
    fn by_hash(text: &str) -> Request {
        let mut request = Request::new(text);
        let hash = QueryHash::of(QUERY).to_string();
        request.extensions.insert(
            "persistedQuery".to_owned(),
            value!({ "version": 1, "sha256Hash": hash }),
        );
        request
    }

    #[test]
    fn a_query_that_was_registered_is_checked_with_the_limits_that_it_did_not_pass() {
        for [first, second] in ORDERS {
            let mode = PersistedQueries::Automatic { store: None };
            let mut schema = build().persisted_queries(mode).finish().unwrap();
            assert_eq!(
                send(&mut schema, by_hash(QUERY), first, Limits::default()),
                Ok(())
            );
            // There is no text to parse in the second one.
            for text in [QUERY, ""] {
                let mut send = |mode, limits| send(&mut schema, by_hash(text), mode, limits);
                assert_eq!(
                    send(second, no_comparisons()),
                    refused(ErrorCode::TooManyFieldComparisons, 1)
                );
                assert_eq!(
                    send(second, one_selection()),
                    refused(ErrorCode::TooManySelections, 1)
                );
                assert_eq!(send(first, no_comparisons()), Ok(()));
            }
            assert_eq!(
                send(&mut schema, by_hash(""), second, Limits::default()),
                Ok(())
            );
            assert_eq!(
                send(&mut schema, by_hash(""), second, no_comparisons()),
                Ok(())
            );
        }
    }

    #[test]
    fn a_list_passed_the_limits_that_it_was_loaded_with() {
        for [first, second] in ORDERS {
            let mode = PersistedQueries::Allowlist { ad_hoc: false };
            let schema = build().persisted_queries(mode).limit_mode(first);
            let mut schema = schema.finish().unwrap();
            let manifest = PersistedQueryManifest {
                operations: vec![PersistedOperation::new("A", QUERY)],
            };
            // With the limits of the mode of the schema.
            set_limits(&mut schema, first, no_comparisons());
            assert!(schema.load_persisted_queries(manifest.clone()).is_err());
            set_limits(&mut schema, first, Limits::default());
            schema.load_persisted_queries(manifest).unwrap();

            let mut send = |mode, limits| send(&mut schema, by_hash(""), mode, limits);
            assert_eq!(send(first, no_comparisons()), Ok(()));
            assert_eq!(
                send(second, no_comparisons()),
                refused(ErrorCode::TooManyFieldComparisons, 1)
            );
            assert_eq!(send(second, Limits::default()), Ok(()));
            assert_eq!(send(second, no_comparisons()), Ok(()));
        }
    }
}

#[test]
fn the_costs_for_both_modes_are_counted() {
    let measured = |operations: usize| {
        let query = (0..operations).map(|at| format!("query Q{at} {{ value }} "));
        let document = Arc::new(parse_query(query.collect::<String>()).unwrap());
        let text = size::document(&document);
        let known = KnownDocument::measured(
            Passed {
                document,
                misfits: Misfits::None,
                mode: LimitMode::Strict,
                items: 0,
                compared: 0,
            },
            0,
        );
        known.base_size - text
    };
    let each = (measured(200) - measured(100)) / 100;
    assert!(
        each >= 2 * size_of::<(ValidationResult, Measured)>(),
        "{each} bytes"
    );
}
