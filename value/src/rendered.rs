// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! JSON text as a value, so a resolver can write its answer straight to the
//! bytes that are sent instead of building a tree of values first.

#[cfg(feature = "shared-text")]
use std::sync::Arc;
use std::{
    borrow::Cow,
    cell::{Cell, RefCell},
    fmt,
    ops::{Deref, Range},
};

use serde_core::{
    Deserializer, Serialize, Serializer,
    de::{DeserializeSeed, Error as _, MapAccess, SeqAccess, Visitor},
    ser::{Error as _, SerializeMap, SerializeSeq},
};

use crate::{
    ConstValue, Name, Number, SerializerError,
    escape::{self, TextRow},
    json,
    key::Key,
    room, write_quoted,
};

/// A value that is already JSON text.
///
/// Objects and lists an executor resolves come as one of these. Fields that
/// had to wait for something are kept beside the text, and are put in their
/// places when the whole answer is written.
///
/// It serializes as the JSON it holds, and compares equal to the value that
/// JSON stands for. Text that has no such value is only equal to the same text.
/// [`ConstValue::write_json`] is the fast way to get the text;
/// [`Rendered::to_value`] gives the tree.
#[derive(Clone, Default)]
pub struct Rendered(Box<Parts>);

/// What a [`Rendered`] is made of. In a box, because values are moved a lot
/// between the futures that resolve them, and because it is used again as a
/// whole, see [`SPARE`].
#[derive(Clone, Default)]
struct Parts {
    text: Vec<u8>,
    /// Values that belong in the text, by where they go. In order.
    holes: Holes,
    /// How much longer the JSON is than the text: it has the values above as well, but not
    /// the commas of [`JsonWriter::apart`].
    beside: isize,
    /// How much of all this was noted already, see [`JsonWriter::uncharged`].
    charged: usize,
}

// Every answer takes some of these, whether the text of any value is shared or not.
const _: () = assert!(size_of::<Parts>() <= 2 * size_of::<Vec<u8>>() + 2 * size_of::<usize>());

/// The values beside a text.
#[derive(Clone)]
enum Holes {
    Own(Vec<Hole>),
    /// The text of all copies of this value, see [`ConstValue::share`]. Then there is
    /// nothing else but how long it is, as that is all `beside`.
    #[cfg(feature = "shared-text")]
    Shared(Arc<Vec<u8>>),
}

impl Default for Holes {
    fn default() -> Self {
        Self::Own(Vec::new())
    }
}

impl Holes {
    #[cfg(not(feature = "shared-text"))]
    #[inline]
    fn list(&mut self) -> &mut Vec<Hole> {
        let Self::Own(list) = self;
        list
    }

    /// The list. One that had a text instead has none after this.
    #[cfg(feature = "shared-text")]
    #[inline]
    fn list(&mut self) -> &mut Vec<Hole> {
        loop {
            match *self {
                Self::Own(ref mut list) => return list,
                Self::Shared(_) => *self = Self::default(),
            }
        }
    }

    fn memory(&self) -> usize {
        match self {
            Self::Own(list) => list.capacity() * size_of::<Hole>(),
            #[cfg(feature = "shared-text")]
            Self::Shared(_) => 0,
        }
    }
}

impl Deref for Holes {
    type Target = [Hole];

    #[inline]
    fn deref(&self) -> &[Hole] {
        match self {
            Self::Own(list) => list,
            #[cfg(feature = "shared-text")]
            Self::Shared(_) => &[],
        }
    }
}

#[derive(Clone)]
struct Hole {
    at: usize,
    /// `None` until it is filled. It has no length then, as nobody knows it.
    value: Option<ConstValue>,
}

// There are lists of them, one for each long value: an empty one takes no more room than
// a value, and the place before it no more than a value is aligned to.
const _: () = assert!(size_of::<Option<ConstValue>>() == size_of::<ConstValue>());
const _: () = assert!(size_of::<Hole>() <= size_of::<ConstValue>() + align_of::<ConstValue>());

impl Parts {
    /// The text that it has together with others.
    #[inline]
    fn shared(&self) -> Option<&[u8]> {
        match &self.holes {
            Holes::Own(_) => None,
            #[cfg(feature = "shared-text")]
            Holes::Shared(text) => Some(text),
        }
    }

    /// How much memory there is for text and holes.
    fn memory(&self) -> usize {
        self.text.capacity() + self.holes.memory()
    }

    fn len(&self) -> usize {
        // It does not wrap: each comma that is taken away here is in the text.
        self.text.len().wrapping_add_signed(self.beside)
    }

    fn charge(&mut self) -> usize {
        let new = self.len().saturating_sub(self.charged);
        self.charged += new;
        new
    }

    /// Takes over what was noted for as much of the text as `len`.
    fn take_charged(&mut self, len: usize) -> usize {
        let taken = self.charged.min(len);
        self.charged -= taken;
        taken
    }
}

/// How long the JSON of a list is without its items: a bracket, and a comma or the other
/// bracket after each item.
fn list_len(items: usize) -> usize {
    1 + items.max(1)
}

/// How long the JSON of an object is without its fields.
fn object_len(fields: usize) -> usize {
    1 + usize::from(fields == 0)
}

/// How long a key is in JSON, with its colon and with the comma or the brace after its
/// value.
fn key_len(name: &str) -> usize {
    json::str_len(name) + 2
}

fn length_of(holes: &[Hole]) -> usize {
    let values = holes.iter().filter_map(|hole| hole.value.as_ref());
    values.map(ConstValue::json_len).sum()
}

impl Rendered {
    /// Keeps JSON that something else wrote.
    ///
    /// It is checked, and goes into a response exactly as it is, with its
    /// spaces and the digits of its numbers. To serialize it with anything but
    /// [`ConstValue::write_json`] and [`to_value`](crate::to_value) gives the values
    /// in it, and not always the same text.
    ///
    /// # Errors
    ///
    /// When it is not one JSON value, or not one that [`json::from_str`] would
    /// read.
    pub fn from_json(json: impl Into<String>) -> json::Result<Self> {
        let text = json.into().into_bytes();
        json::check(&text)?;
        Ok(Self(Box::new(Parts {
            text,
            ..Parts::default()
        })))
    }

    /// The tree of values this text stands for.
    ///
    /// # Errors
    ///
    /// When the text is nested deeper than [`json::MAX_DEPTH`], or when a
    /// custom scalar wrote something that is not JSON.
    pub fn to_value(&self) -> json::Result<ConstValue> {
        json::from_slice(&self.text())
    }

    /// Whether this is the JSON of `other`. It is read only if it begins as that would, so
    /// a long list or object is not read to be compared with a scalar.
    pub(crate) fn stands_for(&self, other: &ConstValue) -> bool {
        let (text, holes) = match self.0.shared() {
            Some(text) => (text, &[][..]),
            None => (&*self.0.text, &*self.0.holes),
        };
        let is_space = |byte: &u8| matches!(byte, b' ' | b'\t' | b'\n' | b'\r');
        let start = text.iter().position(|byte| !is_space(byte));
        let first = holes.first();
        if start.is_none()
            && let Some(ConstValue::Rendered(inner)) = first.and_then(|hole| hole.value.as_ref())
            && holes.len() == 1
        {
            return inner.stands_for(other);
        }
        let begins = start.filter(|start| first.is_none_or(|hole| hole.at > *start));
        let begins = begins.and_then(|start| text.get(start));
        let can_be = match begins {
            Some(b'n') => matches!(other, ConstValue::Null),
            Some(b't' | b'f') => matches!(other, ConstValue::Boolean(_)),
            Some(b'"') => matches!(other, ConstValue::String(_) | ConstValue::Enum(_)),
            Some(b'-' | b'0'..=b'9') => matches!(other, ConstValue::Number(_)),
            Some(b'[') => matches!(other, ConstValue::List(_)),
            Some(b'{') => matches!(other, ConstValue::Object(_)),
            // It begins with a value beside the text, or is no JSON.
            _ => true,
        };
        can_be && self.to_value().is_ok_and(|value| value == *other)
    }

    /// The text, copied only if there are values beside it.
    fn text(&self) -> Cow<'_, [u8]> {
        if let Some(text) = self.0.shared() {
            Cow::Borrowed(text)
        } else if self.0.holes.is_empty() {
            Cow::Borrowed(&self.0.text)
        } else {
            Cow::Owned(self.to_text())
        }
    }

    fn to_text(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.len());
        self.write_to(&mut out);
        out
    }

    /// How long the text is.
    #[doc(hidden)]
    #[must_use]
    pub fn size(&self) -> usize {
        self.len()
    }

    fn len(&self) -> usize {
        self.0.len()
    }

    /// Says that all of it is noted, and how much of it was not before.
    #[doc(hidden)]
    #[must_use]
    pub fn charge(&mut self) -> usize {
        self.0.charge()
    }

    /// The text with `before` and `after` around it, in the memory that the
    /// longest part of it is in already.
    ///
    /// A long answer is nearly always one long list with little around it.
    /// Copying that once more takes as much memory again, and for that much the
    /// system hands out fresh pages each time, which is slower than the copy.
    fn into_text(self, before: Cow<'_, [u8]>, after: &[u8]) -> Vec<u8> {
        let len = self.len();
        if len <= COPY_MAX {
            let mut out = match before {
                Cow::Owned(before) => before,
                Cow::Borrowed(before) => {
                    let mut out = Vec::with_capacity(before.len() + len + after.len());
                    out.extend_from_slice(before);
                    out
                }
            };
            out.reserve_exact(len + after.len());
            self.write_to(&mut out);
            out.extend_from_slice(after);
            keep_spare(self.0);
            return out;
        }
        let mut rendered = self;
        if let Some(text) = rendered.0.shared() {
            let mut out = before.into_owned();
            out.reserve_exact(len + after.len());
            out.extend_from_slice(text);
            out.extend_from_slice(after);
            return out;
        }
        if rendered.0.holes.is_empty() {
            let mut out = join(before, rendered.take_text(), after.len());
            out.extend_from_slice(after);
            return out;
        }
        let mut before = before.into_owned();
        // What comes after, from the outside in.
        let mut afters = vec![after.to_vec()];
        while let Some(at) = rendered.long_hole() {
            let from = rendered.0.holes[at].at;
            rendered.write_range(0..at, 0..from, &mut before);
            let mut after = Vec::new();
            let (holes, end) = (rendered.0.holes.len(), rendered.0.text.len());
            rendered.write_range(at + 1..holes, from..end, &mut after);
            afters.push(after);
            if let Some(ConstValue::Rendered(inner)) = rendered.0.holes.list()[at].value.take() {
                rendered = inner;
            }
        }
        let after_len: usize = afters.iter().map(Vec::len).sum();
        let mut out = if !rendered.0.holes.is_empty() || rendered.0.shared().is_some() {
            before.reserve_exact(rendered.len() + after_len);
            rendered.write_to(&mut before);
            keep_spare(rendered.0);
            before
        } else {
            join(Cow::Owned(before), rendered.take_text(), after_len)
        };
        for after in afters.iter().rev() {
            out.extend_from_slice(after);
        }
        out
    }

    /// The text of one without holes. The rest of its memory is kept.
    fn take_text(mut self) -> Vec<u8> {
        let text = std::mem::take(&mut self.0.text);
        JsonWriter(self).keep_memory();
        text
    }

    /// The hole that has more in it than there is around it, if that is much.
    fn long_hole(&self) -> Option<usize> {
        let half = (self.len() / 2).max(COPY_MAX);
        self.0.holes.iter().position(
            |hole| matches!(&hole.value, Some(ConstValue::Rendered(inner)) if inner.len() > half),
        )
    }

    /// Writes part of the text, and the values of the holes in it.
    fn write_range(&self, holes: Range<usize>, text: Range<usize>, out: &mut impl Output) {
        let mut from = text.start;
        for hole in &self.0.holes[holes] {
            out.long(&self.0.text[from..hole.at]);
            hole.value
                .as_ref()
                .unwrap_or(&ConstValue::Null)
                .write_json_to(out);
            from = hole.at;
        }
        out.long(&self.0.text[from..text.end]);
    }

    pub(crate) fn write_to(&self, out: &mut impl Output) {
        if let Some(text) = self.0.shared() {
            return out.long(text);
        }
        self.write_range(0..self.0.holes.len(), 0..self.0.text.len(), out);
    }
}

/// `before` and then `text`, in the memory of the longer one, with room for as many bytes
/// after them.
fn join(before: Cow<'_, [u8]>, mut text: Vec<u8>, after: usize) -> Vec<u8> {
    let (shift, len) = (before.len(), text.len());
    if shift > len {
        let mut out = before.into_owned();
        out.reserve_exact(len + after);
        out.extend_from_slice(&text);
        return out;
    }
    text.reserve_exact(shift + after);
    // The end moves to where nothing is yet, and then the rest over it.
    text.extend_from_within(len - shift..);
    text.copy_within(..len - shift, shift);
    text[..shift].copy_from_slice(&before);
    text
}

impl From<Rendered> for ConstValue {
    fn from(value: Rendered) -> Self {
        ConstValue::Rendered(value)
    }
}

impl PartialEq for Rendered {
    fn eq(&self, other: &Self) -> bool {
        match (self.to_value(), other.to_value()) {
            (Ok(value), Ok(other)) => value == other,
            (Err(_), Err(_)) => self.text() == other.text(),
            _ => false,
        }
    }
}

impl Eq for Rendered {}

impl fmt::Debug for Rendered {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.to_value() {
            Ok(value) => fmt::Debug::fmt(&value, f),
            Err(_) => f.write_str(&String::from_utf8_lossy(&self.text())),
        }
    }
}

/// As GraphQL. Text that cannot be read is written as it is.
///
/// It goes from the one text to the other without the values in between.
impl fmt::Display for Rendered {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = self.text();
        if json::check(&text).is_err() {
            return f.write_str(&String::from_utf8_lossy(&text));
        }
        json::visit(&text, GraphQl { f, name: false }).map_err(|_| fmt::Error)?
    }
}

/// Writes the value it is handed as GraphQL.
struct GraphQl<'f, 'w> {
    f: &'f mut fmt::Formatter<'w>,
    /// Whether it is the name of a field, which has no quotes.
    name: bool,
}

impl<'w> GraphQl<'_, 'w> {
    fn number(self, number: impl Into<Number>) -> fmt::Result {
        number.into().with_text(|text| self.f.write_str(text))
    }

    fn part(&mut self, name: bool) -> GraphQl<'_, 'w> {
        GraphQl { f: self.f, name }
    }
}

impl<'de> DeserializeSeed<'de> for GraphQl<'_, '_> {
    type Value = fmt::Result;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<fmt::Result, D::Error> {
        deserializer.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for GraphQl<'_, '_> {
    type Value = fmt::Result;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("any JSON value")
    }

    fn visit_unit<E>(self) -> Result<fmt::Result, E> {
        Ok(self.f.write_str("null"))
    }

    fn visit_bool<E>(self, value: bool) -> Result<fmt::Result, E> {
        Ok(fmt::Display::fmt(&value, self.f))
    }

    fn visit_i64<E>(self, value: i64) -> Result<fmt::Result, E> {
        Ok(self.number(value))
    }

    fn visit_u64<E>(self, value: u64) -> Result<fmt::Result, E> {
        Ok(self.number(value))
    }

    fn visit_f64<E>(self, value: f64) -> Result<fmt::Result, E> {
        Ok(match Number::visited_f64(value) {
            Some(number) => self.number(number),
            None => self.f.write_str("null"),
        })
    }

    fn visit_str<E>(self, value: &str) -> Result<fmt::Result, E> {
        Ok(if self.name {
            self.f.write_str(value)
        } else {
            write_quoted(value, self.f)
        })
    }

    fn visit_seq<A: SeqAccess<'de>>(mut self, mut items: A) -> Result<fmt::Result, A::Error> {
        let mut done = self.f.write_str("[");
        let mut between = "";
        while let Some(item) = items.next_element_seed(Between(between, self.part(false)))? {
            done = done.and(item);
            between = ", ";
        }
        Ok(done.and(self.f.write_str("]")))
    }

    fn visit_map<A: MapAccess<'de>>(mut self, mut fields: A) -> Result<fmt::Result, A::Error> {
        let mut done = self.f.write_str("{");
        let mut between = "";
        while let Some(name) = fields.next_key_seed(Between(between, self.part(true)))? {
            done = done.and(name);
            done = done.and(fields.next_value_seed(Between(": ", self.part(false)))?);
            between = ", ";
        }
        Ok(done.and(self.f.write_str("}")))
    }
}

/// Writes something before a value.
struct Between<'f, 'w>(&'static str, GraphQl<'f, 'w>);

impl<'de> DeserializeSeed<'de> for Between<'_, '_> {
    type Value = fmt::Result;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<fmt::Result, D::Error> {
        let before = self.1.f.write_str(self.0);
        Ok(before.and(self.1.deserialize(deserializer)?))
    }
}

/// Under this name a [`Rendered`] tells [`to_value`](crate::to_value) that it
/// can be taken as it is. To every other serializer the name means nothing.
pub(crate) const TOKEN: &str = "$graphql_turbo::private::Rendered";

enum HandOver {
    No,
    Wanted,
    Given(Rendered),
}

thread_local! {
    static HAND_OVER: Cell<HandOver> = const { Cell::new(HandOver::No) };
}

/// Gives the [`Rendered`] that `serialize` was called for, without reading its
/// text.
pub(crate) fn take_whole<E>(
    serialize: impl FnOnce() -> Result<ConstValue, E>,
) -> Result<ConstValue, E> {
    HAND_OVER.set(HandOver::Wanted);
    let value = serialize();
    match HAND_OVER.replace(HandOver::No) {
        HandOver::Given(rendered) => Ok(ConstValue::Rendered(rendered)),
        _ => value,
    }
}

impl Serialize for Rendered {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_newtype_struct(TOKEN, &Content(self))
    }
}

struct Content<'a>(&'a Rendered);

impl Serialize for Content<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if let HandOver::Wanted = HAND_OVER.replace(HandOver::No) {
            if !room::take(self.0.len()) {
                return Err(S::Error::custom("no room"));
            }
            HAND_OVER.set(HandOver::Given(self.0.clone()));
            return serializer.serialize_unit();
        }
        let text = self.0.text();
        json::visit(&text, Transcoder(serializer)).map_err(S::Error::custom)?
    }
}

/// Where the JSON of a whole answer goes.
pub(crate) trait Output {
    /// Writes text that is there already.
    fn long(&mut self, text: &[u8]);
    /// Where to write text that is made on the spot.
    fn short(&mut self) -> &mut Vec<u8>;
}

impl Output for Vec<u8> {
    fn long(&mut self, text: &[u8]) {
        self.extend_from_slice(text);
    }

    fn short(&mut self) -> &mut Vec<u8> {
        self
    }
}

/// How much text is gathered before it is written.
const GATHER: usize = 16 * 1024;

/// Writes JSON to anything that takes bytes, such as a compressor, without
/// making one text of it first: long pieces go there as they are, and only
/// short ones are gathered.
pub struct JsonPieces<'a> {
    /// Only its text is used. Its memory is one of the buffers of the thread.
    gathered: JsonWriter,
    out: &'a mut dyn std::io::Write,
    result: std::io::Result<()>,
}

impl<'a> JsonPieces<'a> {
    /// Writes to `out`.
    pub fn new(out: &'a mut dyn std::io::Write) -> Self {
        Self {
            gathered: JsonWriter::with_capacity(0),
            out,
            result: Ok(()),
        }
    }

    /// Makes room for about this much JSON, unless it is so long that it goes where it is
    /// written to in pieces.
    #[doc(hidden)]
    pub fn reserve(&mut self, bytes: usize) {
        let gathered = self.gathered.text_mut();
        if bytes <= GATHER / 2 && gathered.len() + bytes <= GATHER {
            gathered.reserve(bytes);
        }
    }

    /// Where to write a little JSON.
    #[doc(hidden)]
    pub fn text(&mut self) -> &mut Vec<u8> {
        self.short()
    }

    /// Writes a value.
    pub fn value(&mut self, value: &ConstValue) {
        value.write_json_to(self);
    }

    /// Writes JSON as it is.
    pub fn raw(&mut self, json: &[u8]) {
        self.long(json);
    }

    /// Writes what is left, and says whether all of it could be written.
    ///
    /// # Errors
    ///
    /// The first error of what is written to.
    pub fn finish(mut self) -> std::io::Result<()> {
        self.flush();
        self.gathered.keep_memory();
        self.result
    }

    fn write(&mut self, text: &[u8]) {
        if self.result.is_ok() {
            self.result = self.out.write_all(text);
        }
    }

    fn flush(&mut self) {
        let gathered = self.gathered.text_mut();
        if self.result.is_ok() {
            self.result = self.out.write_all(gathered);
        }
        gathered.clear();
    }
}

impl Output for JsonPieces<'_> {
    fn long(&mut self, text: &[u8]) {
        if self.gathered.text_mut().len() + text.len() > GATHER {
            self.flush();
        }
        if text.len() > GATHER / 2 {
            self.flush();
            self.write(text);
        } else {
            self.gathered.text_mut().extend_from_slice(text);
        }
    }

    fn short(&mut self) -> &mut Vec<u8> {
        if self.gathered.text_mut().len() > GATHER / 2 {
            self.flush();
        }
        self.gathered.text_mut()
    }
}

/// Text longer than this is not copied into the text around it.
const COPY_MAX: usize = 16 * 1024;

/// How many buffers a thread keeps: about as many as there are objects in most
/// responses that wait at the same time.
const SPARE_MAX: usize = 256;

/// The most memory there is in all of them.
const SPARE_ALL: usize = 512 * 1024;

/// The most memory a kept buffer has for its text. Text that is copied is at
/// most [`COPY_MAX`] long, and growing to that can take twice as much.
const SPARE_TEXT: usize = 2 * COPY_MAX;

/// The most memory a kept buffer has for its holes.
const SPARE_HOLES: usize = 8 * 1024;

thread_local! {
    /// Buffers whose text was copied to where it belongs, for the next object.
    /// A response writes thousands of objects one after the other, and this way
    /// they share a few buffers. A thread keeps at most [`SPARE_MAX`] of them,
    /// with [`SPARE_TEXT`] and [`SPARE_HOLES`] bytes in each, and [`SPARE_ALL`] in
    /// all of them.
    static SPARE: RefCell<Spare> = const {
        RefCell::new(Spare {
            parts: Vec::new(),
            bytes: 0,
        })
    };
}

struct Spare {
    #[allow(clippy::vec_box)] // The boxes are what is used again.
    parts: Vec<Box<Parts>>,
    /// How much memory they have.
    bytes: usize,
}

impl Spare {
    fn take(&mut self) -> Option<Box<Parts>> {
        let parts = self.parts.pop()?;
        self.bytes -= parts.memory();
        Some(parts)
    }
}

/// Where a [`JsonWriter`] was, to go back to.
#[doc(hidden)]
#[derive(Clone, Copy, Default)]
pub struct Mark {
    text: usize,
    holes: usize,
}

impl Mark {
    fn end(parts: &Parts) -> Self {
        Self {
            text: parts.text.len(),
            holes: parts.holes.len(),
        }
    }

    /// How much text was before it.
    #[must_use]
    pub fn at(&self) -> usize {
        self.text
    }

    /// Where the text from here to another place begins, and how long it is. `None` if it
    /// has places for other values, or is too far behind for this.
    #[must_use]
    pub fn plain(&self, to: Self) -> Option<(u32, u32)> {
        let (at, end) = (self.text, u32::try_from(to.text).ok()?);
        let at = u32::try_from(at).ok()?;
        (self.holes == to.holes).then_some((at, end.checked_sub(at)?))
    }
}

/// Writes a value as JSON text.
///
/// Each value is written by one call. Custom scalars get one in
/// `ScalarType::write_json`.
#[derive(Default)]
pub struct JsonWriter(Rendered);

impl JsonWriter {
    /// How many values [`JsonWriter::narrow`] and [`JsonWriter::mixed`] write at once.
    #[doc(hidden)]
    pub const ROW: usize = escape::NARROW_ROW;

    /// Makes room for `holes` more values that are not there yet.
    #[doc(hidden)]
    pub fn reserve_holes(&mut self, holes: usize) {
        self.0.0.holes.list().reserve_exact(holes);
    }

    /// A writer with room for `capacity` bytes.
    #[must_use]
    pub fn with_capacity(capacity: usize) -> Self {
        // There are none any more for what is written while the thread ends.
        let spare = SPARE.try_with(|spare| spare.borrow_mut().take());
        let mut parts = spare.ok().flatten().unwrap_or_default();
        if parts.text.capacity() < capacity {
            // There is nothing in it that would have to be moved.
            parts.text = Vec::with_capacity(capacity);
        }
        Self(Rendered(parts))
    }

    /// Writes `null`.
    pub fn null(&mut self) {
        self.raw("null");
    }

    /// Writes a boolean.
    pub fn bool(&mut self, value: bool) {
        // Copying a number of bytes that the compiler knows is one move.
        if value {
            self.raw("true");
        } else {
            self.raw("false");
        }
    }

    /// Writes a string, with quotes, escaping what JSON needs escaped.
    pub fn string(&mut self, value: &str) {
        json::write_str(&mut self.0.0.text, value);
    }

    /// Writes an integer.
    #[inline]
    pub fn int(&mut self, value: i64) {
        json::write_int(&mut self.0.0.text, value);
    }

    /// Writes an integer.
    pub fn uint(&mut self, value: u64) {
        json::write_uint(&mut self.0.0.text, value);
    }

    /// Writes a float.
    ///
    /// # Errors
    ///
    /// When it is not finite: JSON has no text for that. Nothing is written then.
    pub fn float(&mut self, value: f64) -> Result<(), SerializerError> {
        if !value.is_finite() {
            return Err(SerializerError::not_finite(value));
        }
        json::write_float(&mut self.0.0.text, value);
        Ok(())
    }

    /// Writes any value.
    pub fn value(&mut self, value: &ConstValue) {
        value.write_json(&mut self.0.0.text);
    }

    /// Writes a value as [`to_value`](crate::to_value) reads it. No
    /// [`ConstValue`] is made for a number, a boolean, a string or a type that is
    /// one of these inside.
    ///
    /// # Errors
    ///
    /// When `to_value` fails, or the value is longer than a response may be. Nothing is
    /// written then.
    pub fn serialize<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), SerializerError> {
        if value.serialize(crate::leaf::Leaf(self)).is_err() {
            self.value(&crate::to_value(value)?);
        }
        Ok(())
    }

    /// Writes text that is a string's content and needs no escaping, such as a
    /// number, a date or a uuid.
    pub fn display(&mut self, value: impl fmt::Display) {
        use std::io::Write;
        self.0.0.text.push(b'"');
        // Writing to memory does not fail.
        let _ = write!(self.0.0.text, "{value}");
        self.0.0.text.push(b'"');
    }

    /// The text and everything beside it.
    #[must_use]
    pub fn finish(self) -> ConstValue {
        ConstValue::Rendered(self.0)
    }

    /// Appends JSON as it is.
    #[doc(hidden)]
    #[inline]
    pub fn raw(&mut self, json: &str) {
        json::write_raw(&mut self.0.0.text, json.as_bytes());
    }

    /// The text, to append a value to it.
    #[doc(hidden)]
    pub fn text_mut(&mut self) -> &mut Vec<u8> {
        &mut self.0.0.text
    }

    /// Writes the key of a field. That of the first one opens the object.
    #[doc(hidden)]
    #[inline]
    pub fn key(&mut self, key: &Key) {
        key.write(&mut self.0.0.text);
    }

    /// Writes numbers and the like as long as `row` has a next one, and says how many.
    /// These are at most [`JsonWriter::ROW`] of the `count` there are, and fewer if there
    /// may not be the room for them: then the next one is to be written by itself.
    #[doc(hidden)]
    #[inline(always)]
    pub fn narrow<'r, const N: usize>(
        &mut self,
        count: usize,
        row: &mut impl TextRow<'r, N>,
    ) -> usize {
        escape::append_narrow(&mut self.0.0.text, count, row)
    }

    /// The same for values that may be strings.
    #[doc(hidden)]
    #[inline(always)]
    pub fn mixed<'r, const N: usize>(
        &mut self,
        count: usize,
        row: &mut impl TextRow<'r, N>,
    ) -> usize {
        escape::append_mixed(&mut self.0.0.text, count, row)
    }

    /// So many integers are written by one call of [`JsonWriter::integers`].
    #[doc(hidden)]
    pub const INTEGERS: usize = escape::INTEGERS;

    /// Writes integers of a list with a comma before each. If there may not be the room for
    /// them it writes none, and says so.
    #[doc(hidden)]
    #[inline]
    pub fn integers(&mut self, values: &[i64; Self::INTEGERS]) -> bool {
        escape::append_integers(&mut self.0.0.text, values)
    }

    #[doc(hidden)]
    #[must_use]
    pub fn len(&self) -> usize {
        self.0.0.text.len()
    }

    #[doc(hidden)]
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.0.text.is_empty()
    }

    #[doc(hidden)]
    #[must_use]
    pub fn ends_with(&self, byte: u8) -> bool {
        self.0.0.text.last() == Some(&byte)
    }

    #[doc(hidden)]
    #[must_use]
    pub fn mark(&self) -> Mark {
        Mark::end(&self.0.0)
    }

    /// Takes back everything written since `mark`.
    #[doc(hidden)]
    pub fn rollback(&mut self, mark: Mark) {
        let parts = &mut *self.0.0;
        parts.text.truncate(mark.text);
        if mark.holes < parts.holes.len() {
            parts.beside -= length_of(&parts.holes[mark.holes..]).cast_signed();
            parts.holes.list().truncate(mark.holes);
        }
    }

    /// Takes out everything written since `mark`.
    #[doc(hidden)]
    #[must_use]
    pub fn split_off(&mut self, mark: Mark) -> Self {
        let parts = &mut *self.0.0;
        let text = &parts.text[mark.text.min(parts.text.len())..];
        let mut new = Self::with_capacity(text.len());
        new.0.0.text.extend_from_slice(text);
        let holes = parts.holes.get(mark.holes..).unwrap_or_default();
        if !holes.is_empty() {
            let beside = length_of(holes).cast_signed();
            parts.beside -= beside;
            new.0.0.beside = beside;
            let holes = parts.holes.list().drain(mark.holes..).map(|hole| Hole {
                at: hole.at - mark.text,
                value: hole.value,
            });
            new.0.0.holes.list().extend(holes);
        }
        parts.text.truncate(mark.text);
        new.0.0.charged = parts.take_charged(new.0.0.len());
        new
    }

    /// Leaves a place for a value that is not there yet, and says which.
    #[doc(hidden)]
    pub fn hole(&mut self) -> usize {
        let parts = &mut *self.0.0;
        let holes = parts.holes.list();
        holes.push(Hole {
            at: parts.text.len(),
            value: None,
        });
        holes.len() - 1
    }

    /// Puts a value in the place left for it.
    #[doc(hidden)]
    pub fn fill(&mut self, hole: usize, value: ConstValue) {
        let parts = &mut *self.0.0;
        parts.beside += value.json_len().cast_signed();
        parts.charged += value.charged();
        parts.holes.list()[hole].value = Some(value);
    }

    /// How much there is that [`JsonWriter::charge`] was not called for.
    ///
    /// Text that moves from one writer to another is only noted once. Text that is
    /// copied more than once is noted each time.
    #[doc(hidden)]
    #[must_use]
    #[inline]
    pub fn uncharged(&self) -> usize {
        self.0.0.len().saturating_sub(self.0.0.charged)
    }

    /// Says that all there is so far is noted, and how much of it was not before. That is
    /// without the places that are not filled yet.
    #[doc(hidden)]
    #[must_use]
    pub fn charge(&mut self) -> usize {
        self.0.0.charge()
    }

    /// Says that `len` more were noted, also for what is written next.
    #[doc(hidden)]
    pub fn add_charged(&mut self, len: usize) {
        self.0.0.charged += len;
    }

    /// How much was noted for what is not written yet.
    #[doc(hidden)]
    #[must_use]
    pub fn charged_ahead(&self) -> usize {
        self.0.0.charged.saturating_sub(self.0.0.len())
    }

    /// Whether nothing but `null` was written since `mark`.
    #[doc(hidden)]
    #[must_use]
    #[inline]
    pub fn is_null_since(&self, mark: Mark) -> bool {
        self.0.0.text.get(mark.text..) == Some(b"null")
    }

    /// Makes room for `bytes` more, and no more than that.
    #[doc(hidden)]
    pub fn reserve_exact(&mut self, bytes: usize) {
        self.0.0.text.reserve_exact(bytes);
    }

    /// How much more fits in the memory that is there.
    #[doc(hidden)]
    #[must_use]
    pub fn room(&self) -> usize {
        self.0.0.text.capacity() - self.0.0.text.len()
    }

    /// Writes a value that is not needed any more. Text is copied, so that the
    /// memory it was in can be used again at once, unless it is long: that is
    /// kept beside, and copied once when the whole answer is written.
    #[doc(hidden)]
    pub fn put(&mut self, value: ConstValue) {
        match value {
            ConstValue::Rendered(rendered)
                if rendered.0.text.len() <= COPY_MAX && rendered.0.shared().is_none() =>
            {
                self.append(rendered);
            }
            ConstValue::Rendered(_) | ConstValue::List(_) | ConstValue::Object(_) => {
                let hole = self.hole();
                self.fill(hole, value);
            }
            value => value.write_json(&mut self.0.0.text),
        }
    }

    /// Writes text that may be needed again.
    #[doc(hidden)]
    pub fn copy_text(&mut self, Rendered(parts): &mut Rendered) {
        if let Some(text) = parts.shared() {
            self.0.0.text.extend_from_slice(text);
            let len = text.len();
            self.0.0.charged += parts.take_charged(len);
            return;
        }
        let end = Mark::end(parts);
        self.copy_parts(parts, Mark::default(), end);
    }

    /// Writes what another writer has from one place to another.
    #[doc(hidden)]
    pub fn copy(&mut self, other: &mut JsonWriter, from: Mark, to: Mark) {
        self.copy_parts(&mut other.0.0, from, to);
    }

    /// The same for what [`Mark::plain`] gave.
    #[doc(hidden)]
    pub fn copy_plain(&mut self, other: &mut JsonWriter, at: u32, len: u32) {
        let mark = |text| Mark { text, holes: 0 };
        let from = at as usize;
        self.copy_parts(&mut other.0.0, mark(from), mark(from + len as usize));
    }

    fn copy_parts(&mut self, parts: &mut Parts, from: Mark, to: Mark) {
        let out = &mut *self.0.0;
        let text = out.text.len();
        let mut len = to.text - from.text;
        out.text.extend_from_slice(&parts.text[from.text..to.text]);
        if from.holes < to.holes {
            let holes = &parts.holes[from.holes..to.holes];
            let beside = length_of(holes);
            out.beside += beside.cast_signed();
            len += beside;
            out.holes.list().extend(holes.iter().map(|hole| Hole {
                at: hole.at - from.text + text,
                value: hole.value.clone(),
            }));
        }
        out.charged += parts.take_charged(len);
    }

    /// Begins one of many values that are written after each other, but may not stay
    /// together: each is copied to its place, or [`JsonWriter::make_list`] keeps them where
    /// they are. The comma that it needs then is not a part of it. Says where it begins.
    #[doc(hidden)]
    pub fn apart(&mut self) -> Mark {
        self.raw(",");
        self.0.0.beside -= 1;
        self.mark()
    }

    /// Says that the comma before the last such value is a part of the text after all, as
    /// it stays next to the one before it.
    #[doc(hidden)]
    pub fn join_apart(&mut self) {
        self.0.0.beside += 1;
    }

    /// Takes such a value back, and its comma.
    #[doc(hidden)]
    pub fn rollback_apart(&mut self, begin: Mark) {
        self.rollback(begin);
        let comma = self.0.0.text.pop();
        debug_assert_eq!(comma, Some(b','));
        self.0.0.beside += 1;
    }

    /// Makes a list of such values, which are all there is.
    #[doc(hidden)]
    pub fn make_list(&mut self, values: usize) {
        debug_assert_eq!(self.0.0.text.first(), Some(&b','));
        self.0.0.beside += values.cast_signed();
        self.0.0.text[0] = b'[';
        self.raw("]");
    }

    fn append(&mut self, Rendered(mut parts): Rendered) {
        let out = &mut *self.0.0;
        let at = out.text.len();
        out.text.extend_from_slice(&parts.text);
        if !parts.holes.is_empty() {
            out.holes
                .list()
                .extend(parts.holes.list().drain(..).map(|hole| Hole {
                    at: at + hole.at,
                    value: hole.value,
                }));
            out.beside += parts.beside;
        }
        out.charged += parts.charged;
        Self(Rendered(parts)).keep_memory();
    }

    /// Ends a writer whose text is not needed any more, and keeps its memory for
    /// the next one.
    #[doc(hidden)]
    pub fn keep_memory(self) {
        keep_spare(self.0.0);
    }
}

/// Keeps a buffer that nothing needs any more for [`JsonWriter::with_capacity`].
/// Those of the values beside its text are kept as well.
fn keep_spare(mut parts: Box<Parts>) {
    // One that has a text together with others lets go of it here.
    let holes = parts.holes.list();
    if !holes.is_empty() {
        keep_holes(holes);
    }
    let memory = parts.memory();
    if parts.text.capacity() > SPARE_TEXT || memory - parts.text.capacity() > SPARE_HOLES {
        return;
    }
    parts.text.clear();
    parts.beside = 0;
    parts.charged = 0;
    // While the thread ends there is nowhere to keep it, and it is dropped.
    let _ = SPARE.try_with(|spare| {
        let mut spare = spare.borrow_mut();
        if spare.parts.len() < SPARE_MAX && spare.bytes + memory <= SPARE_ALL {
            spare.bytes += memory;
            spare.parts.push(parts);
        }
    });
}

#[inline(never)]
fn keep_holes(holes: &mut Vec<Hole>) {
    for hole in holes.drain(..) {
        if let Some(ConstValue::Rendered(rendered)) = hole.value {
            keep_spare(rendered.0);
        }
    }
}

impl ConstValue {
    /// Writes the value as JSON.
    ///
    /// The same text as [`json::to_vec`], but a [`Rendered`] value is copied
    /// rather than read again.
    pub fn write_json(&self, out: &mut Vec<u8>) {
        match self {
            ConstValue::Null => out.extend_from_slice(b"null"),
            ConstValue::Boolean(true) => out.extend_from_slice(b"true"),
            ConstValue::Boolean(false) => out.extend_from_slice(b"false"),
            ConstValue::Number(number) => {
                number.with_text(|text| json::write_raw(out, text.as_bytes()));
            }
            ConstValue::String(text) => json::write_str(out, text),
            ConstValue::Enum(name) => json::write_str(out, name),
            ConstValue::Binary(bytes) => json::write_list(out, bytes.iter(), |out, byte| {
                json::write_uint(out, u64::from(*byte));
            }),
            ConstValue::Rendered(rendered) => rendered.write_to(out),
            ConstValue::List(items) => {
                json::write_list(out, items, |out, item| item.write_json(out));
            }
            ConstValue::Object(fields) => json::write_object(out, fields),
        }
    }

    /// The value as JSON between `before` and `after`. When the text is long,
    /// this does not copy it.
    #[doc(hidden)]
    #[must_use]
    pub fn into_json_between(self, before: Cow<'_, [u8]>, after: &[u8]) -> Vec<u8> {
        match self {
            ConstValue::Rendered(rendered) => rendered.into_text(before, after),
            value => {
                let mut out = before.into_owned();
                value.write_json(&mut out);
                out.extend_from_slice(after);
                out
            }
        }
    }

    fn write_json_to(&self, out: &mut impl Output) {
        match self {
            ConstValue::Rendered(rendered) => rendered.write_to(out),
            value => value.write_json(out.short()),
        }
    }

    /// About how long the JSON is, when that is known without writing it.
    #[doc(hidden)]
    #[must_use]
    pub fn json_size_hint(&self) -> usize {
        match self {
            ConstValue::Rendered(rendered) => rendered.len(),
            _ => 0,
        }
    }

    /// How long the JSON is.
    #[doc(hidden)]
    #[must_use]
    pub fn json_len(&self) -> usize {
        self.len_with(&|rendered| rendered.len())
    }

    /// The same without the text that was noted, as [`JsonWriter::uncharged`] is.
    #[doc(hidden)]
    #[must_use]
    pub fn uncharged(&self) -> usize {
        self.len_with(&|Rendered(parts)| parts.len().saturating_sub(parts.charged))
    }

    fn len_with(&self, len_of: &dyn Fn(&Rendered) -> usize) -> usize {
        match self {
            ConstValue::Null => 4,
            ConstValue::Boolean(value) => 5 - usize::from(*value),
            ConstValue::Number(number) => number.with_text(str::len),
            ConstValue::String(text) => json::str_len(text),
            ConstValue::Enum(name) => json::str_len(name),
            ConstValue::Binary(bytes) => {
                let digits = |byte: &u8| 1 + usize::from(*byte > 9) + usize::from(*byte > 99);
                list_len(bytes.len()) + bytes.iter().map(digits).sum::<usize>()
            }
            ConstValue::Rendered(rendered) => len_of(rendered),
            ConstValue::List(items) => {
                let items_len = items.iter().map(|item| item.len_with(len_of));
                list_len(items.len()) + items_len.sum::<usize>()
            }
            ConstValue::Object(fields) => {
                let fields_len = fields
                    .iter()
                    .map(|(name, value)| key_len(name) + value.len_with(len_of));
                object_len(fields.len()) + fields_len.sum::<usize>()
            }
        }
    }

    /// How much of the text in it was noted.
    #[inline]
    fn charged(&self) -> usize {
        match self {
            ConstValue::Rendered(Rendered(parts)) => parts.charged,
            ConstValue::List(items) => items.iter().map(Self::charged).sum(),
            ConstValue::Object(fields) => fields.values().map(Self::charged).sum(),
            _ => 0,
        }
    }

    /// Lets all copies of a value have its text together, so that to copy it takes no more
    /// for a long one. The text is put together here if there are values beside it. A value
    /// that is no text stays as it is.
    #[cfg(feature = "shared-text")]
    #[doc(hidden)]
    #[must_use]
    pub fn share(self) -> Self {
        match self {
            Self::Rendered(rendered) if rendered.0.shared().is_none() => {
                let mut text = match rendered.0.holes.is_empty() {
                    true => rendered.take_text(),
                    false => rendered.into_text(Cow::Borrowed(&[]), &[]),
                };
                // It is there for as long as the slowest of those that have it.
                text.shrink_to_fit();
                Self::Rendered(Rendered(Box::new(Parts {
                    beside: text.len().cast_signed(),
                    holes: Holes::Shared(Arc::new(text)),
                    ..Parts::default()
                })))
            }
            value => value,
        }
    }

    /// Whether a client gets the same text for both. Nothing is read as JSON for it. Two
    /// values of [`ConstValue::share`] are the same at once if one is a copy of the other, and
    /// differ at once if one is longer.
    #[cfg(feature = "shared-text")]
    #[doc(hidden)]
    #[must_use]
    pub fn is_same_text(&self, other: &Self) -> bool {
        if let (Self::Rendered(one), Self::Rendered(other)) = (self, other)
            && let (Holes::Shared(one), Holes::Shared(other)) = (&one.0.holes, &other.0.holes)
        {
            return Arc::ptr_eq(one, other) || one == other;
        }
        let [mut one, mut two] = [Vec::new(), Vec::new()];
        self.write_json(&mut one);
        other.write_json(&mut two);
        one == two
    }

    /// Takes how much of the text was not noted, and forgets what was. The value may
    /// become part of another response.
    #[doc(hidden)]
    pub fn take_uncharged(&mut self) -> usize {
        let len = self.uncharged();
        self.forget_charged();
        len
    }

    fn forget_charged(&mut self) {
        match self {
            ConstValue::Rendered(Rendered(parts)) => parts.charged = 0,
            ConstValue::List(items) => items.iter_mut().for_each(Self::forget_charged),
            ConstValue::Object(fields) => fields.values_mut().for_each(Self::forget_charged),
            _ => {}
        }
    }

    /// The value as a tree, without any [`Rendered`] in it.
    ///
    /// # Errors
    ///
    /// Those of [`Rendered::to_value`].
    pub fn into_tree(self) -> json::Result<ConstValue> {
        Ok(match self {
            ConstValue::Rendered(rendered) => rendered.to_value()?,
            ConstValue::List(items) => ConstValue::List(
                items
                    .into_iter()
                    .map(ConstValue::into_tree)
                    .collect::<json::Result<_>>()?,
            ),
            ConstValue::Object(fields) => ConstValue::Object(
                fields
                    .into_iter()
                    .map(|(name, value): (Name, _)| Ok((name, value.into_tree()?)))
                    .collect::<json::Result<_>>()?,
            ),
            value => value,
        })
    }
}

/// Hands what one deserializer reads straight to a serializer.
struct Transcoder<S>(S);

/// The same for a value inside a list or an object, whose serializer only takes
/// it whole.
struct Transcode<D>(Cell<Option<D>>);

impl<'de, D: Deserializer<'de>> Serialize for Transcode<D> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0
            .take()
            .ok_or_else(|| S::Error::custom("a value can only be read once"))?
            .deserialize_any(Transcoder(serializer))
            .map_err(S::Error::custom)?
    }
}

/// Reads one item of a list into the serializer of the list.
struct Item<'s, S>(&'s mut S);

impl<'de, S: SerializeSeq> DeserializeSeed<'de> for Item<'_, S> {
    type Value = Result<(), S::Error>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        Ok(self
            .0
            .serialize_element(&Transcode(Cell::new(Some(deserializer)))))
    }
}

/// Reads one field's name into the serializer of the object.
struct FieldName<'s, S>(&'s mut S);

impl<'de, S: SerializeMap> DeserializeSeed<'de> for FieldName<'_, S> {
    type Value = Result<(), S::Error>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_str(self)
    }
}

impl<'de, S: SerializeMap> Visitor<'de> for FieldName<'_, S> {
    type Value = Result<(), S::Error>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the name of a field")
    }

    fn visit_str<E>(self, name: &str) -> Result<Self::Value, E> {
        Ok(self.0.serialize_key(name))
    }
}

/// Reads one field's value into the serializer of the object.
struct Entry<'s, S>(&'s mut S);

impl<'de, S: SerializeMap> DeserializeSeed<'de> for Entry<'_, S> {
    type Value = Result<(), S::Error>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        Ok(self
            .0
            .serialize_value(&Transcode(Cell::new(Some(deserializer)))))
    }
}

impl<'de, S: Serializer> Visitor<'de> for Transcoder<S> {
    type Value = Result<S::Ok, S::Error>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("any JSON value")
    }

    fn visit_unit<E>(self) -> Result<Self::Value, E> {
        Ok(self.0.serialize_none())
    }

    fn visit_bool<E>(self, value: bool) -> Result<Self::Value, E> {
        Ok(self.0.serialize_bool(value))
    }

    fn visit_i64<E>(self, value: i64) -> Result<Self::Value, E> {
        Ok(self.0.serialize_i64(value))
    }

    fn visit_u64<E>(self, value: u64) -> Result<Self::Value, E> {
        Ok(self.0.serialize_u64(value))
    }

    fn visit_f64<E>(self, value: f64) -> Result<Self::Value, E> {
        Ok(self.0.serialize_f64(value))
    }

    fn visit_str<E>(self, value: &str) -> Result<Self::Value, E> {
        Ok(self.0.serialize_str(value))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut items: A) -> Result<Self::Value, A::Error> {
        let mut seq = match self.0.serialize_seq(items.size_hint()) {
            Ok(seq) => seq,
            Err(err) => return Ok(Err(err)),
        };
        while let Some(written) = items.next_element_seed(Item(&mut seq))? {
            written.map_err(A::Error::custom)?;
        }
        Ok(seq.end())
    }

    fn visit_map<A: MapAccess<'de>>(self, mut fields: A) -> Result<Self::Value, A::Error> {
        let mut map = match self.0.serialize_map(fields.size_hint()) {
            Ok(map) => map,
            Err(err) => return Ok(Err(err)),
        };
        while let Some(written) = fields.next_key_seed(FieldName(&mut map))? {
            written.map_err(A::Error::custom)?;
            fields
                .next_value_seed(Entry(&mut map))?
                .map_err(A::Error::custom)?;
        }
        Ok(map.end())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn text_is_charged_once_where_it_moves_and_each_time_it_is_copied() {
        use super::JsonWriter;

        let long = "a".repeat(super::COPY_MAX);
        for text in ["short", &long] {
            let len = text.len() + 2;
            let mut inner = JsonWriter::default();
            inner.string(text);
            assert_eq!(inner.uncharged(), len);
            assert_eq!(inner.charge(), len);
            inner.raw(" ");
            assert_eq!(inner.uncharged(), 1);
            let to = inner.mark();

            let mut out = JsonWriter::default();
            out.raw("[");
            out.copy(&mut inner, super::Mark::default(), to);
            assert_eq!(out.uncharged(), 2);
            out.copy(&mut inner, super::Mark::default(), to);
            assert_eq!(out.uncharged(), len + 3);

            // The value is beside if it is long, and goes with the text around it.
            assert_eq!(inner.charge(), len + 1);
            assert_eq!(out.charge(), len + 3);
            let before = out.mark();
            out.put(inner.finish());
            assert_eq!(out.uncharged(), 0);
            assert_eq!(out.0.len(), 3 * (len + 1) + 1);
            let mut other = JsonWriter::default();
            let after = out.mark();
            other.copy(&mut out, before, after);
            assert_eq!((other.0.len(), other.uncharged()), (len + 1, 0));
            other.copy(&mut out, before, after);
            other.copy(&mut out, before, after);
            other.copy(&mut out, before, after);
            assert_eq!(other.uncharged(), 4 * (len + 1) - (3 * (len + 1) + 1));

            let part = other.split_off(super::Mark::default());
            assert_eq!((part.0.len(), other.0.len()), (4 * (len + 1), 0));
            out.rollback(before);
            assert_eq!(out.0.len(), 2 * (len + 1) + 1);
            let mut value = part.finish();
            assert_eq!(value.take_uncharged(), len);
            assert_eq!(value.take_uncharged(), 4 * (len + 1));
            let mut json = Vec::new();
            value.write_json(&mut json);
            assert_eq!(value.json_len(), json.len());
        }
    }

    use serde::Serialize;

    use super::*;

    fn json(value: &ConstValue) -> String {
        let mut out = Vec::new();
        value.write_json(&mut out);
        String::from_utf8(out).unwrap()
    }

    /// Nobody knows how long a value is that is not there yet.
    #[test]
    fn a_place_counts_once_it_is_filled() {
        let mut out = JsonWriter::default();
        out.raw(r#"{"a":"#);
        let first = out.hole();
        out.raw(r#","b":"#);
        let mark = out.mark();
        out.hole();
        assert_eq!(out.charge(), 10);
        out.rollback(mark);
        let second = out.hole();
        assert_eq!(out.charge(), 0);
        out.fill(second, ConstValue::Null);
        assert_eq!(out.charge(), 4);
        out.fill(first, ConstValue::from(12));
        out.raw("}");
        assert_eq!(out.charge(), 3);
        let value = out.finish();
        assert_eq!(json(&value), r#"{"a":12,"b":null}"#);
        assert_eq!(value.json_len(), 17);
    }

    #[test]
    fn the_commas_of_values_that_are_apart_count_in_a_list_only() {
        let write = |out: &mut JsonWriter| {
            let begin = out.apart();
            out.string("one");
            let one = (begin, out.mark());
            let failed = out.apart();
            out.string("failed");
            out.hole();
            out.rollback_apart(failed);
            let begin = out.apart();
            out.int(22);
            (one, (begin, out.mark()))
        };
        let mut apart = JsonWriter::default();
        let (one, two) = write(&mut apart);
        assert_eq!(apart.charge(), 7);
        let mut out = JsonWriter::default();
        out.copy(&mut apart, two.0, two.1);
        out.copy(&mut apart, one.0, one.1);
        assert_eq!((out.uncharged(), out.charged_ahead()), (0, 0));
        out.copy(&mut apart, one.0, one.1);
        assert_eq!(out.uncharged(), 5);

        let mut list = JsonWriter::default();
        write(&mut list);
        assert_eq!(list.charge(), 7);
        list.make_list(2);
        assert_eq!(list.uncharged(), 3);
        assert_eq!(json(&list.finish()), r#"["one",22]"#);
    }

    /// Text that was noted is not noted again because a list of it goes into other text.
    #[test]
    fn a_list_of_text_brings_what_was_noted_for_it() {
        let text = || {
            let mut text = JsonWriter::default();
            text.string("noted");
            assert_eq!(text.charge(), 7);
            text.finish()
        };
        let mut out = JsonWriter::default();
        out.put(ConstValue::List(vec![text(), text()]));
        assert_eq!(out.uncharged(), 3);
        assert_eq!(json(&out.finish()), r#"["noted","noted"]"#);
    }

    fn written(write: impl FnOnce(&mut JsonWriter)) -> String {
        let mut writer = JsonWriter::default();
        write(&mut writer);
        json(&writer.finish())
    }

    #[test]
    fn text_is_put_between_others_of_any_length() {
        // The data with its quotes: nothing in it, just under the limit, exactly it, just
        // over it, and far over it.
        let lengths = [2, COPY_MAX - 1, COPY_MAX, COPY_MAX + 1, 3 * COPY_MAX];
        let around = [0, 1, COPY_MAX, COPY_MAX + 1, COPY_MAX + 2, 4 * COPY_MAX];
        for len in lengths {
            // The start and the end of it are not the same.
            let data = format!(
                "\"{}{}\"",
                "a".repeat(len / 2 - 1),
                "b".repeat(len - len / 2 - 1)
            );
            assert_eq!(data.len(), len);
            for size in around {
                let before = format!("<{}>", "e".repeat(size));
                for after in ["", "}", &"z".repeat(COPY_MAX + 1)] {
                    let value = || {
                        let mut out = JsonWriter::default();
                        out.raw(&data);
                        out.finish()
                    };
                    let mut list = JsonWriter::default();
                    list.raw("[1,");
                    list.put(value());
                    list.raw(",2]");
                    let in_list = format!("{before}[1,{data},2]{after}");
                    for (value, expected) in [
                        (value(), format!("{before}{data}{after}")),
                        (list.finish(), in_list),
                    ] {
                        let owned = before.clone().into_bytes();
                        for before in [Cow::Owned(owned), Cow::Borrowed(before.as_bytes())] {
                            let json = value.clone().into_json_between(before, after.as_bytes());
                            assert!(json == expected.as_bytes(), "{len} after {size}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn what_is_split_off_takes_its_values_along() {
        let long = |byte: &str| {
            let mut writer = JsonWriter::default();
            writer.string(&byte.repeat(COPY_MAX));
            writer.finish()
        };
        let mut before = JsonWriter::default();
        before.raw("[");
        before.put(long("a"));
        let mark = before.mark();
        before.raw(",");
        before.put(long("b"));
        let mut after = before.split_off(mark);
        after.raw("]");
        assert_eq!(before.0.0.holes.len(), 1);
        assert_eq!(after.0.0.holes.len(), 1);

        let mut out = Vec::new();
        before.finish().write_json(&mut out);
        after.finish().write_json(&mut out);
        let expected = format!(
            "[\"{}\",\"{}\"]",
            "a".repeat(COPY_MAX),
            "b".repeat(COPY_MAX)
        );
        assert_eq!(String::from_utf8(out).unwrap(), expected);
    }

    #[test]
    fn strings_are_escaped_wherever_it_is_needed() {
        for len in 0..40 {
            for special in [
                "\"", "\\", "\n", "\u{0}", "\u{1f}", "\u{7f}", "\u{2028}", "é", "🌍",
            ] {
                for at in 0..=len {
                    let text = format!("{}{special}{}", "a".repeat(at), "b".repeat(len - at));
                    assert_eq!(
                        written(|out| out.string(&text)),
                        serde_json::to_string(&text).unwrap()
                    );
                }
            }
        }
    }

    #[test]
    fn numbers_come_back_as_they_were() {
        for number in [-9.885121999999999, 0.1, 1.0, 1e300, f64::MIN_POSITIVE] {
            let ConstValue::Rendered(rendered) = ({
                let mut out = JsonWriter::default();
                out.float(number).unwrap();
                out.finish()
            }) else {
                unreachable!()
            };
            assert_eq!(rendered.to_value().ok(), ConstValue::from_f64(number));
            assert_eq!(
                serde_json::to_string(&rendered).unwrap(),
                serde_json::to_string(&number).unwrap()
            );
        }
        for number in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(written(|out| assert!(out.float(number).is_err())), "");
            assert_eq!(written(|out| assert!(out.serialize(&number).is_err())), "");
            assert!(crate::to_value(vec![number]).is_err());
        }
        assert_eq!(written(|out| out.int(i64::MIN)), i64::MIN.to_string());
        assert_eq!(written(|out| out.uint(u64::MAX)), u64::MAX.to_string());
    }

    #[test]
    fn what_did_not_work_out_is_taken_back() {
        let text = written(|out| {
            out.raw("[");
            let hole = out.hole();
            out.fill(hole, ConstValue::from("kept"));
            let mark = out.mark();
            out.raw(",[");
            out.hole();
            out.rollback(mark);
            out.raw("]");
        });
        assert_eq!(text, r#"["kept"]"#);
    }

    #[test]
    fn a_thread_keeps_a_bounded_amount_of_memory() {
        let kept = || SPARE.with(|spare| spare.borrow().parts.len());
        let bytes = || SPARE.with(|spare| spare.borrow().bytes);
        let put = |make: &dyn Fn() -> JsonWriter| {
            let mut inner = make();
            inner.raw("1");
            let mut out = JsonWriter::default();
            out.put(inner.finish());
            assert_eq!(out.len(), 1);
        };
        // A thread of its own has no buffers yet.
        std::thread::scope(|scope| {
            scope.spawn(|| {
                // Little text in a lot of memory.
                put(&|| JsonWriter::with_capacity(SPARE_TEXT + 1));
                put(&|| {
                    let mut inner = JsonWriter::default();
                    inner.reserve_holes(SPARE_HOLES / size_of::<Hole>() + 1);
                    inner
                });
                assert_eq!(kept(), 0);

                put(&|| JsonWriter::with_capacity(SPARE_TEXT));
                assert_eq!(kept(), 1);

                for _ in 0..2 * SPARE_MAX {
                    put(&JsonWriter::default);
                }
                assert_eq!(kept(), SPARE_MAX);

                // Many that are large are too much together.
                let large: Vec<_> = (0..SPARE_MAX)
                    .map(|_| JsonWriter::with_capacity(SPARE_TEXT))
                    .collect();
                assert_eq!((kept(), bytes()), (0, 0));
                large.into_iter().for_each(JsonWriter::keep_memory);
                assert_eq!(kept(), SPARE_ALL / SPARE_TEXT);
                assert_eq!(bytes(), SPARE_ALL);
            });
        });
    }

    #[test]
    fn pieces_are_gathered_in_memory_that_is_there() {
        let kept = || SPARE.with(|spare| spare.borrow().parts.len());
        let bytes = || SPARE.with(|spare| spare.borrow().bytes);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let short = ConstValue::from("a");
                let long = ConstValue::from("b".repeat(GATHER));
                for value in [&short, &long, &short] {
                    let mut out = Vec::new();
                    let mut pieces = JsonPieces::new(&mut out);
                    pieces.reserve(8);
                    pieces.raw(b"[");
                    pieces.value(value);
                    pieces.raw(b"]");
                    // It has the only one there is.
                    assert_eq!(kept(), 0);
                    pieces.finish().unwrap();
                    assert_eq!(kept(), 1);
                    let ConstValue::String(text) = value else {
                        unreachable!()
                    };
                    assert_eq!(String::from_utf8(out).unwrap(), format!("[\"{text}\"]"));
                    assert!(bytes() <= SPARE_TEXT + SPARE_HOLES);
                }
                // Nothing of it is in what is written next.
                assert!(JsonWriter::with_capacity(0).is_empty());
            });
        });
    }

    #[test]
    fn json_is_written_while_a_thread_ends() {
        use std::sync::mpsc::{Sender, channel};

        /// Writes a value when its thread ends.
        struct AtTheEnd(Sender<(bool, String)>);

        impl Drop for AtTheEnd {
            fn drop(&mut self) {
                let is_gone = SPARE.try_with(|_| ()).is_err();
                let mut inner = JsonWriter::with_capacity(8);
                inner.raw("1");
                let mut list = JsonWriter::default();
                list.raw("[");
                list.put(inner.finish());
                list.raw("]");
                let mut out = Vec::new();
                let mut pieces = JsonPieces::new(&mut out);
                pieces.value(&list.finish());
                pieces.finish().unwrap();
                let text = String::from_utf8(out).unwrap();
                self.0.send((is_gone, text)).unwrap();
            }
        }

        impl AsRef<[u8]> for AtTheEnd {
            fn as_ref(&self) -> &[u8] {
                &[]
            }
        }

        let (sender, texts) = channel();
        let thread = std::thread::spawn(move || {
            // In which order the values of a thread go is up to the platform. This one is
            // inside the buffers, so it goes with them on every platform, and they are gone
            // for it by then.
            let mut parts = Box::<Parts>::default();
            parts.holes.list().push(Hole {
                at: 0,
                value: Some(ConstValue::Binary(bytes::Bytes::from_owner(AtTheEnd(
                    sender,
                )))),
            });
            SPARE.with(|spare| spare.borrow_mut().parts.push(parts));
        });
        thread.join().unwrap();
        assert_eq!(Vec::from_iter(texts), [(true, "[1]".to_owned())]);
    }

    #[test]
    fn what_is_beside_a_text_is_kept_with_it() {
        let kept = || SPARE.with(|spare| spare.borrow().parts.len());
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let mut outer = JsonWriter::default();
                for _ in 0..3 {
                    let mut inner = JsonWriter::default();
                    inner.raw(&"1".repeat(COPY_MAX + 1));
                    outer.put(inner.finish());
                }
                assert_eq!((outer.len(), kept()), (0, 0));
                outer.keep_memory();
                assert_eq!(kept(), 4);
                assert!(JsonWriter::with_capacity(0).is_empty());
                assert_eq!(kept(), 3);
            });
        });
    }

    #[test]
    fn equals_the_tree_it_stands_for() {
        let tree: ConstValue =
            serde_json::from_str(r#"{"a":[1,-2,2.5,null,true],"b":{"c":"x\ny"}}"#).unwrap();
        let mut out = JsonWriter::default();
        out.value(&tree);
        let rendered = out.finish();
        assert_eq!(rendered, tree);
        assert_eq!(tree, rendered);
        assert_eq!(rendered.to_string(), tree.to_string());
        assert_ne!(rendered, ConstValue::Null);
        assert_eq!(rendered.into_tree().unwrap(), tree);
    }

    #[test]
    fn as_graphql_like_the_tree() {
        for json in [
            "null",
            "[]",
            "{}",
            "[[],{},[null]]",
            r#"{"a":{"b":[1,-1,0.5,1e300,-0.0,18446744073709551615]},"c":[true,false]}"#,
            r#""a \"quote\", \\, \u0001, \n and é \ud83c\udf0d""#,
            r#"{"with \"quote\"":""}"#,
        ] {
            let tree: ConstValue = serde_json::from_str(json).unwrap();
            let rendered = Rendered::from_json(json).unwrap();
            assert_eq!(rendered.to_string(), tree.to_string());
            // Also what is beside the text.
            let mut out = JsonWriter::default();
            out.raw("[");
            let hole = out.hole();
            out.fill(hole, rendered.into());
            out.raw(",1]");
            assert_eq!(out.finish().to_string(), format!("[{tree}, 1]"));
        }
    }

    #[test]
    fn text_that_cannot_be_read_is_not_null() {
        let nested = |depth: usize| {
            let mut out = JsonWriter::default();
            out.raw(&"[".repeat(depth));
            out.raw(&"]".repeat(depth));
            out.finish()
        };
        let broken = {
            let mut out = JsonWriter::default();
            out.raw("oops");
            out.finish()
        };
        assert!(nested(json::MAX_DEPTH).into_tree().is_ok());
        let deep = nested(json::MAX_DEPTH + 1);
        for (value, kind) in [
            (&deep, json::ErrorKind::TooDeep),
            (&broken, json::ErrorKind::Syntax),
        ] {
            let ConstValue::Rendered(rendered) = value else {
                unreachable!()
            };
            assert_eq!(rendered.to_value().unwrap_err().kind(), kind);
            // Also when it is inside another value.
            let list = ConstValue::List(vec![value.clone()]);
            assert_eq!(list.clone().into_tree().unwrap_err().kind(), kind);
            assert!(crate::Value::try_from(list).is_err());
            assert!(crate::from_value::<Option<ConstValue>>(value.clone()).is_err());

            assert_ne!(*value, ConstValue::Null);
            assert_eq!(*value, value.clone());
            let text = value.to_string();
            assert_ne!(text, "null");
            assert_eq!(format!("{rendered:?}"), text);
        }
        assert_ne!(deep, broken);
        assert_eq!(broken.to_string(), "oops");
    }

    #[test]
    fn json_is_kept_as_it_is() {
        #[derive(Serialize)]
        struct Outer {
            inner: Vec<Rendered>,
        }

        let json = " {\"a\" : [1.50, 1E2,\t\"\\u0041\"] } ";
        let rendered = Rendered::from_json(json).unwrap();
        assert_eq!(written(|out| out.put(rendered.clone().into())), json);

        let value = crate::to_value(Outer {
            inner: vec![rendered.clone()],
        })
        .unwrap();
        let mut out = Vec::new();
        value.write_json(&mut out);
        assert_eq!(
            String::from_utf8(out).unwrap(),
            format!("{{\"inner\":[{json}]}}")
        );
        // The next value is not taken for it.
        assert_eq!(crate::to_value(1).unwrap(), ConstValue::from(1));

        // Other serializers get the values.
        let values = r#"{"a":[1.5,100.0,"A"]}"#;
        assert_eq!(serde_json::to_string(&rendered).unwrap(), values);
        assert_eq!(json::to_string(&rendered).unwrap(), values);

        for json in ["", "{", "1 2", "secret", "[1e999]"] {
            assert!(Rendered::from_json(json).is_err(), "{json}");
        }
    }

    #[test]
    fn numbers_inside_serialize_as_numbers() {
        let json = r#"{"a":[1.5,-0.25,18446744073709551615],"b":{"c":2.5}}"#;
        let mut out = JsonWriter::default();
        out.raw(json);
        let rendered = out.finish();
        assert_eq!(serde_json::to_string(&rendered).unwrap(), json);
        assert_eq!(
            rendered.into_tree().unwrap(),
            serde_json::from_str::<ConstValue>(json).unwrap()
        );
    }

    #[test]
    fn how_long_the_json_is() {
        use crate::value;

        let mut charged = JsonWriter::default();
        charged.string("known");
        assert_eq!(charged.charge(), 7);
        let values = [
            value!(null),
            value!([true, false, [], {}, [[]], {"a": {}}]),
            value!([
                0,
                9,
                10,
                -1,
                -1234,
                0.25,
                1e300,
                18_446_744_073_709_551_615_u64
            ]),
            value!({"a": 1, "bcd": "text", "e": {"f": [null, "g"]}}),
            ConstValue::Enum(Name::new("RED")),
            ConstValue::Binary(vec![0, 9, 10, 99, 100, 255].into()),
            ConstValue::Binary(Vec::new().into()),
            ConstValue::List(vec![charged.0.clone().into(), value!(1)]),
        ];
        for mut value in values {
            let mut json = Vec::new();
            value.write_json(&mut json);
            assert_eq!(value.json_len(), json.len(), "{value}");
            let known = match &value {
                ConstValue::List(items) if matches!(items[0], ConstValue::Rendered(_)) => 7,
                _ => 0,
            };
            assert_eq!(value.uncharged(), json.len() - known);
            assert_eq!(value.take_uncharged(), json.len() - known);
            assert_eq!(value.take_uncharged(), json.len());
        }
    }

    #[cfg(feature = "shared-text")]
    #[test]
    fn copies_have_their_text_together() {
        let long = "b".repeat(2 * COPY_MAX);
        let inside = || {
            let mut out = JsonWriter::default();
            out.raw("[");
            out.string(&long);
            out.raw("]");
            out.finish()
        };
        for (value, text) in [
            (written_value("{\"a\":1}"), "{\"a\":1}".to_owned()),
            (inside(), format!("[\"{long}\"]")),
            (
                {
                    let mut out = JsonWriter::default();
                    out.raw("{\"a\":");
                    out.put(inside());
                    out.raw("}");
                    out.finish()
                },
                format!("{{\"a\":[\"{long}\"]}}"),
            ),
        ] {
            let shared = value.clone().share();
            let copy = shared.clone();
            let address = |value: &ConstValue| match value {
                ConstValue::Rendered(rendered) => rendered.0.shared().unwrap().as_ptr(),
                _ => unreachable!(),
            };
            assert_eq!(address(&shared), address(&copy));
            assert_eq!(address(&shared), address(&copy.clone().share()));

            assert_eq!(json(&shared), text);
            assert_eq!(shared.json_len(), text.len());
            assert_eq!(shared, value);
            assert_eq!(
                shared.clone().into_tree().unwrap(),
                value.clone().into_tree().unwrap()
            );
            assert_eq!(serde_json::to_string(&shared).unwrap(), text);
            assert_eq!(
                json(&crate::to_value(vec![shared.clone()]).unwrap()),
                format!("[{text}]")
            );

            // Each copy is noted by whoever has it.
            for mut copy in [shared.clone(), copy] {
                assert_eq!(copy.take_uncharged(), text.len());
            }
            let ConstValue::Rendered(rendered) = &shared else {
                unreachable!()
            };
            let mut noted = rendered.clone();
            assert_eq!(noted.charge(), text.len());
            assert_eq!(noted.charge(), 0);

            // Alone, inside other text, and copied from there.
            let whole = rendered.clone().into_text(Cow::Borrowed(b"<"), b">");
            assert_eq!(whole, format!("<{text}>").into_bytes());
            let mut out = JsonWriter::default();
            out.raw("[");
            out.put(shared.clone());
            out.raw(",");
            out.copy_text(&mut rendered.clone());
            out.raw("]");
            let list = out.finish();
            assert_eq!(list.json_len(), 2 * text.len() + 3);
            assert_eq!(json(&list), format!("[{text},{text}]"));
            let mut out = JsonWriter::default();
            out.raw(" ");
            out.put(shared.clone());
            let ConstValue::Rendered(outer) = out.finish() else {
                unreachable!()
            };
            let whole = outer.into_text(Cow::Borrowed(b"<"), b">");
            assert_eq!(whole, format!("< {text}>").into_bytes());
            // The first is still as it was.
            assert_eq!(json(&shared), text);
        }
        assert_eq!(ConstValue::from(1).share(), ConstValue::from(1));
    }

    #[cfg(feature = "shared-text")]
    #[test]
    fn texts_are_compared_byte_by_byte() {
        let shared = |text| written_value(text).share();
        let one = shared("{\"a\":1}");
        assert!(one.is_same_text(&one.clone()));
        for (text, is_same) in [
            ("{\"a\":1}", true),
            ("{\"a\":2}", false),
            ("{\"a\":1 }", false),
            ("{\"a\":10}", false),
            ("{}", false),
        ] {
            assert_eq!(one.is_same_text(&shared(text)), is_same, "{text}");
            assert_eq!(shared(text).is_same_text(&one), is_same, "{text}");
            // Also if only one of them is shared.
            assert_eq!(one.is_same_text(&written_value(text)), is_same, "{text}");
        }
        assert!(shared("null").is_same_text(&ConstValue::Null));
        assert!(!one.is_same_text(&ConstValue::Null));
        // It has another text for the same value.
        assert!(!shared("1.0").is_same_text(&ConstValue::from(1)));
    }

    #[cfg(feature = "shared-text")]
    fn written_value(text: &str) -> ConstValue {
        let mut out = JsonWriter::default();
        out.raw(text);
        out.finish()
    }
}
