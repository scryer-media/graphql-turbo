//! JSON text as a value, so a resolver can write its answer straight to the
//! bytes that are sent instead of building a tree of values first.

use std::{
    cell::{Cell, RefCell},
    collections::HashSet,
    fmt,
    hash::{BuildHasherDefault, Hasher},
    ops::Range,
};

use serde::{
    Deserializer, Serialize, Serializer,
    de::{DeserializeSeed, Error as _, MapAccess, SeqAccess, Visitor},
    ser::{Error as _, SerializeMap, SerializeSeq},
};

use crate::{ConstValue, Name, json};

/// A value that is already JSON text.
///
/// Objects and lists an executor resolves come as one of these. Fields that
/// had to wait for something are kept beside the text, and are put in their
/// places when the whole answer is written.
///
/// It serializes as the JSON it holds, and compares equal to the value that
/// JSON stands for. [`ConstValue::write_json`] is the fast way to get the text;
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
    holes: Vec<Hole>,
    /// The objects in the text that name themselves. In order of `start`.
    entities: Vec<Entity>,
    deduplicated: bool,
}

#[derive(Clone)]
struct Hole {
    at: usize,
    value: ConstValue,
}

/// An object with both `__typename` and `id`, which is what it takes to tell
/// that two objects are the same thing.
#[derive(Clone)]
struct Entity {
    /// Its type and the fields that lead to it. Two objects can only stand in
    /// for each other when both agree.
    kind: u64,
    start: usize,
    end: usize,
    /// `"__typename":"..."`.
    typename: Range<usize>,
    /// `"id":...`, up to where the value ends, or starts if it is a hole.
    id: Range<usize>,
    id_value: IdValue,
}

#[derive(Clone)]
enum IdValue {
    /// Where the value starts in the text.
    Text(usize),
    /// Which hole holds the value.
    Hole(usize),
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

    /// Leaves out objects that were sent before: an object with a `__typename`
    /// and an `id` is written once per path, and as just those two fields
    /// after that.
    ///
    /// Applies when the text is written, to everything this value holds. It is
    /// what [graphql-deduplicator](https://github.com/gajus/graphql-deduplicator)
    /// does, whose clients put the objects back.
    pub fn deduplicate(&mut self) {
        self.0.deduplicated = true;
    }

    pub(crate) fn from_value(value: &ConstValue) -> Self {
        let mut writer = JsonWriter::default();
        writer.value(value);
        writer.0
    }

    /// The tree of values this text stands for.
    #[must_use]
    pub fn to_value(&self) -> ConstValue {
        // Only a custom scalar can write text that is not JSON.
        json::from_slice(&self.to_text()).unwrap_or_default()
    }

    fn to_text(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.len());
        self.write_to(&mut out);
        out
    }

    /// How long the text is, or a little less when some values are not text.
    fn len(&self) -> usize {
        self.0.text.len()
            + self
                .0
                .holes
                .iter()
                .map(|hole| match &hole.value {
                    ConstValue::Rendered(rendered) => rendered.len(),
                    ConstValue::String(text) => text.len() + 2,
                    _ => 8,
                })
                .sum::<usize>()
    }

    /// The text with `before` and `after` around it, in the memory that the
    /// longest part of it is in already.
    ///
    /// A long answer is nearly always one long list with little around it.
    /// Copying that once more takes as much memory again, and for that much the
    /// system hands out fresh pages each time, which is slower than the copy.
    fn into_text(self, mut before: Vec<u8>, after: &[u8]) -> Vec<u8> {
        let mut rendered = self;
        // What comes after, from the outside in.
        let mut afters = vec![after.to_vec()];
        while !rendered.0.deduplicated
            && let Some(at) = rendered.long_hole()
        {
            let from = rendered.0.holes[at].at;
            rendered.write_range(0..at, 0..from, &mut before);
            let mut after = Vec::new();
            let (holes, end) = (rendered.0.holes.len(), rendered.0.text.len());
            rendered.write_range(at + 1..holes, from..end, &mut after);
            afters.push(after);
            if let ConstValue::Rendered(inner) = std::mem::take(&mut rendered.0.holes[at].value) {
                rendered = inner;
            }
        }
        let after_len: usize = afters.iter().map(Vec::len).sum();
        let mut out = if rendered.0.deduplicated || !rendered.0.holes.is_empty() {
            before.reserve_exact(rendered.len() + after_len);
            rendered.write_to(&mut before);
            before
        } else {
            let mut out = rendered.0.text;
            out.reserve_exact(before.len() + after_len);
            out.splice(0..0, before);
            out
        };
        for after in afters.iter().rev() {
            out.extend_from_slice(after);
        }
        out
    }

    /// The hole that has more in it than there is around it, if that is much.
    fn long_hole(&self) -> Option<usize> {
        let half = (self.len() / 2).max(COPY_MAX);
        self.0.holes.iter().position(
            |hole| matches!(&hole.value, ConstValue::Rendered(inner) if inner.len() > half),
        )
    }

    /// Writes part of the text, and the values of the holes in it.
    fn write_range(&self, holes: Range<usize>, text: Range<usize>, out: &mut impl Output) {
        let mut from = text.start;
        for hole in &self.0.holes[holes] {
            out.long(&self.0.text[from..hole.at]);
            hole.value.write_json_to(out);
            from = hole.at;
        }
        out.long(&self.0.text[from..text.end]);
    }

    pub(crate) fn write_to(&self, out: &mut impl Output) {
        if self.0.deduplicated {
            self.write_deduplicated(out, &mut Seen::default());
        } else {
            self.write_range(0..self.0.holes.len(), 0..self.0.text.len(), out);
        }
    }

    fn write_deduplicated(&self, out: &mut impl Output, seen: &mut Seen) {
        let mut from = 0;
        let mut holes = self.0.holes.iter().peekable();
        let mut entities = self.0.entities.iter().peekable();
        loop {
            let hole_at = holes.peek().map_or(usize::MAX, |hole| hole.at);
            // An object starts at its brace, so no hole shares its place.
            if let Some(entity) = entities.next_if(|entity| entity.start < hole_at) {
                let Some(id) = self.id_text(entity) else {
                    continue;
                };
                if seen.insert((entity.kind, id)) {
                    continue;
                }
                out.long(&self.0.text[from..entity.start]);
                self.write_stub(entity, out.short());
                from = entity.end;
                while holes.next_if(|hole| hole.at < from).is_some() {}
                while entities.next_if(|inner| inner.start < from).is_some() {}
            } else if let Some(hole) = holes.next() {
                out.long(&self.0.text[from..hole.at]);
                match &hole.value {
                    ConstValue::Rendered(rendered) => rendered.write_deduplicated(out, seen),
                    value => value.write_json(out.short()),
                }
                from = hole.at;
            } else {
                break;
            }
        }
        out.long(&self.0.text[from..]);
    }

    /// The JSON of an object's id, unless JavaScript would call it false.
    fn id_text(&self, entity: &Entity) -> Option<Box<[u8]>> {
        let id: Box<[u8]> = match entity.id_value {
            IdValue::Text(start) => self.0.text[start..entity.id.end].into(),
            IdValue::Hole(hole) => {
                let mut id = Vec::new();
                self.0.holes[hole].value.write_json(&mut id);
                id.into()
            }
        };
        (!matches!(
            &*id,
            b"null" | b"false" | b"\"\"" | b"0" | b"-0" | b"0.0" | b"-0.0"
        ))
        .then_some(id)
    }

    /// Writes only an object's `__typename` and `id`, in the order it has them.
    fn write_stub(&self, entity: &Entity, out: &mut Vec<u8>) {
        let id = |out: &mut Vec<u8>| {
            out.extend_from_slice(&self.0.text[entity.id.clone()]);
            if let IdValue::Hole(hole) = entity.id_value {
                self.0.holes[hole].value.write_json(out);
            }
        };
        out.push(b'{');
        if entity.typename.start < entity.id.start {
            out.extend_from_slice(&self.0.text[entity.typename.clone()]);
            out.push(b',');
            id(out);
        } else {
            id(out);
            out.push(b',');
            out.extend_from_slice(&self.0.text[entity.typename.clone()]);
        }
        out.push(b'}');
    }
}

impl From<Rendered> for ConstValue {
    fn from(value: Rendered) -> Self {
        ConstValue::Rendered(value)
    }
}

impl PartialEq for Rendered {
    fn eq(&self, other: &Self) -> bool {
        self.to_value() == other.to_value()
    }
}

impl Eq for Rendered {}

impl fmt::Debug for Rendered {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.to_value().fmt(f)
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
            HAND_OVER.set(HandOver::Given(self.0.clone()));
            return serializer.serialize_unit();
        }
        let text = self.0.to_text();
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
    gathered: Vec<u8>,
    out: &'a mut dyn std::io::Write,
    result: std::io::Result<()>,
}

impl<'a> JsonPieces<'a> {
    /// Writes to `out`.
    pub fn new(out: &'a mut dyn std::io::Write) -> Self {
        Self {
            gathered: Vec::new(),
            out,
            result: Ok(()),
        }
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
        self.result
    }

    fn write(&mut self, text: &[u8]) {
        if self.result.is_ok() {
            self.result = self.out.write_all(text);
        }
    }

    fn flush(&mut self) {
        let mut gathered = std::mem::take(&mut self.gathered);
        self.write(&gathered);
        gathered.clear();
        self.gathered = gathered;
    }
}

impl Output for JsonPieces<'_> {
    fn long(&mut self, text: &[u8]) {
        if self.gathered.len() + text.len() > GATHER {
            self.flush();
        }
        if text.len() > GATHER / 2 {
            self.flush();
            self.write(text);
        } else {
            self.gathered.extend_from_slice(text);
        }
    }

    fn short(&mut self) -> &mut Vec<u8> {
        if self.gathered.len() > GATHER / 2 {
            self.flush();
        }
        &mut self.gathered
    }
}

/// The objects written so far.
type Seen = HashSet<(u64, Box<[u8]>), BuildHasherDefault<IdHasher>>;

/// A quick hash for ids, which are our own and not picked to collide.
#[derive(Default)]
struct IdHasher(u64);

impl IdHasher {
    fn add(&mut self, word: u64) {
        self.0 = (self.0.rotate_left(5) ^ word).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
}

impl Hasher for IdHasher {
    fn finish(&self) -> u64 {
        // The map takes its buckets from the low bits, the weakest ones here.
        self.0.rotate_left(26)
    }

    fn write(&mut self, bytes: &[u8]) {
        let (words, rest) = bytes.as_chunks::<8>();
        for word in words {
            self.add(u64::from_le_bytes(*word));
        }
        let mut last = [0; 8];
        last[..rest.len()].copy_from_slice(rest);
        self.add(u64::from_le_bytes(last));
    }

    fn write_u64(&mut self, word: u64) {
        self.add(word);
    }

    fn write_usize(&mut self, word: usize) {
        self.add(word as u64);
    }
}

/// Text longer than this is not copied into the text around it.
const COPY_MAX: usize = 16 * 1024;

/// How many buffers a thread keeps: more than objects are inside each other in
/// most queries.
const SPARE_MAX: usize = 16;

thread_local! {
    /// Buffers whose text was copied to where it belongs, for the next object.
    /// A response writes thousands of objects one after the other, and this way
    /// they share a few buffers. None is longer than [`COPY_MAX`] needs.
    #[allow(clippy::vec_box)] // The boxes are what is used again.
    static SPARE: RefCell<Vec<Box<Parts>>> = const { RefCell::new(Vec::new()) };
}

/// Where a [`JsonWriter`] was, to go back to.
#[doc(hidden)]
#[derive(Clone, Copy, Default)]
pub struct Mark {
    text: usize,
    holes: usize,
    entities: usize,
}

impl Mark {
    fn end(parts: &Parts) -> Self {
        Self {
            text: parts.text.len(),
            holes: parts.holes.len(),
            entities: parts.entities.len(),
        }
    }

    /// How much text was before it.
    #[must_use]
    pub fn at(&self) -> usize {
        self.text
    }
}

/// An object being written that may turn out to have an id and a type name.
#[doc(hidden)]
#[derive(Clone, Copy)]
pub struct EntityMark(usize);

/// Writes a value as JSON text.
///
/// Each value is written by one call. Custom scalars get one in
/// `ScalarType::write_json`.
#[derive(Default)]
pub struct JsonWriter(Rendered);

impl JsonWriter {
    /// Makes room for `holes` more values that are not there yet.
    #[doc(hidden)]
    pub fn reserve_holes(&mut self, holes: usize) {
        self.0.0.holes.reserve_exact(holes);
    }

    /// A writer with room for `capacity` bytes.
    #[must_use]
    pub fn with_capacity(capacity: usize) -> Self {
        let mut parts = SPARE
            .with(|spare| spare.borrow_mut().pop())
            .unwrap_or_default();
        parts.text.reserve_exact(capacity);
        Self(Rendered(parts))
    }

    /// Writes `null`.
    pub fn null(&mut self) {
        self.raw("null");
    }

    /// Writes a boolean.
    pub fn bool(&mut self, value: bool) {
        self.raw(if value { "true" } else { "false" });
    }

    /// Writes a string, with quotes, escaping what JSON needs escaped.
    pub fn string(&mut self, value: &str) {
        json::write_str(&mut self.0.0.text, value);
    }

    /// Writes an integer.
    pub fn int(&mut self, value: i64) {
        json::write_int(&mut self.0.0.text, value);
    }

    /// Writes an integer.
    pub fn uint(&mut self, value: u64) {
        json::write_int(&mut self.0.0.text, value);
    }

    /// Writes a float, or `null` if it is not finite.
    pub fn float(&mut self, value: f64) {
        json::write_float(&mut self.0.0.text, value);
    }

    /// Writes any value.
    pub fn value(&mut self, value: &ConstValue) {
        value.write_json(&mut self.0.0.text);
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
        self.0.0.text.extend_from_slice(json.as_bytes());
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
        self.0.0.text.truncate(mark.text);
        self.0.0.holes.truncate(mark.holes);
        self.0.0.entities.truncate(mark.entities);
    }

    /// Leaves a place for a value that is not there yet, and says which.
    #[doc(hidden)]
    pub fn hole(&mut self) -> usize {
        self.0.0.holes.push(Hole {
            at: self.0.0.text.len(),
            value: ConstValue::Null,
        });
        self.0.0.holes.len() - 1
    }

    /// Puts a value in the place left for it.
    #[doc(hidden)]
    pub fn fill(&mut self, hole: usize, value: ConstValue) {
        self.0.0.holes[hole].value = value;
    }

    /// Makes room for `bytes` more.
    #[doc(hidden)]
    pub fn reserve(&mut self, bytes: usize) {
        self.0.0.text.reserve(bytes);
    }

    /// Writes a value that is not needed any more. Text is copied, so that the
    /// memory it was in can be used again at once, unless it is long: that is
    /// kept beside, and copied once when the whole answer is written.
    #[doc(hidden)]
    pub fn put(&mut self, value: ConstValue) {
        match value {
            ConstValue::Rendered(rendered)
                if rendered.0.text.len() <= COPY_MAX && !rendered.0.deduplicated =>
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

    /// Writes a value that is needed again.
    #[doc(hidden)]
    pub fn copy_value(&mut self, value: &ConstValue) {
        match value {
            ConstValue::Rendered(Rendered(parts)) if !parts.deduplicated => {
                self.copy_parts(parts, Mark::default(), Mark::end(parts));
            }
            value => self.put(value.clone()),
        }
    }

    /// Writes what another writer has from one place to another.
    #[doc(hidden)]
    pub fn copy(&mut self, other: &JsonWriter, from: Mark, to: Mark) {
        self.copy_parts(&other.0.0, from, to);
    }

    fn copy_parts(&mut self, parts: &Parts, from: Mark, to: Mark) {
        let out = &mut *self.0.0;
        let (text, first_hole) = (out.text.len(), out.holes.len());
        out.text.extend_from_slice(&parts.text[from.text..to.text]);
        if from.holes < to.holes {
            let holes = &parts.holes[from.holes..to.holes];
            out.holes.extend(holes.iter().map(|hole| Hole {
                at: hole.at - from.text + text,
                value: hole.value.clone(),
            }));
        }
        let entities = &parts.entities[from.entities..to.entities];
        let moved = |at: usize| at - from.text + text;
        out.entities.extend(entities.iter().map(|entity| Entity {
            kind: entity.kind,
            start: moved(entity.start),
            end: moved(entity.end),
            typename: moved(entity.typename.start)..moved(entity.typename.end),
            id: moved(entity.id.start)..moved(entity.id.end),
            id_value: match entity.id_value {
                IdValue::Text(start) => IdValue::Text(moved(start)),
                IdValue::Hole(hole) => IdValue::Hole(hole - from.holes + first_hole),
            },
        }));
    }

    /// Makes a list of values that were written with a comma before each.
    #[doc(hidden)]
    pub fn make_list(&mut self) {
        debug_assert_eq!(self.0.0.text.first(), Some(&b','));
        self.0.0.text[0] = b'[';
        self.raw("]");
    }

    fn append(&mut self, Rendered(mut parts): Rendered) {
        let out = &mut *self.0.0;
        let (at, holes) = (out.text.len(), out.holes.len());
        out.text.extend_from_slice(&parts.text);
        out.holes.extend(parts.holes.drain(..).map(|hole| Hole {
            at: at + hole.at,
            value: hole.value,
        }));
        let moved = |range: Range<usize>| at + range.start..at + range.end;
        out.entities
            .extend(parts.entities.drain(..).map(|entity| Entity {
                kind: entity.kind,
                start: at + entity.start,
                end: at + entity.end,
                typename: moved(entity.typename),
                id: moved(entity.id),
                id_value: match entity.id_value {
                    IdValue::Text(start) => IdValue::Text(at + start),
                    IdValue::Hole(hole) => IdValue::Hole(holes + hole),
                },
            }));
        parts.text.clear();
        SPARE.with(|spare| {
            let mut spare = spare.borrow_mut();
            if spare.len() < SPARE_MAX {
                spare.push(parts);
            }
        });
    }

    /// Starts an object that has both a `__typename` and an `id`.
    #[doc(hidden)]
    pub fn begin_entity(&mut self, kind: u64) -> EntityMark {
        let start = self.0.0.text.len();
        self.0.0.entities.push(Entity {
            kind,
            start,
            end: start,
            typename: start..start,
            id: start..start,
            id_value: IdValue::Text(start),
        });
        EntityMark(self.0.0.entities.len() - 1)
    }

    /// The object's `__typename`, key and all, was written since `start`.
    #[doc(hidden)]
    pub fn entity_typename(&mut self, entity: EntityMark, start: usize) {
        self.0.0.entities[entity.0].typename = start..self.0.0.text.len();
    }

    /// The object's `id` was written: the key since `start`, the value since
    /// `value`, or into the hole that was left there.
    #[doc(hidden)]
    pub fn entity_id(&mut self, entity: EntityMark, start: usize, value: usize) {
        let end = self.0.0.text.len();
        let entity = &mut self.0.0.entities[entity.0];
        entity.id = start..end;
        entity.id_value = if value == end {
            IdValue::Hole(self.0.0.holes.len() - 1)
        } else {
            IdValue::Text(value)
        };
    }

    /// The object is closed.
    #[doc(hidden)]
    pub fn end_entity(&mut self, entity: EntityMark) {
        self.0.0.entities[entity.0].end = self.0.0.text.len();
    }

    /// Closes the object that all of the text is.
    #[doc(hidden)]
    pub fn close(&mut self) {
        self.raw("}");
        let end = self.0.0.text.len();
        if let Some(entity) = self.0.0.entities.first_mut()
            && entity.start == 0
        {
            entity.end = end;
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
                number.with_text(|text| out.extend_from_slice(text.as_bytes()));
            }
            ConstValue::String(text) => json::write_str(out, text),
            ConstValue::Enum(name) => json::write_str(out, name),
            ConstValue::Binary(bytes) => json::write_list(out, bytes, |out, byte| {
                json::write_int(out, *byte);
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
    pub fn into_json_between(self, mut before: Vec<u8>, after: &[u8]) -> Vec<u8> {
        match self {
            ConstValue::Rendered(rendered) => rendered.into_text(before, after),
            value => {
                value.write_json(&mut before);
                before.extend_from_slice(after);
                before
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

    /// The value as a tree, without any [`Rendered`] in it.
    #[must_use]
    pub fn into_tree(self) -> ConstValue {
        match self {
            ConstValue::Rendered(rendered) => rendered.to_value(),
            ConstValue::List(items) => {
                ConstValue::List(items.into_iter().map(ConstValue::into_tree).collect())
            }
            ConstValue::Object(fields) => ConstValue::Object(
                fields
                    .into_iter()
                    .map(|(name, value): (Name, _)| (name, value.into_tree()))
                    .collect(),
            ),
            value => value,
        }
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
        while let Some(name) = fields.next_key::<String>()? {
            map.serialize_key(&name).map_err(A::Error::custom)?;
            fields
                .next_value_seed(Entry(&mut map))?
                .map_err(A::Error::custom)?;
        }
        Ok(map.end())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn written(write: impl FnOnce(&mut JsonWriter)) -> String {
        let mut writer = JsonWriter::default();
        write(&mut writer);
        let mut out = Vec::new();
        writer.finish().write_json(&mut out);
        String::from_utf8(out).unwrap()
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
                out.float(number);
                out.finish()
            }) else {
                unreachable!()
            };
            assert_eq!(rendered.to_value(), ConstValue::from(number));
            assert_eq!(
                serde_json::to_string(&rendered).unwrap(),
                serde_json::to_string(&number).unwrap()
            );
        }
        assert_eq!(written(|out| out.float(f64::NAN)), "null");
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
            out.begin_entity(1);
            out.rollback(mark);
            out.raw("]");
        });
        assert_eq!(text, r#"["kept"]"#);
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
        assert_eq!(rendered.into_tree(), tree);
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
            rendered.into_tree(),
            serde_json::from_str::<ConstValue>(json).unwrap()
        );
    }
}
