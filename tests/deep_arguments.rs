// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What a dynamic schema adds to a value, a list around a single one or the default of a field,
//! takes no more stack than there is.

#![cfg(feature = "dynamic-schema")]

use futures_util::FutureExt;
use graphql_turbo::{
    ErrorCode, Request, Response, Value, Variables,
    dynamic::{Field, FieldFuture, InputObject, InputValue, Object, Schema, TypeRef},
    value,
};

/// A schema with a field that takes one of the `inputs`.
fn schema(ty: &str, inputs: impl IntoIterator<Item = InputObject>) -> Schema {
    let field = |name: &str| {
        Field::new(name, TypeRef::named(TypeRef::BOOLEAN), |_| {
            FieldFuture::from_value(Some(Value::from(true)))
        })
        .argument(InputValue::new("of", TypeRef::named(ty)))
    };
    let mut schema = Schema::build("Query", None, None).register(
        Object::new("Query")
            .field(field("reads"))
            .field(field("weighs").complexity(|_, child| child + 1)),
    );
    for input in inputs {
        schema = schema.register(input);
    }
    schema.finish().unwrap()
}

#[track_caller]
fn check(response: &Response, is_read: bool) {
    if is_read {
        assert_eq!(response.errors, []);
        return;
    }
    assert_eq!(response.errors.len(), 1);
    let code = Some(ErrorCode::RecursionLimitExceeded);
    assert_eq!(response.errors[0].code, code, "{:?}", response.errors);
}

/// Objects in each other, each of which stands for `lists` lists in each other.
fn nested(lists: usize, objects: usize, is_read: bool) {
    let ty = (0..lists).fold(TypeRef::named("Node"), |ty, _| TypeRef::List(Box::new(ty)));
    let schema = schema(
        "Node",
        [InputObject::new("Node").field(InputValue::new("next", ty))],
    );
    let node = (1..objects).fold(value!({ "next": null }), |next, _| value!({ "next": next }));
    for field in ["reads", "weighs"] {
        let query = format!("query($of: Node) {{ {field}(of: $of) }}");
        let variables = Variables::from_value(value!({ "of": node.clone() }));
        let request = Request::new(query).variables(variables);
        check(&schema.execute(request).now_or_never().unwrap(), is_read);
    }
}

#[test]
fn lists_around_single_values_have_an_end() {
    nested(1, 120, true);
    nested(2, 80, true);
    nested(3, 80, false);
    nested(1000, 2, false);
    nested(1000, 100, false);
}

#[test]
fn defaults_in_defaults_have_an_end() {
    for (last, is_read) in [(200, true), (300, false), (20_000, false)] {
        let inputs = (0..last)
            .map(|at| {
                let next = TypeRef::named(format!("I{}", at + 1));
                let next = InputValue::new("next", next).default_value(value!({}));
                InputObject::new(format!("I{at}")).field(next)
            })
            .chain([InputObject::new(format!("I{last}"))
                .field(InputValue::new("id", TypeRef::named(TypeRef::INT)))]);
        let schema = schema("I0", inputs);
        for query in ["{ reads(of: {}) }", "{ weighs(of: {}) }"] {
            check(&schema.execute(query).now_or_never().unwrap(), is_read);
        }
    }
}
