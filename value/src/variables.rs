// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{
    cell::Cell,
    collections::BTreeMap,
    fmt::{self, Debug, Display, Formatter},
    ops::{Deref, DerefMut},
    sync::{Arc, OnceLock},
};

use serde_core::{Deserialize, Deserializer, Serialize, Serializer};

use crate::{ConstValue, Document, Kind, Name, Node};

/// Variables of a query.
///
/// Those of a request that came as JSON stay as they were read. The map of them is made when
/// something asks for it, which the execution of a request does not.
// A request is moved and kept in futures, and many have none, so they are not in here. Clones
// share them until one is changed: a program may send the same ones with many requests.
#[derive(Clone, Default)]
pub struct Variables(Option<Arc<Held>>);

#[derive(Clone, Default)]
struct Held {
    /// What they were read as, until the map may be changed. They are in `map` otherwise.
    read: Option<Read>,
    map: BTreeMap<Name, ConstValue>,
}

#[derive(Clone)]
struct Read {
    /// An object.
    document: Document,
    /// A copy of it, if something asked for that.
    map: OnceLock<BTreeMap<Name, ConstValue>>,
}

thread_local! {
    static MAPS_MADE: Cell<usize> = const { Cell::new(0) };
}

fn count_map() {
    MAPS_MADE.set(MAPS_MADE.get().wrapping_add(1));
}

impl Debug for Variables {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Variables").field(&**self).finish()
    }
}

impl PartialEq for Variables {
    fn eq(&self, other: &Self) -> bool {
        **self == **other
    }
}

impl Eq for Variables {}

impl Display for Variables {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str("{")?;
        for (i, (name, value)) in self.iter().enumerate() {
            write!(f, "{}{}: {}", if i == 0 { "" } else { ", " }, name, value)?;
        }
        f.write_str("}")
    }
}

impl Serialize for Variables {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        (**self).serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Variables {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        <Option<BTreeMap<Name, ConstValue>>>::deserialize(deserializer)
            .map(|map| Self::from(map.unwrap_or_default()))
    }
}

impl From<BTreeMap<Name, ConstValue>> for Variables {
    fn from(map: BTreeMap<Name, ConstValue>) -> Self {
        if map.is_empty() {
            return Self::default();
        }
        Self(Some(Arc::new(Held { read: None, map })))
    }
}

impl Variables {
    /// Get the variables from a GraphQL value.
    ///
    /// If the value is not a map, then no variables will be returned.
    #[must_use]
    pub fn from_value(value: ConstValue) -> Self {
        match value {
            ConstValue::Object(obj) => Self::from(obj.into_iter().collect::<BTreeMap<_, _>>()),
            _ => Self::default(),
        }
    }

    /// Get the variables as a GraphQL value.
    #[must_use]
    pub fn into_value(self) -> ConstValue {
        let map = self.0.map(|held| Arc::unwrap_or_clone(held).into_map());
        ConstValue::Object(map.unwrap_or_default().into_iter().collect())
    }

    /// Keeps the variables as they were read. Null stands for none, and `None` is for what
    /// is no object.
    #[doc(hidden)]
    #[must_use]
    pub fn from_document(document: Document) -> Option<Self> {
        let root = document.root();
        let is_empty = match root.kind() {
            Kind::Null => true,
            Kind::Object => root.len_of_fields() == 0,
            Kind::Boolean
            | Kind::Number
            | Kind::String
            | Kind::Enum
            | Kind::List
            | Kind::Opaque => return None,
        };
        if is_empty {
            return Some(Self::default());
        }
        let read = Read {
            document,
            map: OnceLock::new(),
        };
        Some(Self(Some(Arc::new(Held {
            read: Some(read),
            map: BTreeMap::new(),
        }))))
    }

    /// The value of a variable, where it is.
    #[doc(hidden)]
    #[inline]
    #[must_use]
    pub fn lent(&self, name: &str) -> Option<Node<'_>> {
        let held = self.0.as_deref()?;
        match &held.read {
            Some(read) => read.find(name),
            None => held.map.get(name).map(Node::from),
        }
    }

    /// All of them, where they are and in no order that means anything.
    #[doc(hidden)]
    pub fn entries(&self) -> impl Iterator<Item = (&str, Node<'_>)> {
        self.0.iter().flat_map(|held| {
            let read = held.read.iter();
            let read = read.flat_map(|it| it.document.root().fields());
            // It has none if they are in what was read.
            let map = held.map.iter();
            read.chain(map.map(|(name, value)| (name.as_str(), Node::from(value))))
        })
    }

    /// Makes each of them a [`ConstValue`], for whoever reads nothing else. Each node is one
    /// then, see [`Node::as_value`].
    #[doc(hidden)]
    pub fn keep_values(&mut self) {
        if let Some(held) = &mut self.0
            && held.read.is_some()
            && let held = Arc::make_mut(held)
            && let Some(Read { document, map }) = held.read.take()
        {
            held.read = Some(Read {
                document: document.into_value().into(),
                map,
            });
        }
    }

    /// How often this thread made the map of variables that were kept as they were read.
    #[doc(hidden)]
    #[must_use]
    pub fn maps_made() -> usize {
        MAPS_MADE.get()
    }
}

impl Read {
    /// It is not part of the one that reads a variable, which has that of the map.
    #[inline(never)]
    fn find(&self, name: &str) -> Option<Node<'_>> {
        self.document.field(name)
    }
}

impl Held {
    /// Puts them into the map alone: what is changed there is not in what was read.
    fn keep_map(&mut self) {
        if let Some(Read { document, map }) = self.read.take() {
            self.map = map.into_inner().unwrap_or_else(|| {
                count_map();
                match document.into_value() {
                    ConstValue::Object(fields) => fields.into_iter().collect(),
                    // It is an object.
                    _ => BTreeMap::new(),
                }
            });
        }
    }

    fn into_map(mut self) -> BTreeMap<Name, ConstValue> {
        self.keep_map();
        self.map
    }
}

#[cold]
#[inline(never)]
fn map_of(document: &Document) -> BTreeMap<Name, ConstValue> {
    count_map();
    let fields = document.root().fields();
    fields
        .map(|(name, value)| (Name::new(name), value.to_value()))
        .collect()
}

impl From<Variables> for ConstValue {
    fn from(variables: Variables) -> Self {
        variables.into_value()
    }
}

impl Deref for Variables {
    type Target = BTreeMap<Name, ConstValue>;

    fn deref(&self) -> &Self::Target {
        static NONE: BTreeMap<Name, ConstValue> = BTreeMap::new();
        let Some(held) = &self.0 else {
            return &NONE;
        };
        match &held.read {
            Some(read) => read.map.get_or_init(|| map_of(&read.document)),
            None => &held.map,
        }
    }
}

impl DerefMut for Variables {
    fn deref_mut(&mut self) -> &mut Self::Target {
        let held = Arc::make_mut(self.0.get_or_insert_default());
        held.keep_map();
        &mut held.map
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A program may hold them over a panic that it catches, as it may a map.
    #[test]
    fn they_can_be_held_where_a_map_can() {
        fn check<T: Send + Sync + Unpin + std::panic::UnwindSafe + std::panic::RefUnwindSafe>() {}
        check::<BTreeMap<Name, ConstValue>>();
        check::<Variables>();
    }

    /// Clones share the map until one of them is changed.
    #[test]
    fn a_change_of_a_clone_is_in_that_one_alone() {
        let mut variables = Variables::default();
        variables.insert(Name::new("a"), ConstValue::from(1));
        let mut clone = variables.clone();
        assert!(std::ptr::eq(&*clone, &*variables));
        clone.insert(Name::new("b"), ConstValue::from(2));

        assert_eq!(variables.to_string(), "{a: 1}");
        assert_eq!(clone.to_string(), "{a: 1, b: 2}");
        assert_eq!(clone.clone().into_value().to_string(), "{a: 1, b: 2}");
        assert_eq!(clone.to_string(), "{a: 1, b: 2}");
    }
}

#[cfg(all(test, feature = "json"))]
mod json_tests {
    use serde_core::de::{DeserializeSeed, MapAccess, Visitor};

    use super::*;
    use crate::json::{self, DocumentSeed, ErrorKind, Limited, from_str};

    /// Reads the variables that are the only member of an object, as those of a request are.
    struct Request<'a>(DocumentSeed<'a>);

    impl<'de> Visitor<'de> for Request<'_> {
        type Value = Document;

        fn expecting(&self, f: &mut Formatter<'_>) -> fmt::Result {
            f.write_str("an object")
        }

        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Document, A::Error> {
            map.next_key::<Name>()?;
            map.next_value_seed(self.0)
        }
    }

    fn kept(text: &str) -> json::Result<Option<Variables>> {
        let text = format!("{{\"variables\":{text}}}");
        let text = Limited::with_any_values(text.as_bytes())?;
        text.read_kept(Request(text.document_seed()))
            .map(Variables::from_document)
    }

    /// Texts that the two ways to read them could take differently.
    const TEXTS: &[(&str, &str)] = &[
        ("{}", "{}"),
        ("null", "{}"),
        (
            r#"{"a":1,"b":-1,"c":1.5,"d":true,"e":null,"f":"text","g":[1,[2,{"h":[]}]],"i":{"j":{}}}"#,
            r#"{a: 1, b: -1, c: 1.5, d: true, e: null, f: "text", g: [1, [2, {h: []}]], i: {j: {}}}"#,
        ),
        // Escapes, and a name that is empty.
        (
            r#"{"":"","b":"\ud83d\ude00 \" \\ \/","c":"é€😀","d\u00e9":1}"#,
            r#"{: "", b: "😀 \" \\ /", c: "é€😀", dé: 1}"#,
        ),
        // A name twice: the last value, at the place of the first.
        (r#"{"a":1,"b":2,"a":3}"#, "{a: 3, b: 2}"),
        (
            r#"{"x":{"a":1,"b":2,"a":{"c":1,"c":2}},"y":[{"k":1,"k":null}]}"#,
            "{x: {a: {c: 2}, b: 2}, y: [{k: null}]}",
        ),
        (
            r#"{"x":{"a":1,"b":2,"c":3,"d":4,"e":5,"f":6,"g":7,"h":8,"i":9,"a":10}}"#,
            "{x: {a: 10, b: 2, c: 3, d: 4, e: 5, f: 6, g: 7, h: 8, i: 9}}",
        ),
        // So deep that an engine reads it in another way in some builds, with other fields
        // around what is deep and a name twice there and in it.
        (
            r#"{"z":1,"b":[[[[[[[[[[1]]]]]]]]]],"y":{"q":"\u0062","p":{}},"z":{"k":[],"j":"x"},"a":-1.5}"#,
            "{a: -1.5, b: [[[[[[[[[[1]]]]]]]]]], y: {q: \"b\", p: {}}, z: {k: [], j: \"x\"}}",
        ),
        (
            r#"{"a":{"b":1,"c":[[[[[[[[[[1]]]]]]]]]],"b":[true],"d":null}}"#,
            "{a: {b: [true], c: [[[[[[[[[[1]]]]]]]]]], d: null}}",
        ),
        (
            r#"{"a":[[[[[[[[[[{"b":1,"c":2,"b":3}]]]]]]]]]],"c":false}"#,
            "{a: [[[[[[[[[[{b: 3, c: 2}]]]]]]]]]], c: false}",
        ),
        (
            r#"{"a":{"n9":9,"n8":8,"n7":7,"n6":6,"n5":5,"n4":4,"n3":3,"n2":2,"n1":1,"n0":[[[[[[[[["\n"]]]]]]]]]}}"#,
            "{a: {n9: 9, n8: 8, n7: 7, n6: 6, n5: 5, n4: 4, n3: 3, n2: 2, n1: 1, n0: [[[[[[[[[\"\\n\"]]]]]]]]]}}",
        ),
        (
            r#"{"a":[[[[[[[[[[1]]]]]]]]]]}"#,
            "{a: [[[[[[[[[[1]]]]]]]]]]}",
        ),
        (" \n{ \"a\" : [ 1 , 2 ] }\t", "{a: [1, 2]}"),
    ];

    #[test]
    fn what_is_kept_is_what_is_read_into_a_map() {
        for (text, _) in TEXTS {
            let kept = kept(text).unwrap().unwrap();
            let map: Variables = from_str(text).unwrap();
            let names: Vec<_> = map.keys().map(Name::as_str).collect();
            assert_eq!(kept.entries().count(), names.len(), "{text}");
            for name in names {
                // What kind a number is and the order of the fields are in this, too.
                let node = kept.lent(name).unwrap();
                assert_eq!(
                    format!("{:?}", node.to_value()),
                    format!("{:?}", map[name]),
                    "{text}: {name}"
                );
            }
            assert!(kept.lent("no such name").is_none());
            assert_eq!(kept, map, "{text}");
            assert_eq!(format!("{kept:?}"), format!("{map:?}"), "{text}");
        }
        for text in ["1", "[]", "\"a\"", "true"] {
            assert!(kept(text).unwrap().is_none(), "{text}");
            assert_eq!(
                from_str::<Variables>(text).unwrap_err().kind(),
                ErrorKind::Structure
            );
        }
        for (text, kind) in [
            ("{\"a\":1e999}", ErrorKind::NumberOutOfRange),
            ("{\"a\":-1e999}", ErrorKind::NumberOutOfRange),
            ("{\"a\":}", ErrorKind::Syntax),
            ("{\"a\":01}", ErrorKind::Syntax),
            ("{\"a\":\"\\ud800\"}", ErrorKind::Syntax),
        ] {
            assert_eq!(kept(text).err().unwrap().kind(), kind, "{text}");
            assert_eq!(from_str::<Variables>(text).unwrap_err().kind(), kind);
            // Next to what is deep, and in it.
            let wrong = &text["{\"a\":".len()..text.len() - 1];
            for deep in [
                format!(
                    "{{\"a\":{wrong},\n\"b\":{}1{}}}",
                    "[".repeat(20),
                    "]".repeat(20)
                ),
                format!(
                    "{{\"b\":{}1{},\n\"a\":{wrong}}}",
                    "[".repeat(20),
                    "]".repeat(20)
                ),
                format!("{{\"b\":\n{}1,{wrong}{}}}", "[".repeat(20), "]".repeat(20)),
            ] {
                let err = kept(&deep).err().unwrap();
                assert_eq!(err.kind(), kind, "{deep}");
                // The same place, in the text that `kept` makes of it.
                let whole = format!("{{\"variables\":{deep}}}");
                let map = from_str::<BTreeMap<Name, ConstValue>>(&whole).unwrap_err();
                assert_eq!(err, map, "{deep}");
            }
        }
    }

    #[test]
    fn what_is_kept_is_what_the_text_says() {
        for (text, expected) in TEXTS {
            assert_eq!(kept(text).unwrap().unwrap().to_string(), *expected);
        }
        let float = |value| ConstValue::from_f64(value).unwrap();
        for (text, expected) in [
            ("0", ConstValue::from(0_u64)),
            ("-0", float(0.0)),
            ("-0.0", float(0.0)),
            ("0.0", float(0.0)),
            ("18446744073709551615", ConstValue::from(u64::MAX)),
            ("18446744073709551616", float(18_446_744_073_709_551_616.0)),
            ("-9223372036854775808", ConstValue::from(i64::MIN)),
            ("-9223372036854775809", float(-9_223_372_036_854_775_809.0)),
            (
                "123456789012345678901234567890",
                float(123_456_789_012_345_678_901_234_567_890.0),
            ),
            ("1e2", float(100.0)),
            ("1.0", float(1.0)),
            ("1E-2", float(0.01)),
        ] {
            let read = kept(&format!("{{\"a\":{text}}}")).unwrap().unwrap();
            let node = read.lent("a").unwrap();
            // An integer is not the float of the same value.
            assert_eq!(
                format!("{:?}", node.to_value()),
                format!("{expected:?}"),
                "{text}"
            );
            let map: Variables = from_str(&format!("{{\"a\":{text}}}")).unwrap();
            assert_eq!(format!("{:?}", node.to_value()), format!("{:?}", map["a"]));
            // At each level of a deep text.
            const LEVELS: usize = 20;
            let item = format!("[{text},");
            let deep = format!(
                "{{\"a\":{}{text}{}}}",
                item.repeat(LEVELS),
                "]".repeat(LEVELS)
            );
            let read = kept(&deep).unwrap().unwrap();
            let mut node = read.lent("a").unwrap();
            for level in 0..LEVELS {
                let number = node.items().next().unwrap().to_value();
                assert_eq!(
                    format!("{number:?}"),
                    format!("{expected:?}"),
                    "{text} {level}"
                );
                node = node.items().nth(1).unwrap();
            }
            assert_eq!(format!("{:?}", node.to_value()), format!("{expected:?}"));
        }
    }

    /// The map is not made until it is asked for, and what was read is gone once the map may
    /// have changed.
    #[test]
    fn the_map_is_made_when_asked_for() {
        let mut read = kept(r#"{"a":[1,2],"b":"x"}"#).unwrap().unwrap();
        let made = Variables::maps_made();
        assert_eq!(read.lent("b").unwrap().text(), Some("x"));
        assert_eq!(read.lent("a").unwrap().items().len(), 2);
        assert!(read.lent("c").is_none());
        assert_eq!(read.entries().count(), 2);
        assert_eq!(Variables::maps_made(), made);

        let mut values = read.clone();
        values.keep_values();
        let a = values.lent("a").unwrap().as_value();
        assert_eq!(a, Some(&ConstValue::from(vec![1, 2])));
        assert_eq!(Variables::maps_made(), made);

        assert_eq!(read.get("b"), Some(&ConstValue::from("x")));
        assert_eq!(read.len(), 2);
        assert_eq!(Variables::maps_made(), made + 1);
        read.insert(Name::new("c"), ConstValue::Null);
        assert_eq!(Variables::maps_made(), made + 1);
        assert!(read.lent("c").unwrap().is_null());
        assert_eq!(read.entries().count(), 3);
        assert_eq!(
            read.clone().into_value().to_string(),
            "{a: [1, 2], b: \"x\", c: null}"
        );

        // Changed before anything asked for it.
        values.remove("a");
        assert_eq!(Variables::maps_made(), made + 2);
        assert_eq!(values.to_string(), "{b: \"x\"}");
        assert!(values.lent("a").is_none());
    }

    #[test]
    fn a_seed_is_for_any_deserializer() {
        let text = Limited::with_any_values(b"{}").unwrap();
        let value = serde_json::json!({ "a": [1, { "b": null }] });
        let read = text.document_seed().deserialize(value).unwrap();
        let read = Variables::from_document(read).unwrap();
        assert_eq!(read.to_string(), "{a: [1, {b: null}]}");
    }

    /// The stack of the threads that some systems start is this small.
    #[test]
    fn nested_variables_fit_on_a_small_stack() {
        let nested = |opens: &str, closes: &str, levels: usize| {
            let (opens, closes) = (opens.repeat(levels), closes.repeat(levels));
            format!("{{\"a\":{opens}1{closes}}}")
        };
        // With the object around it and the one that `kept` adds.
        let deepest = json::MAX_DEPTH - 2;
        for (levels, kilobytes) in [(1, 256), (5, 256), (6, 256), (40, 256), (deepest, 512)] {
            for (opens, closes) in [("[", "]"), ("{\"b\":", "}"), ("{\"b\":[", "]}")] {
                let levels = levels / opens.matches(['[', '{']).count();
                let text = nested(opens, closes, levels);
                let thread = std::thread::Builder::new().stack_size(kilobytes << 10);
                let entries = thread.spawn(move || {
                    let read = kept(&text).unwrap().unwrap();
                    (read.entries().count(), read.len())
                });
                assert_eq!(entries.unwrap().join().unwrap(), (1, 1));
            }
        }
        let text = nested("[", "]", deepest + 1);
        assert_eq!(kept(&text).err().unwrap().kind(), ErrorKind::TooDeep);
    }
}
