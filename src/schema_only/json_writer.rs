// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{convert::Infallible, fmt::Display};

use serde_core::Serialize;

use crate::{SerializerError, Value};

/// What a scalar writes its JSON to.
///
/// Without the feature `resolvers` there is never one, as nothing is written.
pub struct JsonWriter(Infallible);

#[allow(missing_docs)]
impl JsonWriter {
    pub fn null(&mut self) {
        match self.0 {}
    }

    pub fn bool(&mut self, _value: bool) {
        match self.0 {}
    }

    pub fn string(&mut self, _value: &str) {
        match self.0 {}
    }

    pub fn int(&mut self, _value: i64) {
        match self.0 {}
    }

    pub fn uint(&mut self, _value: u64) {
        match self.0 {}
    }

    pub fn float(&mut self, _value: f64) -> Result<(), SerializerError> {
        match self.0 {}
    }

    pub fn value(&mut self, _value: &Value) {
        match self.0 {}
    }

    pub fn serialize<T: Serialize + ?Sized>(&mut self, _value: &T) -> Result<(), SerializerError> {
        match self.0 {}
    }

    #[doc(hidden)]
    pub fn display(&mut self, _value: impl Display) {
        match self.0 {}
    }

    #[doc(hidden)]
    pub fn raw(&mut self, _json: &str) {
        match self.0 {}
    }

    #[doc(hidden)]
    pub fn text_mut(&mut self) -> &mut Vec<u8> {
        match self.0 {}
    }
}
