// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What a list of input values gives, and what is said about a value that is wrong in it,
//! as a variable and as a literal.

#![cfg(feature = "resolvers")]

use graphql_turbo::*;

/// It accepts more than it reads, so what is wrong is found where it is read.
struct Even(i32);

#[Scalar]
impl ScalarType for Even {
    fn parse(value: Value) -> InputValueResult<Self> {
        match value {
            Value::Number(number) => match number.as_i64() {
                Some(number) if number % 2 == 0 => Ok(Self(number as i32)),
                _ => Err(InputValueError::custom("not even")),
            },
            value => Err(InputValueError::expected_type(value)),
        }
    }

    fn check(_: &Value) -> Result<(), InputValueError<Self>> {
        Ok(())
    }

    fn to_value(&self) -> Value {
        Value::from(self.0)
    }
}

fn small(point: &Point) -> Result<(), &'static str> {
    if point.x > 9 {
        return Err("too far");
    }
    Ok(())
}

#[derive(InputObject)]
#[graphql(validator = "small")]
struct Point {
    x: i32,
    #[graphql(default)]
    tiny: Vec<u8>,
    #[graphql(default)]
    more: Vec<Point>,
}

#[derive(InputObject)]
#[graphql(concrete(name = "PairInt", params(i32)))]
struct Pair<T: InputType> {
    first: T,
    list: Vec<T>,
}

struct Query;

#[Object]
impl Query {
    async fn ints(&self, list: Vec<i32>) -> Vec<i32> {
        list
    }

    async fn tiny(&self, list: Vec<u8>) -> Vec<u8> {
        list
    }

    async fn some(&self, list: Vec<Option<i64>>) -> Vec<Option<i64>> {
        list
    }

    async fn nested(&self, list: Vec<Vec<i32>>) -> Vec<Vec<i32>> {
        list
    }

    async fn texts(&self, list: Vec<String>) -> Vec<String> {
        list
    }

    async fn even(&self, list: Vec<Even>) -> Vec<i32> {
        list.into_iter().map(|even| even.0).collect()
    }

    async fn points(&self, list: Vec<Point>) -> Vec<i32> {
        let more = |point: &Point| point.x + point.more.len() as i32 + point.tiny.len() as i32;
        list.iter().map(more).collect()
    }

    async fn pairs(&self, list: Vec<Pair<i32>>) -> Vec<i32> {
        let sum = |pair: &Pair<i32>| pair.first + pair.list.iter().sum::<i32>();
        list.iter().map(sum).collect()
    }
}

/// Asks for a field with the same list as a variable and as a literal, where the names of
/// fields have no quotes. Both give the same.
async fn ask(field: &str, ty: &str, list: &str) -> Response {
    let schema = Schema::build(Query, EmptyMutation, EmptySubscription);
    let schema = schema.finish().unwrap();
    let mut literal = list.to_owned();
    for name in ["x", "tiny", "more", "first", "list"] {
        literal = literal.replace(&format!("\"{name}\":"), &format!("{name}:"));
    }
    let literal = format!("{{ {field}(list: {literal}) }}");
    let literal = schema.execute(literal).await;
    let variables = format!(r#"{{"list": {list}}}"#);
    let variables = Variables::from_json(serde_json::from_str(&variables).unwrap());
    let query = format!("query($list: [{ty}]!) {{ {field}(list: $list) }}");
    let variable = schema
        .execute(Request::new(query).variables(variables))
        .await;
    assert_eq!(literal.data, variable.data, "{field} {list}");
    let said = |response: &Response| -> Vec<_> {
        let said = response.errors.iter();
        said.map(|err| (err.message.clone(), err.path().to_vec(), err.code))
            .collect()
    };
    if !variable.errors.iter().any(|err| err.path().is_empty()) {
        assert_eq!(said(&literal), said(&variable), "{field} {list}");
    }
    variable
}

#[tokio::test]
async fn lists_that_are_right() {
    for (field, ty, list, expected) in [
        ("ints", "Int!", "[]", "[]"),
        ("ints", "Int!", "[1, -2, 2147483647]", "[1,-2,2147483647]"),
        ("ints", "Int!", "5", "[5]"),
        ("tiny", "Int!", "[0, 255]", "[0,255]"),
        ("some", "Int", "[1, null, 3]", "[1,null,3]"),
        ("nested", "[Int!]!", "[[1, 2], [], 3]", "[[1,2],[],[3]]"),
        ("texts", "String!", r#"["a", ""]"#, r#"["a",""]"#),
        ("even", "Even!", "[2, 4]", "[2,4]"),
        (
            "points",
            "Point!",
            r#"[{"x": 1}, {"x": 2, "tiny": [1, 2], "more": [{"x": 3}]}]"#,
            "[1,5]",
        ),
        (
            "pairs",
            "PairInt!",
            r#"[{"first": 1, "list": [2, 3]}]"#,
            "[6]",
        ),
    ] {
        let response = ask(field, ty, list).await;
        assert_eq!(response.errors, [], "{field} {list}");
        let data = serde_json::to_string(&response.data).unwrap();
        assert_eq!(data, format!(r#"{{"{field}":{expected}}}"#));
    }
}

/// The first value that is wrong, wherever the quick way for numbers ends.
#[tokio::test]
async fn lists_that_are_wrong() {
    const RANGE: &str = "Failed to parse \"Int\": Only integers from 0 to 255 are accepted.";
    const FAR: &str = "Failed to parse \"Point\": too far";
    for (field, ty, list, message, of, path) in [
        (
            "tiny",
            "Int!",
            "[1, 2, 256, -1]",
            RANGE,
            &["[Int!]"][..],
            value!([2]),
        ),
        ("tiny", "Int!", "[-1]", RANGE, &["[Int!]"], value!([0])),
        // It is no item of a list.
        ("tiny", "Int!", "256", RANGE, &["[Int!]"], Value::Null),
        (
            "even",
            "Even!",
            "[2, 4, 5, 7]",
            "Failed to parse \"Even\": not even",
            &["[Even!]"],
            value!([2]),
        ),
        (
            "even",
            "Even!",
            r#"[2, "a"]"#,
            "Expected input type \"Even\", found \"a\".",
            &["[Even!]"],
            value!([1]),
        ),
        (
            "points",
            "Point!",
            r#"[{"x": 1}, {"x": 10}]"#,
            FAR,
            &["[Point!]"],
            value!([1]),
        ),
        (
            "points",
            "Point!",
            r#"[{"x": 1}, {"x": 2, "tiny": [1, 256]}]"#,
            RANGE,
            &["[Int!]", "Point", "[Point!]"],
            value!([1, "tiny", 1]),
        ),
        (
            "points",
            "Point!",
            r#"[{"x": 1, "more": [{"x": 2}, {"x": 3, "more": {"x": 11}}]}]"#,
            FAR,
            &["[Point!]", "Point", "[Point!]", "Point", "[Point!]"],
            value!([0, "more", 1, "more"]),
        ),
    ] {
        let response = ask(field, ty, list).await;
        let [error] = &*response.errors else {
            panic!("one error: {:?}", response.errors);
        };
        let of = of.iter();
        let of = of.map(|of| format!(" (occurred while parsing \"{of}\")"));
        assert_eq!(error.message, message.to_owned() + &of.collect::<String>());
        assert_eq!(error.code, Some(ErrorCode::BadUserInput), "{list}");
        assert_eq!(error.path(), [PathSegment::Field(field.to_owned())]);
        let extensions = serde_json::to_value(error.extensions()).unwrap();
        let expected = serde_json::to_value(path).unwrap();
        assert_eq!(extensions["path"], expected, "{list}");
    }
}

#[derive(InputObject)]
struct Deep {
    #[graphql(skip)]
    wide: Wide,
    #[graphql(default)]
    list: Vec<Deep>,
}

/// More than a few of these would be too much for the stack.
struct Wide([u64; 1024]);

impl Default for Wide {
    fn default() -> Self {
        Self([1; 1024])
    }
}

struct DeepQuery;

#[Object]
impl DeepQuery {
    async fn depth(&self, deep: Deep) -> u64 {
        let (mut deep, mut depth) = (&deep, deep.wide.0[1023]);
        while let Some(next) = deep.list.first() {
            depth += next.wide.0[1023];
            deep = next;
        }
        depth
    }
}

/// The stack of a thread is enough for large objects that are in each other, as they are
/// not on it. The literal is only read here, and not checked before.
#[test]
fn a_literal_of_large_objects() {
    use futures_util::FutureExt;

    // The parser takes no more.
    const DEPTH: usize = 31;
    let run = || {
        let schema = Schema::build(DeepQuery, EmptyMutation, EmptySubscription)
            .validation_mode(ValidationMode::Fast)
            .finish()
            .unwrap();
        let (start, end) = ("{list: [".repeat(DEPTH - 1), "]}".repeat(DEPTH - 1));
        let query = format!("{{ depth(deep: {start}{{}}{end}) }}");
        let response = schema.execute(query).now_or_never().unwrap();
        assert_eq!(response.errors, []);
        assert_eq!(response.data.to_string(), "{depth: 31}");
    };
    let thread = std::thread::Builder::new().stack_size(1 << 20);
    thread.spawn(run).unwrap().join().unwrap();
}
