// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

// What the large cases of `heavy.rs` ask for. It is included once for each of the
// libraries, in a module inside of the one with `schema.rs`. The rows are there before a
// request comes and are lent, so that a case has only what the library takes.

use std::sync::LazyLock;

use futures_util::{Stream, StreamExt, stream};
use library::http::{WebSocket, WebSocketProtocols, WsMessage};

use super::*;

/// How many rows there are of each kind.
const MOST: usize = 100_000;

#[derive(SimpleObject)]
#[graphql(complex)]
pub struct Row {
    id: i32,
    name: String,
}

#[ComplexObject]
impl Row {
    /// Waits once.
    async fn later(&self) -> i32 {
        crate::Once::default().await;
        self.id
    }

    async fn loaded(&self, ctx: &Context<'_>) -> Option<String> {
        ctx.data_unchecked::<Loading>().load_one(self.id).await.ok()?
    }

    /// It is null, and the row stays.
    async fn fails(&self) -> Option<Result<i32>> {
        Some(Err(Error::new("It failed.")))
    }

    #[graphql(guard = "Open")]
    async fn guarded(&self) -> i32 {
        self.id
    }

    async fn count(&self, numbers: Vec<i32>) -> i32 {
        numbers.len() as i32
    }

    /// Goes over what is selected in it, and is null.
    async fn looks(&self, ctx: &Context<'_>) -> Option<Branch> {
        std::hint::black_box(ctx.field().selection_set().count());
        None
    }
}

/// Lets all pass.
struct Open;

impl Guard for Open {
    async fn check(&self, _ctx: &Context<'_>) -> Result<()> {
        Ok(())
    }
}

/// An extension that does nothing.
struct Nothing;

impl library::extensions::ExtensionFactory for Nothing {
    fn create(&self) -> std::sync::Arc<dyn library::extensions::Extension> {
        std::sync::Arc::new(Nothing)
    }
}

impl library::extensions::Extension for Nothing {}

/// An object in itself.
pub struct Branch;

#[Object]
impl Branch {
    async fn id(&self) -> i32 {
        1
    }

    async fn next(&self) -> Branch {
        Branch
    }

    async fn after(&self) -> Branch {
        crate::Once::default().await;
        Branch
    }

    async fn list(&self) -> Vec<Branch> {
        vec![Branch]
    }

    async fn later(&self) -> i32 {
        crate::Once::default().await;
        1
    }

    async fn broken(&self) -> Result<i32> {
        Err(Error::new("It broke."))
    }
}

#[derive(SimpleObject)]
pub struct Shelf {
    rows: Vec<Row>,
}

macro_rules! kinds {
    ($($kind:ident)*; $($member:ident)*) => {
        $(
            pub struct $kind {
                id: i32,
                label: String,
            }

            #[Object]
            impl $kind {
                async fn id(&self) -> i32 {
                    self.id
                }

                async fn label(&self) -> &str {
                    &self.label
                }
            }

            impl $kind {
                fn new(at: usize) -> Self {
                    Self { id: at as i32, label: format!("Label {at}") }
                }
            }
        )*

        #[derive(Interface)]
        #[graphql(field(name = "id", ty = "i32"))]
        pub enum Thing {
            $($kind($kind),)*
        }

        #[derive(Union)]
        pub enum Member {
            $($member($member),)*
        }

        const THINGS: &[fn(usize) -> Thing] = &[$(|at| Thing::$kind($kind::new(at)),)*];
        const MEMBERS: &[fn(usize) -> Member] = &[$(|at| Member::$member($member::new(at)),)*];
    };
}
kinds!(
    K0 K1 K2 K3 K4 K5 K6 K7 K8 K9 K10 K11 K12 K13 K14 K15 K16 K17 K18 K19 K20 K21 K22 K23 K24
    K25 K26 K27 K28 K29 K30 K31 K32 K33 K34 K35 K36 K37 K38 K39 K40 K41 K42 K43 K44 K45 K46 K47
    K48 K49;
    K0 K1 K2 K3 K4 K5 K6 K7 K8 K9 K10 K11 K12 K13 K14 K15 K16 K17 K18 K19
);

macro_rules! broad {
    ($($field:ident)*) => {
        #[derive(SimpleObject)]
        pub struct Broad {
            $($field: i32,)*
        }

        impl Broad {
            fn new() -> Self {
                Self { $($field: 1,)* }
            }
        }
    };
}
crate::names_200!(broad);

macro_rules! wide_root {
    ($($field:ident)*) => {
        /// A root with a resolver for each of 1,000 fields.
        pub struct WideRoot;

        #[Object]
        impl WideRoot {
            $(
                async fn $field(&self) -> i32 {
                    1
                }
            )*
        }
    };
}
crate::names_1000!(wide_root);

struct Data {
    rows: Vec<Row>,
    waiting: Vec<Later>,
    together: Vec<Together>,
    shelves: Vec<Shelf>,
    broad: Vec<Broad>,
    things: Vec<Thing>,
    members: Vec<Member>,
    floats: Vec<f64>,
    texts: Vec<String>,
    enums: Vec<Status>,
    nulls: Vec<Option<i32>>,
    long: String,
}

static DATA: LazyLock<Data> = LazyLock::new(|| {
    let row = |at| Row { id: at as i32, name: format!("Name {at}") };
    let status = [Status::Open, Status::Shipped, Status::Cancelled];
    Data {
        rows: (0..MOST).map(row).collect(),
        waiting: (0..10_000).map(|_| Later(Held::new())).collect(),
        together: (0..MOST).map(|at| Together { id: at as i32 }).collect(),
        shelves: (0..100).map(|_| Shelf { rows: (0..100).map(row).collect() }).collect(),
        broad: (0..1000).map(|_| Broad::new()).collect(),
        things: (0..5000).map(|at| THINGS[at % THINGS.len()](at)).collect(),
        members: (0..5000).map(|at| MEMBERS[at % MEMBERS.len()](at)).collect(),
        floats: (0..MOST).map(|at| at as f64 + 0.123).collect(),
        texts: (0..MOST).map(|at| format!("a \"text\"\n{at}")).collect(),
        enums: (0..MOST).map(|at| status[at % 3]).collect(),
        nulls: vec![None; MOST],
        long: "0123456789".repeat(1_000_000),
    }
});

#[derive(InputObject)]
pub struct Point {
    x: i32,
    y: i32,
}

#[derive(InputObject)]
pub struct Tree {
    next: Option<Box<Tree>>,
}

/// An input object with more in it.
#[derive(InputObject)]
pub struct Wood {
    #[graphql(default)]
    some: Vec<Wood>,
    a: Option<i32>,
    b: Option<String>,
    c: Option<String>,
}

pub struct HeavyQuery;

#[Object]
impl HeavyQuery {
    async fn me(&self) -> Branch {
        Branch
    }

    async fn value(&self) -> i32 {
        1
    }

    async fn rows(&self, first: i32) -> &[Row] {
        part(&DATA.rows, 0, first)
    }

    /// Each of its fields waits.
    async fn waiting(&self, first: i32) -> &[Later] {
        part(&DATA.waiting, 0, first)
    }

    async fn together(&self, first: i32) -> &[Together] {
        part(&DATA.together, 0, first)
    }

    async fn shelves(&self, first: i32) -> &[Shelf] {
        part(&DATA.shelves, 0, first)
    }

    async fn broad(&self, first: i32) -> &[Broad] {
        part(&DATA.broad, 0, first)
    }

    async fn things(&self, first: i32) -> &[Thing] {
        part(&DATA.things, 0, first)
    }

    async fn members(&self, first: i32) -> &[Member] {
        part(&DATA.members, 0, first)
    }

    async fn links(&self, first: i32) -> Vec<Option<Branch>> {
        (0..first).map(|_| Some(Branch)).collect()
    }

    async fn floats(&self, first: i32) -> &[f64] {
        part(&DATA.floats, 0, first)
    }

    async fn texts(&self, first: i32) -> &[String] {
        part(&DATA.texts, 0, first)
    }

    async fn enums(&self, first: i32) -> &[Status] {
        part(&DATA.enums, 0, first)
    }

    async fn nulls(&self, first: i32) -> &[Option<i32>] {
        part(&DATA.nulls, 0, first)
    }

    /// 10 MB.
    async fn long(&self) -> &str {
        &DATA.long
    }

    async fn ints(&self, list: Vec<i32>) -> i32 {
        list.len() as i32
    }

    async fn strings(&self, list: Vec<String>) -> i32 {
        list.len() as i32
    }

    async fn points(&self, list: Vec<Point>) -> i32 {
        list.iter().map(|point| (point.x + point.y) & 1).sum()
    }

    async fn nested(&self, list: Vec<Vec<Vec<i32>>>) -> i32 {
        list.len() as i32
    }

    async fn tree(&self, mut tree: Tree) -> i32 {
        let mut depth = 1;
        while let Some(next) = tree.next.take() {
            (tree, depth) = (*next, depth + 1);
        }
        depth
    }

    async fn wood(&self, wood: Wood) -> i32 {
        let more = [&wood.b, &wood.c].into_iter().flatten().count();
        (wood.some.len() + more + wood.a.map_or(0, |a| a as usize)) as i32
    }
}

pub struct HeavyMutation;

#[Object]
impl HeavyMutation {
    async fn upload(&self, ctx: &Context<'_>, file: Upload) -> Result<i32> {
        Ok(file.value(ctx)?.content.len() as i32)
    }
}

pub struct HeavyEvents;

#[Subscription]
impl HeavyEvents {
    async fn small(&self, first: i32) -> impl Stream<Item = &'static Row> + use<> {
        stream::iter(part(&DATA.rows, 0, first))
    }

    /// Each with 100 rows.
    async fn shelves(&self, first: i32) -> impl Stream<Item = &'static Shelf> + use<> {
        stream::iter((0..first as usize).map(|at| &DATA.shelves[at % 100]))
    }
}

/// Does nothing around a field.
struct Around;

impl CustomDirective for Around {}

#[Directive(location = "Field", repeatable)]
pub fn around() -> impl CustomDirective {
    Around
}

pub type Heavy = Schema<HeavyQuery, HeavyMutation, HeavyEvents>;
pub type Wide = Schema<WideRoot, EmptyMutation, EmptySubscription>;

pub fn heavy(extension: bool) -> Heavy {
    LazyLock::force(&DATA);
    let mut schema = Schema::build(HeavyQuery, HeavyMutation, HeavyEvents).directive(around);
    if extension {
        schema = schema.extension(Nothing);
    }
    finished(schema)
}

pub fn wide_root() -> Wide {
    finished(Schema::build(WideRoot, EmptyMutation, EmptySubscription))
}

/// Reads the body of an HTTP request.
pub async fn read(body: &[u8], content_type: &str) -> Request {
    let request = library::http::receive_body(Some(content_type), body, options());
    let here = crate::Here::default;
    request.await.unwrap().data(Loading::new(Names, here(), here()))
}

pub async fn read_batch(body: &[u8]) -> BatchRequest {
    let request = library::http::receive_batch_body(Some("application/json"), body, options());
    request.await.unwrap()
}

/// The size of all responses together, and the last one.
pub async fn collect(events: impl Stream<Item = Response>) -> (usize, Vec<u8>) {
    let mut events = std::pin::pin!(events);
    let (mut size, mut last) = (0, Vec::new());
    while let Some(event) = events.next().await {
        last = write(event);
        size += last.len();
    }
    (size, last)
}

/// Sends these messages and waits for the end of the operation in them.
pub async fn socket(schema: &Heavy, messages: Vec<Vec<u8>>) -> (usize, Vec<u8>) {
    let messages = stream::iter(messages).chain(stream::pending());
    let socket = WebSocket::new(schema.clone(), messages, WebSocketProtocols::GraphqlTransportWs);
    let mut socket = Box::pin(socket);
    let (mut size, mut last) = (0, String::new());
    while let Some(WsMessage::Text(text)) = socket.next().await {
        if text.contains("\"complete\"") {
            break;
        }
        size += text.len();
        last = text;
    }
    (size, last.into_bytes())
}

/// Some of the same made at run time.
pub fn dynamic_heavy() -> dynamic::Schema {
    use dynamic::{
        Field, FieldFuture, FieldValue, InputObject, InputValue, Object, ResolverContext,
        Subscription, SubscriptionField, SubscriptionFieldFuture, TypeRef,
    };

    /// How many are asked for.
    fn first(ctx: &ResolverContext<'_>) -> usize {
        ctx.args.try_get("first").and_then(|first| first.u64()).unwrap_or(1) as usize
    }

    fn row<'a>(ctx: &ResolverContext<'a>) -> &'a Row {
        ctx.parent_value.try_downcast_ref::<Row>().unwrap()
    }

    fn lent(rows: &'static [Row]) -> Option<FieldValue<'static>> {
        Some(FieldValue::list(rows.iter().map(|row| FieldValue::borrowed_any(row))))
    }

    let argument = || InputValue::new("first", TypeRef::named_nn(TypeRef::INT));
    let list = |name: &str| TypeRef::named_nn_list_nn(name);
    let (int, string) = (TypeRef::named_nn(TypeRef::INT), TypeRef::named_nn(TypeRef::STRING));

    let held = Object::new("Held")
        .field(Field::new("id", int.clone(), |ctx| {
            FieldFuture::Value(Some(FieldValue::value(row(&ctx).id)))
        }))
        .field(Field::new("name", string.clone(), |ctx| {
            FieldFuture::Value(Some(FieldValue::value(row(&ctx).name.as_str())))
        }));
    let called = Object::new("Called")
        .field(Field::new("id", int.clone(), |ctx| {
            FieldFuture::new(async move { Ok(Some(FieldValue::value(row(&ctx).id))) })
        }))
        .field(Field::new("name", string.clone(), |ctx| {
            FieldFuture::new(async move { Ok(Some(FieldValue::value(row(&ctx).name.as_str()))) })
        }));
    let shelf = Object::new("Shelf").field(Field::new("rows", list("Held"), |ctx| {
        let shelf = ctx.parent_value.try_downcast_ref::<Shelf>().unwrap();
        let rows = shelf.rows.iter().map(|row| FieldValue::borrowed_any(row));
        FieldFuture::Value(Some(FieldValue::list(rows)))
    }));
    let branch = Object::new("Branch")
        .field(Field::new("id", int.clone(), |_| {
            FieldFuture::Value(Some(FieldValue::value(1)))
        }))
        .field(Field::new("next", TypeRef::named_nn("Branch"), |_| {
            FieldFuture::new(async { Ok(Some(FieldValue::owned_any(Branch))) })
        }))
        .field(Field::new("list", list("Branch"), |_| {
            FieldFuture::new(async { Ok(Some(FieldValue::list([FieldValue::owned_any(Branch)]))) })
        }));
    let query = Object::new("Query")
        .field(Field::new("me", TypeRef::named_nn("Branch"), |_| {
            FieldFuture::Value(Some(FieldValue::owned_any(Branch)))
        }))
        .field(
            Field::new("held", list("Held"), |ctx| {
                FieldFuture::Value(lent(&DATA.rows[..first(&ctx)]))
            })
            .argument(argument()),
        )
        .field(
            Field::new("called", list("Called"), |ctx| {
                FieldFuture::Value(lent(&DATA.rows[..first(&ctx)]))
            })
            .argument(argument()),
        )
        .field(
            Field::new("ints", list(TypeRef::INT), |ctx| {
                let ints = DATA.rows[..first(&ctx)].iter();
                FieldFuture::Value(Some(FieldValue::list(ints.map(|row| Value::from(row.id)))))
            })
            .argument(argument()),
        )
        .field(
            Field::new("strings", list(TypeRef::STRING), |ctx| {
                let strings = DATA.rows[..first(&ctx)].iter();
                let strings = strings.map(|row| Value::from(row.name.as_str()));
                FieldFuture::Value(Some(FieldValue::list(strings)))
            })
            .argument(argument()),
        )
        .field(
            Field::new("points", int.clone(), |ctx| {
                FieldFuture::new(async move {
                    let points = ctx.args.try_get("list")?.list()?.iter().count();
                    Ok(Some(FieldValue::value(points as i32)))
                })
            })
            .argument(InputValue::new("list", list("Point"))),
        );
    let events = Subscription::new("Subscription")
        .field(
            SubscriptionField::new("small", TypeRef::named_nn("Held"), |ctx| {
                let rows = &DATA.rows[..first(&ctx)];
                let rows = rows.iter().map(|row| Ok(FieldValue::borrowed_any(row)));
                SubscriptionFieldFuture::new(async { Ok(stream::iter(rows)) })
            })
            .argument(argument()),
        )
        .field(
            SubscriptionField::new("shelves", TypeRef::named_nn("Shelf"), |ctx| {
                let shelves = (0..first(&ctx)).map(|at| &DATA.shelves[at % 100]);
                let shelves = shelves.map(|shelf| Ok(FieldValue::borrowed_any(shelf)));
                SubscriptionFieldFuture::new(async { Ok(stream::iter(shelves)) })
            })
            .argument(argument()),
        );
    let point = InputObject::new("Point")
        .field(InputValue::new("x", int.clone()))
        .field(InputValue::new("y", int));
    let schema = dynamic::Schema::build("Query", None, Some("Subscription"));
    let schema = schema.register(held).register(called).register(shelf).register(branch);
    schema.register(query).register(events).register(point).finish().unwrap()
}
