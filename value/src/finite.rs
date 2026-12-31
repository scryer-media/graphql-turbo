// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Finds a float that JSON has no text for in what a type serializes as, and whether there
//! is room for all of it.

use std::fmt::{self, Display};

use serde_core::{
    Serialize,
    ser::{
        self, SerializeMap, SerializeSeq, SerializeStruct, SerializeStructVariant, SerializeTuple,
        SerializeTupleStruct, SerializeTupleVariant, Serializer,
    },
};

use crate::room;

/// Whether every float in it is finite, and there is [`room`] for the JSON. The libraries
/// write `null` for a float that is not, and write as much as there is. What a type fails
/// with itself is not for here: writing it fails too.
pub(crate) fn can_be_written<T: Serialize + ?Sized>(value: &T) -> bool {
    !matches!(value.serialize(Finite), Err(Stop::NotFinite | Stop::NoRoom))
}

fn take(bytes: usize) -> Seen {
    if room::take(bytes) {
        Ok(())
    } else {
        Err(Stop::NoRoom)
    }
}

/// Why the search ended early.
#[derive(Debug)]
enum Stop {
    NotFinite,
    NoRoom,
    Custom,
}

impl Display for Stop {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("not serialized")
    }
}

impl std::error::Error for Stop {}

impl ser::Error for Stop {
    fn custom<T: Display>(_msg: T) -> Self {
        Self::Custom
    }
}

/// Looks at floats, counts and writes nothing.
struct Finite;

type Seen<T = ()> = Result<T, Stop>;

macro_rules! passed {
    ($($name:ident $ty:ty, $bytes:expr;)*) => {$(
        #[inline]
        fn $name(self, value: $ty) -> Seen {
            take($bytes(value))
        }
    )*};
}

impl Serializer for Finite {
    type Ok = ();
    type Error = Stop;
    type SerializeSeq = Self;
    type SerializeTuple = Self;
    type SerializeTupleStruct = Self;
    type SerializeTupleVariant = Self;
    type SerializeMap = Self;
    type SerializeStruct = Self;
    type SerializeStructVariant = Self;

    passed! {
        serialize_bool bool, |_| 4;
        serialize_i8 i8, |_| 1;
        serialize_i16 i16, |_| 1;
        serialize_i32 i32, |_| 1;
        serialize_i64 i64, |_| 1;
        serialize_i128 i128, |_| 1;
        serialize_u8 u8, |_| 1;
        serialize_u16 u16, |_| 1;
        serialize_u32 u32, |_| 1;
        serialize_u64 u64, |_| 1;
        serialize_u128 u128, |_| 1;
        serialize_char char, |_| 3;
        serialize_str &str, |text: &str| text.len() + 2;
        serialize_bytes &[u8], |bytes: &[u8]| bytes.len().saturating_mul(2);
        serialize_unit_struct &'static str, |_| 4;
    }

    #[inline]
    fn serialize_f32(self, value: f32) -> Seen {
        self.serialize_f64(value.into())
    }

    #[inline]
    fn serialize_f64(self, value: f64) -> Seen {
        if value.is_finite() {
            take(1)
        } else {
            Err(Stop::NotFinite)
        }
    }

    #[inline]
    fn collect_str<T: Display + ?Sized>(self, _value: &T) -> Seen {
        // How long the text is, only writing it tells. These are dates and the like.
        take(2)
    }

    #[inline]
    fn serialize_none(self) -> Seen {
        take(4)
    }

    #[inline]
    fn serialize_some<T: Serialize + ?Sized>(self, value: &T) -> Seen {
        value.serialize(self)
    }

    #[inline]
    fn serialize_unit(self) -> Seen {
        take(4)
    }

    #[inline]
    fn serialize_unit_variant(
        self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
    ) -> Seen {
        take(variant.len() + 2)
    }

    #[inline]
    fn serialize_newtype_struct<T: Serialize + ?Sized>(
        self,
        name: &'static str,
        value: &T,
    ) -> Seen {
        // It is JSON already.
        if name == crate::rendered::TOKEN {
            return Ok(());
        }
        value.serialize(self)
    }

    #[inline]
    fn serialize_newtype_variant<T: Serialize + ?Sized>(
        self,
        _name: &'static str,
        _index: u32,
        _variant: &'static str,
        value: &T,
    ) -> Seen {
        take(1)?;
        value.serialize(self)
    }

    #[inline]
    fn serialize_seq(self, _len: Option<usize>) -> Seen<Self> {
        Ok(self)
    }

    #[inline]
    fn serialize_tuple(self, _len: usize) -> Seen<Self> {
        Ok(self)
    }

    #[inline]
    fn serialize_tuple_struct(self, _name: &'static str, _len: usize) -> Seen<Self> {
        Ok(self)
    }

    #[inline]
    fn serialize_tuple_variant(
        self,
        _name: &'static str,
        _index: u32,
        _variant: &'static str,
        _len: usize,
    ) -> Seen<Self> {
        Ok(self)
    }

    #[inline]
    fn serialize_map(self, _len: Option<usize>) -> Seen<Self> {
        Ok(self)
    }

    #[inline]
    fn serialize_struct(self, name: &'static str, _len: usize) -> Seen<Self> {
        // The text of a library's own number or JSON is written without quotes.
        if name.starts_with("$serde_json::private::") || name.starts_with("$sonic_rs::") {
            room::give_back(3);
        }
        Ok(self)
    }

    #[inline]
    fn serialize_struct_variant(
        self,
        _name: &'static str,
        _index: u32,
        _variant: &'static str,
        _len: usize,
    ) -> Seen<Self> {
        Ok(self)
    }
}

macro_rules! items {
    ($($compound:ident $item:ident $(($name:ty))?;)*) => {$(
        impl $compound for Finite {
            type Ok = ();
            type Error = Stop;

            #[inline]
            fn $item<T: Serialize + ?Sized>(&mut self, $(_name: $name,)? value: &T) -> Seen {
                // At least a comma or a bracket.
                take(1)?;
                value.serialize(Self)
            }

            #[inline]
            fn end(self) -> Seen {
                Ok(())
            }
        }
    )*};
}

items! {
    SerializeSeq serialize_element;
    SerializeTuple serialize_element;
    SerializeTupleStruct serialize_field;
    SerializeTupleVariant serialize_field;
    SerializeStruct serialize_field (&'static str);
    SerializeStructVariant serialize_field (&'static str);
}

impl SerializeMap for Finite {
    type Ok = ();
    type Error = Stop;

    #[inline]
    fn serialize_key<T: Serialize + ?Sized>(&mut self, key: &T) -> Seen {
        take(2)?;
        key.serialize(Self)
    }

    #[inline]
    fn serialize_value<T: Serialize + ?Sized>(&mut self, value: &T) -> Seen {
        value.serialize(Self)
    }

    #[inline]
    fn end(self) -> Seen {
        Ok(())
    }
}
