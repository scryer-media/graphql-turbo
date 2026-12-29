// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The schema of Rust types.

use futures_util::{Stream, StreamExt, stream};
use graphql_turbo::{
    Context, Enum, Executor, ID, InputObject, InputValueError, InputValueResult, Interface, Json,
    MaybeUndefined, Object, OneofObject, Result, Scalar, ScalarType, Schema, SchemaError,
    Subscription, Union, Upload, Value,
    connection::{Connection, Edge},
    persisted_queries::PersistedQueries,
};

use super::{
    Gates, IN_PAGES, LIMIT, Received, STRICT_COMPLEXITY, STRICT_DEPTH, STRICT_INPUT_VALUES,
    Schemas, Store, Who, Withhold, is_time, long, node_of_name, numbers, repeated,
};

struct Node(i32);

#[Object]
impl Node {
    async fn id(&self) -> ID {
        self.0.into()
    }

    async fn name(&self, ctx: &Context<'_>) -> Result<String> {
        Ok(ctx.data::<Store>()?.name(self.0))
    }

    /// Is there once the gate `{gate}-{id}` is open.
    async fn slow(&self, ctx: &Context<'_>, gate: String) -> Result<String> {
        ctx.data::<Gates>()?.wait(&gate, self.0).await?;
        Ok(format!("slow {}", self.0))
    }

    async fn child(&self) -> Node {
        Node(self.0.wrapping_mul(10))
    }

    async fn children(&self, count: i32) -> Vec<Node> {
        numbers(count).map(|n| Node(self.0 * 10 + n)).collect()
    }

    async fn maybe(&self) -> Option<Node> {
        Some(Node(self.0 * 100))
    }

    async fn fails(&self) -> Result<Option<String>> {
        Err("this can be null".into())
    }

    async fn required(&self) -> Result<String> {
        Err("this cannot be null".into())
    }

    /// Waits as `slow` does, and fails for the objects with an even number.
    async fn odd(&self, ctx: &Context<'_>, gate: String) -> Result<String> {
        ctx.data::<Gates>()?.wait(&gate, self.0).await?;
        if self.0 % 2 == 0 {
            return Err("this is even".into());
        }
        Ok(format!("odd {}", self.0))
    }

    /// Waits as `slow` does.
    async fn long(&self, ctx: &Context<'_>, gate: String) -> Result<String> {
        ctx.data::<Gates>()?.wait(&gate, self.0).await?;
        Ok(long())
    }

    async fn say(&self, text: String, times: i32) -> String {
        repeated(&text, times)
    }
}

struct Book(i32);

#[Object]
impl Book {
    async fn id(&self) -> ID {
        self.0.into()
    }

    async fn name(&self) -> String {
        format!("book {}", self.0)
    }

    async fn slow(&self, ctx: &Context<'_>, gate: String) -> Result<String> {
        ctx.data::<Gates>()?.wait(&gate, self.0).await?;
        Ok(format!("slow {}", self.0))
    }
}

#[derive(Interface)]
#[graphql(field(name = "id", ty = "ID"), field(name = "name", ty = "String"))]
enum Thing {
    Node(Node),
    Book(Book),
}

#[derive(Union)]
enum Item {
    Node(Node),
    Book(Book),
}

#[derive(Clone, Copy, Debug, Enum, Eq, PartialEq)]
enum Color {
    Red,
    DarkBlue,
}

/// A time as text.
struct Time(String);

#[Scalar]
impl ScalarType for Time {
    fn parse(value: Value) -> InputValueResult<Self> {
        match value {
            Value::String(text) if is_time(&text) => Ok(Time(text)),
            Value::String(_) => Err(InputValueError::custom("not a time")),
            value => Err(InputValueError::expected_type(value)),
        }
    }

    fn to_value(&self) -> Value {
        Value::String(self.0.clone())
    }
}

#[derive(InputObject)]
struct Everything {
    int: i32,
    float: f64,
    text: String,
    flag: bool,
    id: ID,
    color: Color,
    time: Time,
    maybe: MaybeUndefined<i32>,
    #[graphql(default = 7)]
    filled: i32,
    list: Vec<i32>,
    lists: Vec<Vec<Option<i32>>>,
    inner: Option<Box<Everything>>,
}

impl Everything {
    fn describe(&self) -> String {
        let maybe = match self.maybe {
            MaybeUndefined::Undefined => "undefined".to_owned(),
            MaybeUndefined::Null => "null".to_owned(),
            MaybeUndefined::Value(n) => n.to_string(),
        };
        let color = match self.color {
            Color::Red => "RED",
            Color::DarkBlue => "DARK_BLUE",
        };
        let inner = match &self.inner {
            Some(inner) => format!("({})", inner.describe()),
            None => "none".to_owned(),
        };
        format!(
            "{} {} {:?} {} {} {color} {} {maybe} {} {:?} {:?} {inner}",
            self.int,
            self.float,
            self.text,
            self.flag,
            *self.id,
            self.time.0,
            self.filled,
            self.list,
            self.lists,
        )
    }
}

#[derive(OneofObject)]
enum NodeBy {
    Id(i32),
    Name(String),
}

struct Query;

#[Object]
impl Query {
    #[graphql(entity)]
    async fn node_by_id(&self, id: ID) -> Result<Node> {
        Ok(Node(id.parse()?))
    }

    async fn find(&self, by: NodeBy) -> Result<Node> {
        Ok(Node(match by {
            NodeBy::Id(id) => id,
            NodeBy::Name(name) => node_of_name(&name)?,
        }))
    }

    async fn page(&self, first: i32, after: Option<String>) -> Result<Connection<i32, Node>> {
        let after = after.map_or(Ok(0), |after| after.parse::<i32>())?;
        let start = after.clamp(0, IN_PAGES);
        let end = start.saturating_add(first.max(0)).min(IN_PAGES);
        let mut page = Connection::new(start > 0, end < IN_PAGES);
        page.edges
            .extend((start + 1..=end).map(|n| Edge::new(n, Node(n))));
        Ok(page)
    }

    async fn describe(&self, everything: Everything) -> String {
        everything.describe()
    }

    async fn time(&self, time: Time) -> Time {
        time
    }

    async fn echo(&self, value: Json<Value>) -> Json<Value> {
        value
    }

    async fn sum(&self, values: Vec<i32>) -> i32 {
        values.iter().fold(0, |sum, n| sum.wrapping_add(*n))
    }

    /// The name that the client of a WebSocket gave.
    async fn who(&self, ctx: &Context<'_>) -> Option<String> {
        ctx.data_opt::<Who>().map(|Who(name)| name.clone())
    }

    /// One more each time that it is asked for.
    async fn count(&self, ctx: &Context<'_>, name: String) -> Result<i32> {
        Ok(ctx.data::<Store>()?.count(name))
    }

    async fn node(&self, id: i32) -> Node {
        Node(id)
    }

    /// Those from 1 on.
    async fn nodes(&self, count: i32) -> Vec<Node> {
        numbers(count).map(Node).collect()
    }

    async fn maybes(&self, count: i32) -> Vec<Option<Node>> {
        numbers(count).map(|n| Some(Node(n))).collect()
    }

    /// The even ones are books.
    async fn things(&self, count: i32) -> Vec<Thing> {
        let thing = |n| match n % 2 {
            0 => Thing::Book(Book(n)),
            _ => Thing::Node(Node(n)),
        };
        numbers(count).map(thing).collect()
    }

    /// The even ones are books.
    async fn items(&self, count: i32) -> Vec<Item> {
        let item = |n| match n % 2 {
            0 => Item::Book(Book(n)),
            _ => Item::Node(Node(n)),
        };
        numbers(count).map(item).collect()
    }
}

/// A file that came.
#[Object]
impl Received {
    /// Which one of the request it is.
    async fn file(&self) -> usize {
        self.file
    }

    async fn name(&self) -> &str {
        &self.value.filename
    }

    async fn content_type(&self) -> Option<&str> {
        self.value.content_type.as_deref()
    }

    #[graphql(name = "content")]
    async fn hexadecimal(&self) -> Result<String> {
        self.content().await
    }

    /// Is there once the gate `{gate}-{file}` is open.
    async fn slow(&self, ctx: &Context<'_>, gate: String) -> Result<String> {
        let id = i32::try_from(self.file)?;
        ctx.data::<Gates>()?.wait(&gate, id).await?;
        self.content().await
    }
}

#[derive(InputObject)]
struct Attachment {
    note: String,
    file: Upload,
    #[graphql(default)]
    more: Vec<Upload>,
}

struct Mutation;

#[Object]
impl Mutation {
    async fn upload(&self, ctx: &Context<'_>, file: Upload) -> Result<Received> {
        Received::new(file, ctx)
    }

    async fn uploads(&self, ctx: &Context<'_>, files: Vec<Upload>) -> Result<Vec<Received>> {
        let files = files.into_iter();
        files.map(|file| Received::new(file, ctx)).collect()
    }

    /// The file and then the others.
    async fn attach(&self, ctx: &Context<'_>, attachment: Attachment) -> Result<Vec<Received>> {
        let Attachment { note, file, more } = attachment;
        if note.is_empty() {
            return Err("there is no note".into());
        }
        let files = std::iter::once(file).chain(more);
        files.map(|file| Received::new(file, ctx)).collect()
    }

    async fn change(&self, id: i32) -> Node {
        Node(id)
    }

    /// Waits as `slow` does.
    async fn rename(&self, ctx: &Context<'_>, id: i32, name: String, gate: String) -> Result<Node> {
        ctx.data::<Gates>()?.wait(&gate, id).await?;
        ctx.data::<Store>()?.rename(id, name);
        Ok(Node(id))
    }
}

struct Events;

#[Subscription]
impl Events {
    async fn numbers(&self) -> impl Stream<Item = i32> {
        stream::iter(1..=2)
    }

    /// The nodes up to `to`, each once the gate `{gate}-{id}` is open.
    async fn ticks(
        &self,
        ctx: &Context<'_>,
        gate: String,
        to: i32,
    ) -> Result<impl Stream<Item = Node> + use<>> {
        Ok(ctx.data::<Gates>()?.ticks(gate, to).map(Node))
    }

    /// The even ones are errors.
    async fn uneven(&self, to: i32) -> impl Stream<Item = Result<i32>> {
        stream::iter(numbers(to).map(|n| match n % 2 {
            0 => Err("this is even".into()),
            _ => Ok(n),
        }))
    }

    async fn refused(&self) -> Result<stream::Empty<i32>> {
        Err("there are no events".into())
    }

    async fn flood(
        &self,
        ctx: &Context<'_>,
        gate: String,
    ) -> Result<impl Stream<Item = String> + use<>> {
        Ok(ctx.data::<Gates>()?.flood(&gate))
    }
}

pub fn schemas(gates: &Gates) -> Result<Schemas, SchemaError> {
    let store = Store::default();
    let schema = || {
        Schema::build(Query, Mutation, Events)
            .data(gates.clone())
            .data(store.clone())
    };
    let usual = schema()
        .persisted_queries(PersistedQueries::Automatic { store: None })
        .finish()?;
    let limited = schema().limit_response_bytes(LIMIT).finish()?;
    let strict = schema()
        .limit_depth(STRICT_DEPTH)
        .limit_complexity(STRICT_COMPLEXITY)
        .limit_input_values(STRICT_INPUT_VALUES)
        .finish()?;
    let withheld = schema().extension(Withhold).finish()?;
    Ok(Schemas {
        usual: usual.into_any(),
        limited: limited.into_any(),
        strict: strict.into_any(),
        withheld: withheld.into_any(),
    })
}
