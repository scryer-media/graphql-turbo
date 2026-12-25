// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! A schema with each shape of an input, and resolvers that return, fail and wait.

use std::{
    future::{Future, poll_fn},
    pin::pin,
    sync::LazyLock,
    task::{Context, Poll, Waker},
};

use futures_util::{Stream, StreamExt, stream};
use graphql_turbo::{
    BatchRequest, Enum, Error, ID, InputObject, InputValueError, InputValueResult, Interface, Json,
    MaybeUndefined, Object, OneofObject, Request, Response, Result, Scalar, ScalarType, Schema,
    SimpleObject, Subscription, Union, Value,
    http::{RequestOptions, receive_batch_body},
    json,
};

/// A number that is even.
#[derive(Clone, Copy)]
pub struct Even(i64);

#[Scalar]
impl ScalarType for Even {
    fn parse(value: Value) -> InputValueResult<Self> {
        match &value {
            Value::Number(number) => match number.as_i64() {
                Some(number) if number % 2 == 0 => Ok(Self(number)),
                _ => Err(InputValueError::custom("not even")),
            },
            _ => Err(InputValueError::expected_type(value)),
        }
    }

    fn to_value(&self) -> Value {
        self.0.into()
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Enum)]
pub enum Color {
    Red,
    Green,
}

#[derive(InputObject)]
pub struct Shape {
    name: String,
    #[graphql(default = 3)]
    sides: i32,
    color: Option<Color>,
    even: Option<Even>,
    #[graphql(default)]
    lists: Vec<Vec<Option<i32>>>,
    inner: Option<Box<Shape>>,
    #[graphql(validator(max_length = 4))]
    short: Option<String>,
    left: MaybeUndefined<bool>,
}

#[derive(OneofObject)]
pub enum One {
    Text(String),
    Number(i32),
    Shape(Shape),
}

#[derive(SimpleObject)]
pub struct Read {
    text: String,
    number: f64,
}

#[derive(Union)]
pub enum Any {
    Read(Read),
    Item(Item),
}

#[derive(Interface)]
#[graphql(field(name = "id", ty = "ID"))]
pub enum Node {
    Item(Item),
}

pub struct Item(i32);

async fn wait(times: i32) {
    let mut left = times;
    poll_fn(|cx| {
        if left <= 0 {
            return Poll::Ready(());
        }
        left -= 1;
        cx.waker().wake_by_ref();
        Poll::Pending
    })
    .await;
}

#[Object]
impl Item {
    async fn id(&self) -> ID {
        self.0.into()
    }

    async fn number(&self) -> i32 {
        self.0
    }

    /// Fails for every second one.
    async fn fails(&self) -> Result<Option<i32>> {
        if self.0 % 2 == 0 {
            Err(Error::new("fails"))
        } else {
            Ok(None)
        }
    }

    /// Takes the object with it.
    async fn breaks(&self) -> Result<i32> {
        if self.0 % 3 == 0 {
            wait(self.0).await;
            Err(Error::new("breaks"))
        } else {
            Ok(self.0)
        }
    }

    async fn waits(&self, #[graphql(default = 1)] times: i32) -> i32 {
        wait(times.clamp(0, 5)).await;
        self.0
    }

    async fn items(&self, #[graphql(default = 2)] count: i32) -> Vec<Self> {
        (0..count.clamp(0, 3)).map(Self).collect()
    }

    async fn maybe(&self) -> Vec<Option<Self>> {
        wait(self.0).await;
        vec![Some(Self(0)), None, Some(Self(3))]
    }

    async fn any(&self) -> Any {
        if self.0 % 2 == 0 {
            Any::Item(Self(self.0 + 1))
        } else {
            Any::Read(Read {
                text: "\u{0}\"\u{2028}".to_string(),
                number: 1.5,
            })
        }
    }

    async fn node(&self) -> Option<Node> {
        (self.0 != 1).then_some(Node::Item(Self(1)))
    }
}

pub struct Query;

#[Object]
#[allow(clippy::too_many_arguments)]
impl Query {
    async fn item(&self, #[graphql(default)] id: i32) -> Option<Item> {
        Some(Item(id.rem_euclid(7)))
    }

    async fn items(&self, count: Option<i32>) -> Vec<Item> {
        (0..count.unwrap_or(4).clamp(0, 4)).map(Item).collect()
    }

    async fn color(&self, color: Color) -> Color {
        color
    }

    async fn even(&self, even: Even) -> Even {
        even
    }

    async fn text(
        &self,
        #[graphql(default = "x")] text: String,
        id: Option<ID>,
        flag: Option<bool>,
        #[graphql(default = 1.5)] float: f64,
    ) -> String {
        format!("{text}{id:?}{flag:?}{float}")
    }

    async fn sum(&self, numbers: Vec<i32>, more: Option<Vec<Option<Vec<i32>>>>) -> i64 {
        let more = more.into_iter().flatten().flatten().flatten();
        numbers.into_iter().chain(more).map(i64::from).sum::<i64>() % 1000
    }

    async fn shape(&self, shape: Shape) -> Read {
        self.read(shape)
    }

    async fn one(&self, one: One) -> Any {
        match one {
            One::Text(text) => Any::Read(Read { text, number: 0.0 }),
            One::Number(number) => Any::Item(Item(number.rem_euclid(7))),
            One::Shape(shape) => Any::Read(self.read(shape)),
        }
    }

    async fn shapes(&self, #[graphql(validator(max_items = 3))] shapes: Vec<Shape>) -> Vec<Read> {
        shapes.into_iter().map(|shape| self.read(shape)).collect()
    }

    async fn json(&self, any: Json<Value>) -> Json<Value> {
        any
    }

    async fn breaks(&self) -> Result<i32> {
        Err("breaks".into())
    }
}

impl Query {
    fn read(&self, shape: Shape) -> Read {
        let inner = shape.inner.map(|inner| self.read(*inner).text);
        let color = shape.color.map(|color| color == Color::Red);
        let even = shape.even.map(|even| even.0);
        let (lists, left, short) = (shape.lists, shape.left, shape.short);
        Read {
            text: format!(
                "{} {color:?} {even:?} {lists:?} {left:?} {short:?} {inner:?}",
                shape.name
            ),
            number: f64::from(shape.sides) / 2.0,
        }
    }
}

pub struct Mutation;

#[Object]
impl Mutation {
    async fn set(&self, shape: Option<Shape>) -> Result<Option<Item>> {
        wait(1).await;
        shape.map_or(Err("no shape".into()), |shape| {
            Ok(Some(Item(shape.sides.rem_euclid(7))))
        })
    }
}

pub struct Events;

#[Subscription]
impl Events {
    async fn items(&self, #[graphql(default = 2)] count: i32) -> impl Stream<Item = Result<Item>> {
        stream::iter(0..count.clamp(0, 4)).map(|number| {
            if number == 2 {
                Err("the third".into())
            } else {
                Ok(Item(number))
            }
        })
    }

    async fn fails(&self) -> Result<stream::Empty<i32>> {
        Err("no stream".into())
    }
}

static SCHEMA: LazyLock<Schema<Query, Mutation, Events>> = LazyLock::new(|| {
    Schema::build(Query, Mutation, Events)
        // What a query may ask for, so that none takes long.
        .limit_complexity(400)
        .limit_depth(12)
        .finish()
        .unwrap()
});

/// Runs a future that wakes its task whenever it waits.
fn run<T>(future: impl Future<Output = T>) -> T {
    let mut future = pin!(future);
    let mut cx = Context::from_waker(Waker::noop());
    for _ in 0..100_000 {
        if let Poll::Ready(value) = future.as_mut().poll(&mut cx) {
            return value;
        }
    }
    panic!("never ends");
}

/// The body of a request. After a zero come a query and its variables, with another
/// zero between them, as a mutation seldom gets through the quotes of JSON.
pub fn body(data: &[u8]) -> Vec<u8> {
    let Some(data) = data.strip_prefix(b"\0") else {
        return data.to_vec();
    };
    let mut parts = data.splitn(2, |byte| *byte == 0);
    let query = String::from_utf8_lossy(parts.next().unwrap_or_default());
    let mut body = br#"{"query":"#.to_vec();
    body.extend(json::to_vec(&*query).unwrap());
    if let Some(variables) = parts.next().filter(|text| !text.is_empty()) {
        body.extend_from_slice(br#","variables":"#);
        body.extend_from_slice(variables);
    }
    body.push(b'}');
    body
}

/// The texts of the responses, or why the body is no request.
pub fn respond(data: &[u8]) -> Result<Vec<String>, String> {
    let body = body(data);
    let options = RequestOptions::default().allow_batch(true);
    let request = run(receive_batch_body(
        Some("application/json"),
        &body[..],
        options,
    ))
    .map_err(|err| err.to_string())?;
    let text = |response: &Response| json::to_string(response).unwrap();
    let mut texts = Vec::new();
    if let BatchRequest::Single(request) = &request {
        let again = Request::new(request.query.clone()).variables(request.variables.clone());
        let events = SCHEMA.execute_stream(again).take(6);
        texts = run(events.map(|response| text(&response)).collect());
    }
    texts.push(json::to_string(&run(SCHEMA.execute_batch(request))).unwrap());
    Ok(texts)
}
