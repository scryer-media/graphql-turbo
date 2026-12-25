// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! An error in an item or a field that may be null stays there.
#![cfg(feature = "resolvers")]
use std::sync::Arc;

use graphql_turbo::*;

struct Coded(bool);

#[Object]
impl Coded {
    async fn value(&self) -> Result<i32> {
        if self.0 { Ok(1) } else { Err("no".into()) }
    }
}

#[derive(SimpleObject)]
struct Held {
    list: Vec<Option<Coded>>,
    one: Option<Coded>,
    boxed: Option<Box<Coded>>,
    shared: Vec<Option<Arc<Coded>>>,
    numbers: Vec<Option<f64>>,
    number: Option<f64>,
    nested: Vec<Option<Vec<Coded>>>,
}

fn held() -> Held {
    Held {
        list: vec![Some(Coded(true)), Some(Coded(false)), None],
        one: Some(Coded(false)),
        boxed: Some(Box::new(Coded(false))),
        shared: vec![
            Some(Arc::new(Coded(false))),
            None,
            Some(Arc::new(Coded(true))),
        ],
        numbers: vec![Some(1.5), Some(f64::NAN), None],
        number: Some(f64::NAN),
        nested: vec![
            Some(vec![Coded(true), Coded(false)]),
            Some(vec![Coded(true)]),
        ],
    }
}

struct Query;

#[Object]
impl Query {
    async fn held(&self) -> Held {
        held()
    }
    async fn list(&self) -> Vec<Option<Coded>> {
        held().list
    }
    async fn many(&self) -> Vec<Option<Held>> {
        vec![Some(held()), None, Some(held())]
    }
    async fn numbers(&self) -> Vec<Option<f64>> {
        held().numbers
    }
    async fn bare(&self) -> Option<Vec<f64>> {
        Some(vec![1.0, f64::NAN])
    }
}

#[tokio::test]
async fn an_error_stays_where_null_may_be() {
    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let one = value!({
        "list": [{ "value": 1 }, null, null],
        "one": null,
        "boxed": null,
        "shared": [null, null, { "value": 1 }],
        "numbers": [1.5, null, null],
        "number": null,
        "nested": [null, [{ "value": 1 }]],
    });
    let fields = "{ list { value } one { value } boxed { value } shared { value } numbers number nested { value } }";
    let response = schema
        .execute(format!(
            "{{ held {fields} many {fields} list {{ value }} numbers bare }}"
        ))
        .await;
    let data = response.data.clone();
    assert_eq!(
        data,
        value!({
            "held": (one.clone()),
            "many": [(one.clone()), null, (one)],
            "list": [{ "value": 1 }, null, null],
            "numbers": [1.5, null, null],
            "bare": null,
        })
    );
    assert_eq!(response.errors.len(), 7 * 3 + 3);
}
