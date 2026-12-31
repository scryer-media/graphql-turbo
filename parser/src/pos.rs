// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{
    borrow::{Borrow, BorrowMut},
    cmp::Ordering,
    fmt,
    hash::{Hash, Hasher},
};

use serde_core::{
    Deserialize, Deserializer, Serialize, Serializer,
    de::{Error, IgnoredAny, MapAccess, SeqAccess, Visitor},
    ser::SerializeStruct,
};

/// Original position of an element in source code.
///
/// A line or column past `u32::MAX` is given as that.
///
/// You can serialize and deserialize it to the GraphQL `locations` format
/// ([reference](https://spec.graphql.org/September2026/#sec-Errors)).
#[derive(PartialOrd, Ord, PartialEq, Eq, Clone, Copy, Default, Hash)]
pub struct Pos {
    /// One-based line number.
    pub line: u32,

    /// One-based column number.
    pub column: u32,
}

impl fmt::Debug for Pos {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "Pos({}:{})", self.line, self.column)
    }
}

impl fmt::Display for Pos {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}:{}", self.line, self.column)
    }
}

impl Serialize for Pos {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut pos = serializer.serialize_struct("Pos", 2)?;
        pos.serialize_field("line", &self.line)?;
        pos.serialize_field("column", &self.column)?;
        pos.end()
    }
}

impl<'de> Deserialize<'de> for Pos {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_struct("Pos", &["line", "column"], PosVisitor)
    }
}

struct PosVisitor;

impl<'de> Visitor<'de> for PosVisitor {
    type Value = Pos;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a line and a column")
    }

    // Formats without names give the fields in their order.
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Pos, A::Error> {
        let line = seq.next_element()?;
        let column = seq.next_element()?;
        pos_of(line, column)
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Pos, A::Error> {
        let (mut line, mut column) = (None, None);
        while let Some(key) = map.next_key::<String>()? {
            let (field, name) = match key.as_str() {
                "line" => (&mut line, "line"),
                "column" => (&mut column, "column"),
                _ => {
                    map.next_value::<IgnoredAny>()?;
                    continue;
                }
            };
            if field.replace(map.next_value()?).is_some() {
                return Err(A::Error::duplicate_field(name));
            }
        }
        pos_of(line, column)
    }
}

fn pos_of<E: Error>(line: Option<u32>, column: Option<u32>) -> Result<Pos, E> {
    Ok(Pos {
        line: line.ok_or_else(|| E::missing_field("line"))?,
        column: column.ok_or_else(|| E::missing_field("column"))?,
    })
}

impl From<(u32, u32)> for Pos {
    fn from((line, column): (u32, u32)) -> Self {
        Self { line, column }
    }
}

/// An AST node that stores its original position.
#[derive(Debug, Clone, Copy, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Positioned<T: ?Sized> {
    /// The position of the node.
    pub pos: Pos,
    /// The node itself.
    pub node: T,
}

impl<T> Positioned<T> {
    /// Create a new positioned node from the node and its position.
    #[must_use]
    pub const fn new(node: T, pos: Pos) -> Positioned<T> {
        Positioned { pos, node }
    }

    /// Get the inner node.
    ///
    /// This is most useful in callback chains where `Positioned::into_inner` is
    /// easier to read than `|positioned| positioned.node`.
    #[inline]
    pub fn into_inner(self) -> T {
        self.node
    }

    /// Create a new positioned node with the same position as this one.
    #[must_use]
    pub fn position_node<U>(&self, other: U) -> Positioned<U> {
        Positioned::new(other, self.pos)
    }

    /// Map the inner value of this positioned node.
    #[must_use]
    pub fn map<U>(self, f: impl FnOnce(T) -> U) -> Positioned<U> {
        Positioned::new(f(self.node), self.pos)
    }
}

impl<T: fmt::Display> fmt::Display for Positioned<T> {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        self.node.fmt(f)
    }
}
impl<T: PartialEq> PartialEq for Positioned<T> {
    fn eq(&self, other: &Self) -> bool {
        self.node == other.node
    }
}
impl<T: Eq> Eq for Positioned<T> {}
impl<T: PartialOrd> PartialOrd for Positioned<T> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        self.node.partial_cmp(&other.node)
    }
}
impl<T: Ord> Ord for Positioned<T> {
    fn cmp(&self, other: &Self) -> Ordering {
        self.node.cmp(&other.node)
    }
}
impl<T: Hash> Hash for Positioned<T> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.node.hash(state)
    }
}

impl Borrow<str> for Positioned<String> {
    fn borrow(&self) -> &str {
        self.node.as_str()
    }
}

impl BorrowMut<str> for Positioned<String> {
    fn borrow_mut(&mut self) -> &mut str {
        self.node.as_mut_str()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pos_as_json() {
        let read = |json| serde_json::from_str::<Pos>(json).map_err(|err| err.to_string());
        let pos = Pos { line: 3, column: 7 };
        assert_eq!(
            serde_json::to_string(&pos).unwrap(),
            r#"{"line":3,"column":7}"#
        );
        for json in [
            r#"{"line":3,"column":7}"#,
            r#"{"column":7,"extra":[{}],"li\u006ee":3}"#,
            "[3,7]",
        ] {
            assert_eq!(read(json), Ok(pos), "{json}");
        }
        for (json, message) in [
            (r#"{"line":3}"#, "missing field `column`"),
            (r#"{"line":3,"line":3}"#, "duplicate field `line`"),
            ("[3]", "missing field `column`"),
            ("[3,7,1]", "trailing characters"),
            ("3", "a line and a column"),
            (r#"{"line":-1,"column":7}"#, "u32"),
        ] {
            assert!(read(json).unwrap_err().contains(message), "{json}");
        }
    }
}
