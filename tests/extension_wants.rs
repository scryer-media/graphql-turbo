#![cfg(feature = "resolvers")]
//! Which fields an extension is told of.

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

use futures_util::FutureExt;
use graphql_turbo::{
    extensions::{
        BoxFuture, Extension, ExtensionContext, ExtensionFactory, FieldInfo, NextResolve,
        ResolveInfo,
    },
    *,
};

type Told = Arc<Mutex<Vec<String>>>;

/// Writes down the fields it is asked about and those it is told of.
#[derive(Clone, Default)]
struct Notes {
    /// Whether it wants all fields, or those without a scalar.
    all: bool,
    disabled: Arc<AtomicBool>,
    asked: Told,
    told: Told,
}

impl Notes {
    fn all() -> Self {
        Self {
            all: true,
            ..Self::default()
        }
    }

    fn asked(&self) -> Vec<String> {
        std::mem::take(&mut self.asked.lock().unwrap())
    }

    fn told(&self) -> Vec<String> {
        std::mem::take(&mut self.told.lock().unwrap())
    }
}

impl ExtensionFactory for Notes {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(self.clone())
    }

    fn is_enabled(&self) -> bool {
        !self.disabled.load(Ordering::Relaxed)
    }
}

impl Extension for Notes {
    fn resolve<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        info: ResolveInfo<'a>,
        next: NextResolve<'a>,
    ) -> BoxFuture<'a, ServerResult<Option<Value>>> {
        self.told.lock().unwrap().push(info.path_node.to_string());
        Box::pin(next.run(ctx, info))
    }

    fn wants(&self, field: &FieldInfo<'_>) -> bool {
        let name = format!("{}.{}", field.parent_type, field.field.name);
        self.asked.lock().unwrap().push(name);
        self.all || !field.is_leaf()
    }
}

struct Query;

#[derive(SimpleObject)]
#[graphql(complex)]
struct Row {
    id: i32,
    tags: Vec<String>,
}

#[ComplexObject]
impl Row {
    async fn name(&self) -> String {
        self.id.to_string()
    }

    async fn waits(&self) -> i32 {
        yields().await;
        self.id
    }

    async fn next(&self) -> Option<Row> {
        (self.id < 2).then(|| Row {
            id: self.id + 1,
            tags: Vec::new(),
        })
    }
}

/// Is there the second time it is asked.
async fn yields() {
    let mut first = true;
    std::future::poll_fn(|cx| {
        if std::mem::take(&mut first) {
            cx.waker().wake_by_ref();
            return std::task::Poll::Pending;
        }
        std::task::Poll::Ready(())
    })
    .await
}

#[Object]
impl Query {
    async fn row(&self) -> Row {
        Row {
            id: 1,
            tags: vec!["a".into(), "b".into()],
        }
    }

    async fn rows(&self) -> Vec<Row> {
        vec![Row {
            id: 1,
            tags: vec!["a".into(), "b".into()],
        }]
    }

    async fn count(&self) -> i32 {
        3
    }
}

fn schema(
    extensions: impl IntoIterator<Item = Notes>,
) -> Schema<Query, EmptyMutation, EmptySubscription> {
    let schema = Schema::build(Query, EmptyMutation, EmptySubscription);
    let schema = extensions
        .into_iter()
        .fold(schema, SchemaBuilder::extension);
    schema.finish().unwrap()
}

fn run(schema: &Schema<Query, EmptyMutation, EmptySubscription>, query: &str) -> String {
    let run = async { schema.execute(query).await };
    let response = futures_executor(run);
    assert!(response.is_ok(), "{:?}", response.errors);
    json::to_string(&response.data).unwrap()
}

fn futures_executor<T>(run: impl Future<Output = T>) -> T {
    futures_util::pin_mut!(run);
    loop {
        if let Some(done) = run.as_mut().now_or_never() {
            return done;
        }
    }
}

#[test]
fn an_extension_is_told_of_the_fields_it_wants() {
    let objects = Notes::default();
    let schema = schema([objects.clone()]);
    let data = run(&schema, "{ count row { id name waits next { id waits } } }");
    assert_eq!(
        data,
        r#"{"count":3,"row":{"id":1,"name":"1","waits":1,"next":{"id":2,"waits":2}}}"#
    );
    assert_eq!(objects.told(), ["row", "row.next"]);
    let mut asked = objects.asked();
    asked.sort();
    asked.dedup();
    let row = ["Row.id", "Row.name", "Row.next", "Row.waits"];
    assert_eq!(asked[..2], ["Query.count", "Query.row"]);
    assert_eq!(asked[2..], row);
}

#[test]
fn each_extension_has_its_own_answer() {
    let (objects, all) = (Notes::default(), Notes::all());
    let schema = schema([objects.clone(), all.clone()]);
    let query = "{ count row { id next { name } } }";
    let expected = ["count", "row", "row.id", "row.next", "row.next.name"];
    for _ in 0..2 {
        run(&schema, query);
        assert_eq!(objects.told(), ["row", "row.next"]);
        assert_eq!(all.told(), expected);
    }

    // The answers stay with their extension when the one before it is not there.
    objects.disabled.store(true, Ordering::Relaxed);
    run(&schema, query);
    assert_eq!(objects.told(), [""; 0]);
    assert_eq!(all.told(), expected);
}

/// The answers of a request without the extension are not for those with it.
#[test]
fn an_extension_that_comes_later_is_asked_then() {
    let (objects, all) = (Notes::default(), Notes::all());
    objects.disabled.store(true, Ordering::Relaxed);
    let schema = schema([objects.clone(), all.clone()]);
    let query = "{ count row { id } }";
    run(&schema, query);
    assert_eq!(all.told(), ["count", "row", "row.id"]);
    objects.disabled.store(false, Ordering::Relaxed);
    run(&schema, query);
    assert_eq!(objects.told(), ["row"]);
    assert_eq!(all.told(), ["count", "row", "row.id"]);
}
