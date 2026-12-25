// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! A crate may forbid any lint of rustc. Nothing that the macros write can allow one then, so
//! nothing they write may need that.
#![forbid(
    bare_trait_objects,
    missing_docs,
    non_camel_case_types,
    non_snake_case,
    non_upper_case_globals,
    unreachable_code,
    unsafe_code,
    unused_attributes,
    unused_braces,
    unused_mut,
    unused_parens,
    unused_qualifications,
    unused_variables
)]
// What only resolvers use is not used without them.
#![cfg_attr(feature = "resolvers", forbid(dead_code, unused_imports))]
#![cfg_attr(not(feature = "resolvers"), allow(dead_code, unused_imports))]

use std::{future::ready, sync::Arc};

use futures_util::{Stream, stream};
use graphql_turbo::{
    ComplexObject, Context, CustomDirective, Description, Directive, EmptyMutation, Enum, Guard,
    InputObject, InputValueError, InputValueResult, Interface, MaybeUndefined, MergedObject,
    MergedSubscription, NewType, Object, OneofObject, OutputType, Result, Scalar, ScalarType,
    Schema, SimpleObject, Subscription, TypeDirective, Union, Value,
};

/// Marks something.
#[TypeDirective(
    location = "Object",
    location = "InputObject",
    location = "FieldDefinition",
    location = "InputFieldDefinition",
    location = "Enum",
    location = "EnumValue",
    location = "Interface",
    location = "Scalar"
)]
pub fn a_mark(why: String, count: Option<i32>) {}

struct Louder;

impl CustomDirective for Louder {}

/// Says it louder.
#[Directive(location = "Field")]
pub fn say_louder(
    #[graphql(validator(maximum = 9))] _by: i32,
    _so: Option<bool>,
) -> impl CustomDirective {
    Louder
}

struct Always;

impl Guard for Always {
    async fn check(&self, _ctx: &Context<'_>) -> Result<()> {
        Ok(())
    }
}

/// How it is.
#[derive(Enum, Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Mood {
    /// Good.
    #[default]
    Good,
    /// Bad.
    Bad,
}

/// The same in code.
#[derive(Enum, Clone, Copy, PartialEq, Eq, Debug)]
#[graphql(name = "Marked", directive = a_mark::apply("all".to_string(), None))]
pub enum Marked {
    /// One.
    #[graphql(directive = a_mark::apply("one".to_string(), Some(1)))]
    One,
}

/// Both ways.
#[derive(SimpleObject, InputObject, Clone, Debug)]
#[graphql(input_name = "PointInput", getters)]
pub struct Point {
    /// Across.
    pub x: i32,
    /// Down.
    #[graphql(default = 7, validator(maximum = 100))]
    pub y: i32,
    /// How.
    #[graphql(default)]
    pub mood: Mood,
}

/// In code.
#[derive(InputObject, Debug)]
#[graphql(directive = a_mark::apply("input".to_string(), None))]
pub struct Filter {
    /// What.
    #[graphql(directive = a_mark::apply("text".to_string(), None), validator(min_length = 1))]
    pub text: String,
    /// Where.
    #[graphql(flatten)]
    pub point: Point,
    /// Whether.
    pub really: MaybeUndefined<bool>,
}

/// One of them.
#[derive(OneofObject, Debug)]
pub enum By {
    /// By number.
    #[graphql(validator(maximum = 5))]
    Number(i32),
    /// By name.
    Name(String),
}

/// A list of something.
#[derive(SimpleObject, InputObject, Debug)]
#[graphql(concrete(name = "Numbers", input_name = "NumbersInput", params(i32)))]
pub struct Page<T: OutputType + graphql_turbo::InputType> {
    /// All of it.
    pub items: Vec<T>,
}

/// Has more.
#[derive(SimpleObject, Default)]
#[graphql(complex, getters, directive = a_mark::apply("object".to_string(), Some(2)))]
pub struct Film {
    /// What it is called.
    #[graphql(derived(name = "called", into = "Word", owned), directive = a_mark::apply("field".to_string(), None))]
    pub title: String,
    /// Its number.
    #[graphql(guard = Always)]
    pub id: i32,
    #[graphql(skip)]
    _hidden: i32,
}

#[ComplexObject]
impl Film {
    /// Those like it.
    async fn like_it(
        &self,
        #[graphql(default = 1)] count: i32,
        by: Option<By>,
    ) -> Result<Vec<Self>> {
        ready(()).await;
        match by {
            Some(By::Number(number)) => Ok((0..number + count).map(|_| Self::default()).collect()),
            _ => Err("no".into()),
        }
    }

    async fn word(&self, loud_enough: Option<bool>) -> Word {
        Word(format!("{} {loud_enough:?}", self.title))
    }

    /// The length of its name.
    async fn length(&self) -> usize {
        self.title.len()
    }

    #[graphql(flatten)]
    async fn more(&self) -> Result<Point> {
        ready(()).await;
        Ok(Point {
            x: 1,
            y: 2,
            mood: Mood::Good,
        })
    }
}

/// A word.
#[derive(NewType, Description, Clone, Debug)]
#[graphql(name = "Word")]
pub struct Word(pub String);

/// An even number.
#[derive(Debug, Clone, Copy)]
pub struct Even(i32);

#[Scalar(directive = a_mark::apply("scalar".to_string(), None))]
impl ScalarType for Even {
    fn parse(value: Value) -> InputValueResult<Self> {
        match &value {
            Value::Number(number) => number
                .as_i64()
                .and_then(|number| i32::try_from(number).ok())
                .map(Self)
                .ok_or_else(|| "not even a number".into()),
            _ => Err(InputValueError::expected_type(value)),
        }
    }

    fn to_value(&self) -> Value {
        self.0.into()
    }
}

/// What has a number.
#[derive(Interface)]
#[graphql(
    field(name = "id", ty = "&i32", desc = "The number."),
    field(
        name = "word",
        ty = "Word",
        arg(name = "loud_enough", ty = "Option<bool>")
    )
)]
pub enum Node {
    /// A film.
    Film(Film),
    /// Another.
    Other(Other),
}

/// Another.
#[derive(Clone, Copy)]
pub struct Other(i32);

#[Object(cache_control(max_age = 5), directive = a_mark::apply("impl".to_string(), None))]
impl Other {
    async fn id(&self) -> &i32 {
        &self.0
    }

    async fn word(&self, loud_enough: Option<bool>) -> Word {
        Word(format!("{} {loud_enough:?}", self.0))
    }
}

/// Any of them.
#[derive(Union)]
pub enum Any {
    /// A film.
    Film(Film),
    /// Another.
    Other(Other),
    /// A few.
    #[graphql(flatten)]
    Few(Few),
}

/// A few of them.
#[derive(Union)]
pub enum Few {
    /// A word.
    Third(Second),
}

/// A part of the query.
#[derive(Default)]
pub struct First;

#[Object]
impl First {
    async fn point(
        &self,
        mut point: Point,
        #[graphql(process_with = "str::make_ascii_uppercase")] name: String,
    ) -> Point {
        point.x += name.len() as i32;
        point
    }

    async fn filtered(
        &self,
        ctx: &Context<'_>,
        filter: Filter,
        page: Page<i32>,
    ) -> Result<Option<Any>> {
        ready(()).await;
        let _ = (ctx.data_opt::<i32>(), filter, page);
        Ok(None)
    }

    async fn node(&self, #[graphql(validator(custom = "at_all"))] even: Even) -> Node {
        ready(()).await;
        Node::Other(Other(even.0))
    }

    #[graphql(guard = Always, complexity = "count as usize * child_complexity")]
    async fn many(&self, count: u8) -> Page<i32> {
        Page {
            items: (0..i32::from(count)).collect(),
        }
    }

    #[graphql(entity)]
    async fn film_by_id(&self, id: i32) -> Film {
        ready(()).await;
        Film {
            id,
            ..Film::default()
        }
    }

    fn sum(&self, values: Vec<i32>) -> i32 {
        values.iter().sum()
    }
}

fn at_all(_: &Even) -> Result<(), InputValueError<Even>> {
    Ok(())
}

/// Another part of it.
#[derive(SimpleObject, Default)]
pub struct Second {
    marked: Option<Marked>,
    shared: Arc<Film>,
}

/// All of the query.
#[derive(MergedObject, Default)]
pub struct Query(First, Second);

/// The time.
#[derive(Default)]
pub struct Ticks;

#[Subscription]
impl Ticks {
    async fn ticks(&self, #[graphql(default = 1)] from: i32) -> impl Stream<Item = i32> {
        ready(()).await;
        stream::iter(from..from + 2)
    }

    async fn tries(&self) -> Result<impl Stream<Item = Result<i32>>> {
        Ok(stream::iter([Ok(1)]))
    }
}

/// All that happens.
#[derive(MergedSubscription, Default)]
pub struct Events(Ticks);

#[cfg(feature = "resolvers")]
#[test]
fn nothing_has_to_be_allowed() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let schema = Schema::build(Query::default(), EmptyMutation, Events::default())
        .directive(say_louder)
        .finish()
        .unwrap();
    let query = "{ point(point: {x: 1, y: 2}, name: \"ab\") { x y mood }
        node(even: 2) { id word(loudEnough: true) } many(count: 2) { items } sum(values: [1, 2])
        shared { likeIt(by: {number: 1}) { length x word called } } }";
    let data = runtime
        .block_on(schema.execute(query))
        .into_result()
        .unwrap()
        .data;
    assert_eq!(
        data.to_string(),
        "{point: {x: 3, y: 2, mood: \"GOOD\"}, node: {id: 2, word: \"2 Some(true)\"}, \
         many: {items: [0, 1]}, sum: 3, \
         shared: {likeIt: [{length: 0, x: 1, word: \" None\", called: \"\"}, {length: 0, x: 1, word: \" None\", called: \"\"}]}}"
    );
}
