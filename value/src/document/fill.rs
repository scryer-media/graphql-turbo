// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Reads JSON into a [`Document`].

use std::fmt::{self, Formatter};

use serde_core::de::{DeserializeSeed, Deserializer, Error, MapAccess, SeqAccess, Visitor};

use super::{BYTES_PER_VALUE, Document, Entry, Extent, Flat, Form, Span};
use crate::{
    SerializerError,
    hash::{HashSet, IndexMap},
    json::MAX_DEPTH,
};

/// The most names of the outermost object that are looked at one after the other to find one.
const MOST_NAMES: usize = 64;

/// How many names of an object are compared with each other. One with more is looked at with
/// a set.
const FEW_NAMES: usize = 16;

/// Room for so many entries, or bytes of texts, is nothing to give back.
const FEW_ENTRIES: usize = 256;

/// The most entries that there is room for before one is read.
const MOST_ROOM: usize = 1 << 16;

/// The most bytes of texts that there is room for before one is read.
const MOST_TEXT: usize = 1 << 18;

/// A [`Document`] that is not read to its end.
pub(crate) struct Filling {
    flat: Flat,
    /// The most entries that the JSON can have.
    most: usize,
    /// How often [`BYTES_PER_VALUE`] bytes are in one of the texts so far.
    steps: usize,
    /// Whether an object has a name twice.
    has_name_twice: bool,
    found: Found,
}

/// What was found out of the lists and objects of a document while it was read.
#[derive(Clone, Copy, Default)]
pub(crate) struct Found {
    /// How many there are. Each has a bracket in the text.
    pub(crate) containers: usize,
    /// How many are in each other at most.
    pub(crate) depth: usize,
}

/// A list or an object whose end is not read yet.
#[derive(Clone, Copy)]
pub(crate) struct Open {
    at: usize,
    steps: usize,
}

/// Which names an object may have already, a bit for each.
#[derive(Clone, Copy, Default)]
pub(crate) struct Names {
    bits: u128,
    may_repeat: bool,
}

impl Names {
    /// Most objects have few names, which mostly differ in their length or in one of three
    /// bytes. So for most of them nothing else is looked at.
    #[inline]
    pub(crate) fn add(&mut self, name: &str) {
        let name = name.as_bytes();
        let byte = |at: usize| u32::from(name.get(at).copied().unwrap_or_default());
        let last = name.len().wrapping_sub(1);
        let mixed =
            (name.len() as u32) ^ byte(0) << 8 ^ byte(name.len() / 2) << 16 ^ byte(last) << 24;
        // The seven bits at the top depend on all of them.
        let bit = 1_u128 << (mixed.wrapping_mul(0x9e37_79b1) >> 25);
        self.may_repeat |= self.bits & bit != 0;
        self.bits |= bit;
    }
}

/// A number that fits, as [`Filling::finish`] checks.
#[inline(always)]
fn short(of: usize) -> u32 {
    of as u32
}

impl Filling {
    /// For a value in the last `len` bytes of a text. `is_alone` is that it is likely most of
    /// them, and not one of many.
    pub(crate) fn new(len: usize, is_alone: bool) -> Self {
        // A value of JSON takes ten bytes or so, and a large one is rather longer than that.
        // What is not needed is not touched either, and it is there for one request.
        let (entries, text) = match is_alone {
            true => (MOST_ROOM, MOST_TEXT),
            false => (256, 2048),
        };
        Self {
            flat: Flat {
                entries: Vec::with_capacity(entries.min(len / 8 + 4)),
                text: String::with_capacity(text.min(len).min(len / 2 + 1024)),
                names: Vec::new(),
            },
            // Two bytes for each item, and five for a field, which is two entries.
            most: len / 2 + 2,
            steps: 0,
            has_name_twice: false,
            found: Found::default(),
        }
    }

    #[inline(always)]
    fn push(&mut self, entry: Entry) {
        if self.flat.entries.len() == self.flat.entries.capacity() {
            self.grow();
        }
        self.flat.entries.push(entry);
    }

    /// Fewer and larger steps than those of a list, up to what the text can have.
    #[cold]
    #[inline(never)]
    fn grow(&mut self) {
        let len = self.flat.entries.len();
        let all = (4 * len).min(self.most.max(2 * len)).max(4);
        self.flat.entries.reserve_exact(all - len);
    }

    #[inline]
    pub(crate) fn null(&mut self) {
        self.push(Entry::Null);
    }

    #[inline]
    pub(crate) fn boolean(&mut self, value: bool) {
        self.push(Entry::Boolean(value));
    }

    #[inline]
    pub(crate) fn unsigned(&mut self, value: u64) {
        self.push(Entry::Unsigned(value));
    }

    #[inline]
    pub(crate) fn signed(&mut self, value: i64) {
        self.push(match u64::try_from(value) {
            Ok(value) => Entry::Unsigned(value),
            Err(_) => Entry::Negative(value),
        });
    }

    /// Whether there is such a number.
    #[inline]
    pub(crate) fn float(&mut self, value: f64) -> bool {
        // Without the sign of a zero.
        self.push(Entry::Float(value + 0.0));
        value.is_finite()
    }

    /// A string or a name.
    #[inline]
    fn text(&mut self, text: &str) {
        let (start, len) = (short(self.flat.text.len()), short(text.len()));
        self.flat.text.push_str(text);
        self.steps += text.len() / BYTES_PER_VALUE;
        self.push(Entry::Text(Span { start, len }));
    }

    /// A string or a name that `write` appends to the texts. `None` if it does not.
    #[inline(always)]
    pub(crate) fn text_by(
        &mut self,
        write: impl FnOnce(&mut String) -> Option<()>,
    ) -> Option<&str> {
        let start = self.flat.text.len();
        write(&mut self.flat.text)?;
        let len = self.flat.text.len() - start;
        self.steps += len / BYTES_PER_VALUE;
        self.push(Entry::Text(Span {
            start: short(start),
            len: short(len),
        }));
        self.flat.text.get(start..)
    }

    /// The start of a list or an object that is in `depth` others. `None` if that is too deep.
    #[inline]
    pub(crate) fn open(&mut self, depth: usize) -> Option<Open> {
        if depth >= MAX_DEPTH {
            return None;
        }
        self.found.depth = self.found.depth.max(depth + 1);
        self.found.containers += 1;
        let open = Open {
            at: self.flat.entries.len(),
            steps: self.steps,
        };
        self.null();
        Some(open)
    }

    #[inline]
    fn extent(&self, open: Open, len: usize) -> Extent {
        Extent {
            len: short(len),
            below: short(self.flat.entries.len() - open.at - 1),
            steps: short(self.steps - open.steps),
        }
    }

    #[inline]
    fn close(&mut self, open: Open, entry: Entry) {
        if let Some(place) = self.flat.entries.get_mut(open.at) {
            *place = entry;
        }
    }

    #[inline]
    pub(crate) fn close_list(&mut self, open: Open, len: usize) {
        let extent = self.extent(open, len);
        self.close(open, Entry::List(extent));
    }

    #[inline]
    pub(crate) fn close_object(&mut self, open: Open, len: usize, names: Names) {
        let extent = self.extent(open, len);
        self.close(open, Entry::Object(extent));
        if names.may_repeat && !self.has_name_twice {
            self.has_name_twice = self.flat.has_name_twice(short(open.at), len);
        }
    }

    /// The text that is the only value of an object which is read.
    fn only_text(&self, open: Open) -> Option<Span> {
        match self.flat.entries.get(open.at + 1..)? {
            [_, Entry::Text(span)] => Some(*span),
            _ => None,
        }
    }

    /// Puts a number in the place of what `serde_json` hands over as an object, which has the
    /// text of it.
    #[inline(never)]
    fn close_number(&mut self, open: Open, text: Span) -> Result<(), crate::ParseNumberError> {
        let number = crate::serde_json_compat::number(self.flat.text(text))?;
        self.flat.entries.truncate(open.at);
        self.steps = open.steps;
        // There is no bracket for it.
        self.found.containers -= 1;
        // A zero that was read is a float, see `Number`.
        if number.is_read_zero() {
            self.float(0.0);
        } else if let Some(value) = number.as_u64() {
            self.unsigned(value);
        } else if let Some(value) = number.as_i64() {
            self.signed(value);
        } else {
            self.float(number.as_f64().unwrap_or_default());
        }
        Ok(())
    }

    /// The document, and what was found out. `None` if there is more than it can have, which
    /// no text that may be read has.
    pub(crate) fn finish(mut self) -> Option<(Document, Found)> {
        let most = u32::MAX as usize;
        if self.flat.entries.len() >= most || self.flat.text.len() > most {
            return None;
        }
        if self.has_name_twice {
            self.flat.keep_last_values();
        }
        self.flat.sort_names();
        self.flat.free_room();
        Some((Document(Form::Flat(self.flat)), self.found))
    }
}

impl Flat {
    /// Whether the object at `at`, which has `len` fields, has a name twice.
    #[inline(never)]
    fn has_name_twice(&self, at: u32, len: usize) -> bool {
        let mut at = at + 1;
        if len > FEW_NAMES {
            let mut names = HashSet::default();
            names.reserve(len);
            for _ in 0..len {
                if !names.insert(self.name(at)) {
                    return true;
                }
                at = self.after(at + 1);
            }
            return false;
        }
        let mut names = [""; FEW_NAMES];
        for count in 0..len {
            let name = self.name(at);
            for seen in names.iter().take(count) {
                if seen.len() == name.len() && *seen == name {
                    return true;
                }
            }
            if let Some(place) = names.get_mut(count) {
                *place = name;
            }
            at = self.after(at + 1);
        }
        false
    }

    /// Of a name that an object has twice, the last value stays, in the place of the first.
    /// Each value is copied once at most, however deep it is.
    #[cold]
    #[inline(never)]
    fn keep_last_values(&mut self) {
        let mut kept = Vec::new();
        self.copy_last(0, &mut kept);
        self.entries = kept;
    }

    /// Copies the value that is at `at`, and gives the steps of its texts. It calls itself for
    /// each level.
    fn copy_last(&self, at: u32, to: &mut Vec<Entry>) -> usize {
        let place = to.len();
        let entry = self.entry(at);
        to.push(entry);
        let mut steps = 0;
        let (len, is_list) = match entry {
            Entry::Text(span) => return span.len as usize / BYTES_PER_VALUE,
            Entry::List(extent) => {
                let mut item = at + 1;
                for _ in 0..extent.len {
                    steps += self.copy_last(item, to);
                    item = self.after(item);
                }
                (extent.len, true)
            }
            Entry::Object(extent) => {
                let fields = self.last_fields(at, extent.len);
                for (_, name) in &fields {
                    steps += self.copy_last(*name, to);
                    steps += self.copy_last(*name + 1, to);
                }
                (short(fields.len()), false)
            }
            Entry::Null
            | Entry::Boolean(_)
            | Entry::Unsigned(_)
            | Entry::Negative(_)
            | Entry::Float(_) => return 0,
        };
        let extent = Extent {
            len,
            below: short(to.len() - place - 1),
            steps: short(steps),
        };
        if let Some(place) = to.get_mut(place) {
            *place = match is_list {
                true => Entry::List(extent),
                false => Entry::Object(extent),
            };
        }
        steps
    }

    /// Where the fields of an object are that stay.
    #[inline(never)]
    fn last_fields(&self, at: u32, len: u32) -> IndexMap<&str, u32> {
        let mut fields = IndexMap::default();
        let mut at = at + 1;
        for _ in 0..len {
            fields.insert(self.name(at), at);
            at = self.after(at + 1);
        }
        fields
    }

    /// Gives back what is far more room than it took. A subscription has its variables for as
    /// long as it goes on.
    #[inline]
    fn free_room(&mut self) {
        if self.entries.capacity() / 4 > self.entries.len().max(FEW_ENTRIES) {
            self.entries.shrink_to_fit();
        }
        if self.text.capacity() / 4 > self.text.len().max(FEW_ENTRIES) {
            self.text.shrink_to_fit();
        }
    }

    fn sort_names(&mut self) {
        let Entry::Object(Extent { len, .. }) = self.entry(0) else {
            return;
        };
        if len as usize <= MOST_NAMES {
            return;
        }
        let mut names = Vec::with_capacity(len as usize);
        let mut at = 1;
        for _ in 0..len {
            names.push(at);
            at = self.after(at + 1);
        }
        names.sort_unstable_by(|one, other| self.name(*one).cmp(self.name(*other)));
        self.names = names;
    }
}

/// Reads a value of any deserializer.
pub(crate) fn read<'de, D: Deserializer<'de>>(
    deserializer: D,
    mut filling: Filling,
) -> Result<(Document, Found), D::Error> {
    let into = &mut filling;
    Fill { into, depth: 0 }.deserialize(deserializer)?;
    filling.finish().ok_or_else(too_deep)
}

/// Reads a value into a [`Filling`].
///
/// It calls itself for each level of the value, so it has little on the stack, and what makes
/// an error is not part of it.
struct Fill<'f> {
    into: &'f mut Filling,
    /// How many lists and objects it is in.
    depth: usize,
}

#[cold]
#[inline(never)]
pub(crate) fn too_deep<E: Error>() -> E {
    E::custom("the value is nested too deep")
}

#[cold]
#[inline(never)]
fn not_finite<E: Error>(value: f64) -> E {
    E::custom(SerializerError::not_finite(value))
}

impl<'de> DeserializeSeed<'de> for Fill<'_> {
    type Value = ();

    #[inline]
    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
        deserializer.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for Fill<'_> {
    type Value = ();

    fn expecting(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str("any valid value")
    }

    #[inline]
    fn visit_bool<E>(self, value: bool) -> Result<(), E> {
        self.into.boolean(value);
        Ok(())
    }

    #[inline]
    fn visit_i64<E>(self, value: i64) -> Result<(), E> {
        self.into.signed(value);
        Ok(())
    }

    #[inline]
    fn visit_u64<E>(self, value: u64) -> Result<(), E> {
        self.into.unsigned(value);
        Ok(())
    }

    #[inline]
    fn visit_f64<E: Error>(self, value: f64) -> Result<(), E> {
        if self.into.float(value) {
            Ok(())
        } else {
            Err(not_finite(value))
        }
    }

    #[inline]
    fn visit_str<E>(self, value: &str) -> Result<(), E> {
        self.into.text(value);
        Ok(())
    }

    #[inline]
    fn visit_none<E>(self) -> Result<(), E> {
        self.into.null();
        Ok(())
    }

    #[inline]
    fn visit_unit<E>(self) -> Result<(), E> {
        self.into.null();
        Ok(())
    }

    #[inline]
    fn visit_some<D: Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
        deserializer.deserialize_any(self)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut items: A) -> Result<(), A::Error> {
        let Some(open) = self.into.open(self.depth) else {
            return Err(too_deep());
        };
        let mut len = 0;
        loop {
            let item = Fill {
                into: &mut *self.into,
                depth: self.depth + 1,
            };
            if items.next_element_seed(item)?.is_none() {
                break;
            }
            len += 1;
        }
        self.into.close_list(open, len);
        Ok(())
    }

    fn visit_map<A: MapAccess<'de>>(self, mut fields: A) -> Result<(), A::Error> {
        let Some(open) = self.into.open(self.depth) else {
            return Err(too_deep());
        };
        let (mut len, mut names) = (0, Names::default());
        loop {
            let name = FillName {
                into: &mut *self.into,
                names: &mut names,
            };
            let Some(is_number) = fields.next_key_seed(name)? else {
                break;
            };
            fields.next_value_seed(Fill {
                into: &mut *self.into,
                depth: self.depth + 1,
            })?;
            len += 1;
            if is_number && let Some(span) = self.into.only_text(open) {
                return self.into.close_number(open, span).map_err(Error::custom);
            }
        }
        self.into.close_object(open, len, names);
        Ok(())
    }
}

/// Reads the name of a field, and tells whether it is the one that `serde_json` gives to a
/// number, see [`AnyKey`](crate::serde_json_compat::AnyKey).
struct FillName<'f> {
    into: &'f mut Filling,
    names: &'f mut Names,
}

impl FillName<'_> {
    #[inline]
    fn add(self, name: &str) {
        self.names.add(name);
        self.into.text(name);
    }
}

impl<'de> DeserializeSeed<'de> for FillName<'_> {
    type Value = bool;

    #[inline]
    fn deserialize<D: Deserializer<'de>>(self, name: D) -> Result<bool, D::Error> {
        name.deserialize_newtype_struct("Name", self)
    }
}

impl<'de> Visitor<'de> for FillName<'_> {
    type Value = bool;

    fn expecting(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str("a string")
    }

    #[inline]
    fn visit_newtype_struct<D: Deserializer<'de>>(self, name: D) -> Result<bool, D::Error> {
        name.deserialize_str(Plain(self))
    }

    #[inline]
    fn visit_str<E>(self, name: &str) -> Result<bool, E> {
        let is_number = name == crate::serde_json_compat::NUMBER_TOKEN;
        self.add(name);
        Ok(is_number)
    }
}

/// A name that is in the text.
struct Plain<'f>(FillName<'f>);

impl<'de> Visitor<'de> for Plain<'_> {
    type Value = bool;

    fn expecting(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str("a string")
    }

    #[inline]
    fn visit_str<E>(self, name: &str) -> Result<bool, E> {
        self.0.add(name);
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ConstValue, json::Reader};

    fn with_serde_json(json: &str) -> serde_json::Result<Document> {
        let mut deserializer = serde_json::Deserializer::from_str(json);
        let (document, _) = read(&mut deserializer, Filling::new(json.len(), true))?;
        deserializer.end()?;
        Ok(document)
    }

    /// What is read with little room at first, which is the same as with enough of it, and as
    /// the reader that is used for requests does.
    fn flat(json: &str) -> Flat {
        let mut deserializer = crate::json::engine::text_deserializer(json);
        // With little room, which has to grow then.
        let (document, found) = read(&mut deserializer, Filling::new(0, false)).unwrap();
        deserializer.end().unwrap();
        let Form::Flat(flat) = document.0 else {
            panic!("no flat document");
        };
        let Form::Flat(other) = with_serde_json(json).unwrap().0 else {
            panic!("no flat document");
        };
        assert_eq!(flat, other, "{json}");
        let reader = Reader::new(json.as_bytes(), usize::MAX).unwrap();
        let Form::Flat(own) = reader.only_document().unwrap().0 else {
            panic!("no flat document");
        };
        assert_eq!(flat, own, "{json}");
        assert!(flat.entries.len() <= json.len() && flat.text.len() <= json.len());
        let brackets = json.matches(['[', '{']).count();
        // No text here has one in a string.
        assert_eq!(found.containers, brackets, "{json}");
        flat
    }

    /// All entries in their order. A list or an object is shown by how many items or fields it
    /// has, how many entries are in it, and the steps of its texts.
    fn shown(flat: &Flat) -> String {
        let entries = flat.entries.iter().map(|entry| match entry {
            Entry::Null => "null".to_owned(),
            Entry::Boolean(value) => value.to_string(),
            Entry::Unsigned(value) => format!("+{value}"),
            Entry::Negative(value) => value.to_string(),
            Entry::Float(value) => format!("{value:?}f"),
            Entry::Text(span) => format!("'{}'", flat.text(*span)),
            Entry::List(Extent { len, below, steps }) => format!("[{len}/{below}/{steps}]"),
            Entry::Object(Extent { len, below, steps }) => format!("{{{len}/{below}/{steps}}}"),
        });
        entries.collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn each_value_is_an_entry_in_the_order_of_the_text() {
        let long = "x".repeat(130);
        for (json, expected) in [
            ("null", "null"),
            (" [ true , false ] ", "[2/2/0] true false"),
            ("[]", "[0/0/0]"),
            ("{}", "{0/0/0}"),
            ("[[],{},[[]]]", "[3/4/0] [0/0/0] {0/0/0} [1/1/0] [0/0/0]"),
            (
                r#"{"a":1,"b":{"c":[null,"d"]},"e":""}"#,
                "{3/10/0} 'a' +1 'b' {1/4/0} 'c' [2/2/0] null 'd' 'e' ''",
            ),
            // Each form of a number.
            (
                "[0,-0,0.0,-0.0,7,-7,1.0,1e2,-2.5E-1]",
                "[9/9/0] +0 0.0f 0.0f 0.0f +7 -7 1.0f 100.0f -0.25f",
            ),
            (
                "[9223372036854775807,9223372036854775808,18446744073709551615]",
                "[3/3/0] +9223372036854775807 +9223372036854775808 +18446744073709551615",
            ),
            (
                "[-9223372036854775808,-9223372036854775809,18446744073709551616]",
                "[3/3/0] -9223372036854775808 -9.223372036854776e18f 1.8446744073709552e19f",
            ),
            // Each escape, in a string and in a name.
            (
                r#"["\"\\\/\b\f\n\r\t","\u0041\u00e9\u20AC\ud83d\ude00",{"\u0061\n":"é€😀"}]"#,
                "[3/5/0] '\"\\/\u{8}\u{c}\n\r\t' 'Aé€😀' {1/2/0} 'a\n' 'é€😀'",
            ),
            // Texts of 130 bytes are two steps, wherever they are.
            (
                &format!(r#"[1,{{"{long}":["{long}"]}},"{long}"]"#),
                &format!("[3/6/6] +1 {{1/3/4}} '{long}' [1/1/2] '{long}' '{long}'"),
            ),
        ] {
            assert_eq!(shown(&flat(json)), expected, "{json}");
        }
    }

    #[test]
    fn the_last_value_of_a_name_stays_in_the_place_of_the_first() {
        for (json, expected) in [
            (r#"{"a":1,"b":2,"a":3}"#, "{2/4/0} 'a' +3 'b' +2"),
            // One that is written with an escape is the same name.
            (r#"{"a":1,"b":2,"\u0061":3}"#, "{2/4/0} 'a' +3 'b' +2"),
            (r#"{"a":1,"a":2,"a":{}}"#, "{1/2/0} 'a' {0/0/0}"),
            // What is around it is right, and so is what comes after it.
            (
                r#"[{"a":{"b":1,"b":[true]},"c":2,"a":{"b":[],"d":3,"b":null}},4]"#,
                "[2/10/0] {2/8/0} 'a' {2/4/0} 'b' null 'd' +3 'c' +2 +4",
            ),
            (r#"{"":1,"":2}"#, "{1/2/0} '' +2"),
        ] {
            assert_eq!(shown(&flat(json)), expected, "{json}");
        }
        // A long text that is gone does not count.
        let long = "x".repeat(64);
        let json = format!(r#"{{"a":["{long}"],"a":"{long}"}}"#);
        assert_eq!(shown(&flat(&json)), format!("{{1/2/1}} 'a' '{long}'"));
    }

    /// However many names there are, and wherever the two of them are.
    #[test]
    fn a_name_twice_is_found_among_any_number_of_them() {
        for count in [2, 3, FEW_NAMES, FEW_NAMES + 1, MOST_NAMES + 1, 300] {
            let object = |names: &mut dyn Iterator<Item = usize>| {
                let fields = names.enumerate().map(|(at, n)| format!("\"n{n}\":{at}"));
                let fields = fields.collect::<Vec<_>>().join(",");
                format!("{{{fields}}}")
            };
            let all = flat(&object(&mut (0..count)));
            assert_eq!(all.entries.len(), 1 + 2 * count);
            for twice in [0, (count - 1) / 2, count - 2] {
                let of = |at: usize| if at == count - 1 { twice } else { at };
                let flat = flat(&object(&mut (0..count).map(of)));
                assert_eq!(flat.entries.len(), 1 + 2 * (count - 1), "{count}");
                for at in 0..count - 1 {
                    let expected = if at == twice { count - 1 } else { at };
                    let value = flat.find(&format!("n{at}")).unwrap();
                    assert_eq!(flat.entry(value), Entry::Unsigned(expected as u64));
                }
                assert_eq!(flat.find(&format!("n{}", count - 1)), None);
            }
        }
    }

    #[test]
    fn a_walk_goes_past_what_is_in_a_value() {
        let json = r#"{"a":[[1,[2]],{"x":[3]},4],"b":{"c":{"d":5}},"e":6}"#;
        let document = Document(Form::Flat(flat(json)));
        let root = document.root();
        let names: Vec<_> = root.fields().map(|(name, _)| name).collect();
        assert_eq!(names, ["a", "b", "e"]);
        assert_eq!(root.fields().len(), 3);
        let mut items = root.field("a").unwrap().items();
        assert_eq!(items.len(), 3);
        assert!(items.next().unwrap().is_list());
        assert!(items.next().unwrap().is_object());
        assert_eq!(items.len(), 1);
        assert_eq!(items.next().unwrap().float(), Some(4.0));
        assert!(items.next().is_none());

        let (b, mut rest) = root.field_and_rest("b").unwrap();
        assert_eq!(b.to_value().to_string(), "{c: {d: 5}}");
        assert_eq!(rest.len(), 1);
        let (name, e) = rest.next().unwrap();
        assert_eq!((name, e.number()), ("e", Some(6.into())));
        assert!(rest.next().is_none());
        // Names and texts further in are no fields of it.
        for name in ["c", "x", "d", "", "aa"] {
            assert!(root.field(name).is_none() && document.field(name).is_none());
        }
        assert!(e.field("a").is_none());
        assert_eq!((e.items().len(), e.fields().len()), (0, 0));

        // One for each value and name.
        assert_eq!(root.weight(), Some(20));
        assert_eq!(b.weight(), Some(5));
        assert_eq!(e.weight(), Some(1));
        assert_eq!(crate::Node::from(&ConstValue::Null).weight(), None);
    }

    #[test]
    fn what_is_too_deep_is_not_read() {
        let lists = |levels: usize| format!("{}{}", "[".repeat(levels), "]".repeat(levels));
        let deepest = flat(&lists(MAX_DEPTH));
        assert_eq!(deepest.entries.len(), MAX_DEPTH);
        assert!(
            deepest.entry(MAX_DEPTH as u32 - 1)
                == Entry::List(Extent {
                    len: 0,
                    below: 0,
                    steps: 0
                })
        );
        for levels in [MAX_DEPTH + 1, 200, 10_000] {
            for json in [
                lists(levels),
                format!("[{}", lists(levels)),
                "{\"a\":".repeat(levels),
            ] {
                let mut deserializer = crate::json::engine::text_deserializer(&json);
                assert!(read(&mut deserializer, Filling::new(json.len(), true)).is_err());
                assert!(with_serde_json(&json).is_err());
            }
        }
    }

    /// No more room is asked for than the text can need.
    #[test]
    fn room_is_made_for_what_the_text_can_have() {
        for (len, is_alone, entries, text) in [
            (0, true, 4, 0),
            (100, true, 16, 100),
            (1 << 30, true, MOST_ROOM, MOST_TEXT),
            (1 << 30, false, 256, 2048),
        ] {
            let flat = Filling::new(len, is_alone).flat;
            assert_eq!(flat.entries.capacity(), entries, "{len}");
            assert_eq!(flat.text.capacity(), text, "{len}");
        }
        let mut filling = Filling::new(4000, true);
        for _ in 0..2000 {
            filling.null();
        }
        assert!(filling.flat.entries.capacity() <= filling.most);
    }
}
