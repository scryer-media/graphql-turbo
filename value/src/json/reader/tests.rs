// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use serde::Deserialize;
use serde_core::de::IgnoredAny;

use super::*;
use crate::{
    ConstValue,
    json::{Limited, engine, to_string},
};

/// The document of a text, as what is in it.
fn own(json: impl AsRef<[u8]>, max_values: usize) -> Option<String> {
    let reader = Reader::new(json.as_ref(), max_values)?;
    let document = reader.only_document();
    // To read past it is to look at it just the same.
    let skipped = reader.parse::<IgnoredAny>();
    assert_eq!(document.is_some(), skipped.is_some());
    document.map(|document| format!("{document:?}"))
}

/// The same with the library.
fn library(json: &[u8], max_values: usize) -> Option<String> {
    let limited = Limited::from_slice(json, max_values).ok()?;
    let mut deserializer = engine::text_deserializer(limited.text);
    let document = limited.document_seed().deserialize(&mut deserializer);
    deserializer.end().ok()?;
    limited.check_depth().ok()?;
    document.ok().map(|document| format!("{document:?}"))
}

/// The value of a text, written again. Both ways to read it give the same.
#[track_caller]
fn read(json: impl AsRef<[u8]>) -> Option<String> {
    let json = json.as_ref();
    let shown = json.escape_ascii();
    assert_eq!(own(json, usize::MAX), library(json, usize::MAX), "{shown}");
    let reader = Reader::new(json, usize::MAX)?;
    let value = reader.parse::<ConstValue>();
    let document = reader.only_document().map(Document::into_value);
    assert_eq!(value, document, "{shown}");
    value.map(|value| to_string(&value).unwrap())
}

fn number(json: &str) -> Option<Number> {
    let mut cursor = Cursor {
        text: json,
        at: 0,
        values: 0,
    };
    let number = cursor.number()?;
    assert_eq!(cursor.at, json.len(), "{json}");
    Some(number)
}

#[test]
fn numbers_are_told_apart() {
    use Number::{Float, Negative, Unsigned};

    for (json, expected) in [
        ("0", Unsigned(0)),
        ("7", Unsigned(7)),
        ("1234567", Unsigned(1_234_567)),
        ("12345678", Unsigned(12_345_678)),
        ("1735689600000", Unsigned(1_735_689_600_000)),
        ("1234567890123456", Unsigned(1_234_567_890_123_456)),
        ("9007199254740993", Unsigned(9_007_199_254_740_993)),
        ("9223372036854775807", Unsigned(i64::MAX as u64)),
        ("9223372036854775808", Unsigned(1 << 63)),
        ("9999999999999999999", Unsigned(9_999_999_999_999_999_999)),
        ("18446744073709551615", Unsigned(u64::MAX)),
        ("-1", Negative(-1)),
        ("-1234567890123456", Negative(-1_234_567_890_123_456)),
        ("-9223372036854775807", Negative(-i64::MAX)),
        ("-9223372036854775808", Negative(i64::MIN)),
        // Those that do not fit.
        ("-9223372036854775809", Float(-9_223_372_036_854_775_808.0)),
        ("18446744073709551616", Float(18_446_744_073_709_551_616.0)),
        (
            "-18446744073709551615",
            Float(-18_446_744_073_709_551_615.0),
        ),
        ("99999999999999999999", Float(1e20)),
        (
            "123456789012345678901234567890",
            Float(1.234_567_890_123_456_8e29),
        ),
        // A point or an exponent makes a float.
        ("0.0", Float(0.0)),
        ("1.0", Float(1.0)),
        ("0.1", Float(0.1)),
        ("-2.5", Float(-2.5)),
        ("3.25", Float(3.25)),
        ("0.5000000000000000000000", Float(0.5)),
        ("0.30000000000000004", Float(0.300_000_000_000_000_04)),
        ("179.9999999999999", Float(179.999_999_999_999_9)),
        // The most that is exact, and more.
        ("900719925474099.2", Float(900_719_925_474_099.2)),
        ("900719925474099.3", Float(900_719_925_474_099.3)),
        ("9007199254740.993", Float(9_007_199_254_740.993)),
        ("0.000000000000000001", Float(1e-18)),
        ("0.0000000000000000001", Float(1e-19)),
        (
            "1.0000000000000002220446049250313",
            Float(1.000_000_000_000_000_2),
        ),
        // In the middle of two floats, which goes to the even one, and just past it.
        ("9007199254740993.0", Float(9_007_199_254_740_992.0)),
        (
            "9007199254740993.0000000000000000001",
            Float(9_007_199_254_740_994.0),
        ),
        ("1e0", Float(1.0)),
        ("1E2", Float(100.0)),
        ("1e+2", Float(100.0)),
        ("-1.5e-3", Float(-0.0015)),
        ("0e99999999999999999999", Float(0.0)),
        ("1.7976931348623157e308", Float(f64::MAX)),
        ("5e-324", Float(5e-324)),
        ("2e-324", Float(0.0)),
        ("1e-99999999999999999999", Float(0.0)),
        ("123e-2", Float(1.23)),
        ("1000000000000000000000e-21", Float(1.0)),
    ] {
        assert_eq!(number(json), Some(expected), "{json}");
        assert!(read(json).is_some(), "{json}");
    }
    // Not an integer, and without its sign when it is kept.
    for json in ["-0", "-0.0", "-0e5", "-0.000"] {
        let Some(Float(zero)) = number(json) else {
            panic!("{json}");
        };
        assert!(zero == 0.0, "{json}");
        assert_eq!(read(json).as_deref(), Some("0.0"), "{json}");
    }
    for json in [
        "-",
        "--1",
        "+1",
        "01",
        "00",
        "-01",
        "00.5",
        "1.",
        "1.e1",
        ".5",
        "-.5",
        "1e",
        "1e+",
        "1e-",
        "1e+-1",
        "1e1.5",
        "1.5.5",
        "0x1",
        "1_0",
        "1a",
        "1e999",
        "-1e999",
        "1.8e308",
        "1e309",
        "NaN",
        "Infinity",
        "-Infinity",
        "1 2",
        "1-",
        "12345678901234567x",
        "0000000000000000000000001",
        "1e99999999999999999999",
        "٣",
    ] {
        assert_eq!(read(json), None, "{json}");
    }
    // What is no number after many digits, and digits up to the limit of a vector and past it.
    for len in 1..=70 {
        let digits = "1".repeat(len);
        assert!(read(&digits).is_some());
        assert_eq!(read(format!("{digits}x")), None);
        assert_eq!(read(format!("{digits}.")), None);
        assert_eq!(read(format!("{digits}e")), None);
        assert_eq!(
            number(&format!("0.{digits}")),
            format!("0.{digits}").parse().ok().map(Float)
        );
        assert_eq!(
            number(&format!("{digits}.5")),
            format!("{digits}.5").parse().ok().map(Float)
        );
    }
    // So many that it is none.
    assert_eq!(read("9".repeat(400)), None);
}

#[test]
fn strings_are_unescaped() {
    let read = |json: &str| {
        let text = Reader::new(json.as_bytes(), 1)?.parse::<String>();
        assert_eq!(
            self::read(json),
            text.as_deref().map(|text| to_string(text).unwrap()),
            "{json}"
        );
        text
    };
    for (json, expected) in [
        (r#""""#, ""),
        (r#""a""#, "a"),
        (r#""\"""#, "\""),
        (r#""\\""#, "\\"),
        (r#""\/""#, "/"),
        (r#""\b\f\n\r\t""#, "\u{8}\u{c}\n\r\t"),
        (r#""\u0000""#, "\0"),
        (r#""\u0041\u00e9\u00E9\u20ac""#, "Aéé€"),
        (r#""\ud83d\ude00""#, "😀"),
        (r#""\uD800\uDC00\udbff\udfff""#, "\u{10000}\u{10ffff}"),
        (r#""\ud7ff\ue000\uffff""#, "\u{d7ff}\u{e000}\u{ffff}"),
        (r#""\\n\\u0041\\\\""#, "\\n\\u0041\\\\"),
        ("\"\u{7f}é€😀\"", "\u{7f}é€😀"),
        (r#""{[,:]}""#, "{[,:]}"),
    ] {
        // Each of them at every place in a vector, with as much after it.
        for len in 0..=40 {
            let around = "x".repeat(len);
            let json = format!("\"{around}{}{around}\"", &json[1..json.len() - 1]);
            assert_eq!(read(&json), Some(format!("{around}{expected}{around}")));
        }
    }
    // Lengths of one, and of what is between two escapes.
    for len in 0..=200 {
        let text = "é".repeat(len / 2) + &"y".repeat(len % 2);
        assert_eq!(read(&format!("\"{text}\"")), Some(text.clone()));
        let json = format!("\"{text}\\n{text}\\\"\\u0061{text}\"");
        assert_eq!(read(&json), Some(format!("{text}\n{text}\"a{text}")));
    }
    for json in [
        r#"""#,
        r#""\"#,
        r#""\""#,
        r#""\x""#,
        r#""\'""#,
        r#""\U0041""#,
        r#""\u""#,
        r#""\u004""#,
        r#""\u004g""#,
        r#""\u+041""#,
        r#""\u 041""#,
        r#""\u00é""#,
        // Half of a pair, or none of it.
        r#""\ud800""#,
        r#""\ud800x""#,
        r#""\ud800\n""#,
        r#""\ud800\u0041""#,
        r#""\ud800\ud800""#,
        r#""\ud800\u0000""#,
        r#""\ud800\udc0""#,
        r#""\udc00""#,
        r#""\udc00\ud800""#,
        "'a'",
    ] {
        for len in [0, 1, 15, 16, 17, 31, 32, 33] {
            let json = format!("\"{}{}", "x".repeat(len), json.get(1..).unwrap());
            assert_eq!(read(&json), None, "{json}");
        }
    }
    // Each control character, wherever it is.
    for byte in 0..b' ' {
        for len in [0, 1, 15, 16, 31, 32, 64] {
            let around = "x".repeat(len);
            let json = format!("\"{around}{}{around}\"", char::from(byte));
            assert_eq!(read(&json), None, "{byte} after {len}");
        }
    }
}

#[test]
fn bytes_that_are_not_utf_8_are_refused() {
    for wrong in [
        &b"\xff"[..],
        b"\x80",
        b"\xc3",
        b"\xc0\x80",
        b"\xe2\x82",
        b"\xed\xa0\x80",
        b"\xf4\x90\x80\x80",
    ] {
        for len in [0, 1, 15, 16, 40, 200] {
            let around = vec![b'x'; len];
            let json = [b"[\"", &around[..], wrong, &around[..], b"\"]"].concat();
            assert!(Reader::new(&json, usize::MAX).is_none());
            assert_eq!(read(&json), None);
        }
    }
}

#[test]
fn words_are_these_three() {
    for json in ["null", "true", "false"] {
        assert_eq!(read(json).as_deref(), Some(json));
        for end in 1..json.len() {
            assert_eq!(read(&json[..end]), None);
        }
    }
    for json in [
        "nul1",
        "nulls",
        "True",
        "NULL",
        "tru e",
        "falsee",
        "undefined",
        "n",
        "a",
    ] {
        assert_eq!(read(json), None, "{json}");
    }
}

#[test]
fn spaces_may_be_around_everything() {
    let parts = [
        "{", "\"a\"", ":", "[", "1", ",", "{", "}", ",", "[", "]", ",", "null", "]", ",", "\"b\"",
        ":", "\"c\"", "}",
    ];
    let expected = Some(r#"{"a":[1,{},[],null],"b":"c"}"#);
    assert_eq!(read(parts.concat()).as_deref(), expected);
    for space in [" ", "\n", "\r", "\t", " \n\r\t", "\r\n  ", "   \n \t "] {
        for times in [1, 5, 16, 17, 60] {
            let space = space.repeat(times);
            let json = format!("{space}{}{space}", parts.join(&space));
            assert_eq!(read(json).as_deref(), expected);
        }
    }
    // These are none.
    for space in [
        "\u{b}", "\u{c}", "\0", "\u{a0}", "\u{feff}", "\u{2028}", "/**/", "\u{1f}",
    ] {
        for place in 0..=parts.len() {
            let (before, after) = parts.split_at(place);
            let json = format!("{}{space}{}", before.concat(), after.concat());
            assert_eq!(read(json), None, "{space:?} at {place}");
        }
    }
}

#[test]
fn what_is_not_json_is_refused() {
    for json in [
        "",
        " ",
        "[",
        "]",
        "{",
        "}",
        "[1",
        "[1,",
        "[1,]",
        "[,1]",
        "[,]",
        "[1 2]",
        "[1:2]",
        "[1}",
        "{]",
        r#"{"a"}"#,
        r#"{"a":}"#,
        r#"{"a":1,}"#,
        r#"{,"a":1}"#,
        r#"{"a" 1}"#,
        r#"{"a"::1}"#,
        r#"{"a":1 "b":2}"#,
        r#"{"a":1]"#,
        "{1:2}",
        "{null:1}",
        "{a:1}",
        r#"{"a":1,,"b":2}"#,
        "[]]",
        "{}}",
        "[] []",
        "{}{}",
        "1,",
        "[]x",
        "[] x",
        "null null",
        ":",
        ",",
        "\\",
        "[\"a\"\"b\"]",
    ] {
        assert_eq!(read(json), None, "{json}");
    }
}

#[test]
fn a_text_that_ends_too_early_is_refused() {
    let json = " {\"a\\u00e9\" : [1.5e+3, -20, true, false, null, {}, [ ]], \"ü\": \"x\\n\\ud83d\\ude00\"}";
    let expected = r#"{"aé":[1500.0,-20,true,false,null,{},[]],"ü":"x\n😀"}"#;
    assert_eq!(read(json).as_deref(), Some(expected));
    for end in 0..json.len() {
        assert_eq!(read(&json.as_bytes()[..end]), None, "{end}");
    }
}

#[test]
fn a_name_that_is_there_twice_has_the_last_value_at_the_first_place() {
    for (json, expected) in [
        (r#"{"a":1,"b":2,"a":3}"#, r#"{"a":3,"b":2}"#),
        (
            r#"{"a":1,"b":2,"\u0061":{"c":[]}}"#,
            r#"{"a":{"c":[]},"b":2}"#,
        ),
        (r#"[{"":1,"":2}]"#, r#"[{"":2}]"#),
    ] {
        assert_eq!(read(json).as_deref(), Some(expected));
    }
    // Many, which are compared in another way.
    let fields: Vec<_> = (0..100)
        .map(|idx| format!(r#""n{}":{idx}"#, idx % 70))
        .collect();
    let expected = (0..70).map(|idx| {
        let value = if idx < 30 { idx + 70 } else { idx };
        format!(r#""n{idx}":{value}"#)
    });
    assert_eq!(
        read(format!("{{{}}}", fields.join(","))),
        Some(format!("{{{}}}", expected.collect::<Vec<_>>().join(",")))
    );
}

fn nested(levels: usize) -> [String; 3] {
    let lists = format!("{}{}", "[".repeat(levels), "]".repeat(levels));
    let objects = format!("{}1{}", r#"{"a":"#.repeat(levels), "}".repeat(levels));
    let mixed = (0..levels).fold("null".to_owned(), |inner, level| match level % 2 {
        0 => format!("[{inner}]"),
        _ => format!(r#"{{"a":{inner}}}"#),
    });
    [lists, objects, mixed]
}

#[test]
fn it_may_be_as_deep_as_the_limit() {
    for json in nested(MAX_DEPTH) {
        assert!(read(&json).is_some());
        // The sides of it do not count.
        assert!(read(json.replacen('[', "[[],", 1)).is_some());
    }
    for levels in [MAX_DEPTH + 1, MAX_DEPTH + 2, 1000, 100_000] {
        for json in nested(levels) {
            assert_eq!(read(&json), None, "{levels}");
        }
        assert_eq!(read("[".repeat(levels)), None);
        assert_eq!(read(r#"{"a":"#.repeat(levels)), None);
    }
    // What a visitor reads counts as well, and what it ignores.
    #[derive(Debug, Deserialize)]
    #[allow(dead_code)]
    struct Outer {
        a: Inner,
    }
    #[derive(Debug, Deserialize)]
    #[allow(dead_code)]
    struct Inner {
        b: Option<ConstValue>,
    }
    for (levels, is_read) in [(MAX_DEPTH - 2, true), (MAX_DEPTH - 1, false)] {
        for json in nested(levels) {
            for name in ["b", "ignored"] {
                let json = format!(r#"{{"a":{{"{name}":{json}}}}}"#);
                let reader = Reader::new(json.as_bytes(), usize::MAX).unwrap();
                assert_eq!(reader.parse::<Outer>().is_some(), is_read, "{name}");
                assert_eq!(read(&json).is_some(), is_read);
            }
        }
    }
}

#[test]
fn it_may_have_as_many_values_as_the_limit() {
    for (json, values) in [
        ("1", 1),
        ("\"[1,2,3]\"", 1),
        ("[]", 1),
        ("{}", 1),
        ("[ ]", 1),
        ("[1]", 2),
        ("[1,2,3]", 4),
        ("[[],[],[]]", 4),
        (r#"{"a":1}"#, 2),
        (r#"{"a":1,"a":1}"#, 3),
        (r#"{"a":{"b":[1,2,{}]},"c":"d,[e"}"#, 7),
    ] {
        for max in 0..values + 3 {
            let is_read = max >= values;
            assert_eq!(own(json, max).is_some(), is_read, "{json}, {max}");
            assert_eq!(
                library(json.as_bytes(), max).is_some(),
                is_read,
                "{json}, {max}"
            );
            // It starts again each time.
            let reader = Reader::new(json.as_bytes(), max).unwrap();
            for _ in 0..3 {
                assert_eq!(
                    reader.parse::<ConstValue>().is_some(),
                    is_read,
                    "{json}, {max}"
                );
            }
        }
    }
    let many = format!("[{}]", vec!["0"; 9_999].join(","));
    assert!(own(&many, 10_000).is_some());
    assert!(own(&many, 9_999).is_none());
}

#[test]
fn any_type_is_read() {
    #[derive(Debug, PartialEq, Deserialize)]
    struct Borrowed<'a> {
        plain: &'a str,
        number: Option<f64>,
        none: Option<u8>,
        pair: (u8, i64),
        unit: (),
        list: Vec<bool>,
        #[serde(default)]
        missing: u8,
    }

    let json = r#"{"plain":"é","number":1.5,"none":null,"pair":[1,-2],"unit":null,"list":[true,false],"other":[{}]}"#;
    let reader = Reader::new(json.as_bytes(), 13).unwrap();
    let expected = Borrowed {
        plain: "é",
        number: Some(1.5),
        none: None,
        pair: (1, -2),
        unit: (),
        list: vec![true, false],
        missing: 0,
    };
    assert_eq!(reader.parse(), Some(expected));
    // One item of the pair that nothing reads, a text that is not as it is in the JSON, a
    // number that does not fit, and one value too many.
    for (from, to) in [
        ("-2", "-2,3"),
        ("é", "\\u00e9"),
        ("[1,", "[256,"),
        ("null", "0.5"),
    ] {
        let wrong = json.replacen(from, to, 1);
        assert_ne!(wrong, json);
        let reader = Reader::new(wrong.as_bytes(), usize::MAX).unwrap();
        assert_eq!(reader.parse::<Borrowed<'_>>(), None, "{wrong}");
    }
    assert!(
        Reader::new(json.as_bytes(), 12)
            .unwrap()
            .parse::<Borrowed<'_>>()
            .is_none()
    );
}

/// Numbers that are as good as random, and the same each time.
struct Random(u64);

impl Random {
    fn next(&mut self, below: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 20) as usize % below
    }

    fn of<'a>(&mut self, all: &[&'a str]) -> &'a str {
        all[self.next(all.len())]
    }

    fn space(&mut self, out: &mut String) {
        if self.next(6) == 0 {
            let space = self.of(&[
                " ",
                "\n",
                "\t",
                "\r\n",
                "\n    ",
                "\n                        ",
            ]);
            out.push_str(space);
        }
    }

    fn string(&mut self, out: &mut String) {
        out.push('"');
        for _ in 0..self.next(6) {
            let part = self.of(&[
                "a",
                "name",
                "é",
                "€",
                "😀",
                "\\n",
                "\\\"",
                "\\\\",
                "\\/",
                "\\u0041",
                "\\ud83d\\ude00",
                "\\u0000",
                "{",
                "]",
                ",",
                "\u{7f}",
                "a text that is longer than one vector, and two",
                "\\ud800",
            ]);
            // What is wrong is rare.
            if part != "\\ud800" || self.next(20) == 0 {
                out.push_str(part);
            }
        }
        out.push('"');
    }

    fn number(&mut self, out: &mut String) {
        out.push_str(self.of(&["", "", "", "-"]));
        let digits = |random: &mut Self, most, out: &mut String| {
            for _ in 0..1 + random.next(most) {
                out.push_str(random.of(&["0", "1", "2", "5", "7", "9"]));
            }
        };
        match self.next(4) {
            0 => out.push('0'),
            _ => {
                out.push_str(self.of(&["1", "4", "9"]));
                let most = [3, 9, 20, 40][self.next(4)];
                digits(self, most, out);
            }
        }
        if self.next(3) == 0 {
            out.push('.');
            digits(self, 24, out);
        }
        if self.next(6) == 0 {
            out.push_str(self.of(&["e", "E", "e+", "e-"]));
            digits(self, 3, out);
        }
    }

    fn value(&mut self, out: &mut String, depth: usize) {
        self.space(out);
        match self.next(if depth == 0 { 6 } else { 9 }) {
            0 => out.push_str("null"),
            1 => out.push_str(self.of(&["true", "false"])),
            2 | 3 => self.number(out),
            4 | 5 => self.string(out),
            6 | 7 => {
                out.push('{');
                for idx in 0..self.next(6) {
                    if idx > 0 {
                        out.push(',');
                    }
                    self.space(out);
                    self.string(out);
                    self.space(out);
                    out.push(':');
                    self.value(out, depth - 1);
                }
                self.space(out);
                out.push('}');
            }
            _ => {
                out.push('[');
                for idx in 0..self.next(6) {
                    if idx > 0 {
                        out.push(',');
                    }
                    self.value(out, depth - 1);
                }
                self.space(out);
                out.push(']');
            }
        }
        self.space(out);
    }

    /// Makes something wrong with the text, mostly.
    fn change(&mut self, json: &mut Vec<u8>) {
        const BYTES: &[u8] = b"\"\\{}[],:0123456789.eE+-tfnu \n\t\0\x1f\x7f\x80\xc3\xff/ax";
        let at = self.next(json.len() + 1);
        let byte = BYTES[self.next(BYTES.len())];
        match self.next(4) {
            0 => json.truncate(at),
            1 => json.insert(at, byte),
            _ if at == json.len() => json.push(byte),
            2 => json[at] = byte,
            _ => {
                json.remove(at);
            }
        }
    }
}

/// The library is what says why a text is refused, so they have to agree on what is.
#[test]
fn the_library_reads_the_same() {
    let times = if cfg!(miri) { 40 } else { 40_000 };
    let mut random = Random(0x9e37_79b9_7f4a_7c15);
    let (mut read, mut refused) = (0, 0);
    for _ in 0..times {
        let mut json = String::new();
        random.value(&mut json, 5);
        let mut json = json.into_bytes();
        for _ in 0..random.next(3) {
            random.change(&mut json);
        }
        let max = [usize::MAX, 3, 8, 20][random.next(4)];
        let shown = json.escape_ascii();
        let own = own(&json, max);
        assert_eq!(own, library(&json, max), "{shown}, {max}");
        match own {
            Some(_) => read += 1,
            None => refused += 1,
        }
        // The same in values that are not kept, and where a library reads it as any type.
        let value = Reader::new(&json, max).and_then(|reader| reader.parse::<ConstValue>());
        let other = Limited::from_slice(&json, max).ok();
        let other = other.and_then(|limited| limited.parse::<ConstValue>().ok());
        assert_eq!(format!("{value:?}"), format!("{other:?}"), "{shown}, {max}");
    }
    assert!(read > times / 4 && refused > times / 4, "{read}, {refused}");
}
