// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! A value that was read from JSON, and how to look at what is in it.
//!
//! It is flat: one list has all values in the order of the text, and one string has all texts.
//! So what is made for a value does not grow with how many values are in it, and a question
//! about one is a look at its place in the list. What reads JSON fills the same one.
//!
//! A [`ConstValue`] can be looked at in the same way: the default of a variable is one, and so
//! are variables that a program sets.

#[cfg(feature = "json")]
pub(crate) mod fill;

use crate::{ConstValue, Name, Number, hash::IndexMap};

/// What a value is.
#[doc(hidden)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Null,
    Boolean,
    Number,
    String,
    /// No value that was read from JSON is one of these. The default of a variable can be.
    Enum,
    List,
    Object,
    /// Bytes, or JSON that is written already.
    Opaque,
}

/// What a value is, with the value itself if nothing else is in it.
#[doc(hidden)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Seen<'a> {
    Null,
    Boolean(bool),
    Number(Number),
    String(&'a str),
    /// No value that was read from JSON is one of these. The default of a variable can be.
    Enum(&'a str),
    List,
    Object,
    /// Bytes, or JSON that is written already.
    Opaque,
}

/// How many bytes of a text weigh as much as a value does, for [`Node::weight`].
#[doc(hidden)]
pub const BYTES_PER_VALUE: usize = 64;

/// One value, or the name of a field.
///
/// What is in a list or an object comes right after it: its items, or a name and a value for
/// each field.
// Without JSON there is nothing that makes one.
#[cfg_attr(not(feature = "json"), allow(dead_code))]
#[derive(Clone, Copy, Debug, PartialEq)]
enum Entry {
    Null,
    Boolean(bool),
    Unsigned(u64),
    /// Always less than zero.
    Negative(i64),
    /// Always finite. Zero has no sign, and is the one of [`Number::visited_f64`].
    Float(f64),
    /// A string, or a name.
    Text(Span),
    List(Extent),
    Object(Extent),
}

const _: () = assert!(size_of::<Entry>() == 16);

/// Where a text is in [`Flat::text`].
#[derive(Clone, Copy, Debug, PartialEq)]
struct Span {
    start: u32,
    len: u32,
}

/// What is in a list or an object.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Extent {
    /// How many items or fields it has.
    len: u32,
    /// How many entries come after it that are in it, at any depth.
    below: u32,
    /// How often [`BYTES_PER_VALUE`] bytes are in one of the texts and names in it.
    steps: u32,
}

/// Values as they were read.
///
/// A value, a name and a byte of a text each took at least a byte of the JSON, so there are no
/// more entries, and no more bytes in `text`, than the JSON has bytes.
#[derive(Clone, Debug, Default)]
#[cfg_attr(test, derive(PartialEq))]
struct Flat {
    /// The first one is the value, and the others are in it.
    entries: Vec<Entry>,
    /// All strings and names, without their escapes.
    text: String,
    /// Where the names of the outermost object are, in the order of the names. It is empty if
    /// that one has few.
    names: Vec<u32>,
}

impl Flat {
    #[inline(always)]
    fn entry(&self, at: u32) -> Entry {
        // There is one wherever anything asks.
        self.entries
            .get(at as usize)
            .copied()
            .unwrap_or(Entry::Null)
    }

    #[inline]
    fn text(&self, span: Span) -> &str {
        let start = span.start as usize;
        self.text
            .get(start..start + span.len as usize)
            .unwrap_or_default()
    }

    /// The name that is there.
    #[inline]
    fn name(&self, at: u32) -> &str {
        match self.entry(at) {
            Entry::Text(span) => self.text(span),
            _ => "",
        }
    }

    /// The place after a value and all that is in it.
    #[inline(always)]
    fn after(&self, at: u32) -> u32 {
        match self.entry(at) {
            Entry::List(extent) | Entry::Object(extent) => at + 1 + extent.below,
            _ => at + 1,
        }
    }

    /// Where the value of a field is that the outermost object has.
    fn find(&self, name: &str) -> Option<u32> {
        if self.names.is_empty() {
            let (at, _) = Node(Place::Flat(self, 0)).find(name)?;
            return Some(at);
        }
        let found = self.names.binary_search_by(|at| self.name(*at).cmp(name));
        Some(self.names.get(found.ok()?)? + 1)
    }
}

/// A value that was read.
#[doc(hidden)]
#[derive(Clone)]
#[cfg_attr(test, derive(Debug))]
pub struct Document(Form);

#[derive(Clone)]
#[cfg_attr(test, derive(Debug))]
enum Form {
    Value(ConstValue),
    #[cfg_attr(not(feature = "json"), allow(dead_code))]
    Flat(Flat),
}

impl From<ConstValue> for Document {
    #[inline]
    fn from(value: ConstValue) -> Self {
        Self(Form::Value(value))
    }
}

impl Document {
    /// The value, to look at it.
    #[inline]
    #[must_use]
    pub fn root(&self) -> Node<'_> {
        Node(match &self.0 {
            Form::Value(value) => Place::Value(value),
            Form::Flat(flat) => Place::Flat(flat, 0),
        })
    }

    /// The value of a field of an object, however many it has: a query can ask for one as
    /// often as it likes.
    #[inline]
    #[must_use]
    pub fn field(&self, name: &str) -> Option<Node<'_>> {
        match &self.0 {
            Form::Value(value) => Node::from(value).field(name),
            Form::Flat(flat) => Some(Node(Place::Flat(flat, flat.find(name)?))),
        }
    }

    /// The value as a [`ConstValue`].
    #[must_use]
    pub fn into_value(self) -> ConstValue {
        match self.0 {
            Form::Value(value) => value,
            Form::Flat(flat) => Node(Place::Flat(&flat, 0)).to_value(),
        }
    }
}

/// A value in a [`Document`], or any other [`ConstValue`].
#[doc(hidden)]
#[derive(Clone, Copy)]
pub struct Node<'a>(Place<'a>);

#[derive(Clone, Copy)]
enum Place<'a> {
    Value(&'a ConstValue),
    /// The entry that is there.
    Flat(&'a Flat, u32),
}

impl<'a> From<&'a ConstValue> for Node<'a> {
    #[inline]
    fn from(value: &'a ConstValue) -> Self {
        Self(Place::Value(value))
    }
}

/// Up to how many fields are found sooner one after the other than by a hash of the name.
const FEW_FIELDS: usize = 8;

impl<'a> Node<'a> {
    /// The [`ConstValue`] that this is, if it is one already.
    #[inline]
    #[must_use]
    pub fn as_value(self) -> Option<&'a ConstValue> {
        match self.0 {
            Place::Value(value) => Some(value),
            Place::Flat(..) => None,
        }
    }

    /// A copy of it, which is what is read from the same text as a [`ConstValue`].
    #[must_use]
    pub fn to_value(self) -> ConstValue {
        if let Place::Value(value) = self.0 {
            return value.clone();
        }
        // Loops, as this calls itself for each level.
        match self.seen() {
            Seen::Null | Seen::Opaque => ConstValue::Null,
            Seen::Boolean(value) => ConstValue::Boolean(value),
            Seen::Number(value) => ConstValue::Number(value),
            Seen::String(value) => ConstValue::String(value.to_owned()),
            Seen::Enum(value) => ConstValue::Enum(Name::new(value)),
            Seen::List => {
                let items = self.items();
                let mut values = Vec::with_capacity(items.len());
                for item in items {
                    values.push(item.to_value());
                }
                ConstValue::List(values)
            }
            Seen::Object => {
                let mut fields = IndexMap::default();
                fields.reserve_exact(self.len_of_fields());
                for (name, value) in self.fields() {
                    fields.insert(Name::new(name), value.to_value());
                }
                ConstValue::Object(fields)
            }
        }
    }

    /// How much it counts as an input value: one for each value and name that is in it, and
    /// one more for each [`BYTES_PER_VALUE`] bytes of a text. This was added up when it was
    /// read. `None` for a [`ConstValue`], which has nobody who did.
    #[inline]
    #[must_use]
    pub fn weight(self) -> Option<usize> {
        let Place::Flat(flat, at) = self.0 else {
            return None;
        };
        Some(match flat.entry(at) {
            Entry::Text(span) => 1 + span.len as usize / BYTES_PER_VALUE,
            Entry::List(extent) | Entry::Object(extent) => {
                1 + extent.below as usize + extent.steps as usize
            }
            Entry::Null
            | Entry::Boolean(_)
            | Entry::Unsigned(_)
            | Entry::Negative(_)
            | Entry::Float(_) => 1,
        })
    }

    /// What it is, for one who needs no more than that.
    #[inline]
    #[must_use]
    pub fn kind(self) -> Kind {
        match self.0 {
            Place::Value(value) => match value {
                ConstValue::Null => Kind::Null,
                ConstValue::Boolean(_) => Kind::Boolean,
                ConstValue::Number(_) => Kind::Number,
                ConstValue::String(_) => Kind::String,
                ConstValue::Enum(_) => Kind::Enum,
                ConstValue::List(_) => Kind::List,
                ConstValue::Object(_) => Kind::Object,
                ConstValue::Binary(_) => Kind::Opaque,
                #[cfg(feature = "json")]
                ConstValue::Rendered(_) => Kind::Opaque,
            },
            Place::Flat(flat, at) => match flat.entry(at) {
                Entry::Null => Kind::Null,
                Entry::Boolean(_) => Kind::Boolean,
                Entry::Unsigned(_) | Entry::Negative(_) | Entry::Float(_) => Kind::Number,
                Entry::Text(_) => Kind::String,
                Entry::List(_) => Kind::List,
                Entry::Object(_) => Kind::Object,
            },
        }
    }

    /// What it is, and the value.
    #[inline]
    #[must_use]
    pub fn seen(self) -> Seen<'a> {
        match self.0 {
            Place::Value(value) => match value {
                ConstValue::Null => Seen::Null,
                ConstValue::Boolean(value) => Seen::Boolean(*value),
                ConstValue::Number(value) => Seen::Number(*value),
                ConstValue::String(value) => Seen::String(value),
                ConstValue::Enum(value) => Seen::Enum(value),
                ConstValue::List(_) => Seen::List,
                ConstValue::Object(_) => Seen::Object,
                ConstValue::Binary(_) => Seen::Opaque,
                #[cfg(feature = "json")]
                ConstValue::Rendered(_) => Seen::Opaque,
            },
            Place::Flat(flat, at) => match flat.entry(at) {
                Entry::Null => Seen::Null,
                Entry::Boolean(value) => Seen::Boolean(value),
                Entry::Unsigned(value) => Seen::Number(value.into()),
                Entry::Negative(value) => Seen::Number(value.into()),
                // It is finite.
                Entry::Float(value) => Number::visited_f64(value).map_or(Seen::Null, Seen::Number),
                Entry::Text(span) => Seen::String(flat.text(span)),
                Entry::List(_) => Seen::List,
                Entry::Object(_) => Seen::Object,
            },
        }
    }

    #[inline]
    #[must_use]
    pub fn is_null(self) -> bool {
        match self.0 {
            Place::Value(value) => matches!(value, ConstValue::Null),
            Place::Flat(flat, at) => matches!(flat.entry(at), Entry::Null),
        }
    }

    #[inline]
    #[must_use]
    pub fn is_list(self) -> bool {
        match self.0 {
            Place::Value(value) => matches!(value, ConstValue::List(_)),
            Place::Flat(flat, at) => matches!(flat.entry(at), Entry::List(_)),
        }
    }

    #[inline]
    #[must_use]
    pub fn is_object(self) -> bool {
        match self.0 {
            Place::Value(value) => matches!(value, ConstValue::Object(_)),
            Place::Flat(flat, at) => matches!(flat.entry(at), Entry::Object(_)),
        }
    }

    /// The text of a string.
    #[inline]
    #[must_use]
    pub fn text(self) -> Option<&'a str> {
        match self.0 {
            Place::Value(ConstValue::String(value)) => Some(value),
            Place::Value(_) => None,
            Place::Flat(flat, at) => match flat.entry(at) {
                Entry::Text(span) => Some(flat.text(span)),
                _ => None,
            },
        }
    }

    /// The text of a string, or the name of an enum value.
    #[inline]
    #[must_use]
    pub fn name(self) -> Option<&'a str> {
        match self.0 {
            Place::Value(ConstValue::Enum(value)) => Some(value),
            _ => self.text(),
        }
    }

    #[inline]
    #[must_use]
    pub fn boolean(self) -> Option<bool> {
        match self.0 {
            Place::Value(ConstValue::Boolean(value)) => Some(*value),
            Place::Value(_) => None,
            Place::Flat(flat, at) => match flat.entry(at) {
                Entry::Boolean(value) => Some(value),
                _ => None,
            },
        }
    }

    #[inline]
    #[must_use]
    pub fn number(self) -> Option<Number> {
        match self.0 {
            Place::Value(ConstValue::Number(value)) => Some(*value),
            Place::Value(_) => None,
            Place::Flat(flat, at) => match flat.entry(at) {
                Entry::Unsigned(value) => Some(value.into()),
                Entry::Negative(value) => Some(value.into()),
                Entry::Float(value) => Number::visited_f64(value),
                _ => None,
            },
        }
    }

    /// The `f64` closest to a number.
    #[inline]
    #[must_use]
    pub fn float(self) -> Option<f64> {
        match self.0 {
            Place::Value(ConstValue::Number(value)) => value.as_f64(),
            Place::Value(_) => None,
            Place::Flat(flat, at) => match flat.entry(at) {
                Entry::Unsigned(value) => Some(value as f64),
                Entry::Negative(value) => Some(value as f64),
                Entry::Float(value) => Some(value),
                _ => None,
            },
        }
    }

    /// The items of a list, and none for anything else.
    #[inline]
    #[must_use]
    pub fn items(self) -> Items<'a> {
        Items(match self.0 {
            Place::Value(ConstValue::List(items)) => Row::Values(items.iter()),
            Place::Value(_) => Row::Values([].iter()),
            Place::Flat(flat, at) => Row::Flat(Walk {
                flat,
                next: at + 1,
                left: match flat.entry(at) {
                    Entry::List(extent) => extent.len,
                    _ => 0,
                },
            }),
        })
    }

    /// How many fields an object has, and none for anything else.
    #[inline]
    #[must_use]
    pub fn len_of_fields(self) -> usize {
        match self.0 {
            Place::Value(ConstValue::Object(fields)) => fields.len(),
            Place::Value(_) => 0,
            Place::Flat(flat, at) => match flat.entry(at) {
                Entry::Object(extent) => extent.len as usize,
                _ => 0,
            },
        }
    }

    /// The fields of an object, and none for anything else.
    #[inline]
    #[must_use]
    pub fn fields(self) -> Fields<'a> {
        Fields(match self.0 {
            Place::Value(ConstValue::Object(fields)) => Column::Values(Some(fields.iter())),
            Place::Value(_) => Column::Values(None),
            Place::Flat(flat, at) => Column::Flat(Walk {
                flat,
                next: at + 1,
                left: self.len_of_fields() as u32,
            }),
        })
    }

    /// The value of a field of an object.
    #[must_use]
    pub fn field(self, name: &str) -> Option<Node<'a>> {
        match self.0 {
            Place::Value(ConstValue::Object(fields)) => {
                if fields.len() > FEW_FIELDS {
                    return fields.get(name).map(Node::from);
                }
                let mut fields = fields.iter();
                let (_, value) = fields.find(|(key, _)| key.as_str() == name)?;
                Some(value.into())
            }
            Place::Value(_) => None,
            Place::Flat(flat, _) => {
                let (at, _) = self.find(name)?;
                Some(Node(Place::Flat(flat, at)))
            }
        }
    }

    /// The value of a field of an object, and the fields after it. It goes from one name to
    /// the next, and one of another length is not compared.
    #[must_use]
    pub fn field_and_rest(self, name: &str) -> Option<(Node<'a>, Fields<'a>)> {
        match self.0 {
            Place::Value(_) => {
                let mut fields = self.fields();
                let (_, value) = fields.find(|(key, _)| *key == name)?;
                Some((value, fields))
            }
            Place::Flat(flat, _) => {
                let (at, left) = self.find(name)?;
                let next = flat.after(at);
                let rest = Fields(Column::Flat(Walk { flat, next, left }));
                Some((Node(Place::Flat(flat, at)), rest))
            }
        }
    }

    /// Where the value of a field is in what was read, and how many fields come after it.
    fn find(self, name: &str) -> Option<(u32, u32)> {
        let Place::Flat(flat, at) = self.0 else {
            return None;
        };
        let Entry::Object(extent) = flat.entry(at) else {
            return None;
        };
        let (mut at, mut left) = (at + 1, extent.len);
        while left > 0 {
            left -= 1;
            if let Entry::Text(span) = flat.entry(at)
                && span.len as usize == name.len()
                && flat.text(span) == name
            {
                return Some((at + 1, left));
            }
            at = flat.after(at + 1);
        }
        None
    }
}

/// A walk over what is in a list or an object that was read.
#[derive(Clone)]
struct Walk<'a> {
    flat: &'a Flat,
    /// Where the next item, or the name of the next field, is.
    next: u32,
    /// How many of them are left.
    left: u32,
}

/// Goes over the fields of an object.
#[doc(hidden)]
#[derive(Clone)]
pub struct Fields<'a>(Column<'a>);

#[derive(Clone)]
enum Column<'a> {
    Values(Option<indexmap::map::Iter<'a, Name, ConstValue>>),
    Flat(Walk<'a>),
}

impl<'a> Iterator for Fields<'a> {
    type Item = (&'a str, Node<'a>);

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        match &mut self.0 {
            Column::Values(fields) => {
                let (name, value) = fields.as_mut()?.next()?;
                Some((name.as_str(), value.into()))
            }
            Column::Flat(walk) => {
                walk.left = walk.left.checked_sub(1)?;
                let (flat, at) = (walk.flat, walk.next);
                walk.next = flat.after(at + 1);
                Some((flat.name(at), Node(Place::Flat(flat, at + 1))))
            }
        }
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        let len = match &self.0 {
            Column::Values(fields) => fields.as_ref().map_or(0, ExactSizeIterator::len),
            Column::Flat(walk) => walk.left as usize,
        };
        (len, Some(len))
    }
}

impl ExactSizeIterator for Fields<'_> {}

/// Goes over the items of a list.
#[doc(hidden)]
#[derive(Clone)]
pub struct Items<'a>(Row<'a>);

#[derive(Clone)]
enum Row<'a> {
    Values(std::slice::Iter<'a, ConstValue>),
    Flat(Walk<'a>),
}

impl<'a> Iterator for Items<'a> {
    type Item = Node<'a>;

    #[inline]
    fn next(&mut self) -> Option<Node<'a>> {
        match &mut self.0 {
            Row::Values(items) => items.next().map(Node::from),
            Row::Flat(walk) => {
                walk.left = walk.left.checked_sub(1)?;
                let (flat, at) = (walk.flat, walk.next);
                walk.next = flat.after(at);
                Some(Node(Place::Flat(flat, at)))
            }
        }
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        let len = match &self.0 {
            Row::Values(items) => items.len(),
            Row::Flat(walk) => walk.left as usize,
        };
        (len, Some(len))
    }
}

impl ExactSizeIterator for Items<'_> {}
