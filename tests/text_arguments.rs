// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

#![cfg(feature = "resolvers")]
//! Text arguments that a resolver borrows, which are to a client what those of
//! a resolver that takes a `String` are.

use std::{
    borrow::Cow,
    sync::atomic::{AtomicUsize, Ordering},
};

use futures_util::{Stream, StreamExt, stream};
use graphql_turbo::*;

#[path = "support/items.rs"]
mod items;
use items::items;

const FALLBACK: &str = "from a \"constant\"";

fn no_digits(text: &String) -> Result<(), String> {
    match text.chars().any(|it| it.is_ascii_digit()) {
        true => Err("no digits".to_owned()),
        false => Ok(()),
    }
}

struct NotNamed(bool);

impl Guard for NotNamed {
    async fn check(&self, _ctx: &Context<'_>) -> Result<()> {
        match self.0 {
            true => Err("this name is not allowed".into()),
            false => Ok(()),
        }
    }
}

/// A schema whose text arguments are of type `$text`, which is `$written`, with `$default` as the
/// value of the `default_with` and `$trim` as the `process_with`.
macro_rules! schema {
    ($module:ident, $text:ty, $written:literal, $default:literal, $trim:expr) => {
        mod $module {
            use super::*;

            pub struct Query;

            /// A query.
            #[Object]
            impl Query {
                /// What it is given.
                async fn plain(&self, text: $text) -> String {
                    text.to_string()
                }

                async fn waits(&self, first: $text, second: $text) -> String {
                    futures_util::future::ready(()).await;
                    format!("{first}{second}")
                }

                async fn optional(&self, text: Option<$text>) -> Option<String> {
                    text.map(|it| it.to_string())
                }

                async fn defaults(
                    &self,
                    #[graphql(default = "a \"text\"")] literal: $text,
                    #[graphql(default = "plain")] plain: $text,
                    #[graphql(default)] empty: $text,
                    #[graphql(default_with = $default)] with: $text,
                    #[graphql(default)] nothing: Option<$text>,
                ) -> Vec<String> {
                    let nothing = format!("{:?}", nothing.map(|it| it.to_string()));
                    [literal, plain, empty, with]
                        .iter()
                        .map(|it| it.to_string())
                        .chain([nothing])
                        .collect()
                }

                async fn checked(
                    &self,
                    #[graphql(
                        name = "it",
                        desc = "Checked.",
                        validator(min_length = 2, chars_max_length = 6, custom = "no_digits")
                    )]
                    text: $text,
                    #[graphql(validator(max_length = 3))] other: Option<$text>,
                    #[graphql(secret, validator(max_length = 3))] password: Option<$text>,
                ) -> usize {
                    text.len() + other.map_or(0, |it| it.len()) + password.map_or(0, |it| it.len())
                }

                async fn trimmed(
                    &self,
                    #[graphql(process_with = $trim, validator(max_length = 3))] text: $text,
                ) -> String {
                    text.to_string()
                }

                #[graphql(guard = "NotNamed(name == \"root\")")]
                async fn guarded(&self, name: $text) -> String {
                    name.to_string()
                }

                #[graphql(complexity = "name.len()")]
                async fn costs(&self, #[graphql(default = "four")] name: $text) -> usize {
                    name.len()
                }

                async fn node(&self) -> Node {
                    Node::Part(Part { id: 1 })
                }
            }

            #[derive(SimpleObject)]
            #[graphql(complex)]
            pub struct Part {
                pub id: i32,
            }

            #[ComplexObject]
            impl Part {
                async fn joined(&self, text: $text) -> String {
                    format!("{}{text}", self.id)
                }

                #[graphql(batch)]
                async fn together(parts: &[&Self], text: $text) -> Vec<String> {
                    parts.iter().map(|it| format!("{}{text}", it.id)).collect()
                }
            }

            #[derive(Interface)]
            #[graphql(field(
                                                                name = "joined",
                                                                ty = "String",
                                                                arg(name = "text", ty = $written)
                                                            ))]
            pub enum Node {
                Part(Part),
            }

            pub struct Subscription;

            #[Subscription]
            impl Subscription {
                async fn letters(
                    &self,
                    #[graphql(validator(min_length = 1))] of: $text,
                ) -> impl Stream<Item = String> {
                    let letters: Vec<_> = of.chars().map(String::from).collect();
                    stream::iter(letters)
                }
            }

            pub fn schema() -> Schema<Query, EmptyMutation, Subscription> {
                Schema::build(Query, EmptyMutation, Subscription)
                    .limit_complexity(100)
                    .finish()
                    .unwrap()
            }
        }
    };
}

fn trim(text: &mut &str) {
    *text = text.trim();
}

fn trim_owned(text: &mut String) {
    *text = text.trim().to_owned();
}

fn trim_cow(text: &mut Cow<'_, str>) {
    *text = Cow::Owned(text.trim().to_owned());
}

schema!(owned, String, "String", "FALLBACK.to_owned()", trim_owned);
schema!(borrowed, &str, "&str", "FALLBACK", trim);
schema!(
    either,
    Cow<'_, str>,
    "Cow<'_, str>",
    "Cow::Borrowed(FALLBACK)",
    trim_cow
);

#[test]
fn the_schema_is_that_of_a_string() {
    let sdl = owned::schema().sdl();
    assert!(sdl.contains(r#"literal: String! = "a \"text\"""#), "{sdl}");
    assert!(sdl.contains(r#"with: String! = "from a \"constant\"""#));
    assert!(sdl.contains(r#"empty: String! = """#));
    assert!(sdl.contains("optional(text: String): String"));
    assert_eq!(borrowed::schema().sdl(), sdl);
    assert_eq!(either::schema().sdl(), sdl);
}

/// What the three schemas say, which is the same.
async fn ask(query: &str, variables: Value) -> serde_json::Value {
    let request = || Request::new(query).variables(Variables::from_value(variables.clone()));
    let owned = serde_json::to_value(owned::schema().execute(request()).await).unwrap();
    for _ in 0..2 {
        let response = borrowed::schema().execute(request()).await;
        assert_eq!(serde_json::to_value(response).unwrap(), owned, "{query}");
        let response = either::schema().execute(request()).await;
        assert_eq!(serde_json::to_value(response).unwrap(), owned, "{query}");
    }
    owned
}

#[tokio::test]
async fn the_schema_can_be_asked_for() {
    let query = "{ __type(name: \"Query\") { fields { name args { name description defaultValue type { kind name ofType { name } } } } } }";
    let answer = ask(query, value!({})).await;
    assert!(answer.get("errors").is_none(), "{answer}");
}

#[tokio::test]
async fn text_from_everywhere() {
    let none = || value!({});
    for (query, variables, expected) in [
        (
            r#"{ plain(text: "a\n\u00e4") }"#,
            none(),
            value!({ "plain": "a\n\u{e4}" }),
        ),
        (
            r#"{ plain(text: """ block """) }"#,
            none(),
            value!({ "plain": " block " }),
        ),
        (
            "query($a: String!, $b: String! = \"!\") { waits(first: $a, second: $b) }",
            value!({ "a": "var" }),
            value!({ "waits": "var!" }),
        ),
        (
            "query($a: String) { a: optional(text: $a) b: optional c: optional(text: null) d: optional(text: \"d\") }",
            none(),
            value!({ "a": null, "b": null, "c": null, "d": "d" }),
        ),
        (
            "query($a: String) { optional(text: $a) }",
            value!({ "a": null }),
            value!({ "optional": null }),
        ),
        (
            "{ defaults }",
            none(),
            value!({ "defaults": ["a \"text\"", "plain", "", FALLBACK, "None"] }),
        ),
        (
            "query($a: String) { defaults(plain: \"b\", with: \"c\", nothing: $a) }",
            value!({ "a": "n" }),
            value!({ "defaults": ["a \"text\"", "b", "", "c", "Some(\"n\")"] }),
        ),
        (
            "{ trimmed(text: \"  a  \") }",
            none(),
            value!({ "trimmed": "a" }),
        ),
        (
            "{ guarded(name: \"me\") }",
            none(),
            value!({ "guarded": "me" }),
        ),
        ("{ costs }", none(), value!({ "costs": 4 })),
        (
            "{ node { joined(text: \"a\") ... on Part { together(text: \"b\") } } }",
            none(),
            value!({ "node": { "joined": "1a", "together": "1b" } }),
        ),
    ] {
        let answer = ask(query, variables).await;
        let expected = serde_json::json!({ "data": expected });
        assert_eq!(answer, expected, "{query}");
    }
}

#[tokio::test]
async fn errors_are_those_of_a_string() {
    let long = format!("{{ costs(name: \"{}\") }}", "a".repeat(101));
    for (query, variables, message) in [
        ("{ plain(text: 1) }", value!({}), "String"),
        ("{ plain }", value!({}), "text"),
        (
            "query($a: String!) { plain(text: $a) }",
            value!({ "a": 1 }),
            "String",
        ),
        ("query($a: String!) { plain(text: $a) }", value!({}), "a"),
        ("{ checked(it: \"a\") }", value!({}), "2"),
        ("{ checked(it: \"abcdefg\") }", value!({}), "6"),
        ("{ checked(it: \"ab1\") }", value!({}), "no digits"),
        ("{ checked(it: \"ab\", other: \"long\") }", value!({}), "3"),
        (
            "{ checked(it: \"ab\", password: \"hunter2\") }",
            value!({}),
            "the string length is <secret>, must be less than or equal to 3",
        ),
        ("{ trimmed(text: \"  abcd  \") }", value!({}), "3"),
        ("{ guarded(name: \"root\") }", value!({}), "not allowed"),
        (&long, value!({}), "complex"),
    ] {
        let answer = ask(query, variables).await;
        let text = answer["errors"][0]["message"].as_str().unwrap();
        assert!(text.contains(message), "{query}: {text}");
        assert!(!answer.to_string().contains("hunter2"));
        if text.contains("<secret>") {
            let extensions = answer["errors"][0]["extensions"].as_object().unwrap();
            assert!(extensions.contains_key("limit") && !extensions.contains_key("actual"));
        }
    }
}

/// Without validation the resolver is the first to look at a value.
#[tokio::test]
async fn errors_without_validation() {
    #[derive(Default)]
    struct Query;

    #[Object]
    impl Query {
        async fn owned(&self, text: String) -> usize {
            text.len()
        }

        async fn borrowed(&self, text: &str) -> usize {
            text.len()
        }
    }

    let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
        .validation_mode(ValidationMode::Fast)
        .finish()
        .unwrap();
    for argument in ["1", "null", "[\"a\"]", "$none", "$number", "$left"] {
        let ask = |field: &str| {
            let query = format!(
                "query($number: Int = 1, $left: String) {{ it: {field}(text: {argument}) }}"
            );
            schema.execute(query)
        };
        let owned = ask("owned").await;
        let borrowed = ask("borrowed").await;
        assert_eq!(owned.errors.len(), 1, "{argument}");
        assert_eq!(owned.errors[0].message, borrowed.errors[0].message);
        assert_eq!(owned.errors[0].path(), borrowed.errors[0].path());
        assert_eq!(
            owned.errors[0].extensions(),
            borrowed.errors[0].extensions()
        );
    }
}

#[tokio::test]
async fn text_for_a_stream() {
    let schema = borrowed::schema();
    let request = Request::new("subscription($of: String!) { letters(of: $of) }")
        .variables(Variables::from_value(value!({ "of": "ab" })));
    let all: Vec<_> = schema
        .execute_stream(request)
        .map(|it| it.into_result().unwrap().data)
        .collect()
        .await;
    assert_eq!(
        all,
        [value!({ "letters": "a" }), value!({ "letters": "b" })]
    );

    let request = "subscription { letters(of: \"\") }";
    let expected: Vec<_> = owned::schema().execute_stream(request).collect().await;
    let all: Vec<_> = schema.execute_stream(request).collect().await;
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].errors, expected[0].errors);
}

#[tokio::test]
async fn what_is_borrowed_can_be_returned() {
    struct Query;

    #[Object]
    impl Query {
        async fn same<'a>(&self, text: &'a str) -> &'a str {
            text
        }

        async fn later<'a>(&self, text: Option<Cow<'a, str>>) -> Option<Cow<'a, str>> {
            futures_util::future::ready(text).await
        }

        #[graphql(derived(name = "length", into = "Length"))]
        async fn text(&self, text: &str) -> String {
            text.to_owned()
        }
    }

    #[derive(SimpleObject)]
    struct Length {
        length: usize,
    }

    impl From<String> for Length {
        fn from(text: String) -> Self {
            Self { length: text.len() }
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let query = "{ same(text: \"a\") later(text: \"b\") length(text: \"abc\") { length } }";
    let expected = value!({ "same": "a", "later": "b", "length": { "length": 3 } });
    assert_eq!(
        schema.execute(query).await.into_result().unwrap().data,
        expected
    );
}

/// Text that a stream, an object or a batch keeps while it waits is that of its own
/// request, also when the document is one from the cache.
#[tokio::test]
async fn borrowed_text_stays_where_it_is() {
    struct Query;

    #[derive(SimpleObject)]
    #[graphql(complex)]
    struct Part {
        id: i32,
    }

    /// Is resolved after the resolver that borrowed the text.
    struct Holder<'a>(&'a str);

    #[Object]
    impl Holder<'_> {
        async fn text(&self) -> String {
            tokio::task::yield_now().await;
            self.0.to_owned()
        }

        async fn inner(&self) -> Holder<'_> {
            tokio::task::yield_now().await;
            Holder(self.0)
        }
    }

    #[ComplexObject]
    impl Part {
        #[graphql(batch)]
        async fn together(parts: &[&Self], text: &str) -> Vec<String> {
            tokio::task::yield_now().await;
            vec![text.to_owned(); parts.len()]
        }
    }

    #[Object]
    impl Query {
        async fn holder<'a>(
            &self,
            #[graphql(validator(min_length = 1))] text: &'a str,
        ) -> Holder<'a> {
            tokio::task::yield_now().await;
            Holder(text)
        }

        async fn holders<'a>(&self, text: Cow<'a, str>) -> Vec<Holder<'a>> {
            let Cow::Borrowed(text) = text else {
                panic!("a copy");
            };
            text.split(' ').map(Holder).collect()
        }

        async fn parts(&self) -> Vec<Part> {
            vec![Part { id: 1 }, Part { id: 2 }]
        }
    }

    struct Subscription;

    #[Subscription]
    impl Subscription {
        async fn numbered(
            &self,
            text: &str,
            of: Option<Cow<'_, str>>,
        ) -> impl Stream<Item = String> {
            stream::iter(0..3).then(move |number| {
                let of = of.clone();
                async move {
                    tokio::task::yield_now().await;
                    format!("{text}{number}{of:?}")
                }
            })
        }

        async fn held<'a>(&self, text: &'a str) -> impl Stream<Item = Holder<'a>> {
            stream::iter([Holder(text), Holder(&text[1..])])
        }
    }

    let schema = Schema::new(Query, EmptyMutation, Subscription).unwrap();
    let query = "query($a: String!, $b: String = \"x y\") {
        holder(text: $a) { inner { text } }
        holders(text: $b) { text inner { text } }
        parts { a: together(text: $a) b: together(text: $b) c: together(text: \"c\") }
    }";
    let runs = (0..20).map(|n| {
        let (schema, a) = (schema.clone(), format!("text {n}"));
        async move {
            let variables = value!({ "a": a.clone() });
            let request = Request::new(query).variables(Variables::from_value(variables));
            let response = schema.execute(request).await.into_result().unwrap();
            let part = value!({ "a": a.clone(), "b": "x y", "c": "c" });
            assert_eq!(
                response.data,
                value!({
                    "holder": { "inner": { "text": a } },
                    "holders": [
                        { "text": "x", "inner": { "text": "x" } },
                        { "text": "y", "inner": { "text": "y" } },
                    ],
                    "parts": [part.clone(), part],
                })
            );
        }
    });
    #[allow(clippy::disallowed_methods)] // These are requests.
    futures_util::future::join_all(runs).await;

    let streams: Vec<_> = (0..3)
        .map(|n| {
            let query = "subscription($a: String!) { numbered(text: $a, of: \"of\") }";
            let variables = Variables::from_value(value!({ "a": format!("{n}-") }));
            schema.execute_stream(Request::new(query).variables(variables))
        })
        .collect();
    let held = schema.execute_stream("subscription { held(text: \"ab\") { inner { text } } }");
    drop(schema);
    for (n, stream) in streams.into_iter().enumerate() {
        let all: Vec<_> = stream
            .map(|it| it.into_result().unwrap().data)
            .collect()
            .await;
        let expected = (0..3).map(|at| value!({ "numbered": format!("{n}-{at}Some(\"of\")") }));
        assert_eq!(all, expected.collect::<Vec<_>>());
    }
    let all: Vec<_> = held
        .map(|it| it.into_result().unwrap().data)
        .collect()
        .await;
    let expected = ["ab", "b"].map(|text| value!({ "held": { "inner": { "text": text } } }));
    assert_eq!(all, expected);
}

/// Every check says the same of borrowed text.
#[tokio::test]
async fn all_validators_see_the_same_text() {
    macro_rules! query {
        ($name:ident, $text:ty) => {
            struct $name;

            #[Object(name = "Query")]
            impl $name {
                async fn it(
                    &self,
                    #[graphql(validator(min_length = 3, max_length = 6))] bytes: Option<$text>,
                    #[graphql(validator(chars_min_length = 3, chars_max_length = 6))] chars: Option<
                        $text,
                    >,
                    #[graphql(validator(custom = "no_digits"))] custom: Option<$text>,
                    #[graphql(secret, validator(min_length = 3, max_length = 6))]
                    secret_bytes: Option<$text>,
                    #[graphql(secret, validator(chars_min_length = 3, chars_max_length = 6))]
                    secret_chars: Option<$text>,
                    #[graphql(secret, validator(custom = "no_digits"))] secret_custom: Option<
                        $text,
                    >,
                ) -> bool {
                    let all = [
                        bytes,
                        chars,
                        custom,
                        secret_bytes,
                        secret_chars,
                        secret_custom,
                    ];
                    all.iter().any(Option::is_some)
                }
            }
        };
    }
    query!(Owned, String);
    query!(Borrowed, &str);
    query!(Either, Cow<'_, str>);

    #[cfg(feature = "regex")]
    struct Patterns;

    #[cfg(feature = "regex")]
    #[Object]
    impl Patterns {
        async fn owned(&self, #[graphql(validator(regex = "^[a-z]+$"))] text: String) -> usize {
            text.len()
        }

        async fn borrowed(&self, #[graphql(validator(regex = "^[a-z]+$"))] text: &str) -> usize {
            text.len()
        }
    }

    let names = [
        "bytes",
        "chars",
        "custom",
        "secretBytes",
        "secretChars",
        "secretCustom",
    ];
    let (mut failed, mut passed) = (0, 0);
    for mode in [ValidationMode::Strict, ValidationMode::Fast] {
        for name in names {
            for text in [
                "\"\"",
                "\"é\"",
                "\"éé\"",
                "\"abc\"",
                "\"éééé\"",
                "\"abcdefg\"",
                "\"abc1\"",
                "null",
                "7",
                "A",
            ] {
                let query = format!("{{ it({name}: {text}) }}");
                macro_rules! ask {
                    ($query:ident) => {{
                        let schema = Schema::build($query, EmptyMutation, EmptySubscription)
                            .validation_mode(mode)
                            .finish()
                            .unwrap();
                        let response = schema.execute(&query).await;
                        serde_json::to_value(&response).unwrap()
                    }};
                }
                let owned = ask!(Owned);
                assert_eq!(ask!(Borrowed), owned, "{query}");
                assert_eq!(ask!(Either), owned, "{query}");
                match owned.get("errors") {
                    Some(_) => failed += 1,
                    None => passed += 1,
                }
            }
        }
    }
    assert_eq!((failed, passed), (60, 60));

    #[cfg(feature = "regex")]
    {
        let schema = Schema::new(Patterns, EmptyMutation, EmptySubscription).unwrap();
        for text in ["", "abc", "Abc"] {
            let [owned, borrowed] = ["   owned", "borrowed"]
                .map(|field| schema.execute(format!("{{ it: {field}(text: \"{text}\") }}")));
            let (owned, borrowed) = (owned.await, borrowed.await);
            let as_json = |response: &Response| serde_json::to_string(response).unwrap();
            let owned = as_json(&owned);
            assert_eq!(as_json(&borrowed), owned);
            assert_eq!(owned.contains("errors"), text != "abc");
        }
    }
}

/// All errors say that there are too many values, and there are so many of them.
#[track_caller]
fn assert_refused(response: &Response, times: usize) {
    assert_eq!(
        response.errors.len(),
        times,
        "{:?}",
        response.errors.first()
    );
    let code = Some(ErrorCode::TooManyInputValues);
    assert!(response.errors.iter().all(|err| err.code == code));
}

/// The request may read its own query and variables once, in addition to the limit.
#[tokio::test]
async fn text_that_is_lent_counts_as_a_copy_does() {
    struct Item;

    #[Object]
    impl Item {
        async fn owned(&self, text: String) -> Option<usize> {
            tokio::task::yield_now().await;
            Some(text.len())
        }

        async fn lent(&self, text: &str) -> Option<usize> {
            tokio::task::yield_now().await;
            Some(text.len())
        }

        async fn lent_or(&self, #[graphql(default = "a")] text: &str) -> Option<usize> {
            tokio::task::yield_now().await;
            Some(text.len())
        }

        async fn maybe(&self, text: Option<&str>) -> Option<usize> {
            tokio::task::yield_now().await;
            text.map(str::len)
        }

        async fn cow(&self, text: Cow<'_, str>) -> Option<usize> {
            tokio::task::yield_now().await;
            Some(text.len())
        }
    }

    struct Query;

    #[Object]
    impl Query {
        async fn items(&self) -> Vec<Item> {
            (0..100).map(|_| Item).collect()
        }
    }

    let run = async |limit: usize, query: &str, variables: Value| {
        let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
            .limit_input_values(limit)
            .finish()
            .unwrap();
        let request = Request::new(query).variables(Variables::from_value(variables));
        schema.execute(request).await
    };

    // Each time 1 and one for each 64 bytes.
    for (text, weight) in [("a".repeat(959), 15), ("a".repeat(6400), 101)] {
        for field in ["owned", "lent", "lentOr", "maybe", "cow"] {
            let query = format!("query($t: String!) {{ items {{ {field}(text: $t) }} }}");
            let variables = value!({ "t": (text.clone()) });
            let spare = 99 * weight - items(&query);
            let response = run(spare, &query, variables.clone()).await;
            assert_eq!(response.errors, [], "{field}");
            let response = run(spare - 1, &query, variables).await;
            assert_refused(&response, 1);
            assert_eq!(response.errors[0].locations()[0].line, 1);
        }
    }
    // One that is written in the query is no different.
    for query in [
        "{ items { lent(text: \"\") } }",
        "{ items { maybe(text: null) } }",
    ] {
        let spare = 100 - items(query);
        assert_eq!(run(spare, query, value!({})).await.errors, []);
        assert_refused(&run(spare - 1, query, value!({})).await, 1);
    }
}

/// No validator looks at a text that may not be read.
#[tokio::test]
async fn text_is_counted_before_it_is_checked() {
    static LOOKED: AtomicUsize = AtomicUsize::new(0);

    struct Look;

    impl CustomValidator<String> for Look {
        fn check(&self, _: &String) -> Result<(), InputValueError<String>> {
            LOOKED.fetch_add(1, Ordering::Relaxed);
            Ok(())
        }
    }

    struct Checked;

    #[Object]
    impl Checked {
        async fn lent(&self, #[graphql(validator(custom = "Look"))] text: &str) -> Option<usize> {
            tokio::task::yield_now().await;
            Some(text.len())
        }
    }

    struct Root;

    #[Object]
    impl Root {
        async fn items(&self) -> Vec<Checked> {
            (0..100).map(|_| Checked).collect()
        }
    }

    let schema = Schema::build(Root, EmptyMutation, EmptySubscription)
        .limit_input_values(0)
        .finish()
        .unwrap();
    let request = Request::new("query($t: String!) { items { lent(text: $t) } }")
        .variables(Variables::from_value(value!({ "t": ("a".repeat(6400)) })));
    // The request may read its own text once.
    assert_refused(&schema.execute(request).await, 99);
    assert_eq!(LOOKED.load(Ordering::Relaxed), 1);
}
