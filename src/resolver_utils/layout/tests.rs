// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{
    borrow::Cow,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use graphql_turbo_value::__private::Spot;

use super::{
    super::output::Kind,
    HeldTable, ReadTable, Reader, Reads, Shape, Slice,
    held::{Sealed, words},
    plain_coded,
};
use crate::{
    Enum, ID, InputObject, InputType, InputValueError, InputValueResult, Name, Output, OutputType,
    SimpleObject, Value,
    connection::{Connection, Edge},
    error::InputErrorParts,
    resolver_utils::{ObjectRef, Source, Supplied, View, container::RustObject},
    value,
};

#[derive(Enum, Copy, Clone, Debug, Eq, PartialEq)]
#[graphql(internal)]
enum Color {
    Red,
    Green,
}

/// Nobody's word is taken for the parts of the tables, and none is left out.
#[test]
fn tables_can_be_shared() {
    fn is_sync<T: Sync>(_: &T) {}
    fn held<const N: usize>(table: &HeldTable<N>) {
        let HeldTable { head, fields } = table;
        is_sync(head);
        is_sync(fields);
    }
    fn read<const N: usize>(table: &ReadTable<N>) {
        let ReadTable { head, fields } = table;
        is_sync(head);
        is_sync(fields);
    }
    let _ = (held::<1>, read::<1>);
}

/// The compiler checks the size and the alignment. A `u64` has more than that of a pointer
/// on ARM with 32 bits.
#[test]
fn what_is_sealed_may_be_aligned_more_than_a_pointer() {
    struct Part {
        text: &'static str,
        number: u64,
    }
    type SealedPart = Sealed<Part, { words::<Part>() }, { align_of::<Part>() }>;
    static PARTS: [SealedPart; 2] = [
        Sealed::new(Part {
            text: "one",
            number: 1,
        }),
        Sealed::new(Part {
            text: "two",
            number: u64::MAX,
        }),
    ];

    let [one, two] = Sealed::all(&PARTS) else {
        panic!("there are two");
    };
    assert_eq!((one.text, one.number), ("one", 1));
    assert_eq!((two.text, two.number), ("two", u64::MAX));
    assert!(std::ptr::eq(PARTS[1].get(), two));
}

fn size(value: &mut u8) {
    *value *= 2;
}

/// Fields of many sizes, in an order that the compiler changes.
#[derive(InputObject, SimpleObject, Debug, PartialEq)]
#[graphql(internal, input_name = "MixedInput")]
struct Mixed {
    small: bool,
    text: String,
    #[graphql(default = 3, process_with = "size")]
    byte: u8,
    next: Option<Box<Mixed>>,
    #[graphql(default)]
    numbers: Vec<i64>,
    color: Option<Color>,
    #[graphql(skip)]
    hidden: u16,
    wide: f64,
}

fn mixed() -> Mixed {
    Mixed {
        small: true,
        text: "outer".to_owned(),
        byte: 6,
        next: Some(Box::new(Mixed {
            small: false,
            text: "inner".to_owned(),
            byte: 3,
            next: None,
            numbers: vec![],
            color: None,
            hidden: 0,
            wide: -0.5,
        })),
        numbers: vec![1, 2],
        color: Some(Color::Green),
        hidden: 0,
        wide: 2.5,
    }
}

fn mixed_value() -> Value {
    value!({
        "wide": 2.5,
        "color": "GREEN",
        "small": true,
        "text": "outer",
        "byte": 3,
        "next": { "small": false, "text": "inner", "wide": -0.5 },
        "numbers": [1, 2],
    })
}

#[test]
fn an_object_is_read_and_written() {
    let object = Mixed::read_value(&mut Supplied::from(Some(mixed_value()))).unwrap();
    assert_eq!(object, mixed());
    assert_eq!(
        object.to_value().unwrap().to_string(),
        "{small: true, text: \"outer\", byte: 6, next: {small: false, text: \"inner\", \
         byte: 3, next: null, numbers: [], color: null, wide: -0.5}, numbers: [1, 2], \
         color: GREEN, wide: 2.5}"
    );
}

/// A row reads the fields of each type from where they are.
#[test]
fn fields_are_read_without_views() {
    use graphql_turbo_value::{__private::TextRow, JsonWriter};

    struct One<'a> {
        reader: Reader<'a>,
        slot: u16,
    }

    impl TextRow<'static, 1> for One<'_> {
        type Value = u16;

        fn next(&mut self) -> Option<(&'static [u8; 1], usize, u16)> {
            Some((b":", 1, self.slot))
        }

        fn write<S: Spot>(&self, slot: u16, spot: S) -> S::Put {
            self.reader.write(slot, spot)
        }
    }

    #[derive(SimpleObject)]
    #[graphql(internal)]
    struct Each {
        yes: bool,
        a: i8,
        b: i16,
        c: i32,
        d: i64,
        e: isize,
        f: u8,
        g: u16,
        h: u32,
        i: u64,
        j: usize,
        k: f32,
        l: f64,
        text: String,
        lent: &'static str,
        id: ID,
        color: Color,
        some: Option<i32>,
        none: Option<String>,
        boxed: Box<String>,
        shared: Option<Arc<Option<u8>>>,
        list: Vec<i32>,
        shared_str: Arc<str>,
    }

    let each = Each {
        yes: true,
        a: -1,
        b: -2,
        c: -3,
        d: 1 << 40,
        e: -5,
        f: 6,
        g: 7,
        h: u32::MAX,
        i: 9,
        j: 10,
        k: 0.5,
        l: f64::NAN,
        text: "text".to_owned(),
        lent: "lent",
        id: ID::from("id"),
        color: Color::Green,
        some: Some(11),
        none: None,
        boxed: Box::new("boxed".to_owned()),
        shared: Some(Arc::new(Some(12))),
        list: vec![1],
        shared_str: "shared".into(),
    };
    let view = each.view();
    let Kind::Object(ObjectRef::Rust(RustObject::Plain(object))) = view.kind else {
        panic!("no object");
    };
    let texts = |long| {
        let reader = object.reader(long);
        // One more than there are.
        let texts = (0..24).map(|slot| {
            let wrote = |mut out: JsonWriter, wrote: usize| {
                let text = std::mem::take(out.text_mut());
                let text = String::from_utf8(text).unwrap();
                assert_eq!(text.starts_with(':'), wrote == 1);
                (wrote == 1).then(|| text[1..].to_owned())
            };
            let mut row = One { reader, slot };
            let mut out = JsonWriter::with_capacity(256);
            let count = out.narrow(1, &mut row);
            let number = wrote(out, count);
            let mut out = JsonWriter::with_capacity(256);
            let count = out.mixed(1, &mut row);
            let text = wrote(out, count);
            match object.shape(slot) {
                Shape::Number => assert_eq!(number, text),
                Shape::Text => assert!(number.is_none_or(|text| text == "null")),
                Shape::Other => assert!(number.is_none() && text.is_none()),
            }
            text.unwrap_or_default()
        });
        texts.collect::<Vec<_>>().join(" ")
    };
    assert_eq!(
        texts(true),
        "true -1 -2 -3 1099511627776 -5 6 7 4294967295 9 10 0.5  \"text\" \"lent\" \"id\" \
         \"GREEN\" 11 null \"boxed\" 12   "
    );
    assert_eq!(
        texts(false),
        "true -1 -2 -3  -5 6 7  9 10 0.5  \"text\" \"lent\" \"id\" \"GREEN\" 11 null \"boxed\" 12   "
    );

    struct Items<'a>(Slice<'a>, usize);

    impl TextRow<'static, 1> for Items<'_> {
        type Value = usize;

        fn next(&mut self) -> Option<(&'static [u8; 1], usize, usize)> {
            self.1 += 1;
            Some((b",", 1, self.1 - 1))
        }

        fn write<S: Spot>(&self, index: usize, spot: S) -> S::Put {
            self.0.write(index, true, spot)
        }
    }

    let list = Slice::new(&[1_i16, 30, -2]);
    assert_eq!(list.shape(), Shape::Number);
    let mut out = JsonWriter::with_capacity(256);
    // It ends where the list does.
    assert_eq!(out.narrow(4, &mut Items(list, 0)), 3);
    assert_eq!(std::mem::take(out.text_mut()), b",1,30,-2");
}

fn text(view: &View<'_>) -> String {
    match &view.kind {
        Kind::Str(text) => (*text).to_owned(),
        _ => panic!("no text"),
    }
}

#[test]
fn an_object_shows_its_fields() {
    let objects = vec![mixed(), mixed()];
    let list = Slice::new(&objects);
    assert_eq!(list.len(), 2);
    for index in 0..2 {
        let view = list.at(index);
        let Kind::Object(ObjectRef::Rust(RustObject::Plain(object))) = view.kind else {
            panic!("no object");
        };
        let names: Vec<_> = object.table().fields.names().collect();
        assert_eq!(
            names,
            ["small", "text", "byte", "next", "numbers", "color", "wide"]
        );
        assert_eq!(text(&object.held(1)), "outer");
        assert!(matches!(object.held(0).kind, Kind::Bool(true)));
        let next = object.held(3);
        let Kind::Object(ObjectRef::Rust(RustObject::Plain(next))) = next.kind else {
            panic!("no object");
        };
        assert_eq!(text(&next.held(1)), "inner");
        assert!(matches!(next.held(3).kind, Kind::Null));
        // There is no such field.
        assert!(matches!(object.held(7).kind, Kind::Null));
        assert!(matches!(object.held(u16::MAX).kind, Kind::Null));
    }
    assert!(matches!(list.at(2).kind, Kind::Null));
    assert!(matches!(list.at(usize::MAX).kind, Kind::Null));
    assert_eq!(Slice::new::<Mixed>(&[]).len(), 0);
}

/// Held by who counts.
static ALL: Mutex<()> = Mutex::new(());
static LIVE: AtomicUsize = AtomicUsize::new(0);
static MADE: AtomicUsize = AtomicUsize::new(0);

#[derive(Debug)]
struct Tracked(#[allow(dead_code)] String);

impl Tracked {
    fn new(text: &str) -> Self {
        LIVE.fetch_add(1, Ordering::Relaxed);
        MADE.fetch_add(1, Ordering::Relaxed);
        Self(text.to_owned())
    }
}

impl Drop for Tracked {
    fn drop(&mut self) {
        LIVE.fetch_sub(1, Ordering::Relaxed);
    }
}

/// The same without a size, but with an alignment.
#[derive(Debug)]
struct Nothing(#[allow(dead_code)] [u64; 0]);

impl Nothing {
    fn new(_: &str) -> Self {
        LIVE.fetch_add(1, Ordering::Relaxed);
        MADE.fetch_add(1, Ordering::Relaxed);
        Self([])
    }
}

impl Drop for Nothing {
    fn drop(&mut self) {
        LIVE.fetch_sub(1, Ordering::Relaxed);
    }
}

macro_rules! tracked {
    ($($ty:ident)*) => {$(
        impl InputType for $ty {
            type RawValueType = Self;

            fn type_name() -> Cow<'static, str> {
                stringify!($ty).into()
            }

            fn create_type_info(_: &mut crate::registry::Registry) -> crate::registry::Text {
                concat!(stringify!($ty), "!").into()
            }

            fn parse(value: Option<Value>) -> InputValueResult<Self> {
                match value {
                    Some(Value::String(text)) if text == "panic" => panic!("asked for"),
                    Some(Value::String(text)) => Ok(Self::new(&text)),
                    value => Err(InputValueError::expected_type(value.unwrap_or_default())),
                }
            }

            fn to_value(&self) -> crate::Result<Value> {
                Ok(Value::Null)
            }

            fn as_raw_value(&self) -> Option<&Self> {
                Some(self)
            }
        }
    )*};
}

/// The drop of it panics if it says so.
#[derive(Debug)]
struct Panicky(bool);

impl Panicky {
    fn new(text: &str) -> Self {
        LIVE.fetch_add(1, Ordering::Relaxed);
        MADE.fetch_add(1, Ordering::Relaxed);
        Self(text == "panic later")
    }
}

impl Drop for Panicky {
    fn drop(&mut self) {
        LIVE.fetch_sub(1, Ordering::Relaxed);
        assert!(!self.0, "asked for");
    }
}

tracked!(Tracked Nothing Panicky);

/// Reads `value`, of which `made` parts are made, and all are dropped if it is not there.
fn check_drops<T: InputType>(value: Value, made: usize, is_there: bool) {
    MADE.store(0, Ordering::Relaxed);
    let said = value.to_string();
    let read = catch_unwind(AssertUnwindSafe(|| {
        T::read_value(&mut Supplied::from(Some(value))).ok()
    }));
    assert_eq!(matches!(read, Ok(Some(_))), is_there, "{said}");
    assert_eq!(MADE.load(Ordering::Relaxed), made, "{said}");
    let left = if is_there { made } else { 0 };
    assert_eq!(LIVE.load(Ordering::Relaxed), left, "{said}");
    drop(read);
    assert_eq!(LIVE.load(Ordering::Relaxed), 0, "{said}");
}

/// The same for the value by itself, as what is in another one, and after `first`, which
/// is right and has `parts`.
fn check_drops_in_all<T: InputType>(
    value: &Value,
    made: usize,
    is_there: bool,
    (first, parts): (&Value, usize),
) {
    check_drops::<T>(value.clone(), made, is_there);
    check_drops::<Option<Box<T>>>(value.clone(), made, is_there);
    check_drops::<Arc<T>>(value.clone(), made, is_there);
    let list = Value::List(vec![first.clone(), value.clone()]);
    check_drops::<Vec<T>>(list, parts + made, is_there);
}

fn refuse(value: &mut Tracked) {
    assert!(value.0 != "refused", "asked for");
}

#[derive(InputObject, Debug)]
#[graphql(internal)]
struct Three {
    #[allow(dead_code)]
    one: Tracked,
    #[graphql(default_with = "Tracked::new(\"two\")", process_with = "refuse")]
    #[allow(dead_code)]
    two: Tracked,
    #[allow(dead_code)]
    three: Tracked,
}

/// Every field that was read is dropped once, and no other is.
#[test]
fn what_was_read_is_dropped() {
    let _all = ALL.lock().unwrap();
    for (value, made, is_there) in [
        (value!({"one": "1", "two": "2", "three": "3"}), 3, true),
        (value!({"one": "1", "three": "3"}), 3, true),
        (value!({"one": "1", "two": "2", "three": 3}), 2, false),
        (value!({"one": "1", "two": 2, "three": "3"}), 1, false),
        (value!({"one": 1}), 0, false),
        (value!({}), 0, false),
        (value!([]), 0, false),
        (value!({"one": "1", "two": "refused"}), 2, false),
        (value!({"one": "1", "two": "2", "three": "panic"}), 2, false),
        (value!({"one": "panic"}), 0, false),
    ] {
        MADE.store(0, Ordering::Relaxed);
        let said = value.to_string();
        let read = catch_unwind(AssertUnwindSafe(|| {
            Three::read_value(&mut Supplied::from(Some(value))).ok()
        }));
        assert_eq!(matches!(read, Ok(Some(_))), is_there, "{said}");
        assert_eq!(MADE.load(Ordering::Relaxed), made, "{said}");
        let left = if is_there { 3 } else { 0 };
        assert_eq!(LIVE.load(Ordering::Relaxed), left, "{said}");
        drop(read);
        assert_eq!(LIVE.load(Ordering::Relaxed), 0, "{said}");
    }
}

fn refuse_whole(object: &Checked) -> Result<(), &'static str> {
    assert!(object.one.0 != "panic whole", "asked for");
    if object.one.0 == "refused whole" {
        return Err("not this one");
    }
    Ok(())
}

#[derive(InputObject, Debug)]
#[graphql(internal, validator = "refuse_whole")]
struct Checked {
    one: Tracked,
    #[allow(dead_code)]
    two: Tracked,
}

/// The same for an object that is looked at once it is complete, by itself and as what
/// is in another value.
#[test]
fn what_a_validator_refuses_is_dropped() {
    let _all = ALL.lock().unwrap();
    for (value, made, is_there) in [
        (value!({"one": "1", "two": "2"}), 2, true),
        (value!({"one": "1", "two": 2}), 1, false),
        (value!({"one": "refused whole", "two": "2"}), 2, false),
        (value!({"one": "panic whole", "two": "2"}), 2, false),
    ] {
        let first = value!({"one": "1", "two": "2"});
        check_drops_in_all::<Checked>(&value, made, is_there, (&first, 2));
    }
}

#[derive(InputObject)]
#[graphql(
    internal,
    concrete(name = "EachTracked", params(Tracked)),
    concrete(name = "EachNothing", params(Nothing))
)]
#[allow(dead_code)]
struct Each<T: InputType> {
    first: Nothing,
    one: T,
    two: Nothing,
    three: T,
    last: Nothing,
}

fn refuse_each<T: InputType>(object: &EachChecked<T>) -> Result<(), &'static str> {
    match object.refuse {
        Some(1) => Err("not this one"),
        Some(_) => panic!("asked for"),
        None => Ok(()),
    }
}

#[derive(InputObject)]
#[graphql(
    internal,
    validator = "refuse_each",
    concrete(name = "EachTrackedChecked", params(Tracked)),
    concrete(name = "EachNothingChecked", params(Nothing))
)]
#[allow(dead_code)]
struct EachChecked<T: InputType> {
    refuse: Option<i32>,
    first: Nothing,
    one: T,
    two: Nothing,
    three: T,
    last: Nothing,
}

/// A struct that is written up to any of its fields when that one is wrong or panics,
/// with fields that take no room, and of a type with a parameter.
#[test]
fn what_is_before_any_field_is_dropped() {
    let _all = ALL.lock().unwrap();
    let right = value!({"first": "", "one": "1", "two": "", "three": "3", "last": ""});
    let first = (&right, 5);
    check_drops_in_all::<Each<Tracked>>(&right, 5, true, first);
    check_drops_in_all::<Each<Nothing>>(&right, 5, true, first);
    check_drops_in_all::<EachChecked<Tracked>>(&right, 5, true, first);
    check_drops_in_all::<EachChecked<Nothing>>(&right, 5, true, first);

    let with = |name: &str, field: Value| {
        let Value::Object(mut fields) = right.clone() else {
            panic!("it is one");
        };
        fields.insert(Name::new(name), field);
        Value::Object(fields)
    };
    for (made, name) in ["first", "one", "two", "three", "last"].iter().enumerate() {
        for wrong in [value!(1), value!("panic")] {
            let value = with(name, wrong);
            check_drops_in_all::<Each<Tracked>>(&value, made, false, first);
            check_drops_in_all::<Each<Nothing>>(&value, made, false, first);
            check_drops_in_all::<EachChecked<Tracked>>(&value, made, false, first);
            check_drops_in_all::<EachChecked<Nothing>>(&value, made, false, first);
        }
    }
    for refuse in [1, 2] {
        let value = with("refuse", value!(refuse));
        check_drops_in_all::<EachChecked<Tracked>>(&value, 5, false, first);
        check_drops_in_all::<EachChecked<Nothing>>(&value, 5, false, first);
    }
    check_drops::<Vec<Nothing>>(value!(["", "", ""]), 3, true);
    check_drops::<Vec<Nothing>>(value!(["", "", 1]), 2, false);
    check_drops::<Vec<Nothing>>(value!(["", "", "panic"]), 2, false);
}

#[derive(InputObject)]
#[graphql(internal)]
#[allow(dead_code)]
struct Outer {
    one: Tracked,
    #[graphql(flatten)]
    inner: Inner,
    three: Tracked,
}

#[derive(InputObject)]
#[graphql(internal)]
struct Inner {
    one: Tracked,
    #[allow(dead_code)]
    two: Tracked,
}

/// A key that two objects read, as one is flattened into the other.
#[test]
fn a_field_of_two_objects() {
    let _all = ALL.lock().unwrap();
    let right = value!({"one": "1", "two": "2", "three": "3"});
    let first = (&right, 4);
    check_drops_in_all::<Outer>(&right, 4, true, first);
    for (value, made) in [
        (value!({"one": "1", "two": 2, "three": "3"}), 2),
        (value!({"one": "1", "two": "panic", "three": "3"}), 2),
        (value!({"one": "1", "two": "2", "three": 3}), 3),
        (value!({"one": "1", "two": "2", "three": "panic"}), 3),
    ] {
        check_drops_in_all::<Outer>(&value, made, false, first);
        // Larger than a value, so the list grows on the way, with those in it.
        assert!(size_of::<Outer>() > size_of::<Value>());
        let mut list = vec![right.clone(); 30];
        check_drops::<Vec<Outer>>(Value::List(list.clone()), 120, true);
        list.push(value);
        check_drops::<Vec<Outer>>(Value::List(list), 120 + made, false);
    }
}

/// JSON can have a key twice. The last one counts, and is read once.
#[test]
fn a_key_that_is_there_twice() {
    let _all = ALL.lock().unwrap();
    let json = r#"{"one": "1", "two": "2", "one": "3"}"#;
    let value: Value = graphql_turbo_value::json::from_str(json).unwrap();
    let read = Inner::read_value(&mut Supplied::from(Some(value.clone())));
    assert_eq!(read.ok().unwrap().one.0, "3");
    check_drops::<Inner>(value, 2, true);
}

/// It takes no room.
#[derive(Enum, Copy, Clone, Debug, Eq, PartialEq)]
#[graphql(internal)]
enum Only {
    One,
}

/// Of more than one byte, most of which `One` leaves zero.
#[derive(Enum, Copy, Clone, Debug, Eq, PartialEq)]
#[graphql(internal)]
#[repr(u32)]
enum Large {
    One = 1,
    Most = u32::MAX,
}

#[test]
fn enums_of_other_sizes() {
    assert_eq!((size_of::<Only>(), size_of::<Large>()), (0, 4));
    let names = Value::List(vec![Value::Enum(Name::new("ONE")), Value::Null]);
    assert_eq!(list_of(&names).ok(), Some(vec![Some(Only::One), None]));
    assert_eq!(list_of(&names).ok(), Some(vec![Some(Large::One), None]));
    assert!(list_of::<Only>(&names).is_err());
    let names = Value::List(
        ["ONE", "MOST"]
            .map(|name| Value::Enum(Name::new(name)))
            .into(),
    );
    assert_eq!(list_of(&names).ok(), Some(vec![Large::One, Large::Most]));
    assert!(list_of::<Only>(&names).is_err());
}

#[expect(clippy::unnecessary_wraps, reason = "it is a validator")]
fn refuse_all(object: &DropPanics) -> Result<(), &'static str> {
    if object.refuse.is_some() {
        return Err("not this one");
    }
    Ok(())
}

#[derive(InputObject)]
#[graphql(internal, validator = "refuse_all")]
#[allow(dead_code)]
struct DropPanics {
    refuse: Option<i32>,
    a: Panicky,
    b: Panicky,
    c: Panicky,
}

/// The others are dropped all the same, and so is the error.
#[test]
fn a_refused_object_whose_drop_panics() {
    let _all = ALL.lock().unwrap();
    let right = value!({"a": "", "b": "", "c": ""});
    for (value, made) in [
        (
            value!({"refuse": 1, "a": "panic later", "b": "", "c": ""}),
            3,
        ),
        (
            value!({"refuse": 1, "a": "", "b": "panic later", "c": ""}),
            3,
        ),
        // Before there is an object to refuse.
        (value!({"a": "panic later", "b": "", "c": 1}), 2),
        (value!({"a": "", "b": "panic later", "c": 1}), 2),
    ] {
        check_drops_in_all::<DropPanics>(&value, made, false, (&right, 3));
    }
}

/// An enum by hand. With another number of names than of values it would not compile.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
struct Odd(u8);

impl crate::resolver_utils::EnumType for Odd {
    const NAMES: &'static [&'static str] = &["ONE", "THREE"];
    const VALUES: &'static [Self] = &[Self(1), Self(3)];
}

impl InputType for Odd {
    type RawValueType = Self;
    const READS: Reads<Self> = Reads::enumeration();

    fn type_name() -> Cow<'static, str> {
        "Odd".into()
    }

    fn create_type_info(_: &mut crate::registry::Registry) -> crate::registry::Text {
        "Odd!".into()
    }
}

#[test]
fn an_enum_by_hand() {
    let names = |names: &[&str]| {
        let names = names.iter().map(|name| Value::Enum(Name::new(name)));
        Value::List(names.collect())
    };
    let read = list_of::<Odd>(&names(&["THREE", "ONE"]));
    assert_eq!(read.ok(), Some(vec![Odd(3), Odd(1)]));
    assert!(list_of::<Odd>(&names(&["ONE", "FIVE"])).is_err());
}

fn refuse_aligned(object: &AlignedChecked) -> Result<(), &'static str> {
    assert!(std::ptr::from_ref(object).addr().is_multiple_of(64));
    match object.number {
        1 => Err("not this one"),
        2 => panic!("asked for"),
        _ => Ok(()),
    }
}

#[derive(InputObject)]
#[graphql(internal, validator = "refuse_aligned")]
#[repr(align(64))]
struct AlignedChecked {
    #[allow(dead_code)]
    text: Tracked,
    number: i64,
}

#[test]
fn an_aligned_validated_object_in_an_arc() {
    let _all = ALL.lock().unwrap();
    let right = value!({"text": "", "number": 3});
    for (number, is_there) in [(3, true), (1, false), (2, false)] {
        let value = value!({"text": "", "number": number});
        check_drops_in_all::<AlignedChecked>(&value, 1, is_there, (&right, 1));
        check_drops::<Option<AlignedChecked>>(value, 1, is_there);
    }
    let read = Arc::<AlignedChecked>::read_value(&mut Supplied::from(Some(right)));
    let read = read.ok().unwrap();
    assert!(Arc::as_ptr(&read).addr().is_multiple_of(64));
    assert_eq!(read.number, 3);
}

static OWN: AtomicUsize = AtomicUsize::new(0);

fn refuse_own(object: &Own) -> Result<(), &'static str> {
    match object.a.0.as_str() {
        "refused" => Err("not this one"),
        "panic later" => panic!("asked for"),
        _ => Ok(()),
    }
}

#[derive(InputObject)]
#[graphql(internal, validator = "refuse_own")]
struct Own {
    a: Tracked,
    #[allow(dead_code)]
    b: Tracked,
}

impl Drop for Own {
    fn drop(&mut self) {
        OWN.fetch_add(1, Ordering::Relaxed);
    }
}

/// Its own drop runs for an object that was complete, and for no other.
#[test]
fn a_validated_object_with_its_own_drop() {
    fn check<T: InputType>(value: &Value, made: usize, is_there: bool, dropped: usize) {
        OWN.store(0, Ordering::Relaxed);
        check_drops::<T>(value.clone(), made, is_there);
        assert_eq!(OWN.load(Ordering::Relaxed), dropped, "{value}");
    }

    let _all = ALL.lock().unwrap();
    let right = value!({"a": "", "b": ""});
    for (value, made, is_there, dropped) in [
        (right.clone(), 2, true, 1),
        (value!({"a": "", "b": 1}), 1, false, 0),
        (value!({"a": "", "b": "panic"}), 1, false, 0),
        (value!({"a": "refused", "b": ""}), 2, false, 1),
        (value!({"a": "panic later", "b": ""}), 2, false, 1),
    ] {
        check::<Own>(&value, made, is_there, dropped);
        check::<Option<Box<Own>>>(&value, made, is_there, dropped);
        check::<Arc<Own>>(&value, made, is_there, dropped);
        let list = Value::List(vec![right.clone(), value]);
        check::<Vec<Own>>(&list, 2 + made, is_there, 1 + dropped);
    }
}

#[derive(InputObject)]
#[graphql(internal)]
#[allow(dead_code)]
struct OuterChecked {
    one: Tracked,
    #[graphql(flatten)]
    inner: Checked,
    last: Tracked,
}

#[test]
fn a_flattened_object_with_a_validator() {
    let _all = ALL.lock().unwrap();
    let right = value!({"one": "", "two": "", "last": ""});
    for (value, made, is_there) in [
        (right.clone(), 4, true),
        (
            value!({"one": "refused whole", "two": "", "last": ""}),
            3,
            false,
        ),
        (
            value!({"one": "panic whole", "two": "", "last": ""}),
            3,
            false,
        ),
        (value!({"one": "", "two": "", "last": 1}), 3, false),
        (value!({"one": "", "two": "", "last": "panic"}), 3, false),
    ] {
        check_drops_in_all::<OuterChecked>(&value, made, is_there, (&right, 4));
    }
}

fn refuse_one(object: &Defaults) -> Result<(), &'static str> {
    if object.c == 1 {
        return Err("not this one");
    }
    Ok(())
}

#[derive(InputObject)]
#[graphql(internal, validator = "refuse_one")]
#[allow(dead_code)]
struct Defaults {
    a: Tracked,
    #[graphql(default_with = "vec![Tracked::new(\"\"), Tracked::new(\"\")]")]
    b: Vec<Tracked>,
    c: i32,
}

#[test]
fn a_validated_object_with_defaults() {
    use crate::{
        Variables,
        budget::{Counters, Requested, ValueMeter},
    };

    let _all = ALL.lock().unwrap();
    let right = value!({"a": "", "c": 2});
    let first = (&right, 3);
    check_drops_in_all::<Defaults>(&right, 3, true, first);
    check_drops_in_all::<Defaults>(&value!({"a": "", "c": "x"}), 3, false, first);
    check_drops_in_all::<Defaults>(&value!({"a": "", "c": 1}), 3, false, first);

    // The default counts for three: one before it is made, and the rest once it is there.
    for (limit, made, is_there) in [(0, 1, false), (1, 3, false), (2, 3, false), (3, 3, true)] {
        MADE.store(0, Ordering::Relaxed);
        let (counters, requested) = (Counters::default(), Requested::default());
        let variables = Variables::default();
        let values = ValueMeter::new(&counters, &requested).values(limit, &variables);
        let mut value = Supplied::absent(&values);
        value.from = Source::Lent(&right);
        let read = Defaults::read_value(&mut value).ok();
        assert_eq!(read.is_some(), is_there, "{limit}");
        assert_eq!(MADE.load(Ordering::Relaxed), made, "{limit}");
        drop(read);
        assert_eq!(LIVE.load(Ordering::Relaxed), 0, "{limit}");
    }
}

#[test]
fn an_owned_list_that_leaves_the_quick_way() {
    fn read<T: InputType>(value: Value) -> Option<T> {
        T::read_value(&mut Supplied::from(Some(value))).ok()
    }

    assert_eq!(read(value!([1, 2, 255])), Some(vec![1_u8, 2, 255]));
    let most = 1_i64 << 40;
    assert_eq!(read::<Vec<u64>>(value!([1, 2, most])), None);
    for wrong in [value!([1, 2, 256]), value!([1, 2, "x"]), value!([1, null])] {
        assert_eq!(read::<Vec<u8>>(wrong), None);
    }
    let some = Some(vec![Some(1_u8), None, Some(255)]);
    assert_eq!(read(value!([1, null, 255])), some);
    for wrong in [value!([1, 2, 256]), value!([1, 2, "x"])] {
        assert_eq!(read::<Vec<Option<u8>>>(wrong), None);
    }
}

// Miri takes minutes for the sizes that fill a stack, and has no use for them: what it
// looks for is a write beyond a place or to one that is not there. For that, a field
// that is larger than any register and a list and a box in each other a few times do.
const WIDTH: usize = if cfg!(miri) { 8 } else { 1024 };

/// Several values of the stack would be needed to have it there for each step.
#[derive(Clone)]
struct Wide([u64; WIDTH]);

impl Default for Wide {
    fn default() -> Self {
        Self([7; WIDTH])
    }
}

#[derive(InputObject)]
#[graphql(internal)]
struct Deep {
    #[graphql(skip)]
    wide: Wide,
    next: Option<Box<Deep>>,
    #[graphql(default)]
    list: Vec<Deep>,
}

#[expect(clippy::unnecessary_wraps, reason = "it is a validator")]
fn any(_: &DeepChecked) -> Result<(), &'static str> {
    Ok(())
}

/// The same, which is asked to read itself.
#[derive(InputObject)]
#[graphql(internal, validator = "any")]
struct DeepChecked {
    #[graphql(skip)]
    wide: Wide,
    next: Option<Box<DeepChecked>>,
    #[graphql(default)]
    list: Vec<DeepChecked>,
}

trait IsDeep: InputType {
    fn parts(&self) -> (&Wide, Option<&Self>);
}

macro_rules! deep {
    ($($ty:ident)*) => {$(
        impl IsDeep for $ty {
            fn parts(&self) -> (&Wide, Option<&Self>) {
                (&self.wide, self.next.as_deref().or(self.list.first()))
            }
        }
    )*};
}

deep!(Deep DeepChecked);

/// What is in each other at most is read on half of a thread's stack, however large the
/// objects are: they are not on it.
#[test]
fn large_objects_in_each_other() {
    fn check<T: IsDeep>(list: bool, depth: usize) {
        let mut value = value!({});
        for _ in 1..depth {
            value = if list {
                value!({ "list": [value] })
            } else {
                value!({ "next": value })
            };
        }
        let read = || {
            let object = Box::<T>::read_value(&mut Supplied::uncounted(Source::Lent(&value)));
            let object = object.unwrap_or_else(|_| panic!("it is right"));
            let mut next = Some(&*object);
            let mut count = 0;
            while let Some((wide, more)) = next.map(T::parts) {
                assert_eq!(wide.0[WIDTH - 1], 7);
                next = more;
                count += 1;
            }
            assert_eq!(count, depth);
        };
        std::thread::scope(|scope| {
            let thread = std::thread::Builder::new().stack_size(1 << 20);
            thread.spawn_scoped(scope, read).unwrap().join().unwrap();
        });
    }

    const MOST: usize = if cfg!(miri) {
        6
    } else {
        graphql_turbo_value::json::MAX_DEPTH
    };
    check::<Deep>(false, MOST);
    check::<Deep>(true, MOST / 2);
    check::<DeepChecked>(false, MOST);
    check::<DeepChecked>(true, MOST / 2);
}

/// Reads a list and says what is there, or where the first item is that is wrong.
fn list_of<T: InputType>(value: &Value) -> Result<Vec<T>, Box<InputErrorParts>> {
    Vec::<T>::read_value(&mut Supplied::uncounted(Source::Lent(value)))
}

/// The numbers that are read in one go, and those that are not.
#[test]
fn lists_of_numbers() {
    let most = if cfg!(miri) { 257 } else { 5000 };
    for len in [0, 1, 2, 255, 256, 257, most] {
        let numbers: Vec<i32> = (0..len).map(|number| number - 100).collect();
        let value = Value::from(numbers.clone());
        assert_eq!(list_of::<i32>(&value).ok(), Some(numbers.clone()));
        let long: Vec<i64> = numbers.into_iter().map(i64::from).collect();
        assert_eq!(list_of::<i64>(&value).ok(), Some(long.clone()));
        // It is not left out where the quick way ends.
        assert_eq!(
            list_of::<Option<i64>>(&value).ok(),
            Some(long.into_iter().map(Some).collect())
        );
    }
    let mixed = value!([1, 255, 0, 256, 4, "5"]);
    assert!(list_of::<u8>(&mixed).is_err());
    assert_eq!(
        list_of::<u8>(&value!([1, 255, 0])).ok(),
        Some(vec![1, 255, 0])
    );
    assert!(list_of::<u32>(&value!([1, (-1)])).is_err());
    // An `Int` is within 32 bits unless the schema says otherwise.
    assert!(list_of::<i64>(&value!([1, 2147483648_i64])).is_err());
}

#[derive(SimpleObject, Clone)]
#[graphql(internal)]
struct Borrowed<'a> {
    text: &'a str,
    more: Vec<&'a str>,
}

/// The view may be there longer than the object, if what it shows is.
#[test]
fn a_borrowed_text() {
    let owned = "text".to_owned();
    let object = Borrowed {
        text: &owned,
        more: vec![&owned; 2],
    };
    let plain = plain_coded(&object);
    assert_eq!(text(&plain.held(0)), "text");
    let more = plain.held(1);
    let Kind::Slice(more) = more.kind else {
        panic!("no slice");
    };
    assert_eq!(text(&more.at(1)), "text");
}

struct Pages;

#[crate::Object(internal)]
impl Pages {
    async fn page(&self) -> Connection<String, Borrowed<'static>> {
        let mut page = Connection::new(false, true);
        for text in ["one", "two"] {
            let node = Borrowed {
                text,
                more: vec![text],
            };
            page.edges.push(Edge::new(format!("at {text}"), node));
        }
        page
    }
}

/// The edges, the nodes in them and the cursors are looked at where they are.
#[test]
fn a_connection_in_a_response() {
    use futures_util::FutureExt;

    let schema = crate::Schema::new(Pages, crate::EmptyMutation, crate::EmptySubscription);
    let query = "{ page { pageInfo { hasNextPage startCursor endCursor } \
                 edges { cursor node { text more } } nodes { text } } }";
    let response = schema.unwrap().execute(query).now_or_never().unwrap();
    assert_eq!(
        response.into_result().unwrap().data,
        value!({ "page": {
            "pageInfo": { "hasNextPage": true, "startCursor": "at one", "endCursor": "at two" },
            "edges": [
                { "cursor": "at one", "node": { "text": "one", "more": ["one"] } },
                { "cursor": "at two", "node": { "text": "two", "more": ["two"] } },
            ],
            "nodes": [{ "text": "one" }, { "text": "two" }],
        } })
    );
}

struct Unit;

impl Output for Unit {
    fn view(&self) -> View<'_> {
        true.into_returned().0
    }
}

impl OutputType for Unit {
    fn type_name() -> Cow<'static, str> {
        "Unit".into()
    }

    fn create_type_info(_: &mut crate::registry::Registry) -> crate::registry::Text {
        "Unit!".into()
    }
}

#[test]
fn items_without_a_size() {
    let items = Slice::new(&[Unit, Unit, Unit]);
    assert!(matches!(items.at(2).kind, Kind::Bool(true)));
    assert!(matches!(items.at(3).kind, Kind::Null));
}
