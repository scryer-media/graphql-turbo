// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What there is of the bytes of a value, whichever type they have.

use graphql_turbo_value::{Bytes, ConstValue, Value};

#[test]
fn bytes_have_one_name() {
    let bytes = Bytes::from(vec![1, 2, 3]);
    assert_eq!(
        (&bytes[..], bytes.as_ref()),
        (&[1, 2, 3][..], &[1, 2, 3][..])
    );
    assert_eq!(Bytes::default().len(), 0);
    let value = ConstValue::Binary(bytes.clone());
    assert_eq!(value, ConstValue::Binary(vec![1, 2, 3].into()));
    assert_eq!(value.to_string(), "[1, 2, 3]");
    assert_eq!(Value::Binary(bytes).to_string(), "[1, 2, 3]");
}
