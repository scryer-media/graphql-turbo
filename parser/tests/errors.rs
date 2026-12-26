// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What is refused, why, and where.

use graphql_turbo_parser::{
    Error, Expected, Pos, SyntaxError, parse_query, parse_schema,
    types::{OperationType, TypeSystemDefinition},
};
use graphql_turbo_value::Name;

/// The kind and position of the syntax error in a text.
#[track_caller]
fn syntax_error<T: std::fmt::Debug>(
    text: &str,
    result: Result<T, Error>,
) -> (SyntaxError, (u32, u32)) {
    match result {
        Err(Error::Syntax { kind, pos }) => (kind, (pos.line, pos.column)),
        other => panic!("{text}: {other:?}"),
    }
}

#[track_caller]
fn query_error(text: &str) -> (SyntaxError, (u32, u32)) {
    syntax_error(text, parse_query(text))
}

#[track_caller]
fn schema_error(text: &str) -> (SyntaxError, (u32, u32)) {
    syntax_error(text, parse_schema(text))
}

fn unexpected(expected: Expected, found: Option<char>) -> SyntaxError {
    SyntaxError::Unexpected { expected, found }
}

fn pos(line: u32, column: u32) -> Pos {
    Pos { line, column }
}

#[test]
fn unexpected_in_executable_documents() {
    use Expected::*;
    for (text, column, expected, found) in [
        ("", 1, ExecutableDefinition, None),
        (" # {a}", 7, ExecutableDefinition, None),
        ("{a}}", 4, ExecutableDefinition, Some('}')),
        ("{a} \u{e6}", 5, ExecutableDefinition, Some('\u{e6}')),
        ("type A", 1, ExecutableDefinition, Some('t')),
        ("\"a\" {a}", 5, ExecutableDefinition, Some('{')),
        ("\"a\"", 4, ExecutableDefinition, None),
        ("\"a\" \"b\" query {a}", 5, ExecutableDefinition, Some('"')),
        // A keyword is a whole name.
        ("queryA{a}", 1, ExecutableDefinition, Some('q')),
        ("fragmentA on B{c}", 1, ExecutableDefinition, Some('f')),
        ("Query {a}", 1, ExecutableDefinition, Some('Q')),
        ("query", 6, Punctuator('{'), None),
        ("query A B {a}", 9, Punctuator('{'), Some('B')),
        ("query @a {", 11, Selection, None),
        ("{", 2, Selection, None),
        ("{}", 2, Selection, Some('}')),
        ("{a", 3, Selection, None),
        ("{a{}}", 4, Selection, Some('}')),
        ("{a ..b}", 4, Selection, Some('.')),
        ("{a \"b\"}", 4, Selection, Some('"')),
        ("{a \0}", 4, Selection, Some('\0')),
        ("{a \u{a0}}", 4, Selection, Some('\u{a0}')),
        ("{a:}", 4, Name, Some('}')),
        ("{a()}", 4, Name, Some(')')),
        ("{a(b)}", 5, Punctuator(':'), Some(')')),
        ("{a(b:)}", 6, Value, Some(')')),
        ("{a(b:1}", 7, Name, Some('}')),
        ("{a(b:1", 7, Name, None),
        ("{a(b:@)}", 6, Value, Some('@')),
        ("{a(b:$)}", 7, Name, Some(')')),
        ("{a(b:[1)}", 8, Value, Some(')')),
        ("{a(b:{c})}", 8, Punctuator(':'), Some('}')),
        ("{a(b:{1:2})}", 7, Name, Some('1')),
        ("{a(b:{c:})}", 9, Value, Some('}')),
        ("{a @}", 5, Name, Some('}')),
        ("{a @b()}", 7, Name, Some(')')),
        ("{...}", 5, Punctuator('{'), Some('}')),
        ("{... @a}", 8, Punctuator('{'), Some('}')),
        ("{...A{b}}", 6, Selection, Some('{')),
        // `on` cannot be the name of a fragment.
        ("{...on}", 7, Name, Some('}')),
        ("{...on @a}", 8, Name, Some('@')),
        ("{...on A}", 9, Punctuator('{'), Some('}')),
        ("fragment", 9, Name, None),
        ("fragment A {b}", 12, Keyword("on"), Some('{')),
        ("fragment A onB {c}", 12, Keyword("on"), Some('o')),
        ("fragment A on {b}", 15, Name, Some('{')),
        ("fragment A on B", 16, Punctuator('{'), None),
        ("query (a: Int) {a}", 8, Punctuator('$'), Some('a')),
        ("query ($a Int) {a}", 11, Punctuator(':'), Some('I')),
        ("query ($a: ) {a}", 12, Type, Some(')')),
        ("query ($a: []) {a}", 13, Type, Some(']')),
        ("query ($a: [Int) {a}", 16, Punctuator(']'), Some(')')),
        ("query ($a: Int!!) {a}", 16, Punctuator('$'), Some('!')),
        ("query ($a: Int = ) {a}", 18, Value, Some(')')),
        ("query ($a: Int = $b) {a}", 18, ConstValue, Some('$')),
        ("query ($a: Int = [{b: $c}]) {a}", 23, ConstValue, Some('$')),
        ("query ($a: Int @b = 1) {a}", 19, Punctuator('$'), Some('=')),
        ("query () {a}", 8, Punctuator('$'), Some(')')),
        ("query ($a: Int @b(c: $a)) {a}", 22, ConstValue, Some('$')),
        ("query ($a: Int \"b\") {a}", 19, Punctuator('$'), Some(')')),
        ("query ($a: Int", 15, Punctuator('$'), None),
    ] {
        assert_eq!(
            query_error(text),
            (unexpected(expected, found), (1, column)),
            "{text}"
        );
    }
}

#[test]
fn unexpected_in_documents_of_the_type_system() {
    use Expected::*;
    for (text, column, expected, found) in [
        ("", 1, TypeSystemDefinition, None),
        ("{a}", 1, TypeSystemDefinition, Some('{')),
        ("query {a}", 1, TypeSystemDefinition, Some('q')),
        ("type A }", 8, TypeSystemDefinition, Some('}')),
        // A keyword is a whole name.
        ("typeA {b: C}", 1, TypeSystemDefinition, Some('t')),
        ("extendtype A @b", 1, TypeSystemDefinition, Some('e')),
        ("\"a\"", 4, DescribedDefinition, None),
        ("\"a\" \"b\" type A", 5, DescribedDefinition, Some('"')),
        ("\"a\" extend schema @b", 5, DescribedDefinition, Some('e')),
        ("\"a\" extend type A @b", 5, DescribedDefinition, Some('e')),
        ("extend", 7, ExtendedDefinition, None),
        ("extend extend type A", 8, ExtendedDefinition, Some('e')),
        ("extend directive @a on FIELD", 21, Extension, Some('o')),
        ("extend \"a\" type A @b", 8, ExtendedDefinition, Some('"')),
        ("schema", 7, Punctuator('{'), None),
        ("schema @a", 10, Punctuator('{'), None),
        ("schema {}", 9, OperationType, Some('}')),
        ("schema {quer: A}", 9, OperationType, Some('q')),
        ("schema {query A}", 15, Punctuator(':'), Some('A')),
        ("schema {query: [A]}", 16, Name, Some('[')),
        ("schema {query: A", 17, OperationType, None),
        ("extend schema", 14, Extension, None),
        ("extend schema {}", 16, OperationType, Some('}')),
        ("scalar", 7, Name, None),
        ("scalar A {b}", 10, TypeSystemDefinition, Some('{')),
        ("scalar A @b(c: $d)", 16, ConstValue, Some('$')),
        ("extend scalar A", 16, Extension, None),
        ("type A {}", 9, Name, Some('}')),
        ("type A implements {b: C}", 19, Name, Some('{')),
        (
            "type A implements B C {d: E}",
            21,
            TypeSystemDefinition,
            Some('C'),
        ),
        ("type A implements B & {c: D}", 23, Name, Some('{')),
        (
            "type A implementsB {c: D}",
            8,
            TypeSystemDefinition,
            Some('i'),
        ),
        ("type A {b}", 10, Punctuator(':'), Some('}')),
        ("type A {b: }", 12, Type, Some('}')),
        ("type A {b(): C}", 11, Name, Some(')')),
        ("type A {b(c: D: E}", 15, Name, Some(':')),
        ("type A {b: C = 1}", 14, Name, Some('=')),
        ("type A {b(c: D = $e): F}", 18, ConstValue, Some('$')),
        ("type A {b: C @d(e: $f)}", 20, ConstValue, Some('$')),
        ("type A {b: C", 13, Name, None),
        ("extend type A type B", 15, Extension, Some('t')),
        ("extend interface A", 19, Extension, None),
        ("union A = ", 11, Name, None),
        ("union A = |", 12, Name, None),
        ("union A = || B", 12, Name, Some('|')),
        ("union A = B |", 14, Name, None),
        ("extend union A", 15, Extension, None),
        ("enum A {}", 9, Name, Some('}')),
        ("enum A {B: C}", 10, Name, Some(':')),
        ("extend enum A", 14, Extension, None),
        ("input A {}", 10, Name, Some('}')),
        ("input A {b(c: D): E}", 11, Punctuator(':'), Some('(')),
        ("extend input A", 15, Extension, None),
        ("directive a on FIELD", 11, Punctuator('@'), Some('a')),
        ("directive @a", 13, Keyword("on"), None),
        ("directive @a() on FIELD", 14, Name, Some(')')),
        ("directive @a FIELD", 14, Keyword("on"), Some('F')),
        (
            "directive @a repeatableon FIELD",
            14,
            Keyword("on"),
            Some('r'),
        ),
        ("directive @a on", 16, DirectiveLocation, None),
        ("directive @a on FIELDS", 17, DirectiveLocation, Some('F')),
        ("directive @a on field", 17, DirectiveLocation, Some('f')),
        ("directive @a on FIELD |", 24, DirectiveLocation, None),
        (
            "directive @a on FIELD QUERY",
            23,
            TypeSystemDefinition,
            Some('Q'),
        ),
    ] {
        assert_eq!(
            schema_error(text),
            (unexpected(expected, found), (1, column)),
            "{text}"
        );
    }
}

#[test]
fn reserved_names() {
    assert_eq!(
        query_error("fragment on on A {b}"),
        (SyntaxError::ReservedName, (1, 10))
    );
    for name in ["true", "false", "null"] {
        assert_eq!(
            schema_error(&format!("enum A {{ B {name} }}")),
            (SyntaxError::ReservedName, (1, 12))
        );
    }
}

/// The error of a value, and how far from its begin it is.
#[track_caller]
fn value_error(value: &str) -> (SyntaxError, u32) {
    let (kind, (line, column)) = query_error(&format!("{{\r\n a(b:\u{feff}{value})}}"));
    // The same in the other kind of document.
    let schema = schema_error(&format!("input A {{\n b :C={value}}}"));
    assert_eq!(schema, (kind, (line, column)));
    assert_eq!(line, 2);
    (kind, column - 7)
}

/// Section 2.1.2: a line ends with a line feed, with a carriage return, or with
/// both in this order.
#[test]
fn ends_of_lines() {
    let found = |found| unexpected(Expected::Selection, Some(found));
    for (text, at) in [
        ("{\n  a\n  !\n}", (3, 3)),
        ("{\r\n  a\r\n  !\r\n}", (3, 3)),
        ("{\r  a\r  !\r}", (3, 3)),
        ("{\r  a\r\n  b\n  !}", (4, 3)),
        ("{\r\r!}", (3, 1)),
        ("{\r\r\n!}", (3, 1)),
        ("{\n\r!}", (3, 1)),
        ("{\r\n\r\n!}", (3, 1)),
        ("{\r \n!}", (3, 1)),
        // After a comment.
        ("{ # a\n!}", (2, 1)),
        ("{ # a\r\n!}", (2, 1)),
        ("{ # a\r!}", (2, 1)),
        ("{ # \u{e6}\r # b\r a !}", (3, 4)),
        // In a block string.
        ("{a(b:\"\"\"\n\"\"\") !}", (2, 6)),
        ("{a(b:\"\"\"\r\n\"\"\") !}", (2, 6)),
        ("{a(b:\"\"\"\r\"\"\") !}", (2, 6)),
        ("{a(b:\"\"\"\r\r\u{e6}\"\"\") !}", (3, 7)),
        // One that is escaped ends nothing.
        ("{a(b:\"\\r\") !}", (1, 12)),
    ] {
        assert_eq!(query_error(text), (found('!'), at), "{text:?}");
    }
    for end in ["\n", "\r", "\r\n"] {
        // At the end of the document.
        let expected = unexpected(Expected::Selection, None);
        let text = format!("{{a{end}");
        assert_eq!(query_error(&text), (expected, (2, 1)), "{text:?}");
        // No string goes on in the next line.
        let text = format!("{{{end}a(b: \"c{end}\")}}");
        let expected = (SyntaxError::UnterminatedString, (2, 6));
        assert_eq!(query_error(&text), expected, "{text:?}");
        let text = format!("type A {{{end}  a: Int{end}  ?{end}}}");
        assert_eq!(schema_error(&text).1, (3, 3), "{text:?}");
    }
}

#[test]
fn numbers() {
    for text in [
        "-",
        "- 1",
        "-a",
        "01",
        "-01",
        "00",
        "1.",
        "1.a",
        "1. 5",
        "1.e5",
        "1e",
        "1e+",
        "1ea",
        "1.5e",
        "1a",
        "1_",
        "0x1",
        "123abc",
        "123.0123abc",
        "123.0123e7abc",
        "123.0123e77abc",
        "1.5.2",
        "1...",
    ] {
        assert_eq!(value_error(text), (SyntaxError::InvalidNumber, 0), "{text}");
        let list = format!("[2 {text}");
        assert_eq!(value_error(&list), (SyntaxError::InvalidNumber, 3));
    }
    assert_eq!(value_error("+1").1, 0);
    assert_eq!(value_error(".5").1, 0);
    for text in ["1e999", "-1.5E400"] {
        assert_eq!(value_error(text), (SyntaxError::NumberOutOfRange, 0));
    }
}

#[test]
fn strings() {
    for text in ["\"", "\"a", "\"a\nb\"", "\"a\r\"", "\"a\\\""] {
        assert_eq!(value_error(text), (SyntaxError::UnterminatedString, 0));
    }
    for text in [
        "\"\"\"",
        "\"\"\"a",
        "\"\"\"\"",
        "\"\"\"\na\"\"",
        "\"\"\"\\\"\"\"",
    ] {
        assert_eq!(value_error(text), (SyntaxError::UnterminatedBlockString, 0));
    }
    for (text, at) in [
        (r#""\a""#, 1),
        (r#""ab\'""#, 3),
        ("\"\u{e6}\u{1f600}\\\n\"", 3),
        (r#""\u12""#, 1),
        (r#""\u12g4""#, 1),
        (r#""\u{}""#, 1),
        (r#""\u{41""#, 1),
        (r#""\u{4 1}""#, 1),
        (r#""\u{110000}""#, 1),
        (r#""\u{FFFFFFFFFF}""#, 1),
        (r#""\u{D800}""#, 1),
        (r#""\U0041""#, 1),
        // Halves of characters that are not one half after the other.
        (r#""a\uD800""#, 2),
        (r#""\udfff""#, 1),
        (r#""\uDEAD\uBEEF""#, 1),
        (r#""\uDE00\uD83D""#, 1),
        (r#""\uD83D\uD83D""#, 1),
        (r#""\uD83D\u{DE00}""#, 1),
        (r#""\uD83D-uDE00""#, 1),
        (r#""\uD83D\u0041""#, 1),
    ] {
        assert_eq!(
            value_error(text),
            (SyntaxError::InvalidEscape, at),
            "{text}"
        );
    }
}

#[test]
fn operations() {
    for (text, anonymous, operation) in [
        ("{a}\nquery B{b}", (1, 1), (2, 1)),
        ("query B{b}\n{a}", (2, 1), (1, 1)),
        ("{a}\nquery {b}", (2, 1), (1, 1)),
        // The first of the others.
        ("query A{a} query B{b} query C{c}\n{d}", (2, 1), (1, 1)),
    ] {
        assert_eq!(
            parse_query(text).unwrap_err(),
            Error::MultipleOperations {
                anonymous: anonymous.into(),
                operation: operation.into(),
            },
            "{text}"
        );
    }
    assert_eq!(
        parse_query("query A{a}\nmutation A{b}").unwrap_err(),
        Error::OperationDuplicated {
            operation: Name::new("A"),
            first: pos(1, 1),
            second: pos(2, 1),
        }
    );
    assert_eq!(
        parse_query("{a} fragment A on B{c}\nfragment A on D{e}").unwrap_err(),
        Error::FragmentDuplicated {
            fragment: Name::new("A"),
            first: pos(1, 5),
            second: pos(2, 1),
        }
    );
    assert_eq!(
        parse_query("fragment A on B{c}").unwrap_err(),
        Error::MissingOperation
    );
}

#[test]
fn roots() {
    for (text, root, at) in [
        ("schema {query: A query: B}", OperationType::Query, 18),
        (
            "schema {mutation: A mutation: A}",
            OperationType::Mutation,
            21,
        ),
        (
            "extend schema {subscription: A subscription: B}",
            OperationType::Subscription,
            32,
        ),
    ] {
        assert_eq!(
            parse_schema(format!("scalar A\n{text}")).unwrap_err(),
            Error::MultipleRoots {
                root,
                schema: pos(2, 1),
                pos: pos(2, at),
            }
        );
    }
    assert_eq!(
        parse_schema("\n schema {mutation: A}").unwrap_err(),
        Error::MissingQueryRoot { pos: pos(2, 2) }
    );
}

#[test]
fn texts_and_positions() {
    let error = parse_query("{a(b)}").unwrap_err();
    assert_eq!(error.to_string(), "syntax error: expected `:`, found ')'");
    assert_eq!(error.positions().collect::<Vec<_>>(), [pos(1, 5)]);

    let error = parse_query("fragment A on").unwrap_err();
    assert_eq!(
        error.to_string(),
        "syntax error: expected a name, found the end of the document"
    );

    let error = parse_query("{a}\n{b}").unwrap_err();
    assert_eq!(error.to_string(), "document contains multiple operations");
    let positions = error.positions();
    assert_eq!(positions.len(), 2);
    assert_eq!(
        serde_json::to_value(&positions)
            .unwrap()
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        positions.clone().collect::<Vec<_>>(),
        [pos(2, 1), pos(1, 1)]
    );
    assert_eq!(positions.rev().collect::<Vec<_>>(), [pos(1, 1), pos(2, 1)]);

    assert_eq!(Error::MissingOperation.positions().len(), 0);
}

#[test]
fn a_field_of_an_input_object_is_given_once() {
    for (text, column) in [
        ("{a(b: {c: 1, c: 1})}", 14),
        ("{a(b: [{c: {d: 1, e: 2, d: 3}}])}", 25),
        ("query ($a: B = {c: 1, c: 2}) {a}", 23),
        ("{a @b(c: {d: 1, d: 2})}", 17),
    ] {
        let err = parse_query(text).unwrap_err();
        assert!(
            matches!(err, Error::InputFieldDuplicated { .. }),
            "{text}: {err:?}"
        );
        assert_eq!(
            err.positions().collect::<Vec<_>>(),
            [pos(1, column)],
            "{text}"
        );
    }
    let err = parse_schema("input A {b: C = {d: 1, d: 2}}").unwrap_err();
    assert_eq!(
        err,
        Error::InputFieldDuplicated {
            field: Name::new("d"),
            pos: pos(1, 24)
        }
    );
    assert_eq!(err.to_string(), "input field d is given twice");
    // Objects in one another have their own fields.
    parse_query("{a(b: {c: {c: 1}, d: {c: 1}})}").unwrap();
}

#[test]
fn descriptions_in_executable_documents() {
    let document = parse_query(
        "\"An operation\" query A(\"A variable\" $a: Int \"\"\"Another\"\"\" $b: Int = 1 @c) {a}\n\
         \"\"\"A fragment\"\"\" fragment B on C {d}",
    )
    .unwrap();
    let (_, operation) = document.operations.iter().next().unwrap();
    assert_eq!(operation.pos, pos(1, 16));
    let text = |description: &Option<graphql_turbo_parser::Positioned<String>>| {
        description.clone().unwrap().node
    };
    assert_eq!(text(&operation.node.description), "An operation");
    let variables = &operation.node.variable_definitions;
    assert_eq!(text(&variables[0].node.description), "A variable");
    assert_eq!(text(&variables[1].node.description), "Another");
    let fragment = &document.fragments["B"].node;
    assert_eq!(text(&fragment.description), "A fragment");
    let names: Vec<_> = operation
        .node
        .variable_definitions
        .iter()
        .map(|definition| (definition.node.name.node.as_str(), definition.pos))
        .collect();
    assert_eq!(names, [("a", pos(1, 37)), ("b", pos(1, 59))]);
    assert_eq!(document.fragments["B"].pos, pos(2, 18));
}

#[test]
fn a_value_by_itself() {
    let value = graphql_turbo_parser::parse_const_value(" {a: [1, RED, null]} # end").unwrap();
    assert_eq!(value.to_string(), "{a: [1, RED, null]}");
    for text in ["", "1 2", "$a", "[$a]", "{a: 1"] {
        assert!(
            graphql_turbo_parser::parse_const_value(text).is_err(),
            "{text}"
        );
    }
}

#[test]
fn the_schema_has_a_description() {
    let document = parse_schema("\"\"\"all\"\"\" schema { query: A }").unwrap();
    let [TypeSystemDefinition::Schema(schema)] = &document.definitions[..] else {
        panic!("{document:?}");
    };
    let description = schema.node.description.as_ref().unwrap();
    assert_eq!((description.node.as_str(), schema.pos.column), ("all", 1));
}
