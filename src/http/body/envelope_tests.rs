// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What is around the variables, which is read by the reader of the value crate, and by the
//! JSON library if that refuses it.

use super::*;
use crate::{Value, value};

/// What is read, or the error with everything that it says.
fn shown(result: &Result<BatchRequest, ParseRequestError>) -> String {
    format!("{result:?}")
}

/// Reads it both ways. Whatever the reader takes, the library has to take as the same.
#[track_caller]
fn read_with(body: impl AsRef<[u8]>, opts: &RequestOptions) -> Result<BatchRequest, String> {
    let body = body.as_ref();
    let why = shown(&read_batch_or_say_why(body, opts));
    let result = parse_batch(body, opts);
    assert_eq!(shown(&result), why, "{}", body.escape_ascii());
    let is_read = read_batch(body, opts).is_some();
    // These are no value, so they may only be in what is ignored. The reader leaves that to
    // the library.
    let is_odd = body
        .windows(5)
        .any(|window| window == b"1e999" || window == b"ud800");
    assert!(
        is_read == result.is_ok() || is_odd,
        "{}",
        body.escape_ascii()
    );
    result.map_err(|_| why)
}

#[track_caller]
fn read(body: impl AsRef<[u8]>) -> Result<Request, String> {
    let batch = read_with(body, &RequestOptions::default())?;
    match batch {
        BatchRequest::Single(request) => Ok(request),
        BatchRequest::Batch(_) => panic!("a list"),
    }
}

type Members = (&'static str, Option<&'static str>, Value, Value);

fn members(request: &Request) -> (&str, Option<&str>, Value, Value) {
    let extensions = request
        .extensions
        .iter()
        .map(|(name, value)| (crate::Name::new(name), value.clone()))
        .collect();
    (
        &request.query,
        request.operation_name.as_deref(),
        request.variables.clone().into_value(),
        Value::Object(extensions),
    )
}

const QUERY: &str = r#""query":"query A($v: [Int]) {\n\ta(b: \"c\", v: $v) \u00e4 }""#;
const QUERY_TEXT: &str = "query A($v: [Int]) {\n\ta(b: \"c\", v: $v) \u{e4} }";
const NAME: &str = r#""operationName":"A""#;
const VARIABLES: &str = r#""variables":{"v":[1,-2,2.5,null,true],"w":{"x":"\ud83d\ude00"}}"#;
const EXTENSIONS: &str = r#""extensions":{"e":{"f":[18446744073709551615,"g"]}}"#;
const OTHER: &str = r#""more":[{"query":1,"variables":[[],{}]},"}]",1.5e3,null]"#;

fn variables() -> Value {
    value!({"v": [1, (-2), 2.5, null, true], "w": {"x": "😀"}})
}

fn extensions() -> Value {
    value!({"e": {"f": [(u64::MAX), "g"]}})
}

#[test]
fn each_member_alone() {
    let none = || value!({});
    let cases: [(&str, Members); 11] = [
        (QUERY, (QUERY_TEXT, None, none(), none())),
        (r#""query":"""#, ("", None, none(), none())),
        (EXTENSIONS, ("", None, none(), extensions())),
        (
            r#""query":"{a}","operationName":null"#,
            ("{a}", None, none(), none()),
        ),
        (
            r#""query":"{a}","operationName":"A""#,
            ("{a}", Some("A"), none(), none()),
        ),
        (
            r#""query":"{a}","variables":null"#,
            ("{a}", None, none(), none()),
        ),
        (
            r#""query":"{a}","variables":{}"#,
            ("{a}", None, none(), none()),
        ),
        (
            r#""query":"{a}","extensions":null"#,
            ("{a}", None, none(), none()),
        ),
        (
            r#""query":"{a}","extensions":{}"#,
            ("{a}", None, none(), none()),
        ),
        (
            r#""query":null,"extensions":{"e":{"f":[18446744073709551615,"g"]}}"#,
            ("", None, none(), extensions()),
        ),
        // A name that is written with an escape is the same name. Any other is ignored.
        (
            r#""\u0071uery":"{a}","Query":1,"operation_name":"B","":{}"#,
            ("{a}", None, none(), none()),
        ),
    ];
    for (body, expected) in cases {
        let request = read(format!("{{{body}}}")).unwrap();
        assert_eq!(members(&request), expected, "{body}");
    }
    for body in ["", NAME, VARIABLES, OTHER, r#""query":null"#] {
        let why = read(format!("{{{body}}}")).unwrap_err();
        assert!(why.contains("NotARequest"), "{body}: {why}");
    }
}

/// All orders of these.
fn orders<'a>(members: &[&'a str]) -> Vec<Vec<&'a str>> {
    if members.is_empty() {
        return vec![Vec::new()];
    }
    let mut all = Vec::new();
    for (idx, first) in members.iter().enumerate() {
        let mut others = members.to_vec();
        others.remove(idx);
        for mut order in orders(&others) {
            order.insert(0, first);
            all.push(order);
        }
    }
    all
}

#[test]
fn the_members_may_be_in_any_order() {
    let orders = orders(&[QUERY, NAME, VARIABLES, EXTENSIONS, OTHER]);
    assert_eq!(orders.len(), 120);
    for order in orders {
        let body = format!("{{{}}}", order.join(","));
        let request = read(&body).unwrap();
        assert_eq!(
            members(&request),
            (QUERY_TEXT, Some("A"), variables(), extensions()),
            "{body}"
        );
        // Another value of any of them, wherever it is, and whatever it is.
        for (name, values) in [
            ("query", ["null", r#""{a}""#]),
            ("operationName", ["null", r#""A""#]),
            ("variables", ["null", "{}"]),
            ("extensions", ["null", "{}"]),
        ] {
            for value in values {
                for body in [
                    format!(r#"{{"{name}":{value},{}}}"#, order.join(",")),
                    format!(r#"{{{},"{name}":{value}}}"#, order.join(",")),
                ] {
                    let why = read(&body).unwrap_err();
                    assert!(why.contains("NotARequest"), "{body}: {why}");
                }
            }
        }
        // What is ignored may be there again.
        let body = format!("{{{OTHER},{},{OTHER}}}", order.join(","));
        assert!(read(body).is_ok());
    }
}

#[test]
fn a_member_of_another_type_is_refused() {
    for (name, values) in [
        ("query", &["1", "true", "[]", "{}", r#"["{a}"]"#][..]),
        ("operationName", &["1", "false", "[]", "{}"]),
        ("variables", &["1", r#""{}""#, "true", "[]", "[{}]"]),
        ("extensions", &["1", r#""{}""#, "true", "[]", "[{}]"]),
    ] {
        for value in values {
            for body in [
                format!(r#"{{"{name}":{value},{OTHER}}}"#),
                format!(r#"{{{OTHER},"{name}":{value}}}"#),
            ] {
                let why = read(&body).unwrap_err();
                assert!(why.contains("NotARequest"), "{body}: {why}");
            }
        }
    }
    for body in ["null", "1", "true", r#""{a}""#, "1e999"] {
        assert!(read(body).is_err(), "{body}");
    }
}

/// It is ignored, but is JSON and counts.
#[test]
fn what_is_ignored_is_looked_at() {
    for (value, is_read) in [
        (r#"{"a":[[[]],{"b":{"query":[]}}],"a":2}"#, true),
        (r#""\ud800""#, true),
        ("[1e999]", true),
        ("-0.0", true),
        ("nul", false),
        ("[1,]", false),
        (r#"{"a"}"#, false),
        (r#""\q""#, false),
        ("\"\t\"", false),
        ("01", false),
        ("", false),
    ] {
        for body in [
            format!(r#"{{"query":"{{a}}","more":{value}}}"#),
            format!(r#"{{"more":{value},"query":"{{a}}"}}"#),
        ] {
            assert_eq!(read(&body).is_ok(), is_read, "{body}");
        }
    }
    // With the request itself.
    for (levels, is_read) in [(126, true), (127, false), (5_000, false)] {
        let deep = format!("{}{}", "[".repeat(levels), "]".repeat(levels));
        for name in ["more", "extensions", "variables"] {
            let deep = match name {
                "more" => deep.clone(),
                _ => format!(r#"{{"d":{}}}"#, &deep[1..deep.len() - 1]),
            };
            for body in [
                format!(r#"{{"query":"{{a}}","{name}":{deep}}}"#),
                format!(r#"{{"{name}":{deep},"query":"{{a}}"}}"#),
            ] {
                assert_eq!(read(&body).is_ok(), is_read, "{name} {levels}");
            }
        }
    }
}

#[test]
fn the_values_of_a_body_are_counted_once() {
    for (body, values) in [
        (r#"{"query":"{a}"}"#, 2),
        (
            r#"{"query":"{a}","operationName":null,"variables":null}"#,
            4,
        ),
        (r#"{"query":"{a}","variables":{"b":[1,2],"c":{}}}"#, 7),
        (r#"{"query":"{a}","extensions":{"b":[1,2],"c":{}}}"#, 7),
        (r#"{"query":"{a}","more":{"b":[1,2],"c":{}}}"#, 7),
        (
            r#"[{"query":"{a}"},{"query":"{a}","variables":{"b":1}}]"#,
            7,
        ),
    ] {
        for max in 1..values + 3 {
            let opts = RequestOptions::default().max_json_values(max);
            match read_with(body, &opts) {
                Ok(_) => assert!(max >= values, "{body}, {max}"),
                Err(why) => {
                    assert!(max < values, "{body}, {max}");
                    assert!(why.contains("TooManyValues"), "{why}");
                }
            }
        }
    }
    // Whatever else is wrong, this is what it is refused for.
    let opts = RequestOptions::default().max_json_values(3);
    for body in [r#"{"query":1,"more":[1,2]}"#, r#"[[1,2,3]]"#] {
        let why = read_with(body, &opts).unwrap_err();
        assert!(why.contains("TooManyValues"), "{why}");
    }
}

#[test]
fn a_list_of_requests() {
    let opts = RequestOptions::default().max_batch_size(50);
    let one = format!("{{{QUERY},{NAME},{OTHER},{VARIABLES},{EXTENSIONS}}}");
    for len in [1, 2, 3, 50] {
        for between in [",", " ,\n "] {
            let body = format!("[{}]", vec![one.as_str(); len].join(between));
            let Ok(BatchRequest::Batch(requests)) = read_with(&body, &opts) else {
                panic!("{body}");
            };
            assert_eq!(requests.len(), len);
            for request in &requests {
                assert_eq!(
                    members(request),
                    (QUERY_TEXT, Some("A"), variables(), extensions())
                );
            }
        }
    }
    let many = format!("[{}]", vec![one.as_str(); 51].join(","));
    for (body, expected) in [
        (many.as_str(), "BatchTooLarge"),
        ("[]", "NotARequest"),
        ("[ ]", "NotARequest"),
        ("[[]]", "NotARequest"),
        (r#"[[{"query":"{a}"}]]"#, "NotARequest"),
        (r#"[{"query":"{a}"},[{"query":"{a}"}]]"#, "NotARequest"),
        (r#"[{"query":"{a}"},null]"#, "NotARequest"),
        (r#"[{"query":"{a}"},{}]"#, "NotARequest"),
        (r#"[{"query":"{a}"},]"#, "InvalidRequest"),
        (r#"[{"query":"{a}"} {"query":"{a}"}]"#, "InvalidRequest"),
        (r#"[{"query":"{a}"}"#, "InvalidRequest"),
        (r#"[{"query":"{a}"}}"#, "InvalidRequest"),
        (r#"[{"query":"{a}"}]]"#, "InvalidRequest"),
        (r#"{"query":"{a}"},{"query":"{a}"}"#, "InvalidRequest"),
    ] {
        let why = read_with(body, &opts).unwrap_err();
        assert!(why.contains(expected), "{body}: {why}");
    }
    let opts = opts.allow_batch(false);
    let why = read_with(format!("[{one}]"), &opts).unwrap_err();
    assert!(why.contains("UnsupportedBatch"), "{why}");
    assert!(read_with(one, &opts).is_ok());
}

/// Each part of a request with two members.
const PARTS: [&str; 23] = [
    "{",
    r#""query""#,
    ":",
    r#""{a}""#,
    ",",
    r#""more""#,
    ":",
    "[",
    "{",
    "}",
    ",",
    "1",
    "]",
    ",",
    r#""variables""#,
    ":",
    "{",
    r#""b""#,
    ":",
    "[",
    "]",
    "}",
    "}",
];

#[test]
fn spaces_may_be_anywhere() {
    for space in [
        " ",
        "\n",
        "\t",
        "\r",
        "\r\n        ",
        "\n                        ",
    ] {
        let body = format!("{space}{}{space}", PARTS.join(space));
        for body in [body.clone(), format!("{space}[{body},{body}]{space}")] {
            let batch = read_with(&body, &RequestOptions::default()).unwrap();
            for request in batch.iter() {
                assert_eq!(request.query, "{a}");
                assert_eq!(request.variables.clone().into_value(), value!({"b": []}));
            }
        }
    }
    for other in ["\u{b}", "\u{a0}", "\0", "//", ","] {
        for place in 0..=PARTS.len() {
            let (before, after) = PARTS.split_at(place);
            let body = format!("{}{other}{}", before.concat(), after.concat());
            let why = read(&body).unwrap_err();
            assert!(why.contains("InvalidRequest"), "{body}: {why}");
        }
    }
}

#[test]
fn a_body_that_ends_too_early_is_refused() {
    let one = format!("{{{QUERY},{NAME},{OTHER},{VARIABLES},{EXTENSIONS}}}");
    for body in [one.clone(), format!(" [ {one} ,{one}]")] {
        assert!(read_with(&body, &RequestOptions::default()).is_ok());
        for end in 0..body.len() {
            let why = read(&body.as_bytes()[..end]).unwrap_err();
            assert!(why.contains("InvalidRequest"), "{end}: {why}");
        }
        // A byte that may be nowhere.
        for at in 0..=body.len() {
            let mut body = body.clone().into_bytes();
            body.insert(at, 0xff);
            let why = read(&body).unwrap_err();
            assert!(why.contains("InvalidRequest"), "{at}: {why}");
        }
    }
}

/// As the members of a `GET` request are read.
#[test]
fn the_parameters_of_a_url() {
    let opts = RequestOptions::default().max_json_values(5);
    let parse = |parameters: &str| parse_query_string(&format!("query={{a}}&{parameters}"), &opts);
    let request = parse(r#"variables={"b":[1,{}]}&extensions= {"e":null} "#).unwrap();
    assert_eq!(
        members(&request),
        ("{a}", None, value!({"b": [1, {}]}), value!({"e": null}))
    );
    let request = parse("variables=null&extensions=null").unwrap();
    assert_eq!(members(&request), ("{a}", None, value!({}), value!({})));
    for (value, expected) in [
        ("[]", "NotARequest"),
        ("1", "NotARequest"),
        (r#"{"b":}"#, "InvalidRequest"),
        (r#"{"b":1"#, "InvalidRequest"),
        (r#"{"b":1} x"#, "InvalidRequest"),
        (r#"{"b":1e999}"#, "InvalidRequest"),
        (r#"{"b":[1,2,3,4]}"#, "TooManyValues"),
    ] {
        for name in ["variables", "extensions"] {
            let why = format!("{:?}", parse(&format!("{name}={value}")).unwrap_err());
            assert!(why.contains(expected), "{name}={value}: {why}");
        }
    }
}

/// Variables that are no object are refused where the JSON library refuses them when it
/// reads a request: at the value, also when the object ends right after it.
#[test]
fn variables_that_are_no_object_are_refused_at_the_value() {
    for (body, column) in [
        (r#"{"variables":7}"#, 14),
        (r#"{"variables":3456456784012}"#, 26),
        (r#"{"variables":7 }"#, 14),
        (r#"{"variables":7,"query":"{a}"}"#, 14),
        (r#"{"variables":true}"#, 17),
        (r#"{"variables":"a"}"#, 16),
        (r#"{"variables":[]}"#, 13),
        (r#"{"variables":[1]}"#, 13),
        (r#"{"query":"{a}","variables":[1] }"#, 27),
        (r#"[{"variables":7}]"#, 15),
    ] {
        let expected = json::from_slice::<BatchRequest>(body.as_bytes()).unwrap_err();
        assert_eq!(
            (expected.kind(), expected.line(), expected.column()),
            (json::ErrorKind::Structure, 1, column),
            "{body}"
        );
        let why = read_with(body, &RequestOptions::default()).unwrap_err();
        let refused = ParseRequestError::NotARequest(Box::new(expected));
        assert_eq!(why, shown(&Err(refused)), "{body}");
    }
}
