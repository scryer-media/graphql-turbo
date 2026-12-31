// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What documents of operations and fragments are read as.

mod print;

use std::fs;

use graphql_turbo_parser::{parse_query, types::*};
use graphql_turbo_value::{Name, Value};

#[track_caller]
fn check(text: &str, expected: &str) {
    let document = parse_query(text).unwrap_or_else(|err| panic!("{text}: {err:?}"));
    assert_eq!(print::executable(&document), expected, "{text}");
}

#[test]
fn operations() {
    check("{a}", "query@1:1 {@1:1 field@1:2 a@1:2}");
    check("query{a}", "query@1:1 {@1:6 field@1:7 a@1:7}");
    check("mutation {a}", "mutation@1:1 {@1:10 field@1:11 a@1:11}");
    check(
        "subscription S {a}",
        "subscription@1:1 S {@1:16 field@1:17 a@1:17}",
    );
    check(
        "query A @d {a} mutation B {b}\nsubscription C {c}",
        "query@1:1 A directive@1:9 d@1:10 {@1:12 field@1:13 a@1:13} \
         mutation@1:16 B {@1:27 field@1:28 b@1:28} \
         subscription@2:1 C {@2:16 field@2:17 c@2:17}",
    );
}

#[test]
fn an_empty_selection_set_is_not_one_that_is_not_there() {
    check("{}", "query@1:1 {@1:1}");
    check("query A { }", "query@1:1 A {@1:9}");
    check(
        "{a b{} c{ # none\n}}",
        "query@1:1 {@1:1 field@1:2 a@1:2 field@1:4 b@1:4 {@1:5} field@1:8 c@1:8 {@1:9}}",
    );
    check(
        "{...{} ...on B{} ...F} fragment F on B {}",
        "query@1:1 {@1:1 inline@1:2 {@1:5} inline@1:8 on@1:11 B@1:14 {@1:15} \
         spread@1:18 F@1:21} fragment@1:24 F on@1:35 B@1:38 {@1:40}",
    );
}

#[test]
fn a_selection_set_that_is_made() {
    assert!(SelectionSet::empty().is_given());
    assert!(SelectionSet::empty().items.is_empty());
    assert!(!SelectionSet::default().is_given());
    assert!(!SelectionSet::new(Vec::new()).is_given());
}

/// `{}` is read again as what it was, and nothing else is.
#[cfg(feature = "serde")]
#[test]
fn an_empty_selection_set_as_data() {
    for text in [
        "{}",
        "{a b{}}",
        "{...{}}",
        "{a{...{...{}}} ...F} fragment F on B {}",
        "{... @c {} ... on B {} b{... {} c}}",
    ] {
        let document = parse_query(text).unwrap();
        let data = serde_json::to_string(&document).unwrap();
        let again: ExecutableDocument = serde_json::from_str(&data).unwrap();
        assert_eq!(
            print::executable(&again),
            print::executable(&document),
            "{text}"
        );
    }
    let as_data = |set: &SelectionSet| serde_json::to_string(set).unwrap();
    assert_eq!(as_data(&SelectionSet::default()), r#"{"items":[]}"#);
    assert_eq!(
        as_data(&SelectionSet::empty()),
        r#"{"items":[{"pos":{"line":0,"column":0},"node":{"InlineFragment":{"pos":{"line":0,"column":0},"node":{"type_condition":null,"directives":[],"selection_set":{"pos":{"line":0,"column":0},"node":{"items":[]}}}}}}]}"#
    );
}

#[test]
fn operations_and_fragments_keep_their_order() {
    let names: Vec<_> = (0..40).map(|at| format!("n{}", at * 7 % 40)).collect();
    let text: String = names
        .iter()
        .map(|name| format!("query {name} {{a}} fragment {name} on A {{a}} "))
        .collect();
    let document = parse_query(text).unwrap();
    let operations = document.operations.iter().map(|(name, _)| name.unwrap());
    assert!(operations.eq(&names));
    assert!(document.fragments.keys().eq(&names));
}

#[test]
fn keywords_are_names_elsewhere() {
    check(
        "query query {fragment}",
        "query@1:1 query {@1:13 field@1:14 fragment@1:14}",
    );
    check(
        "{on: query true null ...onA ...fragment}",
        "query@1:1 {@1:1 field@1:2 on@1:2:query@1:6 field@1:12 true@1:12 field@1:17 null@1:17 \
         spread@1:22 onA@1:25 spread@1:29 fragment@1:32}",
    );
    check(
        "{a} fragment onA on on {b}",
        "query@1:1 {@1:1 field@1:2 a@1:2} \
         fragment@1:5 onA on@1:18 on@1:21 {@1:24 field@1:25 b@1:25}",
    );
}

#[test]
fn variable_definitions() {
    check(
        "query ($a: Int, $b: [E!]! = [X]) {a}",
        "query@1:1 (variable@1:8 a@1:9:Int@1:12 variable@1:17 b@1:18:[E!]!@1:21 =[X]@1:29) \
         {@1:34 field@1:35 a@1:35}",
    );
    // Directives may be on either side of the default value.
    check(
        "query ($a: Int = 1 @c @d(e: 2)) {a}",
        "query@1:1 (variable@1:8 a@1:9:Int@1:12 =1@1:18 directive@1:20 c@1:21 \
         directive@1:23 d@1:24(e@1:26:2@1:29)) {@1:33 field@1:34 a@1:34}",
    );
}

#[test]
fn types() {
    for (text, expected) in [
        ("Int", "Int@1:12"),
        ("Int!", "Int!@1:12"),
        ("[Int]", "[Int]@1:12"),
        ("[[Int!]]!", "[[Int!]]!@1:12"),
        ("[ [ Int , ! ]\n] #\n !", "[[Int!]]!@1:12"),
    ] {
        check(
            &format!("query ($a: {text}\n\n\n) {{a}}"),
            &format!(
                "query@1:1 (variable@1:8 a@1:9:{expected}) {{@{line}:3 field@{line}:4 a@{line}:4}}",
                line = 4 + text.matches('\n').count()
            ),
        );
    }
}

#[test]
fn fields() {
    check(
        "{ a: b(c: 1, d: $e) @f(g: $h) @i { j } k }",
        "query@1:1 {@1:1 field@1:3 a@1:3:b@1:6(c@1:8:1@1:11 d@1:14:$e@1:17) \
         directive@1:21 f@1:22(g@1:24:$h@1:27) directive@1:31 i@1:32 \
         {@1:34 field@1:36 j@1:36} field@1:40 k@1:40}",
    );
}

#[test]
fn fragments() {
    check(
        "{ ...A ... B @c ... on D @e { f } ... { g } ... @h { i } }",
        "query@1:1 {@1:1 spread@1:3 A@1:6 spread@1:8 B@1:12 directive@1:14 c@1:15 \
         inline@1:17 on@1:21 D@1:24 directive@1:26 e@1:27 {@1:29 field@1:31 f@1:31} \
         inline@1:35 {@1:39 field@1:41 g@1:41} \
         inline@1:45 directive@1:49 h@1:50 {@1:52 field@1:54 i@1:54}}",
    );
    check(
        "fragment A on B @c { d }\nquery { e }",
        "query@2:1 {@2:7 field@2:9 e@2:9} \
         fragment@1:1 A on@1:12 B@1:15 directive@1:17 c@1:18 {@1:20 field@1:22 d@1:22}",
    );
    // Anything that is ignored may be after the "on".
    check(
        "{...on#c\nA{a}...on,B{b}}",
        "query@1:1 {@1:1 inline@1:2 on@1:5 A@2:1 {@2:2 field@2:3 a@2:3} \
         inline@2:5 on@2:8 B@2:11 {@2:12 field@2:13 b@2:13}}",
    );
}

/// The value of an argument.
#[track_caller]
fn value(text: &str) -> Value {
    let document = parse_query(format!("{{a(b:{text})}}"));
    let document = document.unwrap_or_else(|err| panic!("{text}: {err:?}"));
    let DocumentOperations::Single(operation) = document.operations else {
        panic!("{text} is more than a value");
    };
    let Selection::Field(field) = &operation.node.selection_set.node.items[0].node else {
        panic!("{text} is more than a value");
    };
    assert_eq!(field.node.arguments.len(), 1);
    field.node.arguments[0].1.node.clone()
}

#[test]
fn names_and_literals() {
    assert_eq!(value("$a"), Value::Variable(Name::new("a")));
    assert_eq!(value("$ a"), Value::Variable(Name::new("a")));
    assert_eq!(value("true"), Value::Boolean(true));
    assert_eq!(value("false"), Value::Boolean(false));
    assert_eq!(value("null"), Value::Null);
    // The names that are not enum values are these three, not all that begin
    // with them.
    for name in [
        "nullable",
        "trueish",
        "falsey",
        "null_",
        "null0",
        "True",
        "_",
        "on",
        "nullPrefixTestTable_pkey",
    ] {
        assert_eq!(value(name), Value::Enum(Name::new(name)));
    }
}

#[test]
fn numbers() {
    for (text, expected) in [
        ("0", 0),
        ("7", 7),
        ("-12", -12),
        ("9223372036854775807", i64::MAX),
        ("-9223372036854775808", i64::MIN),
    ] {
        assert_eq!(value(text), Value::Number(expected.into()));
    }
    assert_eq!(
        value("18446744073709551615"),
        Value::Number(u64::MAX.into())
    );
    for (text, expected) in [
        ("1.0", 1.0),
        ("-0.5", -0.5),
        ("1.5e3", 1500.0),
        ("15E-1", 1.5),
        ("1e+2", 100.0),
        ("0e0", 0.0),
        ("21474836470000000000000", 2.147483647e22),
    ] {
        let Value::Number(number) = value(text) else {
            panic!("{text} is a number");
        };
        assert_eq!(number.as_f64(), Some(expected), "{text}");
    }
    // What ends a number.
    assert_eq!(value("[1$a]").to_string(), "[1, $a]");
    assert_eq!(
        value("[1.5-2\"\"3[4]]").to_string(),
        "[1.5, -2, \"\", 3, [4]]"
    );
    assert_eq!(
        value("[12 abc 1.5#\nabc]").to_string(),
        "[12, abc, 1.5, abc]"
    );
}

#[test]
fn lists_and_objects() {
    assert_eq!(value("[]").to_string(), "[]");
    assert_eq!(value("{}").to_string(), "{}");
    assert_eq!(value("[,1,,2 [3],]").to_string(), "[1, 2, [3]]");
    assert_eq!(
        value("{a: 1 b: {c: [$d]}, true: E}").to_string(),
        "{a: 1, b: {c: [$d]}, true: E}"
    );
}

#[test]
fn strings() {
    for (text, expected) in [
        (r#""""#, ""),
        (r#""a b""#, "a b"),
        ("\"\u{e6} \u{1f600}\t#,{\"", "\u{e6} \u{1f600}\t#,{"),
        (r#""\"\\\/\b\f\n\r\t""#, "\"\\/\x08\x0C\n\r\t"),
        (r#""a\nb\nc""#, "a\nb\nc"),
        (r#""\u0041\u00e6\u2A1a!""#, "A\u{e6}\u{2A1A}!"),
        (r#""\uD7FF\uE000\u0000""#, "\u{D7FF}\u{E000}\0"),
        (
            r#""\u{41}\u{1F600}\u{0010ffff}\u{0}!""#,
            "A\u{1f600}\u{10ffff}\0!",
        ),
        (r#""\uD83D\uDE00\ud83d\ude00!""#, "\u{1f600}\u{1f600}!"),
        (r#""'""#, "'"),
    ] {
        assert_eq!(value(text), Value::String(expected.into()), "{text}");
    }
}

#[test]
fn block_strings() {
    for (raw, expected) in [
        ("", ""),
        ("a", "a"),
        ("  a  ", "  a  "),
        ("\r\n", ""),
        ("\r\r\r\r\n\n\r\n\r\r", ""),
        (" \n\t\n ", ""),
        // The indent of the first line does not count, and stays.
        (" 1\r\n   2\n     3\r    4", " 1\n2\n  3\n 4"),
        ("\r\r  some text\r\n \n \n ", "some text"),
        ("\n    a\n    b\n\n    c\n", "a\nb\n\nc"),
        ("\n\ta\n\t\tb \n", "a\n\tb "),
        // A blank line loses the indent, or all it has if that is less.
        ("\n    a\n      \n  \n    b", "a\n  \n\nb"),
        ("\n  \u{e6}\n   \u{1f600}", "\u{e6}\n \u{1f600}"),
        // No escapes but one.
        (r"\n \u0041 \\ \a", r"\n \u0041 \\ \a"),
        ("a \"b\" \"\"c", "a \"b\" \"\"c"),
        (r#"a \"""b\""" \\""""#, r#"a """b""" \""""#),
    ] {
        let text = format!("\"\"\"{raw}\"\"\"");
        assert_eq!(value(&text), Value::String(expected.into()), "{raw:?}");
    }
}

#[test]
fn positions() {
    // Columns count characters. A carriage return ends a line, together with a
    // line feed after it.
    check(
        "\u{feff}# \u{e6}\u{1f600}\r\n\t{ ,a(b: \"\u{e6}\u{1f600}\\n\") c,\rd\n\n  e #\u{e6}\n}",
        "query@2:2 {@2:2 field@2:5 a@2:5(b@2:7:\"\u{e6}\u{1f600}\\n\"@2:10) field@2:18 c@2:18 \
         field@3:1 d@3:1 field@5:3 e@5:3}",
    );
    // Block strings may have line ends in them.
    check(
        "{a(b:\"\"\"\u{e6}\n\u{e6}\r\n\u{e6}\u{e6}\"\"\"c:1)d}#",
        "query@1:1 {@1:1 field@1:2 a@1:2(b@1:4:\"\u{e6}\\n\u{e6}\\n\u{e6}\u{e6}\"@1:6 \
         c@3:6:1@3:8) field@3:10 d@3:10}",
    );
    check(
        "#\n#a\r\n#b\r{#{\na#\u{feff}}\n}\u{feff}\u{feff}#",
        "query@4:1 {@4:1 field@5:1 a@5:1}",
    );
}

#[test]
fn files() {
    for entry in fs::read_dir("tests/executables").unwrap() {
        let path = entry.unwrap().path();
        let text = fs::read_to_string(&path).unwrap();
        parse_query(text).unwrap_or_else(|err| panic!("{}: {err:?}", path.display()));
    }
}
