// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The fields of a struct are a table that says where they are. A crate that has no
//! `unsafe` code can use the macros that make one, and a type with parameters, which
//! has no table for the schema, answers as one without.

#![forbid(unsafe_code)]
#![cfg(feature = "resolvers")]

use std::{borrow::Cow, marker::PhantomData};

use futures_util::{Stream, StreamExt};
use graphql_turbo::*;

fn at_least_two(value: &i32) -> bool {
    *value >= 2
}

struct AtLeastTwo;

impl CustomValidator<i32> for AtLeastTwo {
    fn check(&self, value: &i32) -> Result<(), InputValueError<i32>> {
        if at_least_two(value) {
            Ok(())
        } else {
            Err("too few".into())
        }
    }
}

struct NotAll;

impl CustomValidator<Plain> for NotAll {
    fn check(&self, value: &Plain) -> Result<(), InputValueError<Plain>> {
        if value.name == "all" {
            Err("not all".into())
        } else {
            Ok(())
        }
    }
}

impl CustomValidator<Generic<i32>> for NotAll {
    fn check(&self, value: &Generic<i32>) -> Result<(), InputValueError<Generic<i32>>> {
        if value.name == "all" {
            Err("not all".into())
        } else {
            Ok(())
        }
    }
}

fn trim(value: &mut String) {
    *value = value.trim().to_owned();
}

/// These have the names of what the macros could call theirs.
fn default() -> i32 {
    4
}

fn check() -> i32 {
    5
}

#[derive(InputObject, SimpleObject, Clone)]
#[graphql(input_name = "PartInput")]
struct Part {
    #[graphql(default_with = "check()")]
    part: i32,
}

macro_rules! inputs {
    ($(#[$attr:meta])* $name:ident $(<$param:ident>)?, $marker:ty) => {
        $(#[$attr])*
        struct $name $(<$param: InputType>)? {
            #[graphql(process_with = "trim", validator(min_length = 2, max_length = 5))]
            name: String,
            #[graphql(default_with = "default()", validator(custom = "AtLeastTwo"))]
            count: i32,
            #[graphql(secret, validator(max_length = 3))]
            token: Option<String>,
            next: Option<Box<$name $(<$param>)?>>,
            #[graphql(flatten)]
            part: Part,
            #[graphql(skip)]
            marker: $marker,
        }

        impl $(<$param: InputType>)? $name $(<$param>)? {
            fn say(&self) -> String {
                let Self { name, count, token, next, part, marker: _ } = self;
                let next = next.as_ref().map(|next| next.say());
                format!("{name} {count} {token:?} {} {next:?}", part.part)
            }
        }
    };
}

inputs!(
    #[derive(InputObject)]
    #[graphql(validator = "NotAll")]
    Plain,
    PhantomData<i32>
);
inputs!(
    #[derive(InputObject)]
    #[graphql(validator = "NotAll", concrete(name = "OfInt", params(i32)))]
    Generic<T>,
    PhantomData<T>
);

struct Inputs;

#[Object]
impl Inputs {
    async fn plain(&self, input: Plain) -> String {
        input.say()
    }

    async fn generic(&self, input: Generic<i32>) -> String {
        input.say()
    }
}

/// The answer and the errors of a field.
async fn ask(field: &str, input: &str) -> String {
    let schema = Schema::new(Inputs, EmptyMutation, EmptySubscription).unwrap();
    let res = schema
        .execute(format!("{{ answer: {field}(input: {input}) }}"))
        .await;
    match res.errors.first() {
        Some(error) => error.message.replace("OfInt", "Plain"),
        None => res.data.to_string(),
    }
}

#[tokio::test]
async fn input_objects() {
    for (input, answer) in [
        (r#"{ name: " abc " }"#, r#"{answer: "abc 4 None 5 None"}"#),
        (
            r#"{ name: "ab", count: 2, token: "xyz", part: 1, next: { name: "cd", part: 3 } }"#,
            r#"{answer: "ab 2 Some(\"xyz\") 1 Some(\"cd 4 None 3 None\")"}"#,
        ),
        // The first field with an error counts, in the order of the struct.
        (r#"{ name: " a ", count: 1 }"#, "the string length is 1"),
        (r#"{ name: "ab", count: 1, token: "long" }"#, "too few"),
        (r#"{ name: "all" }"#, "not all"),
        (r#"{ name: "ab", next: { name: "all" } }"#, "not all"),
    ] {
        let plain = ask("plain", input).await;
        assert!(plain.contains(answer), "{input}: {plain}");
        assert_eq!(ask("generic", input).await, plain, "{input}");
    }
    // The value of a secret is not in the error.
    let error = ask("plain", r#"{ name: "ab", token: "hidden" }"#).await;
    assert!(
        !error.contains("hidden") && error.contains("Plain"),
        "{error}"
    );
}

#[test]
fn input_objects_as_values() {
    let input = value!({ "name": "ab", "part": 1, "next": { "name": "cd" } });
    let read = <Plain as InputType>::parse(Some(input)).ok().unwrap();
    let written = read.to_value().unwrap().to_string();
    assert_eq!(
        written,
        "{name: \"ab\", count: 4, token: null, next: {name: \"cd\", count: 4, token: null, \
         next: null, part: 5}, part: 1}"
    );
    let again = <Plain as InputType>::parse(Some(read.to_value().unwrap()));
    assert_eq!(again.ok().unwrap().say(), read.say());
}

struct Never;

impl Guard for Never {
    async fn check(&self, _: &Context<'_>) -> Result<()> {
        Err("never".into())
    }
}

/// Holds fields only.
#[derive(SimpleObject, Clone)]
struct Held {
    id: i32,
    #[graphql(name = "label")]
    name: String,
    children: Vec<Held>,
    next: Option<Box<Held>>,
}

/// The same with a field that asks a guard.
#[derive(SimpleObject, Clone)]
struct Guarded {
    id: i32,
    #[graphql(guard = "Never")]
    name: Option<String>,
}

#[derive(SimpleObject, Clone)]
#[graphql(name_type)]
struct Named {
    id: i32,
}

impl TypeName for Named {
    fn type_name() -> Cow<'static, str> {
        "SaidByTheType".into()
    }
}

#[derive(SimpleObject, Clone)]
struct Borrowed<'a> {
    text: &'a str,
}

#[derive(SimpleObject, Clone)]
#[graphql(concrete(name = "PairOfInt", params(i32)))]
#[graphql(concrete(name = "PairOfText", params(String)))]
struct Pair<T: OutputType> {
    one: T,
    #[graphql(flatten)]
    held: Part,
    two: T,
}

#[derive(Union)]
enum Any {
    Held(Held),
    Guarded(Guarded),
    Named(Named),
    Pair(Pair<i32>),
}

fn held(id: i32) -> Held {
    let next = (id > 0).then(|| Box::new(held(id - 1)));
    Held {
        id,
        name: format!("name {id}"),
        children: next.iter().map(|it| (**it).clone()).collect(),
        next,
    }
}

struct Objects;

#[Object]
impl Objects {
    async fn held(&self) -> Held {
        held(2)
    }

    async fn borrowed<'a>(&self, ctx: &Context<'a>) -> Borrowed<'a> {
        Borrowed {
            text: ctx.data_unchecked::<String>(),
        }
    }

    async fn text(&self) -> Pair<String> {
        Pair {
            one: "1".to_owned(),
            held: Part { part: 0 },
            two: "2".to_owned(),
        }
    }

    async fn any(&self) -> Vec<Any> {
        vec![
            Any::Held(held(0)),
            Any::Guarded(Guarded {
                id: 1,
                name: Some("not shown".to_owned()),
            }),
            Any::Named(Named { id: 2 }),
            Any::Pair(Pair {
                one: 3,
                held: Part { part: 4 },
                two: 5,
            }),
        ]
    }
}

#[tokio::test]
async fn objects() {
    let schema = Schema::build(Objects, EmptyMutation, EmptySubscription)
        .data("kept elsewhere".to_owned())
        .finish()
        .unwrap();
    let query = "{
        held { __typename id label children { id } next { next { label next { id } } } }
        borrowed { text }
        text { __typename one part two }
        any {
            __typename
            ... on Held { id label }
            ... on Guarded { id name }
            ... on SaidByTheType { id }
            ... on PairOfInt { one part two }
        }
    }";
    let res = schema.execute(query).await;
    assert_eq!(
        res.data,
        value!({
            "held": {
                "__typename": "Held",
                "id": 2,
                "label": "name 2",
                "children": [{ "id": 1 }],
                "next": { "next": { "label": "name 0", "next": null } },
            },
            "borrowed": { "text": "kept elsewhere" },
            "text": { "__typename": "PairOfText", "one": "1", "part": 0, "two": "2" },
            "any": [
                { "__typename": "Held", "id": 0, "label": "name 0" },
                { "__typename": "Guarded", "id": 1, "name": null },
                { "__typename": "SaidByTheType", "id": 2 },
                { "__typename": "PairOfInt", "one": 3, "part": 4, "two": 5 },
            ],
        })
    );
    let errors: Vec<_> = res.errors.iter().map(|it| &*it.message).collect();
    assert_eq!(errors, ["never"]);
}

/// The root may hold its fields as well.
#[tokio::test]
async fn a_root_that_holds_its_fields() {
    let schema = Schema::new(held(1), EmptyMutation, EmptySubscription).unwrap();
    let res = schema.execute("{ id next { id } __typename }").await;
    assert_eq!(
        res.into_result().unwrap().data,
        value!({ "id": 1, "next": { "id": 0 }, "__typename": "Held" })
    );
}

/// Red and green.
#[derive(Enum, Copy, Clone, Eq, PartialEq)]
enum Described {
    /// Like fire.
    Red,
    Green,
}

#[derive(Enum, Copy, Clone, Eq, PartialEq)]
enum Partly {
    #[graphql(deprecation = "old")]
    Red,
    Green,
}

#[derive(Default)]
struct First;

/// Not in the schema.
#[Object(cache_control(max_age = 5))]
impl First {
    async fn first(&self) -> Described {
        Described::Red
    }
}

#[derive(Default)]
struct Second;

#[Object]
impl Second {
    #[graphql(cache_control(max_age = 9))]
    async fn second(&self) -> Partly {
        Partly::Green
    }
}

/// Both.
#[derive(MergedObject, Default)]
struct Both(First, Second);

/// Both, of a type that is known later.
#[derive(MergedObject, Default)]
struct With<T: ObjectType>(First, T);

#[derive(Default)]
struct Ticks;

#[Subscription]
impl Ticks {
    /// Counts.
    async fn ticks(
        &self,
        #[graphql(default = 2, desc = "How many.")] count: i32,
    ) -> impl Stream<Item = i32> + '_ {
        futures_util::stream::iter(0..count)
    }

    #[graphql(deprecation = "use ticks", name = "old")]
    async fn before(&self) -> Result<futures_util::stream::Empty<Option<Vec<Described>>>> {
        Ok(futures_util::stream::empty())
    }
}

#[derive(Default)]
struct More;

#[Subscription]
impl More {
    async fn more(&self) -> impl Stream<Item = bool> {
        futures_util::stream::iter([true])
    }
}

/// All events.
#[derive(MergedSubscription, Default)]
struct Events(Ticks, More);

#[tokio::test]
async fn merged_types() {
    let schema = Schema::new(Both::default(), EmptyMutation, Events::default()).unwrap();
    let sdl = schema.sdl();
    for part in [
        "\"\"\"\nBoth.\n\"\"\"\ntype Both {\n\tfirst: Described!\n\tsecond: Partly!\n}",
        "\"\"\"\nRed and green.\n\"\"\"\nenum Described {\n\t\"\"\"\n\tLike fire.\n\t\"\"\"\n\tRED\n\tGREEN\n}",
        "enum Partly {\n\tRED @deprecated(reason: \"old\")\n\tGREEN\n}",
        "\"\"\"\nAll events.\n\"\"\"\ntype Events {\n\t\"\"\"\n\tCounts.\n\t\"\"\"\n\tticks(\n\t\t\"\"\"\n\t\tHow many.\n\t\t\"\"\"\n\t\tcount: Int! = 2\n\t): Int!\n\told: [Described!] @deprecated(reason: \"use ticks\")\n\tmore: Boolean!\n}",
    ] {
        assert!(sdl.contains(part), "{part}\nis not in\n{sdl}");
    }

    let generic = Schema::new(With::<Second>::default(), EmptyMutation, EmptySubscription).unwrap();
    for query in ["{ first }", "{ second }", "{ first second }"] {
        let one = schema.execute(query).await;
        let other = generic.execute(query).await;
        assert!(one.is_ok(), "{:?}", one.errors);
        assert_eq!(one.data, other.data);
        assert_eq!(one.cache_control, other.cache_control, "{query}");
    }

    let ticks: Vec<_> = schema
        .execute_stream("subscription { ticks }")
        .map(|res| res.into_result().unwrap().data.to_string())
        .collect()
        .await;
    assert_eq!(ticks, ["{ticks: 0}", "{ticks: 1}"]);
    let more: Vec<_> = schema
        .execute_stream("subscription { more }")
        .map(|res| res.into_result().unwrap().data.to_string())
        .collect()
        .await;
    assert_eq!(more, ["{more: true}"]);
}
