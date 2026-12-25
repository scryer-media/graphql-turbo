// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Names that are looked up in a request.

use crate::{Name, hash::IndexMap};

/// Whether two names are the same. Most are short, and a call to compare them takes
/// longer than that does. Two parts of a name that has 4 to 16 bytes are all of it,
/// though some of it may be in both.
#[inline]
pub(crate) fn is_same_name(name: &str, other: &str) -> bool {
    let (name, other) = (name.as_bytes(), other.as_bytes());
    if name.len() != other.len() {
        return false;
    }
    match name.len() {
        0..4 => name.iter().zip(other).all(|(one, two)| one == two),
        4..8 => {
            name.first_chunk::<4>() == other.first_chunk()
                && name.last_chunk::<4>() == other.last_chunk()
        }
        8..=16 => {
            name.first_chunk::<8>() == other.first_chunk()
                && name.last_chunk::<8>() == other.last_chunk()
        }
        _ => name == other,
    }
}

/// Up to how many fields of an input object are found sooner one after the other
/// than by a hash of the name.
const FEW_FIELDS: usize = 8;

/// Where the field of an input object is.
#[inline]
pub(crate) fn position_of_field<V>(fields: &IndexMap<Name, V>, name: &str) -> Option<usize> {
    if fields.len() > FEW_FIELDS {
        return fields.get_index_of(name);
    }
    fields.keys().position(|key| is_same_name(key, name))
}

/// The field of an input object.
#[inline]
pub(crate) fn find_field<'f, V>(fields: &'f IndexMap<Name, V>, name: &str) -> Option<&'f V> {
    let (_, value) = fields.get_index(position_of_field(fields, name)?)?;
    Some(value)
}
