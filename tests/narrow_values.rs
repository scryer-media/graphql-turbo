// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Objects that hold their fields, and lists of numbers, booleans and `null`, are written
//! several values at a time. The text is that of any other.

#![cfg(feature = "resolvers")]

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use futures_util::FutureExt;
use graphql_turbo::*;

#[derive(SimpleObject, Clone)]
struct Held {
    small: i32,
    least: i32,
    wide: i64,
    unsigned: u32,
    float: f64,
    tiny: f64,
    yes: bool,
    no: Option<bool>,
    maybe: Option<f64>,
}

const HELD: Held = Held {
    small: 7,
    least: i32::MIN,
    wide: 1234,
    unsigned: 10_000,
    float: 1.5,
    tiny: -2.225_073_858_507_201_4e-308,
    yes: true,
    no: Some(false),
    maybe: None,
};

const ALL: &str = "small least wide unsigned float tiny yes no maybe";
const TEXT: &str = r#"{"small":7,"least":-2147483648,"wide":1234,"unsigned":10000,"float":1.5,"tiny":-2.2250738585072014e-308,"yes":true,"no":false,"maybe":null}"#;

/// The same with resolvers, which count how often they are called.
struct Called(Arc<AtomicUsize>);

impl Called {
    fn count<T>(&self, value: T) -> T {
        self.0.fetch_add(1, Ordering::Relaxed);
        value
    }
}

#[Object]
impl Called {
    fn number(&self, value: i32) -> i32 {
        self.count(value)
    }

    fn wide(&self, fits: bool) -> i64 {
        self.count(if fits { 5 } else { 5_000_000_000 })
    }

    fn fails(&self) -> Result<Option<i32>> {
        self.count(Err("it fails".into()))
    }

    fn must(&self) -> Result<i32> {
        self.count(Err("it must not".into()))
    }

    fn float(&self, finite: bool) -> Option<f64> {
        self.count(Some(if finite { 0.25 } else { f64::NAN }))
    }

    fn yes(&self) -> bool {
        self.count(true)
    }
}

struct Query {
    held: Vec<Held>,
    called: Vec<Called>,
}

#[Object]
impl Query {
    async fn held(&self) -> &[Held] {
        &self.held
    }

    async fn called(&self) -> &[Called] {
        &self.called
    }

    async fn numbers(&self, count: i32) -> Vec<i32> {
        (0..count).collect()
    }

    async fn some(&self, count: i32) -> Vec<Option<i32>> {
        (0..count).map(|at| (at % 3 != 0).then_some(at)).collect()
    }

    async fn floats(&self) -> Vec<Option<f64>> {
        let mut floats = vec![Some(0.5); 40];
        floats[20] = Some(f64::INFINITY);
        floats
    }
}

fn schema(held: usize, called: usize) -> Schema<Query, EmptyMutation, EmptySubscription> {
    counted(held, called, &Arc::default())
}

fn counted(
    held: usize,
    called: usize,
    calls: &Arc<AtomicUsize>,
) -> Schema<Query, EmptyMutation, EmptySubscription> {
    let query = Query {
        held: vec![HELD; held],
        called: (0..called).map(|_| Called(calls.clone())).collect(),
    };
    Schema::new(query, EmptyMutation, EmptySubscription).unwrap()
}

fn run(
    schema: &Schema<Query, EmptyMutation, EmptySubscription>,
    query: &str,
) -> (String, Vec<String>) {
    let response = schema.execute(query).now_or_never().unwrap();
    let mut data = Vec::new();
    response.data.write_json(&mut data);
    let errors = response.errors.iter().map(|err| {
        let path: Vec<_> = err
            .path()
            .iter()
            .map(|segment| match segment {
                PathSegment::Field(name) => name.clone(),
                PathSegment::Index(index) => index.to_string(),
            })
            .collect();
        format!("{}: {}", path.join("."), err.message)
    });
    (String::from_utf8(data).unwrap(), errors.collect())
}

fn joined(items: impl IntoIterator<Item = String>) -> String {
    items.into_iter().collect::<Vec<_>>().join(",")
}

#[test]
fn objects_that_hold_numbers() {
    for count in [0, 1, 5, 300] {
        let (data, errors) = run(&schema(count, 0), &format!("{{ held {{ {ALL} }} }}"));
        assert_eq!(errors, [""; 0]);
        let objects = joined(vec![TEXT.to_owned(); count]);
        assert_eq!(data, format!(r#"{{"held":[{objects}]}}"#));
    }
}

/// Around as many as are written at once, and with names that are too long for that.
#[test]
fn any_number_of_fields() {
    for fields in 1..=70 {
        let name = |at: usize| match at % 11 {
            10 => format!("a{at}{}", "x".repeat(40)),
            _ => format!("a{at}"),
        };
        let query = (0..fields).map(|at| format!("{}: small", name(at)));
        let query = query.collect::<Vec<_>>().join(" ");
        let (data, errors) = run(&schema(40, 0), &format!("{{ held {{ {query} }} }}"));
        assert_eq!(errors, [""; 0]);
        let object = joined((0..fields).map(|at| format!(r#""{}":7"#, name(at))));
        let objects = joined(vec![format!("{{{object}}}"); 40]);
        assert_eq!(data, format!(r#"{{"held":[{objects}]}}"#));
    }
}

/// What is no number is written as anywhere else, and no resolver is called twice.
#[test]
fn resolvers_of_numbers() {
    let schema = schema(0, 50);
    let query = "{ called { a: number(value: 1) wide(fits: false) b: fails
        c: float(finite: false) d: float(finite: true) yes e: number(value: -12345) } }";
    let (data, errors) = run(&schema, query);
    // The `Int` is too wide, and the field may not be `null`.
    assert_eq!(data, "null");
    assert_eq!(
        errors,
        ["called.0.wide: Int cannot represent a value that does not fit in 32 bits."]
    );

    let calls = Arc::default();
    let schema = counted(0, 50, &calls);
    let query = "{ called { a: number(value: 1) wide(fits: true) b: fails
        c: float(finite: false) d: float(finite: true) yes e: number(value: -12345) } }";
    let (data, errors) = run(&schema, query);
    let object = r#"{"a":1,"wide":5,"b":null,"c":null,"d":0.25,"yes":true,"e":-12345}"#;
    let objects = joined(vec![object.to_owned(); 50]);
    assert_eq!(data, format!(r#"{{"called":[{objects}]}}"#));
    let expected = (0..50).flat_map(|at| {
        [
            format!("called.{at}.b: it fails"),
            format!("called.{at}.c: Float cannot represent the value NaN."),
        ]
    });
    assert_eq!(errors, expected.collect::<Vec<_>>());
    assert_eq!(calls.load(Ordering::Relaxed), 7 * 50);
}

#[test]
fn an_error_ends_the_object() {
    let (data, errors) = run(
        &schema(0, 3),
        "{ called { a: number(value: 1) yes must b: number(value: 2) } }",
    );
    assert_eq!(data, "null");
    assert_eq!(errors, ["called.0.must: it must not"]);
}

#[test]
fn lists_of_numbers() {
    let schema = schema(0, 0);
    for count in (0..40).chain([1000, 12_000]) {
        let (data, errors) = run(&schema, &format!("{{ numbers(count: {count}) }}"));
        assert_eq!(errors, [""; 0]);
        let items = joined((0..count).map(|at| at.to_string()));
        assert_eq!(data, format!(r#"{{"numbers":[{items}]}}"#));

        let (data, errors) = run(&schema, &format!("{{ some(count: {count}) }}"));
        assert_eq!(errors, [""; 0]);
        let items = joined((0..count).map(|at| match at % 3 {
            0 => "null".to_owned(),
            _ => at.to_string(),
        }));
        assert_eq!(data, format!(r#"{{"some":[{items}]}}"#));
    }
}

#[test]
fn a_float_in_a_list_that_is_not_finite() {
    let (data, errors) = run(&schema(0, 0), "{ floats }");
    let items = joined((0..40).map(|at| if at == 20 { "null" } else { "0.5" }.to_owned()));
    assert_eq!(data, format!(r#"{{"floats":[{items}]}}"#));
    assert_eq!(errors, ["floats.20: Float cannot represent the value inf."]);
}

#[derive(Enum, Copy, Clone, Eq, PartialEq)]
enum Color {
    Red,
    LightGreen,
}

/// Its name is not found by its byte.
#[derive(Enum, Copy, Clone, Eq, PartialEq)]
#[repr(u16)]
enum Spread {
    First = 3,
    Last = 60_000,
}

#[derive(NewType, Clone)]
struct Name(String);

#[derive(NewType, Clone)]
struct Size(i64);

/// Each kind of value that an object may hold, the longest one of it where that is.
#[derive(SimpleObject, Clone)]
struct Kinds {
    bool: bool,
    i8: i8,
    i16: i16,
    i32: i32,
    i64: i64,
    isize: isize,
    u8: u8,
    u16: u16,
    u32: u32,
    u64: u64,
    usize: usize,
    f32: f32,
    f64: f64,
    string: String,
    text: &'static str,
    id: ID,
    color: Color,
    spread: Spread,
    // Behind something.
    boxed: Box<i32>,
    boxed_text: Box<String>,
    shared: Arc<String>,
    behind: Option<Arc<Box<u16>>>,
    // Those whose view is asked for.
    shared_str: Arc<str>,
    boxed_str: Box<str>,
    character: char,
    name: Name,
    size: Size,
    long: Long,
    list: Vec<Option<String>>,
    inner: Inner,
}

#[derive(SimpleObject, Clone)]
struct Inner {
    a: i32,
    b: String,
    c: bool,
    d: Option<ID>,
    more: Vec<Inner>,
}

const KINDS: &[(&str, &str)] = &[
    ("bool", "false"),
    ("i8", "-128"),
    ("i16", "-32768"),
    ("i32", "-2147483648"),
    ("i64", "-2147483648"),
    ("isize", "2147483647"),
    ("u8", "255"),
    ("u16", "65535"),
    ("u32", "2147483647"),
    ("u64", "2147483647"),
    ("usize", "0"),
    ("f32", "0.5"),
    ("f64", "-2.2250738585072014e-308"),
    ("string", r#""a \"text\"""#),
    ("text", r#""b\\""#),
    ("id", r#""c\n""#),
    ("color", r#""LIGHT_GREEN""#),
    ("spread", r#""LAST""#),
    ("boxed", "-5"),
    ("boxedText", r#""boxed""#),
    ("shared", r#""shared""#),
    ("behind", "17"),
    ("sharedStr", r#""shared str""#),
    ("boxedStr", r#""boxed str""#),
    ("character", r#""x""#),
    ("name", r#""a name""#),
    ("size", "9"),
    ("long", "-9223372036854775808"),
    ("list", r#"["one",null]"#),
    (
        "inner { a b c d more { a b c d } }",
        r#"{"a":1,"b":"in","c":true,"d":"e","more":[{"a":2,"b":"","c":false,"d":null}]}"#,
    ),
];

fn kinds() -> Kinds {
    Kinds {
        bool: false,
        i8: i8::MIN,
        i16: i16::MIN,
        i32: i32::MIN,
        i64: i32::MIN.into(),
        isize: 2_147_483_647,
        u8: u8::MAX,
        u16: u16::MAX,
        u32: 2_147_483_647,
        u64: 2_147_483_647,
        usize: 0,
        f32: 0.5,
        f64: -2.225_073_858_507_201_4e-308,
        string: "a \"text\"".to_owned(),
        text: "b\\",
        id: ID::from("c\n"),
        color: Color::LightGreen,
        spread: Spread::Last,
        boxed: Box::new(-5),
        boxed_text: Box::new("boxed".to_owned()),
        shared: Arc::new("shared".to_owned()),
        behind: Some(Arc::new(Box::new(17))),
        shared_str: "shared str".into(),
        boxed_str: "boxed str".into(),
        character: 'x',
        name: Name("a name".to_owned()),
        size: Size(9),
        long: Long(i64::MIN),
        list: vec![Some("one".to_owned()), None],
        inner: Inner {
            a: 1,
            b: "in".to_owned(),
            c: true,
            d: Some(ID::from("e")),
            more: vec![Inner {
                a: 2,
                b: String::new(),
                c: false,
                d: None,
                more: vec![],
            }],
        },
    }
}

/// Each `Option`, with something in it or not.
#[derive(SimpleObject, Clone, Default)]
struct Maybe {
    bool: Option<bool>,
    i8: Option<i8>,
    i16: Option<i16>,
    i32: Option<i32>,
    i64: Option<i64>,
    isize: Option<isize>,
    u8: Option<u8>,
    u16: Option<u16>,
    u32: Option<u32>,
    u64: Option<u64>,
    usize: Option<usize>,
    f32: Option<f32>,
    f64: Option<f64>,
    string: Option<String>,
    text: Option<&'static str>,
    id: Option<ID>,
    color: Option<Color>,
    twice: Option<Option<i32>>,
}

const MAYBE: &[(&str, &str)] = &[
    ("bool", "true"),
    ("i8", "-1"),
    ("i16", "-2"),
    ("i32", "-3"),
    ("i64", "-4"),
    ("isize", "-5"),
    ("u8", "1"),
    ("u16", "2"),
    ("u32", "3"),
    ("u64", "4"),
    ("usize", "5"),
    ("f32", "1.5"),
    ("f64", "2.5"),
    ("string", r#""s""#),
    ("text", r#""""#),
    ("id", r#""7""#),
    ("color", r#""RED""#),
    ("twice", "6"),
];

fn maybe() -> Maybe {
    Maybe {
        bool: Some(true),
        i8: Some(-1),
        i16: Some(-2),
        i32: Some(-3),
        i64: Some(-4),
        isize: Some(-5),
        u8: Some(1),
        u16: Some(2),
        u32: Some(3),
        u64: Some(4),
        usize: Some(5),
        f32: Some(1.5),
        f64: Some(2.5),
        string: Some("s".to_owned()),
        text: Some(""),
        id: Some(ID::from("7")),
        color: Some(Color::Red),
        twice: Some(Some(6)),
    }
}

/// Lists of items that are read without a view, and of some that are not.
#[derive(SimpleObject, Clone)]
struct Lists {
    small: Vec<i8>,
    wide: Vec<u64>,
    yes: Vec<bool>,
    halves: Vec<f32>,
    maybe: Vec<Option<i64>>,
    boxed: Vec<Box<i32>>,
    texts: Vec<String>,
}

struct Holder {
    kinds: Vec<Kinds>,
    maybe: Vec<Maybe>,
}

#[Object]
impl Holder {
    async fn kinds(&self) -> &[Kinds] {
        &self.kinds
    }

    async fn maybe(&self) -> &[Maybe] {
        &self.maybe
    }

    async fn lists(&self, count: usize) -> Lists {
        Lists {
            small: vec![-128; count],
            wide: vec![2_147_483_647; count],
            yes: vec![true; count],
            halves: vec![0.5; count],
            maybe: (0..count).map(|at| (at % 2 == 1).then_some(-7)).collect(),
            boxed: (0..5).map(Box::new).collect(),
            texts: vec!["t\"".to_owned(); count],
        }
    }
}

type Values = Schema<Holder, EmptyMutation, EmptySubscription>;

fn build(kinds: Vec<Kinds>) -> SchemaBuilder<Holder, EmptyMutation, EmptySubscription> {
    let maybe = vec![maybe(), Maybe::default(), maybe()];
    Schema::build(Holder { kinds, maybe }, EmptyMutation, EmptySubscription)
}

fn values(kinds: Vec<Kinds>) -> Values {
    build(kinds).finish().unwrap()
}

fn ask(schema: &Values, query: &str) -> (String, Vec<String>) {
    let response = schema.execute(query).now_or_never().unwrap();
    let mut data = Vec::new();
    response.data.write_json(&mut data);
    let errors = response.errors.iter().map(|err| err.message.clone());
    (String::from_utf8(data).unwrap(), errors.collect())
}

/// The name in the response of what is asked for.
fn key(asked: &str) -> &str {
    asked.split(' ').next().unwrap()
}

fn object(fields: &[(&str, &str)]) -> String {
    let fields = fields.iter().map(|(asked, value)| {
        let key = key(asked);
        format!(r#""{key}":{value}"#)
    });
    format!("{{{}}}", joined(fields))
}

fn selection(fields: &[(&str, &str)]) -> String {
    let asked: Vec<_> = fields.iter().map(|(asked, _)| *asked).collect();
    asked.join(" ")
}

#[test]
fn each_kind_of_value() {
    let schema = values(vec![kinds(); 3]);
    let (data, errors) = ask(&schema, &format!("{{ kinds {{ {} }} }}", selection(KINDS)));
    assert_eq!(errors, [""; 0]);
    let object = object(KINDS);
    assert_eq!(data, format!(r#"{{"kinds":[{object},{object},{object}]}}"#));
}

/// As many fields as there may be, from each one on, so that any is at any place of a row.
#[test]
fn any_values_in_any_order() {
    let schema = values(vec![kinds(); 2]);
    let around: Vec<_> = KINDS.iter().chain(KINDS).copied().collect();
    for start in 0..KINDS.len() {
        for count in 1..=40 {
            // Those that are there already have another name.
            let fields = around.iter().cycle().skip(start).take(count);
            let fields: Vec<_> = fields
                .enumerate()
                .map(|(at, (asked, value))| (format!("n{at}"), *asked, *value))
                .collect();
            let asked = fields
                .iter()
                .map(|(name, asked, _)| format!("{name}: {asked}"));
            let asked = asked.collect::<Vec<_>>().join(" ");
            let (data, errors) = ask(&schema, &format!("{{ kinds {{ {asked} }} }}"));
            assert_eq!(errors, [""; 0]);
            let object = joined(
                fields
                    .iter()
                    .map(|(name, _, value)| format!(r#""{name}":{value}"#)),
            );
            assert_eq!(
                data,
                format!(r#"{{"kinds":[{{{object}}},{{{object}}}]}}"#),
                "{asked}"
            );
        }
    }
}

#[test]
fn each_option_with_a_value_and_without() {
    let schema = values(vec![]);
    let nothing: Vec<_> = MAYBE.iter().map(|(asked, _)| (*asked, "null")).collect();
    for fields in [0..MAYBE.len(), 0..13, 13..18] {
        let (some, none) = (&MAYBE[fields.clone()], &nothing[fields]);
        let (data, errors) = ask(&schema, &format!("{{ maybe {{ {} }} }}", selection(some)));
        assert_eq!(errors, [""; 0]);
        let (some, none) = (object(some), object(none));
        assert_eq!(data, format!(r#"{{"maybe":[{some},{none},{some}]}}"#));
    }
}

#[test]
fn texts_of_any_length() {
    let plain = |len: usize| ("x".repeat(len), "x".repeat(len));
    let mut texts: Vec<_> = [0, 15, 16, 17, 31, 32, 33, 200].map(plain).into();
    for len in [0, 14, 15, 30, 31, 199] {
        let rest = "y".repeat(len);
        texts.push((format!("{rest}\"{rest}"), format!(r#"{rest}\"{rest}"#)));
        texts.push((format!("{rest}\u{1}"), format!(r"{rest}\u0001")));
    }
    let objects = texts.iter().map(|(text, _)| Kinds {
        string: text.clone(),
        id: ID::from(text.clone()),
        shared: Arc::new(text.clone()),
        name: Name(text.clone()),
        ..kinds()
    });
    let schema = values(objects.collect());
    let (data, errors) = ask(
        &schema,
        "{ kinds { i32 string a: string u8 id shared name b: string f32 } }",
    );
    assert_eq!(errors, [""; 0]);
    let objects = texts.iter().map(|(_, text)| {
        format!(
            r#"{{"i32":-2147483648,"string":"{text}","a":"{text}","u8":255,"id":"{text}","shared":"{text}","name":"{text}","b":"{text}","f32":0.5}}"#
        )
    });
    assert_eq!(data, format!(r#"{{"kinds":[{}]}}"#, joined(objects)));
}

#[test]
fn names_and_fields_that_are_left_out() {
    let schema = values(vec![kinds(); 2]);
    let long = "l".repeat(60);
    let query = format!(
        "{{ kinds {{ i8 {long}: string u8 @skip(if: true) other: id text @include(if: false)
            ... on Kinds {{ bool i8 }} {long}2: i16 color }} }}"
    );
    let (data, errors) = ask(&schema, &query);
    assert_eq!(errors, [""; 0]);
    let object = format!(
        r#"{{"i8":-128,"{long}":"a \"text\"","other":"c\n","bool":false,"{long}2":-32768,"color":"LIGHT_GREEN"}}"#
    );
    assert_eq!(data, format!(r#"{{"kinds":[{object},{object}]}}"#));
}

/// At each place of a row, among numbers alone and among others, and more than once.
#[test]
fn the_name_of_the_type() {
    let schema = values(vec![kinds(); 2]);
    for (field, value) in [("i32", "-2147483648"), ("string", r#""a \"text\"""#)] {
        for count in [1, 3, 4, 5, 15, 16, 17, 18, 33] {
            for place in 0..count {
                let asked = (0..count).map(|at| match at == place {
                    true => "__typename".to_owned(),
                    false => format!("n{at}: {field}"),
                });
                let asked = asked.collect::<Vec<_>>().join(" ");
                let (data, errors) = ask(&schema, &format!("{{ kinds {{ {asked} }} }}"));
                assert_eq!(errors, [""; 0]);
                let object = joined((0..count).map(|at| match at == place {
                    true => r#""__typename":"Kinds""#.to_owned(),
                    false => format!(r#""n{at}":{value}"#),
                }));
                assert_eq!(
                    data,
                    format!(r#"{{"kinds":[{{{object}}},{{{object}}}]}}"#),
                    "{asked}"
                );
            }
        }
    }
    let (data, errors) = ask(
        &schema,
        "{ kinds { name: __typename i8 ...rest u8 __typename } }
         fragment rest on Kinds { bool a: __typename __typename }",
    );
    assert_eq!(errors, [""; 0]);
    let object =
        r#"{"name":"Kinds","i8":-128,"bool":false,"a":"Kinds","__typename":"Kinds","u8":255}"#;
    assert_eq!(data, format!(r#"{{"kinds":[{object},{object}]}}"#));
    let names = (0..20).map(|at| format!("n{at}: __typename"));
    let names = names.collect::<Vec<_>>().join(" ");
    let (data, errors) = ask(&schema, &format!("{{ kinds {{ {names} }} }}"));
    assert_eq!(errors, [""; 0]);
    let object = joined((0..20).map(|at| format!(r#""n{at}":"Kinds""#)));
    assert_eq!(data, format!(r#"{{"kinds":[{{{object}}},{{{object}}}]}}"#));
}

const TOO_WIDE: &str = "Int cannot represent a value that does not fit in 32 bits.";

/// The error is that of the field, whatever is written before and after it, and in the
/// objects that come first.
#[test]
fn a_value_that_cannot_be_written() {
    let wide = |change: fn(&mut Kinds)| {
        let mut last = kinds();
        change(&mut last);
        values(vec![kinds(), last])
    };
    let changes: &[(&str, fn(&mut Kinds))] = &[
        ("i64", |kinds| kinds.i64 = 2_147_483_648),
        // There is no such number with 32 bits.
        #[cfg(target_pointer_width = "64")]
        ("isize", |kinds| kinds.isize = -2_147_483_649),
        ("u32", |kinds| kinds.u32 = 2_147_483_648),
        ("u64", |kinds| kinds.u64 = u64::MAX),
        ("usize", |kinds| kinds.usize = 2_147_483_648),
    ];
    for &(name, change) in changes {
        // Among numbers, and among others.
        for others in ["i8 i16 i32 u8", "i8 string id text"] {
            let query = format!("{{ kinds {{ {others} {name} bool }} }}");
            let schema = wide(change);
            let response = schema.execute(&query).now_or_never().unwrap();
            assert_eq!(response.data, Value::Null, "{query}");
            assert_eq!(response.errors.len(), 1);
            assert_eq!(response.errors[0].message, TOO_WIDE);
            assert_eq!(
                response.errors[0].path(),
                [
                    PathSegment::Field("kinds".to_owned()),
                    PathSegment::Index(1),
                    PathSegment::Field(name.to_owned()),
                ]
            );
        }
    }
    let floats: [(&str, fn(&mut Kinds), &str); 2] = [
        ("f32", |kinds| kinds.f32 = f32::INFINITY, "inf"),
        ("f64", |kinds| kinds.f64 = f64::NAN, "NaN"),
    ];
    for (name, change, value) in floats {
        let query = format!("{{ kinds {{ i8 string id {name} bool }} }}");
        let (data, errors) = ask(&wide(change), &query);
        assert_eq!(data, "null");
        assert_eq!(
            errors,
            [format!("Float cannot represent the value {value}.")]
        );
    }
}

#[test]
fn integers_with_64_bits() {
    let object = Kinds {
        i64: i64::MIN,
        isize: isize::MIN,
        u32: u32::MAX,
        u64: u64::MAX,
        usize: usize::MAX,
        ..kinds()
    };
    let schema = build(vec![object]).int_width(IntWidth::Bits64);
    let schema = schema.finish().unwrap();
    let text = format!(
        r#""i64":-9223372036854775808,"isize":{},"u32":4294967295,"u64":18446744073709551615,"usize":{}"#,
        isize::MIN,
        usize::MAX
    );
    let (data, errors) = ask(&schema, "{ kinds { i64 isize u32 u64 usize } }");
    assert_eq!(errors, [""; 0]);
    assert_eq!(data, format!(r#"{{"kinds":[{{{text}}}]}}"#));
    let (data, errors) = ask(&schema, "{ kinds { i64 isize u32 u64 usize color } }");
    assert_eq!(errors, [""; 0]);
    assert_eq!(
        data,
        format!(r#"{{"kinds":[{{{text},"color":"LIGHT_GREEN"}}]}}"#)
    );
}

#[test]
fn lists_of_each_kind() {
    let schema = values(vec![]);
    for count in [0, 1, 4, 5, 16, 17, 18, 100] {
        let query =
            format!("{{ lists(count: {count}) {{ small wide yes halves maybe boxed texts }} }}");
        let (data, errors) = ask(&schema, &query);
        assert_eq!(errors, [""; 0]);
        let all = |text: &str| joined(vec![text.to_owned(); count]);
        let maybe = joined((0..count).map(|at| ["null", "-7"][at % 2].to_owned()));
        let expected = format!(
            r#"{{"lists":{{"small":[{}],"wide":[{}],"yes":[{}],"halves":[{}],"maybe":[{maybe}],"boxed":[0,1,2,3,4],"texts":[{}]}}}}"#,
            all("-128"),
            all("2147483647"),
            all("true"),
            all("0.5"),
            all(r#""t\"""#),
        );
        assert_eq!(data, expected);
    }
}

/// The length of the response is looked at before each row, so it is refused wherever in
/// a row the text gets too long, and not before.
#[test]
fn the_limit_of_the_response_in_a_row() {
    for (field, value) in [("string", r#""a \"text\"""#), ("i32", "-2147483648")] {
        let asked = (0..300).map(|at| format!("n{at}: {field}"));
        let asked = asked.collect::<Vec<_>>().join(" ");
        let query = format!("{{ kinds {{ {asked} }} }}");
        let object = joined((0..300).map(|at| format!(r#""n{at}":{value}"#)));
        let expected = format!(r#"{{"kinds":[{{{object}}}]}}"#);
        let len = expected.len();
        for limit in (len / 2..len / 2 + 40).chain([1, len - 1]) {
            let schema = build(vec![kinds()]).limit_response_bytes(limit);
            let schema = schema.finish().unwrap();
            let response = schema.execute(&query).now_or_never().unwrap();
            assert_eq!(response.data, Value::Null);
            assert_eq!(response.errors.len(), 1);
            assert_eq!(response.errors[0].code, Some(ErrorCode::ResponseTooLarge));
        }
        let schema = build(vec![kinds()]).limit_response_bytes(len);
        let (data, errors) = ask(&schema.finish().unwrap(), &query);
        assert_eq!(errors, [""; 0]);
        assert_eq!(data, expected);
    }
}

/// Long texts in one row do not add up to more than a row of them beyond the limit.
#[test]
fn long_texts_end_with_the_limit() {
    let object = Kinds {
        string: "x".repeat(100_000),
        ..kinds()
    };
    let asked = (0..300).map(|at| format!("n{at}: string"));
    let asked = asked.collect::<Vec<_>>().join(" ");
    let schema = build(vec![object]).limit_response_bytes(1_000_000);
    let response = schema.finish().unwrap();
    let query = format!("{{ kinds {{ {asked} }} }}");
    let response = response.execute(&query).now_or_never().unwrap();
    assert_eq!(response.errors.len(), 1);
    assert_eq!(response.errors[0].code, Some(ErrorCode::ResponseTooLarge));
}
