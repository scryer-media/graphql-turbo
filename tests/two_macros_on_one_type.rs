// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Two macros on one type, for every two that one type can have: neither may make what
//! the other one makes as well, with the feature `resolvers` and without it.
#![allow(dead_code, unused_imports)]

use futures_util::stream::{self, Stream};
use graphql_turbo::*;

/// Both ways.
#[derive(SimpleObject, InputObject, Clone, Default)]
#[graphql(input_name = "PointInput")]
struct Point {
    x: i32,
    #[graphql(default = 7)]
    y: i32,
}

#[derive(SimpleObject, InputObject, Clone, Default)]
#[graphql(input_name = "PathInput", complex)]
struct Path {
    /// All of them.
    points: Vec<Point>,
    #[graphql(skip_output, validator(max_length = 3))]
    word: String,
    #[graphql(skip_input)]
    length: i32,
    next: Option<Box<Path>>,
}

#[ComplexObject]
impl Path {
    async fn count(&self) -> usize {
        self.points.len()
    }
}

#[derive(SimpleObject, InputObject, Clone, Default)]
#[graphql(
    concrete(name = "Points", input_name = "PointsInput", params(Point)),
    concrete(name = "Numbers", input_name = "NumbersInput", params(i32))
)]
struct Page<T: OutputType + InputType> {
    items: Vec<T>,
}

#[derive(Union, OneofObject, Clone)]
#[graphql(input_name = "ShapeInput")]
enum Shape {
    Point(Point),
    Path(Path),
}

#[derive(Interface, OneofObject, Clone)]
#[graphql(input_name = "NamedInput", field(name = "id", ty = "&i32"))]
enum Named {
    Cat(Cat),
    Dog(Dog),
}

#[derive(SimpleObject, InputObject, Clone, Default)]
#[graphql(input_name = "CatInput", getters)]
struct Cat {
    id: i32,
}

#[derive(SimpleObject, InputObject, Clone, Default)]
#[graphql(input_name = "DogInput", getters)]
struct Dog {
    id: i32,
}

/// Resolvers of its own, and read as it is.
#[derive(InputObject, Description)]
struct Size {
    width: i32,
}

#[Object(name = "SizeOutput", use_type_description)]
impl Size {
    async fn double(&self) -> i32 {
        self.width * 2
    }
}

#[derive(OneofObject, Description)]
enum Either {
    Number(i32),
    Text(String),
}

#[Object(name = "EitherOutput")]
impl Either {
    async fn is_number(&self) -> bool {
        matches!(self, Self::Number(_))
    }
}

/// How it is.
#[derive(Enum, Description, Clone, Copy, PartialEq, Eq)]
enum Mood {
    Good,
    Bad,
}

/// A number that is one.
#[derive(NewType, Description)]
#[graphql(name = "Amount")]
struct Amount(i32);

#[derive(Default)]
struct Query;

#[Object]
impl Query {
    async fn path(&self, path: Path) -> Path {
        path
    }
    async fn page(&self, page: Page<Point>) -> Page<Point> {
        page
    }
    async fn numbers(&self, page: Page<i32>) -> Page<i32> {
        page
    }
    async fn shape(&self, shape: Shape) -> Shape {
        shape
    }
    async fn named(&self, named: Named) -> Named {
        named
    }
    async fn size(&self, size: Size) -> Size {
        size
    }
    async fn either(&self, either: Either) -> Either {
        either
    }
    async fn mood(&self, mood: Mood) -> Mood {
        mood
    }
    async fn amount(&self, amount: Amount) -> Amount {
        amount
    }
}

fn has(sdl: &str, parts: &[&str]) {
    for part in parts {
        assert!(sdl.contains(part), "no {part:?} in\n{sdl}");
    }
}

#[test]
fn an_output_that_is_an_input() {
    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    has(
        &schema.sdl(),
        &[
            "\"\"\"\nBoth ways.\n\"\"\"\ntype Point {\n\tx: Int!\n\ty: Int!\n}",
            "\"\"\"\nBoth ways.\n\"\"\"\ninput PointInput {\n\tx: Int!\n\ty: Int! = 7\n}",
            "type Path {\n\t\"\"\"\n\tAll of them.\n\t\"\"\"\n\tpoints: [Point!]!\n\tlength: Int!\n\tnext: Path\n\tcount: Int!\n}",
            "input PathInput {\n\t\"\"\"\n\tAll of them.\n\t\"\"\"\n\tpoints: [PointInput!]!\n\tword: String!\n\tnext: PathInput\n}",
            "type Points {\n\titems: [Point!]!\n}",
            "input PointsInput {\n\titems: [PointInput!]!\n}",
            "input NumbersInput {\n\titems: [Int!]!\n}",
            "union Shape = Point | Path",
            "input ShapeInput @oneOf {\n\tpoint: PointInput\n\tpath: PathInput\n}",
            "interface Named {\n\tid: Int!\n}",
            "input NamedInput @oneOf {\n\tcat: CatInput\n\tdog: DogInput\n}",
            "type SizeOutput {\n\tdouble: Int!\n}",
            "input Size {\n\twidth: Int!\n}",
            "type EitherOutput {\n\tisNumber: Boolean!\n}",
            "input Either @oneOf {\n\tnumber: Int\n\ttext: String\n}",
            "\"\"\"\nHow it is.\n\"\"\"\nenum Mood {\n\tGOOD\n\tBAD\n}",
            "scalar Amount",
            "amount(amount: Amount!): Amount!",
        ],
    );
    assert_eq!(<Size as Description>::description().trim(), DESCRIPTION);
    assert_eq!(<Mood as Description>::description().trim(), "How it is.");
}

const DESCRIPTION: &str = "Resolvers of its own, and read as it is.";

/// Those whose name is the same both times cannot be in one schema.
macro_rules! name_of {
    ($trait:ident $ty:ty) => {
        <$ty as $trait>::type_name()
    };
}

#[derive(MergedObject, InputObject, Description, Default)]
struct Merged {
    #[graphql(default)]
    point: Point,
    cat: Cat,
}

#[derive(Default)]
struct Ticks;

#[Subscription]
impl Ticks {
    async fn ticks(&self) -> impl Stream<Item = i32> {
        stream::iter([1, 2])
    }
}

/// An object as well.
#[Object(name = "TicksOutput")]
impl Ticks {
    async fn many(&self) -> i32 {
        2
    }
}

#[derive(MergedObject, MergedSubscription, Description, Default)]
struct Both(Ticks);

#[derive(SimpleObject, MergedSubscription, Default)]
struct Held {
    ticks: Ticks,
}

#[derive(InputObject, Default, Clone)]
struct Beats {
    many: i32,
}

#[Subscription(name = "BeatsSubscription")]
impl Beats {
    async fn beats(&self) -> impl Stream<Item = i32> {
        stream::iter([1, 2])
    }
}

#[derive(InputObject, MergedSubscription, Default)]
struct Kept {
    beats: Beats,
}

#[derive(SimpleObject, Description, Default)]
struct Shown {
    it: i32,
}

struct Word(String);

/// A text.
#[Scalar(name = "Word")]
impl ScalarType for Word {
    fn parse(value: Value) -> InputValueResult<Self> {
        match value {
            Value::String(text) => Ok(Self(text)),
            value => Err(InputValueError::expected_type(value)),
        }
    }

    fn to_value(&self) -> Value {
        Value::from(self.0.as_str())
    }
}

#[Subscription(name = "Words")]
impl Word {
    async fn words(&self) -> impl Stream<Item = i32> {
        stream::iter([1])
    }
}

#[derive(Default)]
struct Read;

#[Object]
impl Read {
    async fn merged(&self, _it: Merged) -> i32 {
        1
    }
    async fn kept(&self, _it: Kept) -> i32 {
        1
    }
    async fn word(&self, _it: Word) -> i32 {
        1
    }
}

#[test]
fn two_macros_with_one_name() {
    let schema = Schema::new(Read, EmptyMutation, Both(Ticks)).unwrap();
    has(
        &schema.sdl(),
        &[
            "input Merged {\n\tpoint: PointInput! = {x: 0, y: 0}\n\tcat: CatInput!\n}",
            "input Kept {\n\tbeats: Beats!\n}",
            "type Both {\n\tticks: Int!\n}",
            "scalar Word",
        ],
    );
    let schema = Schema::new(Merged::default(), EmptyMutation, Held::default()).unwrap();
    has(
        &schema.sdl(),
        &[
            "type Merged {\n\tx: Int!\n\ty: Int!\n\tid: Int!\n}",
            "type Held {\n\tticks: Int!\n}",
        ],
    );
    let schema = Schema::new(Both(Ticks), EmptyMutation, Kept::default()).unwrap();
    has(
        &schema.sdl(),
        &[
            "type Both {\n\tmany: Int!\n}",
            "type Kept {\n\tbeats: Int!\n}",
        ],
    );
    let schema = Schema::new(Held::default(), EmptyMutation, Word(String::new())).unwrap();
    has(
        &schema.sdl(),
        &[
            "type Held {\n\tticks: TicksOutput!\n}",
            "type Words {\n\twords: Int!\n}",
        ],
    );

    assert_eq!(name_of!(OutputType Shown), "Shown");
    assert_eq!(name_of!(InputType Beats), "Beats");
    assert_eq!(name_of!(SubscriptionType Beats), "BeatsSubscription");
}

#[cfg(feature = "resolvers")]
#[tokio::test]
async fn both_are_used() {
    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let query = r#"{
        path(path: { points: [{ x: 1 }], word: "ab" }) { points { x y } length count }
        page(page: { items: [{ x: 2, y: 3 }] }) { items { x y } }
        numbers(page: { items: [4] }) { items }
        shape(shape: { point: { x: 5 } }) { ... on Point { x y } }
        named(named: { dog: { id: 6 } }) { __typename id }
        size(size: { width: 7 }) { double }
        either(either: { text: "" }) { isNumber }
        mood(mood: BAD)
        amount(amount: 8)
    }"#;
    let data = schema.execute(query).await.into_result().unwrap().data;
    assert_eq!(
        data.to_string(),
        "{path: {points: [{x: 1, y: 7}], length: 0, count: 1}, \
         page: {items: [{x: 2, y: 3}]}, numbers: {items: [4]}, shape: {x: 5, y: 7}, \
         named: {__typename: \"Dog\", id: 6}, size: {double: 14}, either: {isNumber: false}, \
         mood: \"BAD\", amount: 8}"
    );
}

/// Named by what they are called as an output, whichever name that is.
mod with_a_suffix {
    use super::*;

    #[derive(SimpleObject, InputObject, Clone, Default)]
    #[graphql(input_name_suffix = "Input", getters)]
    struct Line {
        x: i32,
    }

    #[derive(SimpleObject, InputObject, Clone, Default)]
    #[graphql(name = "Renamed", input_name_suffix = "In")]
    struct Other {
        y: i32,
    }

    #[derive(SimpleObject, InputObject, Clone, Default)]
    #[graphql(
        input_name_suffix = "Input",
        concrete(name = "Lines", params(Line)),
        concrete(name = "Ints", input_name_suffix = "Given", params(i32)),
        concrete(name = "Texts", input_name = "Words", params(String))
    )]
    struct Many<T: OutputType + InputType> {
        items: Vec<T>,
    }

    #[derive(Union, OneofObject, Clone)]
    #[graphql(input_name_suffix = "Input")]
    enum Form {
        Line(Line),
        Other(Other),
    }

    #[derive(Interface, OneofObject, Clone)]
    #[graphql(input_name_suffix = "Input", field(name = "x", ty = "&i32"))]
    enum Placed {
        Line(Line),
    }

    #[derive(OneofObject, Clone)]
    #[graphql(concrete(name = "ByInt", input_name_suffix = "In", params(i32)))]
    enum By<T: InputType> {
        It(T),
    }

    struct Query;

    #[Object]
    impl Query {
        async fn lines(&self, it: Many<Line>) -> Many<Line> {
            it
        }
        async fn ints(&self, it: Many<i32>) -> Many<i32> {
            it
        }
        async fn texts(&self, it: Many<String>) -> Many<String> {
            it
        }
        async fn form(&self, it: Form) -> Form {
            it
        }
        async fn placed(&self, it: Placed) -> Placed {
            it
        }
        async fn by(&self, _it: By<i32>) -> i32 {
            1
        }
    }

    #[test]
    fn the_name_of_the_input_is_that_of_the_output_and_more() {
        let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
        has(
            &schema.sdl(),
            &[
                "type Line implements Placed {\n",
                "input LineInput {\n\tx: Int!\n}",
                "type Renamed {\n",
                "input RenamedIn {\n\ty: Int!\n}",
                "type Lines {\n",
                "input LinesInput {\n\titems: [LineInput!]!\n}",
                "input IntsGiven {\n\titems: [Int!]!\n}",
                "input Words {\n\titems: [String!]!\n}",
                "union Form = Line | Renamed",
                "input FormInput @oneOf {\n\tline: LineInput\n\tother: RenamedIn\n}",
                "interface Placed {\n",
                "input PlacedInput @oneOf {\n\tline: LineInput\n}",
                "input ByIntIn @oneOf {\n\tit: Int\n}",
            ],
        );
    }
}
