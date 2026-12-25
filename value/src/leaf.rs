// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Writes values that have nothing in them straight as JSON.

use std::fmt::Display;

use serde_core::{
    Serialize,
    ser::{Error, Impossible, Serializer},
};

use crate::{JsonWriter, serializer::SerializerError};

/// Takes a number, a boolean, a string or `null`. Anything else is refused, and
/// nothing is written then.
pub(crate) struct Leaf<'a>(pub(crate) &'a mut JsonWriter);

type Written = Result<(), SerializerError>;
type Nothing = Impossible<(), SerializerError>;

fn refused<T>() -> Result<T, SerializerError> {
    // Nobody reads the message, so it is not worth an allocation.
    Err(SerializerError::custom(""))
}

macro_rules! integers {
    ($($name:ident $ty:ty => $write:ident $as:ty;)*) => {$(
        fn $name(self, value: $ty) -> Written {
            self.0.$write(<$as>::from(value));
            Ok(())
        }
    )*};
}

impl Serializer for Leaf<'_> {
    type Ok = ();
    type Error = SerializerError;
    type SerializeSeq = Nothing;
    type SerializeTuple = Nothing;
    type SerializeTupleStruct = Nothing;
    type SerializeTupleVariant = Nothing;
    type SerializeMap = Nothing;
    type SerializeStruct = Nothing;
    type SerializeStructVariant = Nothing;

    integers! {
        serialize_i8 i8 => int i64;
        serialize_i16 i16 => int i64;
        serialize_i32 i32 => int i64;
        serialize_i64 i64 => int i64;
        serialize_u8 u8 => uint u64;
        serialize_u16 u16 => uint u64;
        serialize_u32 u32 => uint u64;
        serialize_u64 u64 => uint u64;
    }

    fn serialize_f32(self, value: f32) -> Written {
        self.0.float(value.into())
    }

    fn serialize_f64(self, value: f64) -> Written {
        self.0.float(value)
    }

    fn serialize_bool(self, value: bool) -> Written {
        self.0.bool(value);
        Ok(())
    }

    fn serialize_char(self, _value: char) -> Written {
        refused()
    }

    fn serialize_str(self, value: &str) -> Written {
        self.0.string(value);
        Ok(())
    }

    fn collect_str<T: Display + ?Sized>(self, _value: &T) -> Written {
        // It may need escapes, so it has to be a string first.
        refused()
    }

    fn serialize_bytes(self, _value: &[u8]) -> Written {
        refused()
    }

    fn serialize_none(self) -> Written {
        self.0.null();
        Ok(())
    }

    fn serialize_some<T: Serialize + ?Sized>(self, value: &T) -> Written {
        value.serialize(self)
    }

    fn serialize_unit(self) -> Written {
        self.serialize_none()
    }

    fn serialize_unit_struct(self, _name: &'static str) -> Written {
        self.serialize_none()
    }

    fn serialize_unit_variant(
        self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
    ) -> Written {
        self.serialize_str(variant)
    }

    fn serialize_newtype_struct<T: Serialize + ?Sized>(
        self,
        name: &'static str,
        value: &T,
    ) -> Written {
        if name == crate::rendered::TOKEN {
            return refused();
        }
        value.serialize(self)
    }

    fn serialize_newtype_variant<T: Serialize + ?Sized>(
        self,
        _name: &'static str,
        _index: u32,
        _variant: &'static str,
        _value: &T,
    ) -> Written {
        refused()
    }

    fn serialize_seq(self, _len: Option<usize>) -> Result<Nothing, SerializerError> {
        refused()
    }

    fn serialize_tuple(self, _len: usize) -> Result<Nothing, SerializerError> {
        refused()
    }

    fn serialize_tuple_struct(
        self,
        _name: &'static str,
        _len: usize,
    ) -> Result<Nothing, SerializerError> {
        refused()
    }

    fn serialize_tuple_variant(
        self,
        _name: &'static str,
        _index: u32,
        _variant: &'static str,
        _len: usize,
    ) -> Result<Nothing, SerializerError> {
        refused()
    }

    fn serialize_map(self, _len: Option<usize>) -> Result<Nothing, SerializerError> {
        refused()
    }

    fn serialize_struct(
        self,
        _name: &'static str,
        _len: usize,
    ) -> Result<Nothing, SerializerError> {
        refused()
    }

    fn serialize_struct_variant(
        self,
        _name: &'static str,
        _index: u32,
        _variant: &'static str,
        _len: usize,
    ) -> Result<Nothing, SerializerError> {
        refused()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use serde::Serialize;

    use super::*;
    use crate::to_value;

    #[test]
    fn like_the_value() {
        #[derive(Serialize)]
        struct One<T>(T);
        #[derive(Serialize)]
        struct Unit;
        #[derive(Serialize)]
        enum Kind {
            Plain,
            With(u8),
        }

        fn check(value: impl Serialize) {
            let mut out = JsonWriter::default();
            out.raw("[");
            if out.serialize(&value).is_err() {
                out.null();
            }
            out.raw("]");
            let mut expected = b"[".to_vec();
            to_value(&value)
                .unwrap_or_default()
                .write_json(&mut expected);
            expected.push(b']');
            let mut text = Vec::new();
            out.finish().write_json(&mut text);
            assert_eq!(
                String::from_utf8(text).unwrap(),
                String::from_utf8(expected).unwrap()
            );
        }

        check(One(i64::MIN));
        check(One(u64::MAX));
        check(-1i8);
        check(One(0.1f32));
        check(f64::MAX);
        check(f64::NAN);
        check(One("a \"text\"\n"));
        check(One(Some(true)));
        check(None::<u8>);
        check(Unit);
        check(());
        check('c');
        check(Kind::Plain);
        check(Kind::With(1));
        check(One(vec![1, 2]));
        check((1, "a"));
        check(BTreeMap::from([("a", One(1))]));
        check(std::net::Ipv4Addr::LOCALHOST);
        let mut inner = JsonWriter::default();
        inner.raw("{\"a\": 1.50}");
        check(inner.finish());
    }
}
