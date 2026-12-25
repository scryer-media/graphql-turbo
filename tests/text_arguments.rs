#![cfg(feature = "resolvers")]
//! Text arguments that a resolver borrows, which are to a client what those of
//! a resolver that takes a `String` are.

use std::borrow::Cow;

use futures_util::{Stream, StreamExt, stream};
use graphql_turbo::*;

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
