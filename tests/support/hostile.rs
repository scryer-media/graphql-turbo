// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Documents that ask for more than they look like, each made for one size, and the
//! limits that they are run with. They are for the types of `hostile_schema.rs`.
//!
//! The same ones are made each time: what is random starts from a fixed number.

use graphql_turbo::{ErrorCode, Name, Request, Value, Variables};

/// The limits of the schemas. They are low, so that a small document gets there.
pub mod limits {
    pub const RESPONSE_BYTES: usize = 64 * 1024;
    pub const SELECTIONS: usize = 4_000;
    pub const DOCUMENT_ITEMS: usize = 20_000;
    pub const COMPARISONS: usize = 40_000;
    pub const INPUT_VALUES: usize = 10_000;
    pub const EXECUTION_ERRORS: usize = 200;
    pub const VALIDATION_ERRORS: usize = 20;
    pub const RECURSIVE_DEPTH: usize = 24;
    pub const NESTED_SELECTIONS: usize = 64;
    pub const WAITING: usize = 16 * 1024;
}

/// Sets the limits for the builder of either kind of schema.
#[macro_export]
macro_rules! with_limits {
    ($builder:expr) => {{
        use $crate::hostile::limits;
        $builder
            .limit_response_bytes(limits::RESPONSE_BYTES)
            .limit_selections(limits::SELECTIONS)
            .limit_document_items(limits::DOCUMENT_ITEMS)
            .limit_field_comparisons(limits::COMPARISONS)
            .limit_input_values(limits::INPUT_VALUES)
            .limit_execution_errors(limits::EXECUTION_ERRORS)
            .limit_validation_errors(limits::VALIDATION_ERRORS)
            .limit_recursive_depth(limits::RECURSIVE_DEPTH)
            .limit_nested_selections(limits::NESTED_SELECTIONS)
            .limit_waiting(limits::WAITING)
    }};
}

/// An xorshift generator.
pub struct Random(u64);

impl Random {
    pub fn new(seed: u64) -> Self {
        // It stays at 0 from there on.
        Self(seed | 1)
    }

    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    pub fn below(&mut self, end: usize) -> usize {
        // The upper bits are the better ones.
        (self.next() >> 16) as usize % end
    }

    pub fn one_of<T: Copy>(&mut self, all: &[T]) -> T {
        all[self.below(all.len())]
    }
}

/// How a document ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// With data, and no error.
    Data,
    /// With this error first.
    Refused(ErrorCode),
    /// With data in which some fields have an error of their resolver.
    Broken,
    /// Any of these. Only for what is random.
    Either,
}

pub struct Document {
    pub shape: &'static str,
    pub size: usize,
    pub query: String,
    pub variables: Value,
    pub outcome: Outcome,
}

impl Document {
    pub fn request(&self) -> Request {
        Request::new(self.query.clone()).variables(Variables::from_value(self.variables.clone()))
    }

    pub fn is_subscription(&self) -> bool {
        self.query.starts_with("subscription")
    }

    /// How long it is with its variables.
    pub fn len(&self) -> usize {
        self.query.len() + self.variables.to_string().len()
    }
}

fn repeat(count: usize, each: impl Fn(usize) -> String) -> String {
    (0..count).map(each).collect()
}

fn object<K: AsRef<str>>(fields: impl IntoIterator<Item = (K, Value)>) -> Value {
    let fields = fields
        .into_iter()
        .map(|(name, value)| (Name::new(name.as_ref()), value));
    Value::Object(fields.collect())
}

fn no_variables() -> Value {
    object::<&str>([])
}

/// Makes the query and the variables for a size.
type Make = fn(usize) -> (String, Value);

fn plain(query: String) -> (String, Value) {
    (query, no_variables())
}

/// Fragments that each have the next one, `fan` times.
fn fragments(depth: usize, fan: usize) -> String {
    let mut all = format!(" fragment F{depth} on Item {{ id }}");
    for at in 0..depth {
        let next = repeat(fan, |n| format!(" a{n}: item {{ ...F{} }}", at + 1));
        all += &format!(" fragment F{at} on Item {{ id{next} }}");
    }
    all
}

/// Each shape, how it is made, and how it ends for each of its sizes.
#[rustfmt::skip]
fn shapes() -> Vec<(&'static str, Make, Vec<(usize, Outcome)>)> {
    use ErrorCode::*;
    use Outcome::*;

    vec![
        ("fragments in each other", |n| plain(
            format!("{{ item {{ ...F0 }} }}{}", fragments(n, 1))
        ), vec![(3, Data), (10, Data), (30, Refused(RecursionLimitExceeded)), (2_000, Refused(RecursionLimitExceeded))]),
        ("fragments that multiply", |n| plain(
            format!("{{ item {{ ...F0 }} }}{}", fragments(n, 2))
        ), vec![(3, Data), (8, Data), (11, Refused(TooManySelections)), (20, Refused(TooManySelections)), (30, Refused(RecursionLimitExceeded))]),
        ("fragments of nothing but the next one", |n| plain(format!(
            "{{ item {{ ...N0 }} }}{} fragment N{n} on Item {{ id }}",
            repeat(n, |at| format!(" fragment N{at} on Item {{ ...N{} }}", at + 1))
        )), vec![(3, Data), (60, Data), (70, Refused(TooManyNestedSelections)), (2_000, Refused(TooManyNestedSelections))]),
        ("fragments in a ring", |n| plain(format!(
            "{{ item {{ ...R0 }} }}{}",
            repeat(n, |at| format!(" fragment R{at} on Item {{ id ...R{} }}", (at + 1) % n))
        )), vec![(1, Refused(ValidationFailed)), (7, Refused(ValidationFailed)), (500, Refused(ValidationFailed))]),
        ("all fragments in all others", |n| plain(format!(
            "{{ item {{ ...R0 }} }}{}",
            repeat(n, |at| format!(
                " fragment R{at} on Item {{ id{} }}", repeat(n, |to| format!(" ...R{to}"))
            ))
        )), vec![(3, Refused(ValidationFailed)), (60, Refused(ValidationFailed))]),
        ("one fragment many times", |n| plain(format!(
            "{{ item {{{} }} }} fragment F on Item {{ id name }}", " ...F".repeat(n)
        )), vec![(10, Data), (1_000, Data), (3_000, Refused(TooManySelections))]),
        ("fragments that nobody uses", |n| plain(format!(
            "{{ item {{ id }} }}{}", repeat(n, |at| format!(" fragment F{at} on Item {{ id }}"))
        )), vec![(3, Refused(ValidationFailed)), (1_000, Refused(ValidationFailed))]),
        ("aliases of a value", |n| plain(format!(
            "{{ item {{{} }} }}", repeat(n, |at| format!(" a{at}: name"))
        )), vec![(10, Data), (1_000, Data), (5_000, Refused(TooManySelections))]),
        ("aliases of a list", |n| plain(format!(
            "{{{} }}", repeat(n, |at| format!(" a{at}: items(count: 50) {{ id name later together }}"))
        )), vec![(2, Data), (100, Refused(ResponseTooLarge))]),
        ("lists in lists", |n| plain(format!(
            "{{ item {{{} id{} }} }}", " items(count: 50) {".repeat(n), " }".repeat(n)
        )), vec![(1, Data), (2, Data), (4, Refused(ResponseTooLarge)), (20, Refused(ResponseTooLarge))]),
        ("lists in lists that wait", |n| plain(format!(
            "{{ item {{{} later{} }} }}", " items(count: 50) {".repeat(n), " }".repeat(n)
        )), vec![(1, Data), (2, Data)]),
        ("lists in lists that wait first", |n| plain(format!(
            "{{ item {{{} id{} }} }}", " later items(count: 50) {".repeat(n), " }".repeat(n)
        )), vec![(1, Data), (2, Data), (3, Refused(ResponseTooLarge)), (4, Refused(ResponseTooLarge)), (20, Refused(ResponseTooLarge))]),
        ("fields that wait", |n| plain(format!(
            "{{{} }}", repeat(n, |at| format!(" a{at}: items(count: 50) {{ later }}"))
        )), vec![(2, Data), (100, Data)]),
        ("many fields that wait in lists in lists", |n| plain(format!(
            "{{ item {{ items(count: 50) {{ items(count: 50) {{{} }} }} }} }}",
            repeat(n, |at| format!(" a{at}: later"))
        )), vec![(1, Data), (10, Refused(ResponseTooLarge)), (1_000, Refused(ResponseTooLarge))]),
        ("fields of a batch", |n| plain(format!(
            "{{{} }}", repeat(n, |at| format!(" a{at}: items(count: 50) {{ together }}"))
        )), vec![(2, Data), (100, Refused(ResponseTooLarge)), (1_000, Refused(ResponseTooLarge))]),
        ("fields of a batch in lists in lists", |n| plain(format!(
            "{{ item {{{} together{} }} }}", " items(count: 50) {".repeat(n), " }".repeat(n)
        )), vec![(2, Data), (3, Refused(ResponseTooLarge)), (4, Refused(ResponseTooLarge))]),
        ("one field many times", |n| plain(format!(
            "{{ item {{{} }} }}", " id name item { id }".repeat(n)
        )), vec![(10, Data), (500, Data), (2_000, Refused(TooManySelections))]),
        ("one object many times", |n| plain(format!(
            "{{{} }}", repeat(n, |at| format!(" item {{ b{at}: id }}"))
        )), vec![(10, Data), (1_000, Data)]),
        ("arguments that are not there", |n| plain(format!(
            "{{ items({}) {{ id }} }}", repeat(n, |at| format!("a{at}: 1 "))
        )), vec![(3, Refused(ValidationFailed)), (3_000, Refused(ValidationFailed))]),
        ("one argument many times", |n| plain(format!(
            "{{ items({}) {{ id }} }}", "count: 1 ".repeat(n)
        )), vec![(2, Refused(ValidationFailed)), (3_000, Refused(ValidationFailed))]),
        ("directives", |n| plain(format!(
            "{{ item {{ id{} }} }}", " @include(if: true)".repeat(n)
        )), vec![(1, Data), (3, Refused(ValidationFailed)), (1_000, Refused(DirectiveLimitExceeded))]),
        ("directives on many fields", |n| plain(format!(
            "{{ item {{{} }} }}", repeat(n, |at| format!(" a{at}: id @skip(if: false) @include(if: true)"))
        )), vec![(3, Data), (500, Data)]),
        ("directives that are not there", |n| plain(format!(
            "{{ item {{{} }} }}", repeat(n, |at| format!(" a{at}: id @no{at}(a: 1)"))
        )), vec![(3, Refused(ValidationFailed)), (1_000, Refused(ValidationFailed))]),
        ("a value for lists in lists", |n| plain(format!(
            "{{{} }}", repeat(n, |at| format!(" a{at}: nested(lists: 1)"))
        )), vec![(3, Data), (1_000, Data)]),
        ("a value for a list in each item", |n| plain(format!(
            "{{ items(count: 50) {{{} }} }}", repeat(n, |at| format!(" a{at}: sum(numbers: 1)"))
        )), vec![(3, Data), (50, Data), (150, Refused(TooManyInputValues))]),
        ("many variables", |n| (
            format!(
                "query({}) {{ item {{{} }} }}",
                repeat(n, |at| format!("$v{at}: [Int!]! ")),
                repeat(n, |at| format!(" a{at}: sum(numbers: $v{at})"))
            ),
            object((0..n).map(|at| (format!("v{at}"), Value::from(vec![at as i32; 3])))),
        ), vec![(3, Data), (500, Data)]),
        ("variables that are not there", |n| plain(format!(
            "query Q {{ item {{{} }} }}", repeat(n, |at| format!(" a{at}: sum(numbers: $v{at})"))
        )), vec![(3, Refused(ValidationFailed)), (1_000, Refused(ValidationFailed))]),
        ("variables that nobody uses", |n| (
            format!("query({}) {{ item {{ id }} }}", repeat(n, |at| format!("$v{at}: Int "))),
            object((0..n).map(|at| (format!("v{at}"), Value::from(1)))),
        ), vec![(3, Refused(ValidationFailed)), (1_000, Refused(ValidationFailed))]),
        ("values that no variable takes", |n| (
            "{ item { id } }".to_owned(),
            object((0..n).map(|at| (format!("v{at}"), Value::from(vec![at as i32; 5])))),
        ), vec![(3, Data), (1_000, Data)]),
        ("a variable that is null after all", |n| (
            format!("query($v: Int = 3) {{{} }}", repeat(n, |at| format!(" a{at}: items(count: $v) {{ id }}"))),
            object([("v", Value::Null)]),
        ), vec![(1, Refused(BadUserInput)), (100, Refused(BadUserInput))]),
        ("a variable in a list that is null after all", |n| (
            format!("query($v: Int = 3) {{ item {{{} }} }}", repeat(n, |at| format!(" a{at}: sum(numbers: [1, $v])"))),
            object([("v", Value::Null)]),
        ), vec![(1, Refused(BadUserInput)), (100, Refused(BadUserInput))]),
        ("a variable in an input object that is null after all", |n| (
            format!("query($v: Int = 3) {{{} }}", repeat(n, |at| format!(" a{at}: count(filter: {{ and: [{{ limit: $v }}] }})"))),
            object([("v", Value::Null)]),
        ), vec![(1, Refused(BadUserInput)), (100, Refused(BadUserInput))]),
        ("a variable for a list of objects that is null after all", |n| (
            format!("query($v: Int = 3) {{{} }}", repeat(n, |at| format!(" a{at}: count(filter: {{ and: {{ limit: $v }} }})"))),
            object([("v", Value::Null)]),
        ), vec![(1, Refused(BadUserInput)), (100, Refused(BadUserInput))]),
        ("variables of the wrong type", |n| (
            format!(
                "query({}) {{ item {{{} }} }}",
                repeat(n, |at| format!("$v{at}: [String!]! ")),
                repeat(n, |at| format!(" a{at}: sum(numbers: $v{at})"))
            ),
            object((0..n).map(|at| (format!("v{at}"), Value::from(vec!["a"])))),
        ), vec![(2, Refused(ValidationFailed)), (500, Refused(ValidationFailed))]),
        ("values that are not of the enum", |n| plain(format!(
            "{{{} }}", repeat(n, |at| format!(" a{at}: kind(of: K{at})"))
        )), vec![(2, Refused(BadUserInput)), (1_000, Refused(BadUserInput))]),
        ("a large variable many times", |n| (
            format!(
                "query($v: [Int!]!) {{ item {{{} }} }}",
                repeat(n, |at| format!(" a{at}: sum(numbers: $v)"))
            ),
            object([("v", Value::from(vec![1; 100]))]),
        ), vec![(3, Data), (50, Data), (300, Refused(TooManyInputValues))]),
        ("a large variable in each item", |n| (
            "query($v: [Int!]!) { items(count: 50) { sum(numbers: $v) } }".to_owned(),
            object([("v", Value::from(vec![1; n]))]),
        ), vec![(3, Data), (100, Data), (1_000, Refused(TooManyInputValues))]),
        ("only the arguments differ", |n| plain(format!(
            "{{ item {{{} }} }}", repeat(n, |at| format!(" sum(numbers: [{at}])"))
        )), vec![(2, Refused(ValidationFailed)), (500, Refused(ValidationFailed))]),
        ("only the arguments differ, in fragments", |n| plain(format!(
            "{{ item {{{} }} }}{}",
            repeat(n, |at| format!(" ...F{at}")),
            repeat(n, |at| format!(" fragment F{at} on Item {{ item {{ sum(numbers: [{at}]) }} }}"))
        )), vec![(2, Refused(ValidationFailed)), (300, Refused(ValidationFailed))]),
        ("objects that are the same", |n| plain(format!(
            "{{ item {{{} }} }}{}",
            repeat(n, |at| format!(" ...F{at}")),
            repeat(n, |at| format!(" fragment F{at} on Item {{ item {{ item {{ id name }} }} }}"))
        )), vec![(2, Data), (200, Data)]),
        ("a long name", |n| plain(format!(
            "{{ item {{ {}: id }} }}", "a".repeat(n)
        )), vec![(10, Data), (60_000, Data), (70_000, Refused(ResponseTooLarge))]),
        ("a long name of no field", |n| plain(format!(
            "{{ item {{ {} }} }}", "a".repeat(n)
        )), vec![(10, Refused(ValidationFailed)), (50_000, Refused(ValidationFailed))]),
        ("a long name of an operation", |n| plain(format!(
            "query {} {{ item {{{} }} }}",
            "Q".repeat(n), repeat(50, |at| format!(" a{at}: sum(numbers: $v{at})"))
        )), vec![(10, Refused(ValidationFailed)), (20_000, Refused(ValidationFailed))]),
        ("a long name of a fragment", |n| plain(format!(
            "{{ item {{{} }} }}", format!(" ...{}", "F".repeat(n)).repeat(50)
        )), vec![(10, Refused(ValidationFailed)), (2_000, Refused(ValidationFailed))]),
        ("an error below a long name", |n| plain(format!(
            "{{ {}: items(count: 50) {{ broken }} }}", "a".repeat(n)
        )), vec![(10, Broken), (2_000, Refused(ResponseTooLarge)), (30_000, Refused(ResponseTooLarge)), (60_000, Refused(ResponseTooLarge))]),
        ("many digits", |n| plain(format!("{{ number(int: {}) }}", "9".repeat(n))),
            vec![(3, Data), (15, Refused(BadUserInput)), (5_000, Refused(ParseFailed))]),
        ("many digits of a fraction", |n| plain(format!("{{ number(float: 0.{}) }}", "3".repeat(n))),
            vec![(3, Data), (5_000, Data)]),
        ("a large exponent", |n| plain(format!("{{ number(float: 1e{n}) }}")),
            vec![(3, Data), (300, Data), (400, Refused(ParseFailed)), (999_999_999, Refused(ParseFailed))]),
        ("a small exponent", |n| plain(format!("{{ number(float: 1e-{n}) }}")),
            vec![(3, Data), (400, Data), (999_999_999, Data)]),
        ("a number for a scalar", |n| plain(format!("{{ short(of: 1{}) }}", "0".repeat(n))),
            vec![(1, Data), (12, Data)]),
        ("a text for a scalar", |n| plain(format!("{{ short(of: \"{}\") }}", "é".repeat(n))),
            vec![(3, Data), (8, Refused(BadUserInput)), (20_000, Refused(BadUserInput))]),
        ("input objects in each other", |n| plain(format!(
            "{{ count(filter: {}{{}}{}) }}", "{ and: ".repeat(n), "}".repeat(n)
        )), vec![(3, Data), (20, Data), (2_000, Refused(RecursionLimitExceeded))]),
        ("input objects in each other in a variable", |n| (
            "query($f: Filter!) { count(filter: $f) }".to_owned(),
            object([("f", (0..n).fold(no_variables(), |inner, _| object([("and", inner)])))]),
        ), vec![(3, Data), (20, Data)]),
        ("many input objects", |n| (
            "query($f: Filter!) { count(filter: $f) }".to_owned(),
            object([("f", object([("and", Value::List(vec![no_variables(); n]))]))]),
        ), vec![(3, Data), (300, Data), (5_000, Refused(TooManyInputValues))]),
        ("many input objects that are wrong", |n| (
            "query($f: Filter!) { count(filter: $f) }".to_owned(),
            object([("f", object([("and", Value::List(vec![object([("limit", Value::from("a"))]); n]))]))]),
        ), vec![(3, Refused(BadUserInput)), (2_000, Refused(BadUserInput))]),
        ("fields that no input object has", |n| plain(format!(
            "{{ count(filter: {{{} }}) }}", repeat(n, |at| format!(" a{at}: 1"))
        )), vec![(3, Refused(BadUserInput)), (2_000, Refused(BadUserInput))]),
        ("a resolver that looks ahead", |n| plain(format!(
            "{{{} }}{}", repeat(20, |at| format!(" a{at}: ahead {{ ...F0 }}")), fragments(n, 2)
        )), vec![(2, Data), (5, Data), (9, Refused(TooManySelections))]),
        ("fragments for each type", |n| plain(format!(
            "{{ things {{{} }} named {{ name{} }} }}",
            repeat(n, |at| format!(
                " ... on Item {{ a{at}: id }} ... on Other {{ a{at}: size }} ... on Named {{ b{at}: name }}"
            )),
            repeat(n, |at| format!(" ... on Item {{ a{at}: id }} ... on Other {{ a{at}: name }}"))
        )), vec![(1, Refused(ValidationFailed)), (200, Refused(ValidationFailed))]),
        ("fragments for each type, with names of their own", |n| plain(format!(
            "{{ things {{{} }} named {{ __typename }} }}",
            repeat(n, |at| format!(
                " ... on Item {{ a{at}: id }} ... on Other {{ b{at}: size }} ... on Named {{ c{at}: name }}"
            ))
        )), vec![(1, Data), (200, Data)]),
        ("fields that fail", |n| plain(format!(
            "{{ items(count: 50) {{{} }} }}", repeat(n, |at| format!(" a{at}: broken"))
        )), vec![(1, Broken), (3, Broken), (10, Refused(TooManyExecutionErrors))]),
        ("events", |n| plain(format!("subscription {{ ticks(count: {n}) {{ id name later }} }}")),
            vec![(3, Data), (50, Data)]),
        ("events that are too large", |n| plain(format!(
            "subscription {{ ticks(count: 3) {{{} }} }}",
            repeat(n, |at| format!(" a{at}: items(count: 50) {{ id name }}"))
        )), vec![(2, Data), (100, Refused(ResponseTooLarge))]),
        ("introspection in itself", |n| plain(format!(
            "{{ __schema {{ types {{ name{} name{} }} }} }}",
            " fields { type { ofType {".repeat(n), " } } }".repeat(n)
        )), vec![(1, Data), (4, Refused(IntrospectionTooDeep))]),
        ("introspection of a type", |n| plain(format!(
            "{{{} }}", repeat(n, |at| format!(
                " a{at}: __type(name: \"{}\") {{ kind name description \
                 fields {{ name args {{ name defaultValue type {{ name ofType {{ name }} }} }} }} \
                 inputFields {{ name defaultValue }} enumValues {{ name }} possibleTypes {{ name }} }}",
                ["Item", "Filter", "Kind", "Named", "Thing", "Short", "Query", "None"][at % 8]
            ))
        )), vec![(8, Data), (150, Data), (400, Refused(TooManySelections))]),
        ("many errors of the parser", |n| plain("{".repeat(n)),
            vec![(3, Refused(ParseFailed)), (30_000, Refused(ParseFailed))]),
        ("many items", |n| plain(format!("{{ nested(lists: [{}]) }}", "1 ".repeat(n))),
            vec![(3, Data), (30_000, Refused(TooManyDocumentItems))]),
    ]
}

/// A selection of one of the types with fields, which mostly is valid.
fn selection(random: &mut Random, ty: &str, depth: usize) -> String {
    const ITEM: &[&str] = &[
        "id",
        "name",
        "later",
        "broken",
        "together",
        "together(by: 3)",
        "sum(numbers: [1, 2])",
        "sum(numbers: 4)",
        "text(of: \"a\\u00e9\")",
        "text",
        "__typename",
        "item",
        "items",
        "items(count: 3)",
        "thing",
    ];
    const OTHER: &[&str] = &["name", "size", "__typename"];
    const NAMED: &[&str] = &["name", "__typename"];
    const THING: &[&str] = &["__typename"];
    const QUERY: &[&str] = &[
        "item",
        "items(count: 4)",
        "things",
        "named",
        "ahead",
        "count(filter: { ids: [1, [2, 3]], and: { limit: 5 }, tags: \"b\" })",
        "count(filter: {})",
        "nested(lists: [[1], 2])",
        "number(float: 2)",
        "number(int: -7, float: null)",
        "short(of: 12.50)",
        "kind(of: SMALL)",
        "__typename",
    ];
    let fields = match ty {
        "Query" => QUERY,
        "Item" => ITEM,
        "Other" => OTHER,
        "Named" => NAMED,
        _ => THING,
    };
    let mut out = String::from("{");
    for _ in 0..=random.below(5) {
        if random.below(3) == 0 && ty != "Query" {
            // Some of these are never true, which is an error.
            let on = random.one_of(&["Item", "Item", "Other", "Named", "Thing"]);
            let inner = selection(random, on, depth.saturating_sub(1));
            out += &format!(" ... on {on} {inner}");
            continue;
        }
        let field = random.one_of(fields);
        let name = field.split('(').next().unwrap_or(field);
        if random.below(2) == 0 {
            out += &format!(" x{}:", random.below(40));
        }
        out += " ";
        out += field;
        out += random.one_of(&["", "", "", "", " @skip(if: true)", " @include(if: true)"]);
        let below = match name {
            "item" | "items" | "ahead" => "Item",
            "thing" | "things" => "Thing",
            "named" => "Named",
            _ => continue,
        };
        if depth == 0 {
            out += " { __typename }";
        } else {
            out += " ";
            out += &selection(random, below, depth - 1);
        }
    }
    out += " }";
    out
}

/// How many random documents there are, and as many that something is changed in.
const RANDOM: usize = 150;

fn random(all: &mut Vec<Document>) {
    let mut random = Random::new(0x9e37_79b9_7f4a_7c15);
    for at in 0..RANDOM {
        let size = at % 4;
        let query = selection(&mut random, "Query", size);
        let mut changed: Vec<char> = query.chars().collect();
        for _ in 0..=random.below(2) {
            let place = random.below(changed.len());
            match random.below(3) {
                0 => drop(changed.remove(place)),
                1 => changed[place] = random.one_of(&['{', '}', '(', '"', '$', 'a', '9', ' ', '.']),
                _ => changed.insert(place, random.one_of(&['{', ':', '@', '!', '-', 'e', 'é'])),
            }
        }
        for (shape, query) in [
            ("random", query),
            ("random and changed", changed.into_iter().collect()),
        ] {
            all.push(Document {
                shape,
                size: at,
                query,
                variables: no_variables(),
                outcome: Outcome::Either,
            });
        }
    }
}

/// Lists in lists, each of 50 objects, and in the innermost ones a field that waits.
/// There are 50 times as many for each level.
pub fn waiting_lists(levels: usize) -> Document {
    let query = format!(
        "{{ item {{{} later{} }} }}",
        " items(count: 50) {".repeat(levels),
        " }".repeat(levels)
    );
    Document {
        shape: "lists in lists that wait",
        size: levels,
        query,
        variables: no_variables(),
        outcome: Outcome::Refused(ErrorCode::ResponseTooLarge),
    }
}

/// All documents, in the same order each time.
pub fn documents() -> Vec<Document> {
    let mut all = Vec::new();
    for (shape, make, sizes) in shapes() {
        for (size, outcome) in sizes {
            let (query, variables) = make(size);
            all.push(Document {
                shape,
                size,
                query,
                variables,
                outcome,
            });
        }
    }
    random(&mut all);
    all
}
