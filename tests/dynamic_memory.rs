// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! How much memory the lists of a dynamic schema take. On its own, since it counts every
//! allocation of the thread.

#![cfg(feature = "dynamic-schema")]

use futures_util::FutureExt;
use graphql_turbo::{
    Value,
    dynamic::{Field, FieldFuture, FieldValue, Object, Schema, TypeRef},
};

#[allow(dead_code, unsafe_code)] // Only the peak is looked at.
#[path = "support/counting.rs"]
mod counting;

const ITEMS: usize = 50_000;

fn list<'a>(items: impl IntoIterator<Item = FieldValue<'static>>) -> FieldFuture<'a> {
    FieldFuture::Value(Some(FieldValue::list(items)))
}

fn numbers() -> impl Iterator<Item = Value> {
    (0..ITEMS).map(|at| Value::from(at % 10))
}

fn schema() -> Schema {
    let ints = || TypeRef::named_nn_list_nn(TypeRef::INT);
    let row = Object::new("Row").field(Field::new("a", TypeRef::named_nn(TypeRef::INT), |ctx| {
        let of = ctx.parent_value.as_value().cloned();
        FieldFuture::from_value(of)
    }));
    let query = Object::new("Query")
        .field(Field::new("ints", ints(), |_| {
            list(numbers().map(FieldValue::value))
        }))
        .field(Field::new("json", ints(), |_| {
            FieldFuture::from_value(Some(Value::List(numbers().collect())))
        }))
        .field(Field::new(
            "strings",
            TypeRef::named_nn_list_nn(TypeRef::STRING),
            |_| list((0..ITEMS).map(|_| FieldValue::value("0123456789"))),
        ))
        .field(Field::new("rows", TypeRef::named_nn_list_nn("Row"), |_| {
            list(numbers().map(FieldValue::value))
        }))
        .field(Field::new(
            "nested",
            TypeRef::NonNull(Box::new(TypeRef::List(Box::new(ints())))),
            |_| {
                let inner = |at| FieldValue::list([FieldValue::value(at % 10)]);
                list((0..ITEMS).map(inner))
            },
        ));
    let schema = Schema::build("Query", None, None).register(row);
    schema.register(query).finish().unwrap()
}

/// How long the response is, and the most memory that it took.
fn run(schema: &Schema, query: &str) -> (usize, usize) {
    // What is kept for each type is there after the first time.
    let _ = schema.execute("{ __typename }").now_or_never();
    let start = counting::Start::now();
    let response = schema.execute(query).now_or_never().unwrap();
    assert!(response.is_ok(), "{:?}", response.errors);
    let len = response.into_json_text().len();
    (len, usize::try_from(start.cost().peak).unwrap())
}

/// The items are what the resolver made. Beside them there is the text of the response
/// only, whose buffer may be twice as large and is copied when it grows.
#[test]
fn a_list_takes_little_more_than_its_items_and_its_text() {
    const ITEM: usize = size_of::<FieldValue<'_>>();
    let schema = schema();
    for (query, given) in [
        ("{ ints }", ITEM),
        ("{ json }", size_of::<Value>()),
        ("{ strings }", ITEM + 10),
        ("{ rows { a } }", ITEM),
        // Each of the inner lists has one item.
        ("{ nested }", 2 * ITEM),
    ] {
        let (len, peak) = run(&schema, query);
        let beside = (peak - ITEMS * given) as f64 / ITEMS as f64;
        let text = len as f64 / ITEMS as f64;
        println!("{query}: {given} given, {text:.1} of text, {beside:.1} beside");
        assert!(beside <= 2.0 * text + 1.0, "{query}: {beside:.1}");
    }
}
