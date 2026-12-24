use graphql_turbo_parser::*;

#[test]
fn test_recursion_limit() {
    let depth = 65;
    let field = "a {".repeat(depth) + &"}".repeat(depth);
    let query = format!("query {{ {} }}", field.replace("{}", "{b}"));
    assert_eq!(
        parse_query(query).unwrap_err(),
        Error::RecursionLimitExceeded
    );
}

fn nested_value(depth: usize, open: &str, close: &str) -> String {
    format!("{}1{}", open.repeat(depth), close.repeat(depth))
}

#[test]
fn test_value_recursion_limit() {
    for (open, close) in [("{b: ", "}"), ("[", "]")] {
        let query = |depth| format!("{{ a(x: {}) }}", nested_value(depth, open, close));
        parse_query(query(64)).unwrap();
        assert_eq!(
            parse_query(query(65)).unwrap_err(),
            Error::RecursionLimitExceeded
        );
    }
}

#[test]
fn test_const_value_recursion_limit() {
    let query = |depth| format!("query($v: T = {}) {{ a }}", nested_value(depth, "[", "]"));
    parse_query(query(64)).unwrap();
    assert_eq!(
        parse_query(query(65)).unwrap_err(),
        Error::RecursionLimitExceeded
    );

    let schema = |depth| {
        format!(
            "type Query {{ a(x: T = {}): Int }}",
            nested_value(depth, "{b: ", "}")
        )
    };
    parse_schema(schema(64)).unwrap();
    assert_eq!(
        parse_schema(schema(65)).unwrap_err(),
        Error::RecursionLimitExceeded
    );
}

/// The nesting is bounded before the grammar, which calls itself for each level,
/// reads a document. So neither what is let through nor what is far too deep may
/// use up a stack of the usual size.
#[test]
fn test_nesting_does_not_use_up_the_stack() {
    let deepest = |value: &str| {
        // An escape in a string is for the grammar to read.
        format!(
            r#"{}{{ a(s: "\n", x: {value}) }}{}"#,
            "{ a".repeat(64),
            "}".repeat(64)
        )
    };
    let run = move || {
        parse_query(deepest(&nested_value(64, "{b: ", "}"))).unwrap();
        parse_query(deepest(&nested_value(64, "[", "]"))).unwrap();
        for depth in [65, 100_000] {
            for open in ["{ a", "[", "(", "{b: "] {
                let query = deepest(&open.repeat(depth));
                assert_eq!(
                    parse_query(query).unwrap_err(),
                    Error::RecursionLimitExceeded
                );
            }
        }
        for deep in ["[", "{ a: ", "("] {
            let deep = deep.repeat(100_000);
            for query in [
                format!("query($v: {deep}"),
                format!("query($v: T = {deep}"),
                format!("{{ a(x: {deep}"),
                deep.clone(),
            ] {
                assert!(parse_query(query).is_err());
            }
            for schema in [
                format!("type Query {{ a: {deep}"),
                format!("type Query {{ a(x: T = {deep}"),
            ] {
                assert_eq!(
                    parse_schema(schema).unwrap_err(),
                    Error::RecursionLimitExceeded
                );
            }
        }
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
