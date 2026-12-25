// The schema and how to run it. `main.rs` includes this file once for each of
// the libraries, which are called `library` and `library_axum` here.

use library::*;

/// An object with fields only.
#[derive(SimpleObject, Clone)]
pub struct Held {
    a: i32,
    b: String,
    c: bool,
    d: f64,
    e: Option<i32>,
    f: String,
    g: i64,
    h: Option<String>,
    i: u32,
    j: String,
}

impl Held {
    fn new() -> Self {
        Self {
            a: 1234,
            b: "hello world".to_owned(),
            c: true,
            d: 1.5,
            e: Some(7),
            f: "another string of text".to_owned(),
            g: 123_456_789,
            h: None,
            i: 42,
            j: "last".to_owned(),
        }
    }
}

/// The same with a resolver for each field.
pub struct Called(Held);

/// The same with resolvers that wait once.
pub struct Later(Held);

macro_rules! resolvers {
    ($object:ident { $($wait:tt)* }) => {
        #[Object]
        impl $object {
            async fn a(&self) -> i32 { $($wait)* self.0.a }
            async fn b(&self) -> &str { $($wait)* &self.0.b }
            async fn c(&self) -> bool { $($wait)* self.0.c }
            async fn d(&self) -> f64 { $($wait)* self.0.d }
            async fn e(&self) -> Option<i32> { $($wait)* self.0.e }
            async fn f(&self) -> &String { $($wait)* &self.0.f }
            async fn g(&self) -> i64 { $($wait)* self.0.g }
            async fn h(&self) -> &Option<String> { $($wait)* &self.0.h }
            async fn i(&self) -> u32 { $($wait)* self.0.i }
            async fn j(&self) -> &str { $($wait)* &self.0.j }
        }
    };
}
resolvers!(Called {});
resolvers!(Later { crate::Once::default().await; });

pub struct Outer(Held);

#[Object]
impl Outer {
    async fn id(&self) -> i32 {
        self.0.a
    }

    async fn middle(&self) -> Middle<'_> {
        Middle(&self.0)
    }
}

pub struct Middle<'a>(&'a Held);

#[Object]
impl Middle<'_> {
    async fn id(&self) -> i32 {
        self.0.a
    }

    async fn inner(&self) -> &Held {
        self.0
    }
}

pub struct Arguments;

#[Object]
impl Arguments {
    async fn sum(&self, a: i32, b: i32, #[graphql(default = 3)] c: i32) -> i32 {
        a + b + c
    }

    async fn text(&self, text: String, id: ID, up: bool) -> String {
        if up { text.to_uppercase() } else { id.0 }
    }
}

#[derive(Enum, Copy, Clone, PartialEq, Eq)]
pub enum Status {
    Open,
    Shipped,
    Cancelled,
}

#[derive(SimpleObject, Clone)]
pub struct Address {
    street: String,
    city: String,
    country: String,
}

#[derive(SimpleObject, Clone)]
#[graphql(complex)]
pub struct Customer {
    id: ID,
    name: String,
    address: Address,
}

#[ComplexObject]
impl Customer {
    async fn initials(&self) -> String {
        self.name.split(' ').filter_map(|word| word.chars().next()).collect()
    }
}

pub struct Product(i32);

#[Object]
impl Product {
    async fn id(&self) -> ID {
        self.0.into()
    }

    async fn name(&self) -> String {
        format!("Product {}", self.0)
    }

    async fn price(&self, #[graphql(default)] with_tax: bool) -> f64 {
        let price = f64::from(self.0) + 0.5;
        if with_tax { price * 2.0 } else { price }
    }

    async fn tags(&self) -> Vec<&'static str> {
        vec!["new", "sale"]
    }

    async fn related(&self, #[graphql(default = 2)] first: i32) -> Vec<Product> {
        crate::Once::default().await;
        (1..=first).map(|add| Self(self.0 + add)).collect()
    }
}

pub struct Gift(String);

#[Object]
impl Gift {
    async fn message(&self) -> &str {
        &self.0
    }
}

#[derive(Union)]
pub enum Content {
    Product(Product),
    Gift(Gift),
}

#[derive(SimpleObject)]
pub struct Line {
    quantity: i32,
    content: Content,
}

pub struct Order(i32);

#[Object]
impl Order {
    async fn id(&self) -> ID {
        self.0.into()
    }

    async fn status(&self) -> Status {
        [Status::Open, Status::Shipped, Status::Cancelled][self.0 as usize % 3]
    }

    async fn customer(&self) -> Customer {
        crate::Once::default().await;
        Customer {
            id: self.0.into(),
            name: "Ada Lovelace".to_owned(),
            address: Address {
                street: "1 Main Street".to_owned(),
                city: "London".to_owned(),
                country: "GB".to_owned(),
            },
        }
    }

    async fn lines(&self, #[graphql(default = 4)] first: i32) -> Vec<Line> {
        (0..first)
            .map(|line| Line {
                quantity: line + 1,
                content: if line % 4 == 3 {
                    Gift("Happy \"birthday\"!\n".to_owned()).into()
                } else {
                    Product(self.0 * 10 + line).into()
                },
            })
            .collect()
    }

    async fn total(&self) -> f64 {
        f64::from(self.0) * 10.25
    }
}

/// Loads the rows of a table.
pub struct Names;

impl library::dataloader::Loader<i32> for Names {
    type Value = String;
    type Error = std::convert::Infallible;

    async fn load(
        &self,
        keys: &[i32],
    ) -> std::result::Result<std::collections::HashMap<i32, String>, Self::Error> {
        Ok(keys.iter().map(|key| (*key, format!("Name {key}"))).collect())
    }
}

type Loading<C = library::dataloader::NoCache> = library::dataloader::DataLoader<Names, C>;
type Keeping = Loading<library::dataloader::HashMapCache>;

/// Loads one value, and 10 of these load the same one.
pub struct Loads(i32);

#[Object]
impl Loads {
    async fn name(&self, ctx: &Context<'_>) -> Option<String> {
        ctx.data_unchecked::<Loading>().load_one(self.0 % 10).await.ok()?
    }

    async fn own(&self, ctx: &Context<'_>) -> Option<String> {
        ctx.data_unchecked::<Loading>().load_one(self.0).await.ok()?
    }

    async fn kept(&self, ctx: &Context<'_>) -> Option<String> {
        ctx.data_unchecked::<Keeping>().load_one(self.0 % 10).await.ok()?
    }
}

#[derive(InputObject)]
pub struct OrderFilter {
    status: Option<Vec<Status>>,
    #[graphql(default)]
    text: String,
    min_total: Option<f64>,
}

pub struct Query {
    held: Vec<Held>,
    called: Vec<Called>,
    later: Vec<Later>,
    nested: Vec<Outer>,
    arguments: Vec<Arguments>,
    big: Vec<Held>,
}

#[Object]
impl Query {
    async fn held(&self) -> &Vec<Held> {
        &self.held
    }

    async fn called(&self) -> &Vec<Called> {
        &self.called
    }

    async fn later(&self) -> &Vec<Later> {
        &self.later
    }

    async fn nested(&self) -> &Vec<Outer> {
        &self.nested
    }

    async fn arguments(&self) -> &Vec<Arguments> {
        &self.arguments
    }

    async fn big(&self) -> &Vec<Held> {
        &self.big
    }

    async fn loads(&self) -> Vec<Loads> {
        (0..100).map(Loads).collect()
    }

    async fn order(&self, id: ID) -> Result<Order> {
        Ok(Order(id.parse()?))
    }

    async fn orders(&self, filter: OrderFilter, #[graphql(default = 10)] first: i32) -> Vec<Order> {
        crate::Once::default().await;
        let status = filter.status.map_or(0, |status| status.len());
        let start = status as i32 + filter.text.len() as i32 + filter.min_total.unwrap_or(0.0) as i32;
        (start..start + first).map(Order).collect()
    }
}

#[derive(InputObject)]
pub struct NewLine {
    product: ID,
    quantity: i32,
}

#[derive(InputObject)]
pub struct NewOrder {
    name: String,
    status: Status,
    note: Option<String>,
    lines: Vec<NewLine>,
}

#[derive(SimpleObject)]
pub struct Created {
    order: Order,
    quantity: i32,
    note: Option<String>,
}

pub struct Mutation;

#[Object]
impl Mutation {
    async fn create_order(&self, input: NewOrder) -> Created {
        crate::Once::default().await;
        let ids: i32 = input.lines.iter().filter_map(|line| line.product.parse::<i32>().ok()).sum();
        Created {
            order: Order(ids + input.name.len() as i32 + input.status as i32),
            quantity: input.lines.iter().map(|line| line.quantity).sum(),
            note: input.note,
        }
    }
}

pub type Orders = Schema<Query, Mutation, EmptySubscription>;

/// With rows to answer, or without any.
pub fn builder(rows: bool) -> SchemaBuilder<Query, Mutation, EmptySubscription> {
    let (rows, many) = if rows { (100, 8600) } else { (0, 0) };
    let query = Query {
        held: vec![Held::new(); rows],
        called: (0..rows).map(|_| Called(Held::new())).collect(),
        later: (0..rows).map(|_| Later(Held::new())).collect(),
        nested: (0..rows).map(|_| Outer(Held::new())).collect(),
        arguments: (0..rows).map(|_| Arguments).collect(),
        big: vec![Held::new(); many],
    };
    Schema::build(query, Mutation, EmptySubscription)
}

pub fn request(query: &str, variables: &serde_json::Value) -> Request {
    let request = Request::new(query).variables(Variables::from_json(variables.clone()));
    if query.contains("loads") {
        // Those of a request, as is usual.
        let here = crate::Here::default;
        let cache = library::dataloader::HashMapCache::default();
        return request
            .data(Loading::new(Names, here(), here()))
            .data(Keeping::with_cache(Names, here(), here(), cache));
    }
    request
}

impl library::runtime::Timer for crate::Here {
    fn delay(&self, _: std::time::Duration) -> futures_util::future::BoxFuture<'static, ()> {
        Box::pin(crate::Once::default())
    }
}

pub fn router(schema: Orders) -> axum::Router {
    axum::Router::new().fallback_service(library_axum::GraphQL::new(schema))
}
