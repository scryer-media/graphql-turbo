// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! A request through an `AnyExecutor` does what it does through the schema.
#![cfg(all(feature = "resolvers", feature = "dynamic-schema"))]

use std::sync::{Arc, Mutex};

use futures_util::{
    StreamExt,
    stream::{self, BoxStream, Stream},
};
use graphql_turbo::{
    extensions::{
        BoxFuture, Extension, ExtensionContext, ExtensionFactory, NextExecute, NextRequest,
        NextResolve, NextSubscribe, ResolveInfo,
    },
    *,
};

#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<String>>>);

impl Log {
    fn add(&self, what: String) {
        self.0.lock().unwrap().push(what);
    }
    fn take(&self) -> Vec<String> {
        std::mem::take(&mut *self.0.lock().unwrap())
    }
}

struct Noted(&'static str, Log);

impl ExtensionFactory for Noted {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(Self(self.0, self.1.clone()))
    }
}

impl Extension for Noted {
    fn request<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        next: NextRequest<'a>,
    ) -> BoxFuture<'a, Response> {
        Box::pin(async move {
            self.1
                .add(format!("{} request {:?}", self.0, ctx.data_opt::<u8>()));
            let mut response = next.run(ctx).await;
            self.1.add(format!("{} response", self.0));
            response.extensions.insert(self.0.to_string(), value!(1));
            response
        })
    }

    fn subscribe<'s>(
        &self,
        ctx: &ExtensionContext<'_>,
        stream: BoxStream<'s, Response>,
        next: NextSubscribe<'_>,
    ) -> BoxStream<'s, Response> {
        self.1
            .add(format!("{} subscribe {:?}", self.0, ctx.data_opt::<u8>()));
        next.run(ctx, stream)
    }

    fn execute<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        name: Option<&'a str>,
        next: NextExecute<'a>,
    ) -> BoxFuture<'a, Response> {
        Box::pin(async move {
            self.1.add(format!("{} execute {name:?}", self.0));
            next.run(ctx, name).await
        })
    }

    fn resolve<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        info: ResolveInfo<'a>,
        next: NextResolve<'a>,
    ) -> BoxFuture<'a, ServerResult<Option<Value>>> {
        Box::pin(async move {
            self.1.add(format!("{} resolve {}", self.0, info.name));
            next.run(ctx, info).await
        })
    }
}

struct Query;

#[Object]
impl Query {
    async fn seen(&self, ctx: &Context<'_>) -> Vec<Option<i64>> {
        vec![
            ctx.data_opt::<u8>().map(|n| i64::from(*n)),
            ctx.data_opt::<u16>().map(|n| i64::from(*n)),
        ]
    }
    async fn fails(&self) -> Option<Result<i32>> {
        Some(Err("no".into()))
    }
    async fn sum(&self, of: Vec<i32>) -> i32 {
        of.iter().sum()
    }
}

struct Numbers;

#[Subscription]
impl Numbers {
    async fn numbers(&self, ctx: &Context<'_>) -> impl Stream<Item = i32> {
        let from = ctx.data_opt::<u8>().copied().map_or(0, i32::from);
        stream::iter(from..from + 3)
    }
}

fn dynamic(log: &Log) -> dynamic::Schema {
    use dynamic::*;
    let root = Object::new("Query")
        .field(Field::new(
            "seen",
            TypeRef::named_list(TypeRef::INT),
            |ctx| {
                let seen = [
                    ctx.data_opt::<u8>().map(|n| i64::from(*n)),
                    ctx.data_opt::<u16>().map(|n| i64::from(*n)),
                ];
                FieldFuture::from_value(Some(value!([seen[0], seen[1]])))
            },
        ))
        .field(Field::new("fails", TypeRef::named(TypeRef::INT), |_| {
            FieldFuture::new(async { Err::<Option<Value>, _>(Error::new("no")) })
        }))
        .field(
            Field::new("sum", TypeRef::named_nn(TypeRef::INT), |ctx| {
                let of = ctx.args.get("of").unwrap().list().unwrap();
                let sum: i64 = of.iter().map(|n| n.i64().unwrap()).sum();
                FieldFuture::from_value(Some(value!(sum)))
            })
            .argument(InputValue::new(
                "of",
                TypeRef::named_nn_list_nn(TypeRef::INT),
            )),
        );
    let numbers = Subscription::new("Numbers").field(SubscriptionField::new(
        "numbers",
        TypeRef::named_nn(TypeRef::INT),
        |ctx| {
            let from = ctx.data_opt::<u8>().copied().map_or(0, i32::from);
            SubscriptionFieldFuture::new(async move {
                Ok(stream::iter(from..from + 3).map(|n| Ok(Value::from(n))))
            })
        },
    ));
    Schema::build("Query", None, Some("Numbers"))
        .register(root)
        .register(numbers)
        .data(7_u16)
        .extension(Noted("a", log.clone()))
        .extension(Noted("b", log.clone()))
        .limit_execution_errors(2)
        .limit_input_values(4)
        .finish()
        .unwrap()
}

/// All that a request leaves behind.
async fn trace(executor: &impl Executor, log: &Log) -> Vec<String> {
    let mut all = Vec::new();
    let mut note = |what: String| {
        all.append(&mut log.take());
        all.push(what);
    };
    let request = |query: &str| Request::new(query);
    for asked in [
        request("query A { seen }").data(1_u8),
        request("query A { seen }"),
        request("query A { seen }").data(1_u16),
        request("{ missing }"),
        request("{ a: fails b: fails c: fails }"),
        request("{ sum(of: [1, 2, 3]) }"),
    ] {
        note(format!("{:?}", executor.execute(asked).await));
    }
    // What the requests of a batch may use up is shared.
    for query in [
        "{ a: fails b: fails }",
        "{ sum(of: [1, 2]) }",
        "{ seen }",
        "{ missing }",
    ] {
        let batch = (0..3u8).map(|n| request(query).data(n)).collect();
        let response = executor.execute_batch(BatchRequest::Batch(batch)).await;
        note(format!("{response:?}"));
    }
    let single = executor.execute_batch(request("{ seen }").data(9_u8).into());
    note(format!("{:?}", single.await));
    let mut session = Data::default();
    session.insert(3_u8);
    let session = Arc::new(session);
    for asked in [
        request("subscription S { numbers }"),
        request("subscription S { numbers }").data(5_u8),
        request("{ seen }"),
        request("subscription { missing }"),
    ] {
        let mut stream = executor.execute_stream(asked, Some(session.clone()));
        while let Some(response) = stream.next().await {
            note(format!("{response:?}"));
        }
        note("end".to_string());
    }
    all
}

#[tokio::test]
async fn an_executor_without_its_type_does_the_same() {
    let log = Log::default();
    let schema = Schema::build(Query, EmptyMutation, Numbers)
        .data(7_u16)
        .extension(Noted("a", log.clone()))
        .extension(Noted("b", log.clone()))
        .limit_execution_errors(2)
        .limit_input_values(4)
        .finish()
        .unwrap();
    let typed = trace(&schema, &log).await;
    assert!(typed.len() > 100, "{typed:#?}");
    let erased = schema.into_any();
    assert_eq!(trace(&erased, &log).await, typed);
    assert_eq!(trace(&erased.into_any(), &log).await, typed);

    let schema = dynamic(&log);
    let typed = trace(&schema, &log).await;
    assert!(typed.len() > 100, "{typed:#?}");
    assert_eq!(trace(&schema.into_any(), &log).await, typed);
}
