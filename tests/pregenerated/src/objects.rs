use async_graphql::*;

use crate::inputs::{Meters, Rgb, Size};

/// A thing.
#[derive(SimpleObject, Clone)]
#[graphql(complex, getters)]
pub struct Thing {
    /// Its name.
    pub name: String,
    pub size: Size,
    // The generated code reaches private fields too.
    count: i32,
    #[graphql(skip)]
    price: i32,
    // Only in a build with the feature. Both forms are generated.
    #[cfg(feature = "extra")]
    pub extra: i32,
}

impl Thing {
    pub fn new(name: &str, count: i32) -> Self {
        Self {
            name: name.to_owned(),
            size: Size::Large,
            count,
            price: count * 10,
            #[cfg(feature = "extra")]
            extra: 1,
        }
    }
}

#[ComplexObject]
impl Thing {
    async fn price(&self, #[graphql(default = 1)] times: i32) -> i32 {
        self.price * times
    }

    #[graphql(derived(name = "length_text", into = "String", with = "text"))]
    async fn length(&self, _ctx: &Context<'_>) -> Result<Meters> {
        Ok(Meters(self.count))
    }
}

fn text(meters: Meters) -> String {
    format!("{} m", meters.0)
}

#[derive(SimpleObject)]
#[graphql(concrete(name = "ThingPage", params(Thing)))]
#[graphql(concrete(name = "ColorPage", params(Color)))]
pub struct Page<T: OutputType> {
    pub items: Vec<T>,
}

#[derive(SimpleObject)]
#[graphql(getters)]
pub struct Color {
    pub name: String,
    pub value: Rgb,
}

#[derive(Union)]
pub enum Anything {
    Thing(Thing),
    Color(Color),
}

#[derive(Interface)]
#[graphql(field(name = "name", ty = "&String"))]
pub enum Named {
    Thing(Thing),
    Color(Color),
}
