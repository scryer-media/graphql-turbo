use futures_util::{Stream, stream};
use graphql_turbo::*;

use crate::{
    inputs::{Filter, Key, Rgb},
    objects::{Anything, Color, Named, Page, Thing},
};

#[derive(MergedObject, Default)]
pub struct Query(ThingQuery, nested::OtherQuery);

#[derive(Default)]
pub struct ThingQuery;

#[Object]
impl ThingQuery {
    /// Things that match.
    async fn things(&self, filter: Filter) -> Page<Thing> {
        let count = filter.count;
        Page {
            items: (0..count).map(|at| Thing::new(&filter.name, at)).collect(),
        }
    }

    async fn thing(&self, ctx: &Context<'_>, key: Key) -> Result<Option<Thing>> {
        let _ = ctx;
        match key {
            Key::Id(id) if id < 0 => Err("negative".into()),
            Key::Id(id) => Ok(Some(Thing::new("by id", id))),
            Key::Name(_) => Ok(None),
        }
    }

    #[graphql(name = "any")]
    async fn anything(&self) -> Vec<Anything> {
        vec![
            Anything::Thing(Thing::new("a", 1)),
            Anything::Color(color()),
        ]
    }

    async fn named(&self) -> Named {
        Named::Color(color())
    }

    #[graphql(skip)]
    pub async fn not_a_field(&self) -> i32 {
        0
    }
}

fn color() -> Color {
    Color {
        name: "red".to_owned(),
        value: Rgb(0xff0000),
    }
}

mod nested {
    use super::*;

    #[derive(Default)]
    pub struct OtherQuery;

    #[Object]
    impl OtherQuery {
        async fn colors(&self) -> Page<Color> {
            // A name only this module has, in an item inside a function.
            #[derive(SimpleObject)]
            struct Unused {
                a: i32,
            }
            let _ = Unused { a: 1 }.a;
            Page {
                items: vec![color()],
            }
        }
    }
}

pub struct Events;

#[Subscription]
impl Events {
    async fn count(&self, #[graphql(default = 3)] to: i32) -> impl Stream<Item = i32> {
        stream::iter(0..to)
    }

    async fn checked(&self, to: i32) -> Result<impl Stream<Item = i32> + use<>> {
        if to < 0 {
            return Err("negative".into());
        }
        Ok(stream::iter(0..to))
    }
}

struct Shout {
    mark: String,
}

impl CustomDirective for Shout {
    fn resolve_field<'a>(
        &'a self,
        _ctx: &'a Context<'_>,
        resolve: ResolveFut<'a>,
    ) -> BoxFuture<'a, ServerResult<Option<Value>>> {
        Box::pin(async move {
            resolve.await.map(|value| {
                value.map(|value| match value {
                    Value::String(text) => Value::String(text.to_uppercase() + &self.mark),
                    value => value,
                })
            })
        })
    }
}

#[Directive(location = "Field")]
pub fn shout(mark: String) -> impl CustomDirective {
    Shout { mark }
}
