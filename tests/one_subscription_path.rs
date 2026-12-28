// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! A subscription goes the same way through a schema of Rust types and through one that
//! was made at run time.

#![cfg(feature = "dynamic-schema")]

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};

use futures_util::{
    FutureExt, Stream, StreamExt,
    future::{BoxFuture, pending},
    stream,
};
use graphql_turbo::{
    AnyExecutor, Context, Error, ErrorCode, Executor, Guard, PathSegment, Pos, Request, Response,
    Result, ServerError, ValidationMode, ValidationResult, Value,
    dynamic::{
        Field, FieldFuture, FieldValue, InputValue, Object, Subscription, SubscriptionField,
        SubscriptionFieldFuture, TypeRef,
    },
    extensions::{Extension, ExtensionContext, ExtensionFactory, NextExecute, NextValidation},
    value,
};

/// How often a resolver ran that was not to.
#[derive(Clone, Default)]
struct Ran(Arc<AtomicUsize>);

impl Ran {
    fn note(ctx: &Context<'_>) {
        let ran = ctx.data_opt::<Self>().expect("the request has it");
        ran.0.fetch_add(1, Ordering::Relaxed);
    }
}

/// What the stream of a resolver owns.
#[derive(Clone)]
struct Source(Arc<()>);

/// A request that has it passes the guards.
struct Key;

fn has_key(ctx: &Context<'_>) -> Result<()> {
    match ctx.data_opt::<Key>() {
        Some(Key) => Ok(()),
        None => Err(Error::coded(ErrorCode::OperationNotSupported, "closed")),
    }
}

struct HasKey;

impl Guard for HasKey {
    async fn check(&self, ctx: &Context<'_>) -> Result<()> {
        has_key(ctx)
    }
}

fn never(_: &Context<'_>) -> bool {
    false
}

struct Query;

#[graphql_turbo::Object]
impl Query {
    async fn value(&self) -> i32 {
        0
    }
}

/// The number of an event. The second one cannot be answered.
#[derive(Clone, Copy)]
struct Row(i32);

impl Row {
    fn answer(self) -> Result<i32> {
        match self.0 {
            2 => Err(Error::new("no")),
            number => Ok(number),
        }
    }
}

#[graphql_turbo::Object]
impl Row {
    async fn value(&self) -> Result<i32> {
        self.answer()
    }

    async fn waits(&self) -> i32 {
        pending().await
    }
}

struct Root;

#[graphql_turbo::Subscription(name = "Subscription")]
impl Root {
    async fn ticks(&self) -> impl Stream<Item = i32> + use<> {
        stream::iter([1, 2])
    }

    async fn rows(&self) -> impl Stream<Item = Row> + use<> {
        stream::iter([1, 2, 3].map(Row))
    }

    async fn maybe_rows(&self) -> impl Stream<Item = Option<Row>> + use<> {
        stream::iter([1, 2, 3].map(|number| Some(Row(number))))
    }

    async fn breaks(&self) -> impl Stream<Item = Result<i32>> + use<> {
        stream::iter([Ok(1), Err("broken".into()), Ok(3)])
    }

    async fn maybe_breaks(&self) -> impl Stream<Item = Result<Option<i32>>> + use<> {
        stream::iter([Ok(Some(1)), Err("broken".into()), Ok(Some(3))])
    }

    async fn none(&self) -> impl Stream<Item = Option<i32>> + use<> {
        stream::iter([None])
    }

    async fn never_starts(&self) -> Result<stream::Empty<i32>> {
        Err("no stream".into())
    }

    #[graphql(guard = "HasKey")]
    async fn guarded(&self, ctx: &Context<'_>) -> impl Stream<Item = i32> + use<> {
        Ran::note(ctx);
        stream::iter([1])
    }

    #[graphql(visible = "never")]
    async fn hidden(&self) -> impl Stream<Item = i32> + use<> {
        stream::iter([1])
    }

    async fn checked(
        &self,
        ctx: &Context<'_>,
        #[graphql(validator(maximum = 2))] first: i32,
    ) -> impl Stream<Item = i32> + use<> {
        Ran::note(ctx);
        stream::iter([first])
    }

    #[graphql(guard = "HasKey")]
    async fn guarded_and_checked(
        &self,
        ctx: &Context<'_>,
        #[graphql(validator(maximum = 2))] first: i32,
    ) -> impl Stream<Item = i32> + use<> {
        Ran::note(ctx);
        stream::iter([first])
    }

    async fn held(&self, ctx: &Context<'_>) -> impl Stream<Item = Row> + use<> {
        let source = ctx.data_unchecked::<Source>().clone();
        stream::iter([Row(1)])
            .chain(stream::pending())
            .inspect(move |_| _ = &source)
    }
}

/// A field whose stream has these events.
fn events<const N: usize>(
    name: &str,
    ty: TypeRef,
    events: fn() -> [Result<FieldValue<'static>>; N],
) -> SubscriptionField {
    SubscriptionField::new(name, ty, move |_| {
        SubscriptionFieldFuture::new(async move { Ok(stream::iter(events())) })
    })
}

/// A field whose resolver is not to run.
fn unreached(name: &str) -> SubscriptionField {
    SubscriptionField::new(name, TypeRef::named_nn(TypeRef::INT), |ctx| {
        Ran::note(ctx.ctx);
        SubscriptionFieldFuture::new(async { Ok(stream::iter([Ok(Value::from(1))])) })
    })
}

fn row(number: i32) -> Result<FieldValue<'static>> {
    Ok(FieldValue::owned_any(Row(number)))
}

fn number(number: i32) -> Result<FieldValue<'static>> {
    Ok(FieldValue::value(number))
}

fn objects() -> [Object; 2] {
    let int = || TypeRef::named_nn(TypeRef::INT);
    let query = Object::new("Query").field(Field::new("value", int(), |_| {
        FieldFuture::from_value(Some(Value::from(0)))
    }));
    let row = Object::new("Row")
        .field(Field::new("value", int(), |ctx| {
            FieldFuture::new(async move {
                let row = ctx.parent_value.try_downcast_ref::<Row>()?;
                Ok(Some(Value::from(row.answer()?)))
            })
        }))
        .field(Field::new("waits", int(), |_| {
            FieldFuture::new(async { Ok(Some(pending::<Value>().await)) })
        }));
    [query, row]
}

fn root() -> Subscription {
    let int = || TypeRef::named_nn(TypeRef::INT);
    let rows = || [row(1), row(2), row(3)];
    let breaks = || [number(1), Err("broken".into()), number(3)];
    let never_starts = SubscriptionField::new("neverStarts", int(), |_| {
        SubscriptionFieldFuture::new(async {
            Err::<stream::Empty<Result<Value>>, _>("no stream".into())
        })
    });
    let first = || {
        InputValue::new("first", int())
            .validator(|value: &i32| graphql_turbo::validators::maximum(value, 2))
    };
    let held = SubscriptionField::new("held", TypeRef::named_nn("Row"), |ctx| {
        let source = ctx.data_unchecked::<Source>().clone();
        let rows = stream::iter([row(1)]).chain(stream::pending());
        let rows = rows.inspect(move |_| _ = &source);
        SubscriptionFieldFuture::new(async { Ok(rows) })
    });
    Subscription::new("Subscription")
        .field(events("ticks", int(), || [number(1), number(2)]))
        .field(events("rows", TypeRef::named_nn("Row"), rows))
        .field(events("maybeRows", TypeRef::named("Row"), rows))
        .field(events("breaks", int(), breaks))
        .field(events("maybeBreaks", TypeRef::named(TypeRef::INT), breaks))
        .field(events("none", TypeRef::named(TypeRef::INT), || {
            [Ok(FieldValue::NULL)]
        }))
        .field(never_starts)
        .field(unreached("guarded").guard(has_key))
        .field(events("hidden", int(), || [number(1)]).visible(never))
        .field(unreached("checked").argument(first()))
        .field(
            unreached("guardedAndChecked")
                .argument(first())
                .guard(has_key),
        )
        .field(held)
}

/// A schema of each kind, on whose builder the same is called.
macro_rules! both {
    ($($setters:tt)*) => {
        [
            graphql_turbo::Schema::build(Query, graphql_turbo::EmptyMutation, Root)
                $($setters)*
                .finish()
                .unwrap()
                .into_any(),
            objects()
                .into_iter()
                .fold(
                    graphql_turbo::dynamic::Schema::build("Query", None, Some("Subscription")),
                    graphql_turbo::dynamic::SchemaBuilder::register,
                )
                .register(root())
                $($setters)*
                .finish()
                .unwrap()
                .into_any(),
        ]
    };
}

/// Lets each document pass, and counts the events.
#[derive(Clone, Default)]
struct Watch {
    checks_nothing: bool,
    /// The data of each event, and how many errors it has.
    events: Arc<Mutex<Vec<(Value, usize)>>>,
}

impl Watch {
    fn unchecked() -> Self {
        Self {
            checks_nothing: true,
            ..Default::default()
        }
    }
}

impl ExtensionFactory for Watch {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(self.clone())
    }
}

impl Extension for Watch {
    fn validation<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        next: NextValidation<'a>,
    ) -> BoxFuture<'a, Result<ValidationResult, Vec<ServerError>>> {
        Box::pin(async move {
            if self.checks_nothing {
                return Ok(ValidationResult::default());
            }
            next.run(ctx).await
        })
    }

    fn execute<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        operation_name: Option<&'a str>,
        next: NextExecute<'a>,
    ) -> BoxFuture<'a, Response> {
        Box::pin(async move {
            let response = next.run(ctx, operation_name).await;
            let event = (response.data.clone(), response.errors.len());
            self.events.lock().unwrap().push(event);
            response
        })
    }
}

async fn run(schema: &AnyExecutor, request: impl Into<Request>) -> Vec<Response> {
    schema.execute_stream(request.into(), None).collect().await
}

/// The data of a response and, for each error, its message and the way to it.
type Seen = (Value, Vec<(String, String)>);

fn seen(response: Response) -> Seen {
    let errors = response.errors.into_iter().map(|err| {
        let path = err.path().iter().map(|segment| match segment {
            PathSegment::Field(name) => name.clone(),
            PathSegment::Index(index) => index.to_string(),
        });
        let path = path.collect::<Vec<_>>().join(".");
        (err.message, path)
    });
    let errors = errors.collect();
    (response.data, errors)
}

fn fine(data: Value) -> Seen {
    (data, Vec::new())
}

fn failed(data: Value, message: &str, path: &str) -> Seen {
    (data, vec![(message.to_owned(), path.to_owned())])
}

async fn is_answered(schemas: [AnyExecutor; 2], query: &str, expected: &[Seen]) {
    for schema in schemas {
        let responses = run(&schema, query).await;
        let responses: Vec<_> = responses.into_iter().map(seen).collect();
        assert_eq!(responses, expected, "{query}");
    }
}

#[tokio::test]
async fn a_field_that_is_not_there_is_an_error() {
    const MESSAGE: &str = r#"Cannot query field "nothing" on type "Subscription"."#;
    let query = "subscription { it: nothing }";
    let expected = [failed(Value::Null, MESSAGE, "it")];
    is_answered(both!(.extension(Watch::unchecked())), query, &expected).await;
    for schema in both!(.extension(Watch::unchecked())) {
        let responses = run(&schema, query).await;
        assert_eq!(
            responses[0].errors[0].code,
            Some(ErrorCode::ValidationFailed)
        );
    }
    // The checks have it as an error of the document, without a path.
    for schema in both!() {
        let responses = run(&schema, query).await;
        assert_eq!(responses.len(), 1);
        assert_eq!(responses[0].data, Value::Null);
        assert_eq!(responses[0].errors[0].path(), []);
    }
}

#[tokio::test]
async fn an_error_in_an_event_is_only_of_that_event() {
    let query = "subscription { it: maybeRows { value } }";
    let expected = [
        fine(value!({ "it": { "value": 1 } })),
        failed(value!({ "it": null }), "no", "it.value"),
        fine(value!({ "it": { "value": 3 } })),
    ];
    is_answered(both!(), query, &expected).await;

    let query = "subscription { it: rows { value } }";
    let expected = [
        fine(value!({ "it": { "value": 1 } })),
        failed(Value::Null, "no", "it.value"),
        fine(value!({ "it": { "value": 3 } })),
    ];
    is_answered(both!(), query, &expected).await;
}

#[tokio::test]
async fn an_error_of_the_stream_is_the_last_event() {
    let expected = |data| [fine(value!({ "it": 1 })), failed(data, "broken", "it")];
    let query = "subscription { it: maybeBreaks }";
    is_answered(both!(), query, &expected(value!({ "it": null }))).await;
    let query = "subscription { it: breaks }";
    is_answered(both!(), query, &expected(Value::Null)).await;
}

#[tokio::test]
async fn a_stream_that_never_starts_is_one_error() {
    let expected = [failed(Value::Null, "no stream", "it")];
    is_answered(both!(), "subscription { it: neverStarts }", &expected).await;
}

#[tokio::test]
async fn what_is_refused_does_not_run() {
    let ran = Ran::default();
    for schema in both!() {
        for (query, code) in [
            ("subscription { guarded }", ErrorCode::OperationNotSupported),
            (
                "subscription { checked(first: 3) }",
                ErrorCode::ValueTooLarge,
            ),
        ] {
            let responses = run(&schema, Request::new(query).data(ran.clone())).await;
            assert_eq!(responses.len(), 1, "{query}");
            assert_eq!(responses[0].data, Value::Null, "{query}");
            assert_eq!(responses[0].errors.len(), 1, "{query}");
            assert_eq!(responses[0].errors[0].code, Some(code), "{query}");
        }
        assert_eq!(ran.0.load(Ordering::Relaxed), 0);
        // It is counted if it runs.
        let request = Request::new("subscription { checked(first: 1) }").data(ran.clone());
        assert!(run(&schema, request).await[0].is_ok());
        assert_eq!(ran.0.swap(0, Ordering::Relaxed), 1);
    }
}

/// Who is refused is not told what is wrong with the arguments.
#[tokio::test]
async fn a_guard_is_asked_before_the_arguments_are_read() {
    let ran = Ran::default();
    let query = "subscription { it: guardedAndChecked(first: 3) }";
    for schema in both!() {
        let request = || Request::new(query).data(ran.clone());
        for (request, code, column) in [
            (request(), ErrorCode::OperationNotSupported, 16),
            (request().data(Key), ErrorCode::ValueTooLarge, 45),
        ] {
            let responses = run(&schema, request).await;
            assert_eq!(responses.len(), 1);
            assert_eq!(responses[0].errors.len(), 1);
            let error = &responses[0].errors[0];
            assert_eq!(error.code, Some(code));
            assert_eq!(error.path(), [PathSegment::Field("it".to_owned())]);
            assert_eq!(error.locations(), [Pos { line: 1, column }]);
        }
        assert_eq!(ran.0.load(Ordering::Relaxed), 0);
        let request = Request::new("subscription { guardedAndChecked(first: 1) }");
        let request = request.data(ran.clone()).data(Key);
        assert!(run(&schema, request).await[0].is_ok());
        assert_eq!(ran.0.swap(0, Ordering::Relaxed), 1);
    }
}

#[tokio::test]
async fn introspection_leaves_out_a_field_that_is_not_visible() {
    let query = "{ __schema { subscriptionType { fields { name } } } }";
    for schema in both!() {
        let response = schema.execute(query.into()).await;
        assert_eq!(response.errors, []);
        let data = serde_json::to_value(&response.data).unwrap();
        let fields = data["__schema"]["subscriptionType"]["fields"].as_array();
        let names: Vec<_> = fields.unwrap().iter().map(|field| &field["name"]).collect();
        assert!(names.contains(&&"guarded".into()), "{names:?}");
        assert!(!names.contains(&&"hidden".into()), "{names:?}");
    }
}

#[tokio::test]
async fn an_extension_sees_each_event() {
    let watch = Watch::default();
    for schema in both!(.extension(watch.clone())) {
        run(&schema, "subscription { maybeRows { value } }").await;
        let events = std::mem::take(&mut *watch.events.lock().unwrap());
        assert_eq!(
            events,
            [
                (value!({ "maybeRows": { "value": 1 } }), 0),
                (value!({ "maybeRows": null }), 1),
                (value!({ "maybeRows": { "value": 3 } }), 0),
            ]
        );
    }
}

#[tokio::test]
async fn a_subscription_has_one_field() {
    const SEVERAL: &str = "An anonymous subscription must select only one root field.";
    const NAME: &str = "Unknown field \"__typename\" on type \"Subscription\".";
    for (query, message) in [
        ("subscription { ticks other: ticks }", SEVERAL),
        (
            "subscription { ticks ...F } fragment F on Subscription { breaks }",
            SEVERAL,
        ),
        ("subscription { __typename }", NAME),
    ] {
        for mode in [ValidationMode::Strict, ValidationMode::Fast] {
            for schema in both!(.validation_mode(mode)) {
                let responses = run(&schema, query).await;
                assert_eq!(responses.len(), 1, "{query}");
                assert_eq!(responses[0].data, Value::Null, "{query}");
                assert_eq!(responses[0].errors[0].message, message, "{query}");
            }
        }
    }
}

/// All of an event counts, and all of it once.
#[tokio::test]
async fn an_event_may_be_as_long_as_the_limit() {
    for (query, data) in [
        ("subscription { it: ticks }", r#"{"it":1}"#),
        (
            "subscription { it: rows { value } }",
            r#"{"it":{"value":1}}"#,
        ),
        ("subscription { it: none }", r#"{"it":null}"#),
    ] {
        for schema in both!(.limit_response_bytes(data.len())) {
            let first = run(&schema, query).await.swap_remove(0);
            assert_eq!(first.errors, [], "{query}");
            assert_eq!(serde_json::to_string(&first.data).unwrap(), data);
        }
        for schema in both!(.limit_response_bytes(data.len() - 1)) {
            let first = run(&schema, query).await.swap_remove(0);
            assert_eq!(first.data, Value::Null, "{query}");
            let code = first.errors[0].code;
            assert_eq!(code, Some(ErrorCode::ResponseTooLarge), "{query}");
        }
    }
}

/// Where an extension lets several pass, each has its events, and one that is not there
/// does not end the others.
#[tokio::test]
async fn fields_that_an_extension_lets_pass_go_on_together() {
    for schema in both!(.extension(Watch::unchecked())) {
        let query = "subscription { ticks other: ticks nothing }";
        let responses = run(&schema, query).await;
        let (failed, answered): (Vec<_>, Vec<_>) =
            responses.into_iter().partition(Response::is_err);
        assert_eq!(failed.len(), 1);
        assert_eq!(failed[0].errors[0].code, Some(ErrorCode::ValidationFailed));
        // Those of one field are in their order.
        for key in ["ticks", "other"] {
            let of_it = answered.iter().filter_map(|response| {
                let data = serde_json::to_value(&response.data).unwrap();
                data.get(key).cloned()
            });
            assert_eq!(of_it.collect::<Vec<_>>(), [1, 2]);
        }
        assert_eq!(answered.len(), 4);
    }
}

#[test]
fn a_subscription_that_is_dropped_drops_its_source() {
    for schema in both!() {
        // Between two events, and while something in one still waits.
        for (query, is_answered) in [
            ("subscription { held { value } }", true),
            ("subscription { held { waits } }", false),
        ] {
            let source = Source(Arc::new(()));
            let left = Arc::downgrade(&source.0);
            let request = Request::new(query).data(source);
            let mut responses = schema.execute_stream(request, None);
            if is_answered {
                let first = responses.next().now_or_never().unwrap().unwrap();
                assert_eq!(first.data, value!({ "held": { "value": 1 } }));
            }
            assert!(responses.next().now_or_never().is_none(), "{query}");
            assert!(left.upgrade().is_some(), "{query}");
            drop(responses);
            assert!(left.upgrade().is_none(), "{query}");
        }
    }
}
