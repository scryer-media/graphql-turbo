// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What documents of the type system are read as.

mod print;

use std::fs;

use graphql_turbo_parser::parse_schema;

#[track_caller]
fn check(text: &str, expected: &str) {
    let document = parse_schema(text).unwrap_or_else(|err| panic!("{text}: {err:?}"));
    assert_eq!(print::service(&document), expected, "{text}");
}

#[test]
fn schemas() {
    check("schema{query:A}", "schema@1:1 query:A@1:14");
    check(
        "schema @a { mutation: B subscription: C, query: query }",
        "schema@1:1 directive@1:8 a@1:9 query:query@1:49 mutation:B@1:23 subscription:C@1:39",
    );
    check(
        "extend schema @a",
        "extend schema@1:1 directive@1:15 a@1:16",
    );
    check(
        "\"a\" schema @b { query: C }",
        "schema@1:1 \"a\"@1:1 directive@1:12 b@1:13 query:C@1:24",
    );
    check(
        "\"\"\"\n  a\n  b\n\"\"\"\nschema { query: C }",
        "schema@1:1 \"a\\nb\"@1:1 query:C@5:17",
    );
    check(
        "extend schema { mutation: B }",
        "extend schema@1:1 mutation:B@1:27",
    );
    check(
        "extend schema @a(b: 1) { query: A }",
        "extend schema@1:1 directive@1:15 a@1:16(b@1:18:1@1:21) query:A@1:33",
    );
}

#[test]
fn scalars() {
    check("scalar A", "scalar@1:1 A@1:8");
    check(
        "\"a\" scalar A @b\n\"\"\"\n c\n\"\"\"scalar C",
        "scalar@1:1 \"a\"@1:1 A@1:12 directive@1:14 b@1:15 scalar@2:1 \"c\"@2:1 C@4:11",
    );
    check(
        "extend scalar A @b",
        "extend scalar@1:1 A@1:15 directive@1:17 b@1:18",
    );
}

#[test]
fn objects() {
    check("type A", "type@1:1 A@1:6");
    check(
        "type A implements B & C @d",
        "type@1:1 A@1:6 &B@1:19 &C@1:23 directive@1:25 d@1:26",
    );
    check(
        "type implements implements & implements { type: type }",
        "type@1:1 implements@1:6 &implements@1:30 {field@1:43 type@1:43 :type@1:49}",
    );
    check(
        "\"a\" type A { \"b\" c(\"d\" e: F! = {g: 1} @h, i: J): [K] @l(m: E) n: O }",
        "type@1:1 \"a\"@1:1 A@1:10 {field@1:14 \"b\"@1:14 c@1:18 \
         (input@1:20 \"d\"@1:20 e@1:24 :F!@1:27 ={g: 1}@1:32 directive@1:39 h@1:40 \
         input@1:43 i@1:43 :J@1:46) :[K]@1:50 directive@1:54 l@1:55(m@1:57:E@1:60) \
         field@1:63 n@1:63 :O@1:66}",
    );
    check(
        "extend type A implements B extend type A @c extend type A { d: E }",
        "extend type@1:1 A@1:13 &B@1:26 extend type@1:28 A@1:40 directive@1:42 c@1:43 \
         extend type@1:45 A@1:57 {field@1:61 d@1:61 :E@1:64}",
    );
}

#[test]
fn interfaces() {
    check("interface A", "interface@1:1 A@1:11");
    check(
        "\"a\" interface A implements & B & C @d { e: F }",
        "interface@1:1 \"a\"@1:1 A@1:15 &B@1:30 &C@1:34 directive@1:36 d@1:37 \
         {field@1:41 e@1:41 :F@1:44}",
    );
    check(
        "extend interface A implements B extend interface A @c extend interface A { d: E }",
        "extend interface@1:1 A@1:18 &B@1:31 extend interface@1:33 A@1:50 \
         directive@1:52 c@1:53 extend interface@1:55 A@1:72 {field@1:76 d@1:76 :E@1:79}",
    );
}

#[test]
fn unions() {
    check("union A", "union@1:1 A@1:7");
    check(
        "\"a\" union A @b = C union D = | E | F",
        "union@1:1 \"a\"@1:1 A@1:11 directive@1:13 b@1:14 |C@1:18 \
         union@1:20 D@1:26 |E@1:32 |F@1:36",
    );
    check(
        "extend union A = B extend union A @c",
        "extend union@1:1 A@1:14 |B@1:18 extend union@1:20 A@1:33 directive@1:35 c@1:36",
    );
}

#[test]
fn enums() {
    check("enum A", "enum@1:1 A@1:6");
    check(
        "\"a\" enum A @b { \"c\" D @e trueish on }",
        "enum@1:1 \"a\"@1:1 A@1:10 directive@1:12 b@1:13 \
         {value@1:17 \"c\"@1:17 D@1:21 directive@1:23 e@1:24 value@1:26 trueish@1:26 \
         value@1:34 on@1:34}",
    );
    check(
        "extend enum A { B } extend enum A @c",
        "extend enum@1:1 A@1:13 {value@1:17 B@1:17} \
         extend enum@1:21 A@1:33 directive@1:35 c@1:36",
    );
}

#[test]
fn input_objects() {
    check("input A", "input@1:1 A@1:7");
    check(
        "\"a\" input A @b { \"c\" d: [E!] = [] @f }",
        "input@1:1 \"a\"@1:1 A@1:11 directive@1:13 b@1:14 \
         {input@1:18 \"c\"@1:18 d@1:22 :[E!]@1:25 =[]@1:32 directive@1:35 f@1:36}",
    );
    check(
        "extend input A { b: C } extend input A @d",
        "extend input@1:1 A@1:14 {input@1:18 b@1:18 :C@1:21} \
         extend input@1:25 A@1:38 directive@1:40 d@1:41",
    );
}

#[test]
fn directives() {
    check("directive @a on FIELD", "directive@1:1 a@1:12 |Field@1:17");
    check(
        "\"a\" directive @repeatable(\"b\" c: D = 1 @e) repeatable on | ENUM | ENUM_VALUE",
        "directive@1:1 \"a\"@1:1 repeatable@1:16 \
         (input@1:27 \"b\"@1:27 c@1:31 :D@1:34 =1@1:38 directive@1:40 e@1:41) \
         repeatable |Enum@1:60 |EnumValue@1:67",
    );
    check(
        "directive @a(b: C) @deprecated @d(e: 1) repeatable on DIRECTIVE_DEFINITION",
        "directive@1:1 a@1:12 (input@1:14 b@1:14 :C@1:17) \
         directive@1:20 deprecated@1:21 directive@1:32 d@1:33(e@1:35:1@1:38) \
         repeatable |DirectiveDefinition@1:55",
    );
    check(
        "extend directive @a @deprecated @b(c: 1) directive @b(c: Int) on DIRECTIVE_DEFINITION",
        "extend directive@1:1 a@1:19 directive@1:21 deprecated@1:22 \
         directive@1:33 b@1:34(c@1:36:1@1:39) \
         directive@1:42 b@1:53 (input@1:55 c@1:55 :Int@1:58) |DirectiveDefinition@1:66",
    );
    check(
        "directive @a on
         QUERY | MUTATION | SUBSCRIPTION | FIELD |
         FRAGMENT_DEFINITION | FRAGMENT_SPREAD | INLINE_FRAGMENT | VARIABLE_DEFINITION |
         SCHEMA | SCALAR | OBJECT | FIELD_DEFINITION | ARGUMENT_DEFINITION | INTERFACE |
         UNION | ENUM | ENUM_VALUE | INPUT_OBJECT | INPUT_FIELD_DEFINITION",
        "directive@1:1 a@1:12 \
         |Query@2:10 |Mutation@2:18 |Subscription@2:29 |Field@2:44 \
         |FragmentDefinition@3:10 |FragmentSpread@3:32 |InlineFragment@3:50 \
         |VariableDefinition@3:68 \
         |Schema@4:10 |Scalar@4:19 |Object@4:28 |FieldDefinition@4:37 \
         |ArgumentDefinition@4:56 |Interface@4:78 \
         |Union@5:10 |Enum@5:18 |EnumValue@5:25 |InputObject@5:38 |InputFieldDefinition@5:53",
    );
}

#[test]
fn files() {
    for entry in fs::read_dir("tests/services").unwrap() {
        let path = entry.unwrap().path();
        let text = fs::read_to_string(&path).unwrap();
        parse_schema(text).unwrap_or_else(|err| panic!("{}: {err:?}", path.display()));
    }
}
