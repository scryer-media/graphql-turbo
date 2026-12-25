// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::borrow::Cow;

use futures_core::Stream;
use gql::{
    BoxFuture, ComplexObject, Context, CustomDirective, Description, Directive, EmptyMutation,
    Enum, Error, Guard, ID, InputObject, InputValueError, InputValueResult, Interface,
    MergedObject, MergedSubscription, NewType, Object, ObjectType, OneofObject, OutputType,
    ResolveFut, Result, Scalar, ScalarType, Schema, ServerResult, SimpleObject, Subscription,
    TypeDirective, Union, Value,
};

/// The kind of a thing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Enum)]
#[graphql(display, tag = "kinds")]
pub enum Kind {
    /// A large one.
    Large,
    /// A small one.
    #[graphql(name = "TINY", deprecation = "Use `LARGE`")]
    Small,
}

/// What another crate has for a kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OtherKind {
    /// A round one.
    Round,
}

/// The same for clients.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Enum)]
#[graphql(remote = "OtherKind")]
pub enum Shape {
    /// A round one.
    Round,
}

/// A date without a time.
#[derive(Clone, Debug)]
pub struct Day(pub u32);

/// A day as a number.
#[Scalar(name = "DayNumber", specified_by_url = "https://example.com/day")]
impl ScalarType for Day {
    fn parse(value: Value) -> InputValueResult<Self> {
        match &value {
            Value::Number(number) => match number.as_u64().map(u32::try_from) {
                Some(Ok(day)) => Ok(Self(day)),
                _ => Err(InputValueError::custom("It is not a day")),
            },
            _ => Err(InputValueError::expected_type(value)),
        }
    }

    fn to_value(&self) -> Value {
        Value::from(self.0)
    }
}

/// How much a thing weighs.
#[derive(Clone, Debug, NewType)]
#[graphql(name = "Weight", specified_by_url = "https://example.com/weight")]
pub struct Weight(f64);

/// The number of a thing, which is an `Int`.
#[derive(Clone, Copy, Debug, NewType)]
pub struct Number(i32);

/// Allows everything.
#[derive(Clone, Copy, Debug)]
pub struct Allowed;

impl Guard for Allowed {
    async fn check(&self, _ctx: &Context<'_>) -> Result<()> {
        Ok(())
    }
}

/// How large a thing is.
#[derive(Clone, Debug, SimpleObject, InputObject)]
#[graphql(input_name = "SizeInput")]
pub struct Size {
    /// From left to right.
    #[graphql(default = 1, validator(minimum = 1, maximum = 100, multiple_of = 1))]
    pub width: i32,
    /// From top to bottom.
    #[graphql(default_with = "2 + 3")]
    pub height: i32,
}

/// Where a list goes on.
#[derive(Clone, Debug, InputObject)]
pub struct Page {
    /// How many there are.
    pub first: Option<i32>,
    /// The one before.
    #[graphql(secret)]
    pub after: Option<String>,
}

/// What to look for.
#[derive(Clone, Debug, InputObject)]
#[graphql(validator = "check_filter")]
pub struct Filter {
    /// The name.
    #[graphql(validator(
        min_length = 1,
        chars_max_length = 20,
        regex = "^[a-z]+$",
        custom = "check_name"
    ))]
    pub name: Option<String>,
    /// The kinds.
    #[graphql(default, validator(max_items = 3))]
    pub kinds: Vec<Kind>,
    /// Whether there is one inside, which has a filter of its own.
    pub inside: Option<Box<Filter>>,
    /// The page.
    #[graphql(flatten)]
    pub page: Page,
    /// Nobody can set it.
    #[graphql(skip)]
    pub internal: u8,
}

fn check_filter(filter: &Filter) -> Result<(), String> {
    match (&filter.name, filter.kinds.is_empty()) {
        (None, true) => Err("There is nothing to look for".to_owned()),
        _ => Ok(()),
    }
}

fn check_name(name: &String) -> Result<(), &'static str> {
    if name == "nobody" {
        Err("Nobody has this name")
    } else {
        Ok(())
    }
}

/// How to find a thing.
#[derive(Clone, Debug, OneofObject)]
pub enum By {
    /// By its id.
    Id(ID),
    /// By its name.
    #[graphql(validator(max_length = 10))]
    Name(String),
}

/// Something that is there.
#[derive(Clone, Debug, SimpleObject)]
#[graphql(complex, getters, cache_control(max_age = 60))]
pub struct Thing {
    /// The id.
    #[graphql(owned)]
    pub id: ID,
    /// The name.
    #[graphql(guard = "Allowed", owned, derived(name = "loud_name", into = "Loud"))]
    pub name: String,
    /// The kind.
    #[graphql(owned, deprecation)]
    pub kind: Kind,
    /// The size.
    #[graphql(flatten)]
    pub size: Size,
    /// Nobody can see it.
    #[graphql(skip)]
    pub internal: u8,
}

/// A loud text.
#[derive(Clone, Debug, SimpleObject)]
pub struct Loud {
    /// The text.
    pub text: String,
}

impl From<String> for Loud {
    fn from(text: String) -> Self {
        Self {
            text: text.to_uppercase(),
        }
    }
}

#[ComplexObject]
impl Thing {
    /// The area.
    #[graphql(complexity = "5")]
    async fn area(&self, #[graphql(default = 1)] factor: i32) -> i32 {
        self.size
            .width
            .saturating_mul(self.size.height)
            .saturating_mul(factor)
    }

    /// The names of the neighbours of all things.
    #[graphql(batch)]
    async fn neighbours(things: &[&Self], prefix: &str) -> Vec<String> {
        things
            .iter()
            .map(|thing| format!("{prefix}{}", thing.name))
            .collect()
    }

    /// Something right now.
    fn now(&self) -> bool {
        self.internal == 0
    }
}

/// Something that is not there.
#[derive(Clone, Copy, Debug, Default, Description)]
pub struct Nothing;

#[Object(use_type_description, cache_control(private))]
impl Nothing {
    /// The id.
    async fn id(&self) -> ID {
        ID::from("nothing")
    }

    /// Why.
    async fn reason(&self) -> Option<&'static str> {
        None
    }
}

/// Anything with an id.
#[derive(Clone, Debug, Interface)]
#[graphql(field(name = "id", ty = "ID", desc = "The id."))]
pub enum Node {
    /// One.
    Thing(Thing),
    /// None.
    Nothing(Nothing),
}

/// What a search finds.
#[derive(Clone, Debug, Union)]
pub enum Found {
    /// One.
    Thing(Thing),
    /// Something loud.
    Loud(Loud),
}

/// More of what a search finds.
#[derive(Clone, Debug, Union)]
pub enum FoundMore {
    /// What it finds.
    #[graphql(flatten)]
    Found(Found),
    /// None.
    Nothing(Nothing),
}

/// Many of something.
#[derive(Clone, Debug, SimpleObject)]
#[graphql(
    concrete(name = "ThingList", params(Thing)),
    concrete(name = "LoudList", params(Loud))
)]
pub struct Many<T: OutputType> {
    /// All of them.
    pub items: Vec<T>,
    /// How many there are.
    pub total: usize,
}

/// A value to compare with.
#[derive(Clone, Debug, InputObject)]
#[graphql(concrete(name = "IntIs", params(i32)))]
pub struct Is<T: gql::InputType> {
    /// The value.
    pub is: T,
}

/// Has another one inside.
#[derive(Clone, Copy, Debug)]
pub struct Around<T>(pub T);

/// Has another one inside.
#[Object(concrete(name = "AroundNothing", params(Nothing)))]
impl<T: ObjectType + Send + Sync> Around<T> {
    /// The one inside.
    async fn inside(&self) -> &T {
        &self.0
    }

    /// The size of the one inside.
    #[graphql(derived(name = "bits", into = "Loud"))]
    async fn size(&self) -> String {
        size_of::<T>().to_string()
    }
}

/// Says a text twice.
struct Twice {
    times: i32,
}

impl CustomDirective for Twice {
    fn resolve_field<'a>(
        &'a self,
        _ctx: &'a Context<'_>,
        resolve: ResolveFut<'a>,
    ) -> BoxFuture<'a, ServerResult<Option<Value>>> {
        Box::pin(async move {
            let times = usize::try_from(self.times).unwrap_or(1);
            Ok(resolve.await?.map(|value| match value {
                Value::String(text) => Value::from(text.repeat(times)),
                value => value,
            }))
        })
    }
}

/// Says a text more than once.
#[Directive(location = "Field")]
pub fn repeated(#[graphql(default = 2)] times: i32) -> impl CustomDirective {
    Twice { times }
}

/// Who looks after it.
#[TypeDirective(location = "FieldDefinition", location = "Object")]
pub fn owner(name: String, since: Option<i32>) {}

/// Part of the queries.
#[derive(Clone, Copy, Debug, Default)]
pub struct Things;

/// Part of the queries.
#[Object(directive = owner::apply("team".to_owned(), None))]
impl Things {
    /// Finds one.
    ///
    /// # Errors
    /// If there is none.
    #[graphql(guard = "Allowed", directive = owner::apply("me".to_owned(), Some(1)))]
    pub async fn thing(&self, ctx: &Context<'_>, by: By) -> Result<Thing> {
        let _ = ctx.field();
        match by {
            By::Id(id) => Ok(Thing {
                id,
                name: "thing".to_owned(),
                kind: Kind::Large,
                size: Size {
                    width: 1,
                    height: 2,
                },
                internal: 0,
            }),
            By::Name(name) => Err(Error::new(name)),
        }
    }

    /// Borrows its arguments.
    #[graphql(complexity = "text.len() + child_complexity")]
    async fn borrowed<'a>(
        &self,
        #[graphql(validator(max_length = 10, regex = "^[a-z]*$"))] text: &'a str,
        #[graphql(name = "other", desc = "Another one.")] more: Option<Cow<'a, str>>,
        #[graphql(default = "ab", secret)] last: &str,
    ) -> Cow<'a, str> {
        if last.is_empty() {
            Cow::Borrowed(text)
        } else {
            more.unwrap_or(Cow::Borrowed(text))
        }
    }

    /// Takes all the rest.
    async fn many(
        &self,
        filter: Option<Filter>,
        is: Is<i32>,
        #[graphql(default)] size: Option<Size>,
        #[graphql(process_with = "str::make_ascii_lowercase")] mut text: String,
        weight: Weight,
        number: Number,
        day: Day,
        shape: Shape,
    ) -> Result<Many<Thing>, Error> {
        text.push('.');
        let _ = (
            filter,
            is,
            size,
            weight,
            number,
            day,
            OtherKind::from(shape),
        );
        Ok(Many {
            items: Vec::new(),
            total: text.len(),
        })
    }

    /// What there is not.
    async fn around(&self) -> Around<Nothing> {
        Around(Nothing)
    }

    /// Any one.
    async fn node(&self) -> Option<Node> {
        Some(Nothing.into())
    }

    /// Those that are found.
    async fn found(&self) -> Vec<FoundMore> {
        vec![Nothing.into()]
    }

    /// Loud ones.
    async fn louds(&self) -> Many<Loud> {
        Many {
            items: vec![Loud {
                text: "a".to_owned(),
            }],
            total: 1,
        }
    }
}

/// The other part of the queries.
#[derive(Clone, Copy, Debug, Default, SimpleObject)]
pub struct Rest {
    /// One plus one.
    pub two: i32,
}

/// The queries.
#[derive(Clone, Copy, Debug, Default, MergedObject)]
pub struct Query(pub Things, pub Rest);

/// Counts.
#[derive(Clone, Copy, Debug, Default)]
pub struct Counts;

/// Counts.
#[Subscription]
impl Counts {
    /// Counts up.
    async fn up(&self, #[graphql(default = 3)] to: i32) -> impl Stream<Item = i32> {
        gql::futures_util::stream::iter(0..to)
    }

    /// Counts down.
    #[graphql(guard = "Allowed")]
    async fn down(&self, from: i32) -> Result<impl Stream<Item = Result<i32>>> {
        Ok(gql::futures_util::stream::iter((0..from).rev().map(Ok)))
    }
}

/// The subscriptions.
#[derive(Clone, Copy, Debug, Default, MergedSubscription)]
pub struct Events(Counts);

/// All of it.
///
/// # Errors
/// If the types do not fit together, which they do.
pub fn schema() -> Result<Schema<Query, EmptyMutation, Events>, gql::SchemaError> {
    Schema::build(Query::default(), EmptyMutation, Events::default())
        .directive(repeated)
        .finish()
}
