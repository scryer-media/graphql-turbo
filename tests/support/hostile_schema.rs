// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! A static schema with what the documents of `hostile.rs` need.
//!
//! No list has more than [`MOST`] items, so that what a request takes is up to the
//! limits and not to the resolvers.

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use futures_util::stream::{self, Stream};
use graphql_turbo::*;

pub const MOST: i32 = 50;

/// What the resolvers of a request were asked to do. It is in the data of the request.
#[derive(Clone, Default)]
pub struct Work(Arc<Done>);

#[derive(Default)]
struct Done {
    calls: AtomicUsize,
    values: AtomicUsize,
}

impl Work {
    /// Notes a call with so many input values.
    pub fn called(ctx: &Context<'_>, values: usize) {
        let work = ctx.data_unchecked::<Self>();
        work.0.calls.fetch_add(1, Ordering::Relaxed);
        work.0.values.fetch_max(values, Ordering::Relaxed);
    }

    pub fn calls(&self) -> usize {
        self.0.calls.load(Ordering::Relaxed)
    }

    /// The most that a resolver got. None that gets some waits, so no others are there then.
    pub fn values(&self) -> usize {
        self.0.values.load(Ordering::Relaxed)
    }
}

/// Says why a value is none of the scalar `Short`: up to 8 bytes of text, or a number.
pub fn check_short(value: &Value) -> Result<(), &'static str> {
    match value {
        Value::String(text) if text.len() <= 8 => Ok(()),
        Value::String(_) => Err("too long"),
        Value::Number(_) => Ok(()),
        _ => Err("neither text nor a number"),
    }
}

pub struct Short(Value);

#[Scalar]
impl ScalarType for Short {
    fn parse(value: Value) -> InputValueResult<Self> {
        check_short(&value)?;
        Ok(Self(value))
    }

    fn to_value(&self) -> Value {
        self.0.clone()
    }
}

#[derive(Enum, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Small,
    Large,
}

#[derive(InputObject)]
pub struct Filter {
    ids: Option<Vec<Vec<i32>>>,
    and: Option<Vec<Filter>>,
    #[graphql(default = 3)]
    limit: i32,
    #[graphql(default_with = "vec![\"a\".to_owned()]")]
    tags: Vec<String>,
    kind: Option<Kind>,
    short: Option<Short>,
}

impl Filter {
    /// How many values there are in it.
    fn count(&self) -> usize {
        let ids = self.ids.iter().flatten().map(Vec::len).sum::<usize>();
        let and = self.and.iter().flatten().map(Self::count).sum::<usize>();
        let others = usize::from(self.kind.is_some()) + usize::from(self.short.is_some());
        1 + ids + and + others + self.tags.len()
    }
}

#[derive(SimpleObject, Clone)]
#[graphql(complex, getters)]
pub struct Item {
    pub id: i32,
    pub name: String,
}

impl Item {
    pub fn new(id: i32) -> Self {
        Self {
            id,
            name: format!("item {id}"),
        }
    }

    pub fn list(count: i32) -> Vec<Self> {
        (0..count.clamp(0, MOST)).map(Self::new).collect()
    }
}

#[ComplexObject]
impl Item {
    async fn item(&self, ctx: &Context<'_>) -> Option<Item> {
        Work::called(ctx, 0);
        Some(Self::new(self.id.wrapping_add(1)))
    }

    async fn items(&self, ctx: &Context<'_>, #[graphql(default = 2)] count: i32) -> Vec<Item> {
        Work::called(ctx, 1);
        Self::list(count)
    }

    async fn sum(&self, ctx: &Context<'_>, numbers: Vec<i32>) -> i32 {
        Work::called(ctx, numbers.len());
        numbers.into_iter().fold(0, i32::wrapping_add)
    }

    async fn broken(&self, ctx: &Context<'_>) -> Result<Option<i32>> {
        Work::called(ctx, 0);
        Err("no".into())
    }

    async fn later(&self, ctx: &Context<'_>) -> i32 {
        Work::called(ctx, 0);
        tokio::task::yield_now().await;
        self.id
    }

    #[graphql(batch)]
    async fn together(
        items: &[&Self],
        ctx: &Context<'_>,
        #[graphql(default = 1)] by: i32,
    ) -> Vec<i32> {
        Work::called(ctx, 1);
        items.iter().map(|item| item.id.wrapping_add(by)).collect()
    }

    async fn text(&self, ctx: &Context<'_>, of: Option<Short>) -> Option<Short> {
        Work::called(ctx, usize::from(of.is_some()));
        of
    }

    async fn thing(&self, ctx: &Context<'_>) -> Thing {
        Work::called(ctx, 0);
        Thing::Other(Other::new())
    }
}

#[derive(SimpleObject, Clone)]
#[graphql(getters)]
pub struct Other {
    pub name: String,
    pub size: f64,
}

impl Other {
    pub fn new() -> Self {
        Self {
            name: "other \"1\"\n".to_owned(),
            size: 1.5,
        }
    }
}

#[derive(Interface)]
#[graphql(field(name = "name", ty = "&String"))]
pub enum Named {
    Item(Item),
    Other(Other),
}

#[derive(Union)]
pub enum Thing {
    Item(Item),
    Other(Other),
}

pub struct Query;

#[Object]
impl Query {
    async fn item(&self, ctx: &Context<'_>) -> Option<Item> {
        Work::called(ctx, 0);
        Some(Item::new(1))
    }

    async fn items(&self, ctx: &Context<'_>, #[graphql(default = 2)] count: i32) -> Vec<Item> {
        Work::called(ctx, 1);
        Item::list(count)
    }

    async fn things(&self, ctx: &Context<'_>) -> Vec<Thing> {
        Work::called(ctx, 0);
        vec![Thing::Item(Item::new(1)), Thing::Other(Other::new())]
    }

    async fn named(&self, ctx: &Context<'_>) -> Vec<Named> {
        Work::called(ctx, 0);
        vec![Named::Other(Other::new()), Named::Item(Item::new(2))]
    }

    async fn ahead(&self, ctx: &Context<'_>) -> Item {
        Work::called(ctx, 0);
        let below = ctx.look_ahead().field("a0").field("item");
        let below = below.selection_fields().len() + ctx.look_ahead().selection_fields().len();
        Item::new(below.min(1) as i32)
    }

    async fn count(&self, ctx: &Context<'_>, filter: Filter) -> i32 {
        let count = filter.count();
        Work::called(ctx, count);
        filter.limit.wrapping_add(count as i32)
    }

    async fn nested(&self, ctx: &Context<'_>, lists: Vec<Vec<Vec<Vec<i32>>>>) -> i32 {
        let count = lists.iter().flatten().flatten().map(Vec::len).sum();
        Work::called(ctx, count);
        count as i32
    }

    async fn number(&self, ctx: &Context<'_>, int: Option<i32>, float: Option<f64>) -> Option<f64> {
        Work::called(ctx, 2);
        float.or(int.map(f64::from))
    }

    async fn short(&self, ctx: &Context<'_>, of: Short) -> Short {
        Work::called(ctx, 1);
        of
    }

    async fn kind(&self, ctx: &Context<'_>, of: Kind) -> Kind {
        Work::called(ctx, 1);
        of
    }
}

pub struct Subscription;

#[Subscription]
impl Subscription {
    async fn ticks(
        &self,
        ctx: &Context<'_>,
        #[graphql(default = 3)] count: i32,
    ) -> impl Stream<Item = Item> + use<> {
        Work::called(ctx, 1);
        stream::iter(Item::list(count))
    }
}

pub fn schema() -> Schema<Query, EmptyMutation, Subscription> {
    crate::with_limits!(Schema::build(Query, EmptyMutation, Subscription))
        .finish()
        .unwrap()
}
