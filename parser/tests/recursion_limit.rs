// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use graphql_turbo_parser::*;

/// The error of the nesting that is one too deep, at a column of the only line.
fn too_deep(column: usize) -> Error {
    Error::RecursionLimitExceeded {
        pos: Pos {
            line: 1,
            column: column.try_into().unwrap(),
        },
    }
}

#[test]
fn test_recursion_limit() {
    for open in ["{a", "{...", "{...on A"] {
        let query = |depth| format!("{}{{b}}{}", open.repeat(depth), "}".repeat(depth));
        parse_query(query(64)).unwrap();
        assert_eq!(
            parse_query(query(65)).unwrap_err(),
            too_deep(65 * open.len() + 1)
        );
    }
}

fn nested_value(depth: usize, open: &str, close: &str) -> String {
    format!("{}1{}", open.repeat(depth), close.repeat(depth))
}

#[test]
fn test_value_recursion_limit() {
    for (open, close) in [("{b:", "}"), ("[", "]")] {
        let query = |depth| format!("{{a(x:{})}}", nested_value(depth, open, close));
        parse_query(query(64)).unwrap();
        assert_eq!(
            parse_query(query(65)).unwrap_err(),
            too_deep(65 * open.len() + 6)
        );
        // Without a value in it, one more is fine.
        parse_query(query(65).replace("b:1", "").replace('1', "")).unwrap();
    }
}

#[test]
fn test_const_value_recursion_limit() {
    let query = |depth| format!("query($v:T={}){{a}}", nested_value(depth, "[", "]"));
    parse_query(query(64)).unwrap();
    assert_eq!(parse_query(query(65)).unwrap_err(), too_deep(77));

    let schema = |depth| format!("type A{{b(c:D={}):E}}", nested_value(depth, "{b:", "}"));
    parse_schema(schema(64)).unwrap();
    assert_eq!(parse_schema(schema(65)).unwrap_err(), too_deep(209));
}

#[test]
fn test_type_recursion_limit() {
    let ty = |depth| format!("{}A{}", "[".repeat(depth), "]".repeat(depth));
    parse_query(format!("query($v:{}){{a}}", ty(128))).unwrap();
    parse_schema(format!("type A{{b:{}}}", ty(128))).unwrap();
    assert_eq!(
        parse_query(format!("query($v:{}){{a}}", ty(129))).unwrap_err(),
        too_deep(138)
    );
    assert_eq!(
        parse_schema(format!("type A{{b:{}}}", ty(129))).unwrap_err(),
        too_deep(138)
    );
}

/// Neither what is let through nor what is far too deep may use up a stack of
/// the usual size.
#[test]
fn test_nesting_does_not_use_up_the_stack() {
    let deepest = |value: &str| format!("{}{{a(x:{value})}}{}", "{a".repeat(64), "}".repeat(64));
    let run = move || {
        parse_query(deepest(&nested_value(64, "{b: ", "}"))).unwrap();
        parse_query(deepest(&nested_value(64, "[", "]"))).unwrap();
        for deep in ["[", "{a:"] {
            let deep = deep.repeat(100_000);
            for query in [
                format!("query($v:T={deep}"),
                format!("{{a(x:{deep}"),
                deepest(&deep),
            ] {
                let error = parse_query(query).unwrap_err();
                assert!(matches!(error, Error::RecursionLimitExceeded { .. }));
            }
            let error = parse_schema(format!("type A{{a(x:T={deep}")).unwrap_err();
            assert!(matches!(error, Error::RecursionLimitExceeded { .. }));
        }
        let error = parse_query("{a".repeat(100_000)).unwrap_err();
        assert_eq!(error, too_deep(131));
        let deep = "[".repeat(100_000);
        assert_eq!(
            parse_query(format!("query($v:{deep}")).unwrap_err(),
            too_deep(138)
        );
        assert_eq!(
            parse_schema(format!("type A{{b:{deep}")).unwrap_err(),
            too_deep(138)
        );
    };
    std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(run)
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn test_issue_1039() {
    let query = r#"
      fragment onboardingFull on OnboardingState {
        license
      }
      
      query globalConfig {
        globalConfig {
          onboarding {
            ...onboardingFull
          }
        }
      }
    "#;
    parse_query(query).unwrap();
}
