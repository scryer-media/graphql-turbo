// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use graphql_turbo_parser::*;

/// A column of the only line.
fn at(column: usize) -> Pos {
    Pos {
        line: 1,
        column: column.try_into().unwrap(),
    }
}

/// The error of the value or type that is one too deep.
fn too_deep(column: usize) -> Error {
    Error::RecursionLimitExceeded { pos: at(column) }
}

/// The error of the selection set that is one too deep.
fn too_many_nested(column: usize) -> Error {
    Error::TooManyNestedSelections { pos: at(column) }
}

#[test]
fn test_recursion_limit() {
    for open in ["{a", "{...", "{...on A"] {
        let query = |depth| format!("{}{{b}}{}", open.repeat(depth), "}".repeat(depth));
        parse_query(query(128)).unwrap();
        assert_eq!(
            parse_query(query(129)).unwrap_err(),
            too_many_nested(129 * open.len() + 1)
        );
        let in_fragment = |depth| format!("{{...F}}fragment F on A{}", query(depth));
        parse_query(in_fragment(128)).unwrap();
        assert_eq!(
            parse_query(in_fragment(129)).unwrap_err(),
            too_many_nested(129 * open.len() + 22)
        );
    }
}

#[test]
fn test_recursion_limit_of_the_caller() {
    let query = |depth| format!("{}{{b}}{}", "{a".repeat(depth), "}".repeat(depth));
    let parse = |depth, nesting| {
        parse_query_within(&query(depth), &mut ItemBudget::default(), nesting).map(|_| ())
    };
    assert_eq!(parse(0, 0), Ok(()));
    assert_eq!(parse(1, 0), Err(too_many_nested(3)));
    assert_eq!(parse(5, 5), Ok(()));
    assert_eq!(parse(6, 5), Err(too_many_nested(13)));
    // No more than there is stack for.
    let most = if cfg!(feature = "grow-stack") {
        512
    } else {
        128
    };
    assert_eq!(parse(most, usize::MAX), Ok(()));
    let refused = too_many_nested(2 * most + 3);
    assert_eq!(parse(most + 1, usize::MAX), Err(refused));
}

fn nested_value(depth: usize, open: &str, close: &str) -> String {
    format!("{}1{}", open.repeat(depth), close.repeat(depth))
}

#[test]
fn test_value_recursion_limit() {
    for (open, close) in [("{b:", "}"), ("[", "]")] {
        let query = |depth| format!("{{a(x:{})}}", nested_value(depth, open, close));
        parse_query(query(127)).unwrap();
        assert_eq!(
            parse_query(query(128)).unwrap_err(),
            too_deep(128 * open.len() + 6)
        );
        // Without a value in it, one more is fine.
        parse_query(query(128).replace("b:1", "").replace('1', "")).unwrap();
    }
}

#[test]
fn test_const_value_recursion_limit() {
    let query = |depth| format!("query($v:T={}){{a}}", nested_value(depth, "[", "]"));
    parse_query(query(127)).unwrap();
    assert_eq!(parse_query(query(128)).unwrap_err(), too_deep(140));

    let schema = |depth| format!("type A{{b(c:D={}):E}}", nested_value(depth, "{b:", "}"));
    parse_schema(schema(127)).unwrap();
    assert_eq!(parse_schema(schema(128)).unwrap_err(), too_deep(398));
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
    let deepest = |value: &str| format!("{}{{a(x:{value})}}{}", "{a".repeat(128), "}".repeat(128));
    let run = move || {
        parse_query(deepest(&nested_value(127, "{b: ", "}"))).unwrap();
        parse_query(deepest(&nested_value(127, "[", "]"))).unwrap();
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
        assert_eq!(error, too_many_nested(259));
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
