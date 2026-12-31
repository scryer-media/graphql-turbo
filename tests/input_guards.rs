// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Guards on fields of input objects: one that refuses stops the resolver of the field that
//! takes the argument, whichever kind of field that is.

#![cfg(feature = "resolvers")]

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};

use futures_util::{Stream, StreamExt, future::BoxFuture, stream};
use graphql_turbo::{
    extensions::{Extension, ExtensionContext, ExtensionFactory, NextResolve, ResolveInfo},
    *,
};

/// What the guards and the resolvers write down.
#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<String>>>);

impl Log {
    fn add(&self, what: impl Into<String>) {
        self.0.lock().unwrap().push(what.into());
    }

    fn take(&self) -> Vec<String> {
        std::mem::take(&mut *self.0.lock().unwrap())
    }
}

/// The name of the guard that refuses.
struct Refuses(&'static str);

struct Ask(&'static str);

impl Guard for Ask {
    async fn check(&self, ctx: &Context<'_>) -> Result<()> {
        // It really waits.
        tokio::task::yield_now().await;
        ctx.data::<Log>()?.add(format!("ask {}", self.0));
        match ctx.data_opt::<Refuses>() {
            Some(Refuses(name)) if *name == self.0 => Err(format!("no {name}").into()),
            _ => Ok(()),
        }
    }
}

fn ran(ctx: &Context<'_>) -> i32 {
    ctx.data_unchecked::<Log>().add("resolve");
    1
}

#[derive(InputObject, Clone)]
struct Filter {
    name: Option<String>,
    #[graphql(guard = r#"Ask("secret")"#)]
    secret: Option<bool>,
    #[graphql(guard = r#"Ask("many")"#, default = 5, name = "most")]
    many: i32,
    /// It leads to itself.
    inner: Option<Box<Filter>>,
    all: Option<Vec<Vec<Filter>>>,
}

#[derive(OneofObject)]
enum By {
    #[graphql(guard = r#"Ask("id")"#)]
    Id(ID),
    Name(String),
    Filter(Filter),
}

/// It has the guarded fields as its own.
#[derive(InputObject)]
struct Page {
    size: Option<i32>,
    #[graphql(flatten)]
    filter: Filter,
}

/// No static table can tell of this one.
#[derive(InputObject)]
#[graphql(concrete(name = "RangeInt", params(i32)))]
struct Range<T: InputType> {
    low: Option<T>,
    #[graphql(guard = r#"Ask("high")"#)]
    high: Option<T>,
}

/// One guard is for the field of the output and that of the input.
#[derive(SimpleObject, InputObject)]
#[graphql(input_name = "BothInput")]
struct Both {
    open: Option<i32>,
    #[graphql(guard = r#"Ask("both")"#)]
    closed: Option<i32>,
}

/// It is only in the resolver of an entity, so it is not in the schema.
#[derive(InputObject)]
struct Hidden {
    #[graphql(guard = r#"Ask("hidden")"#)]
    region: Option<String>,
    inner: Option<Filter>,
}

#[derive(SimpleObject)]
struct Thing {
    id: ID,
}

#[derive(SimpleObject)]
struct Stock {
    id: ID,
}

/// It is the key of an entity.
#[derive(InputObject)]
struct Place {
    code: String,
    #[graphql(guard = r#"Ask("region")"#)]
    region: Option<String>,
}

#[derive(SimpleObject)]
struct Area {
    code: String,
}

#[derive(SimpleObject)]
#[graphql(complex)]
struct Item {
    id: i32,
}

#[ComplexObject(guard = r#"Ask("complex")"#)]
impl Item {
    async fn added(&self, ctx: &Context<'_>, _filter: Option<Filter>) -> Option<i32> {
        Some(ran(ctx))
    }

    #[graphql(batch)]
    async fn together(
        items: &[&Self],
        ctx: &Context<'_>,
        _filter: Option<Filter>,
    ) -> Vec<Option<i32>> {
        ran(ctx);
        items.iter().map(|item| Some(item.id)).collect()
    }

    #[graphql(batch, guard = r#"Ask("own of batch")"#, skip_object_guard)]
    async fn guarded_together(
        items: &[&Self],
        ctx: &Context<'_>,
        _filter: Option<Filter>,
    ) -> Vec<Option<i32>> {
        ran(ctx);
        items.iter().map(|item| Some(item.id)).collect()
    }
}

struct Part;

#[Object]
impl Part {
    async fn of_part(&self, ctx: &Context<'_>, _filter: Option<Filter>) -> Option<i32> {
        Some(ran(ctx))
    }
}

struct Query;

#[Object(guard = r#"Ask("type")"#)]
impl Query {
    #[graphql(guard = r#"Ask("field")"#)]
    async fn find(&self, ctx: &Context<'_>, _filter: Option<Filter>) -> Option<i32> {
        Some(ran(ctx))
    }

    fn sync(&self, ctx: &Context<'_>, _filter: Option<Filter>) -> Option<i32> {
        Some(ran(ctx))
    }

    async fn list(&self, ctx: &Context<'_>, _filter: Option<Filter>) -> Option<Vec<i32>> {
        ran(ctx);
        Some(vec![1, 2])
    }

    async fn by(&self, ctx: &Context<'_>, _by: By) -> Option<i32> {
        Some(ran(ctx))
    }

    async fn page(&self, ctx: &Context<'_>, _page: Page) -> Option<i32> {
        Some(ran(ctx))
    }

    async fn flat(
        &self,
        ctx: &Context<'_>,
        #[graphql(flatten)] _filter: Filter,
        _filters: Option<Vec<Filter>>,
    ) -> Option<i32> {
        Some(ran(ctx))
    }

    async fn range(&self, ctx: &Context<'_>, _range: Range<i32>) -> Option<i32> {
        Some(ran(ctx))
    }

    async fn both(&self, ctx: &Context<'_>, both: Option<Both>) -> Option<Both> {
        ran(ctx);
        both
    }

    #[graphql(skip_object_guard)]
    async fn plain(&self, ctx: &Context<'_>) -> Option<i32> {
        Some(ran(ctx))
    }

    #[graphql(skip_object_guard)]
    async fn items(&self) -> Vec<Item> {
        vec![Item { id: 1 }, Item { id: 2 }]
    }

    #[graphql(skip_object_guard)]
    async fn item(&self) -> Item {
        Item { id: 1 }
    }

    #[graphql(flatten)]
    async fn part(&self) -> Part {
        Part
    }

    #[graphql(entity)]
    async fn thing(
        &self,
        ctx: &Context<'_>,
        #[graphql(key)] id: ID,
        _filter: Option<Filter>,
        _hidden: Option<Vec<Hidden>>,
    ) -> Thing {
        ran(ctx);
        Thing { id }
    }

    #[graphql(entity, batch, guard = r#"Ask("own")"#)]
    async fn stocks(
        &self,
        ctx: &Context<'_>,
        #[graphql(key, name = "id")] ids: Vec<ID>,
        #[graphql(name = "filter")] _filters: Vec<Option<Filter>>,
        #[graphql(name = "hidden")] _hidden: Vec<Option<Hidden>>,
    ) -> Vec<Stock> {
        ran(ctx);
        ids.into_iter().map(|id| Stock { id }).collect()
    }

    #[graphql(entity, batch)]
    async fn areas(
        &self,
        ctx: &Context<'_>,
        #[graphql(name = "place")] places: Vec<Place>,
    ) -> Vec<Area> {
        ran(ctx);
        let areas = places.into_iter().map(|Place { code, region }| Area {
            code: format!("{code}{}", region.unwrap_or_default()),
        });
        areas.collect()
    }
}

struct Subscription;

#[Subscription]
impl Subscription {
    #[graphql(guard = r#"Ask("field")"#)]
    async fn events(
        &self,
        ctx: &Context<'_>,
        _filter: Option<Filter>,
    ) -> impl Stream<Item = i32> + use<> {
        ran(ctx);
        stream::iter([1, 2])
    }
}

struct Traced;

impl CustomDirective for Traced {
    fn resolve_field<'a>(
        &'a self,
        ctx: &'a Context<'_>,
        resolve: ResolveFut<'a>,
    ) -> BoxFuture<'a, ServerResult<Option<Value>>> {
        ctx.data_unchecked::<Log>().add("directive");
        Box::pin(resolve)
    }
}

#[Directive(location = "Field")]
fn traced(_filter: Filter) -> impl CustomDirective {
    Traced
}

fn schema() -> Schema<Query, EmptyMutation, Subscription> {
    Schema::build(Query, EmptyMutation, Subscription)
        .directive(traced)
        .finish()
        .unwrap()
}

/// What was asked and called, and the response.
async fn run(request: impl Into<Request>, refuses: &'static str) -> (Vec<String>, Response) {
    let log = Log::default();
    let request = request.into().data(log.clone()).data(Refuses(refuses));
    let response = schema().execute(request).await;
    (log.take(), response)
}

fn strings(all: &[&str]) -> Vec<String> {
    all.iter().map(ToString::to_string).collect()
}

/// The query is resolved after these were asked.
async fn asks(request: impl Into<Request>, asked: &[&str]) {
    let (log, response) = run(request, "").await;
    assert_eq!(response.errors, [], "{asked:?}");
    assert_eq!(log, strings(asked));
}

/// The guard `refuses`, which is the last that is asked, and the resolver does not run. The
/// error is that of the field.
async fn stops(request: impl Into<Request>, refuses: &'static str, asked: &[&str], at: Value) {
    let (log, response) = run(request, refuses).await;
    assert_eq!(log, strings(asked), "{:?}", response.errors);
    assert_eq!(response.errors.len(), 1, "{:?}", response.errors);
    let error = &response.errors[0];
    assert_eq!(error.message, format!("no {refuses}"));
    let path = error.path().iter().map(|part| match part {
        PathSegment::Field(name) => Value::from(name.as_str()),
        PathSegment::Index(at) => Value::from(*at),
    });
    assert_eq!(Value::List(path.collect()), at);
    assert_eq!(error.locations().len(), 1);
}

#[tokio::test]
async fn it_is_asked_if_the_field_is_given() {
    asks("{ sync }", &["ask type", "resolve"]).await;
    // Neither what is left out nor a default asks.
    asks(
        r#"{ sync(filter: { name: "a" }) }"#,
        &["ask type", "resolve"],
    )
    .await;
    let query = "{ sync(filter: { secret: true }) }";
    asks(query, &["ask type", "ask secret", "resolve"]).await;
    asks(
        "{ sync(filter: { secret: null, most: 5 }) }",
        &["ask type", "ask secret", "ask many", "resolve"],
    )
    .await;
    stops(
        query,
        "secret",
        &["ask type", "ask secret"],
        value!(["sync"]),
    )
    .await;
}

#[tokio::test]
async fn it_is_after_the_guard_of_the_type_and_before_that_of_the_field() {
    let query = "{ a: find(filter: { secret: true, most: 1 }) }";
    let all = ["ask type", "ask secret", "ask many", "ask field", "resolve"];
    asks(query, &all).await;
    for (asked, refuses) in ["type", "secret", "many", "field"].into_iter().enumerate() {
        stops(query, refuses, &all[..=asked], value!(["a"])).await;
    }
}

#[tokio::test]
async fn it_is_found_at_any_depth() {
    for filter in [
        "{ inner: { inner: { secret: true } } }",
        "{ all: [[], [{}, { inner: { secret: true } }]] }",
        // One value is a list of one.
        "{ all: { secret: true } }",
    ] {
        let query = format!("{{ find(filter: {filter}) }}");
        let asked = ["ask type", "ask secret"];
        stops(&*query, "secret", &asked, value!(["find"])).await;
    }
    // Each is asked once for a field, however often it is given.
    asks(
        "{ sync(filter: { secret: true, all: [{ secret: true }, { most: 1, secret: false }] }) }",
        &["ask type", "ask secret", "ask many", "resolve"],
    )
    .await;
}

#[tokio::test]
async fn it_is_found_in_variables() {
    let whole = "query($filter: Filter) { find(filter: $filter) }";
    let field = "query($it: Boolean) { find(filter: { inner: { secret: $it } }) }";
    let item = "query($it: Filter!) { find(filter: { all: [[$it]] }) }";
    let request =
        |query: &str, variables| Request::new(query).variables(Variables::from_value(variables));
    let secret = value!({ "secret": true });
    let asked = ["ask type", "ask secret"];
    for request in [
        request(whole, value!({ "filter": secret.clone() })),
        request(
            whole,
            value!({ "filter": { "all": [[{ "inner": secret.clone() }]] } }),
        ),
        request(field, value!({ "it": false })),
        request(field, value!({ "it": null })),
        request(item, value!({ "it": secret })),
    ] {
        stops(request, "secret", &asked, value!(["find"])).await;
    }
    // The default of a variable is in the request.
    let query = "query($filter: Filter = { secret: true }) { find(filter: $filter) }";
    stops(query, "secret", &asked, value!(["find"])).await;
    // A variable without a value is no value.
    let nothing = ["ask type", "ask field", "resolve"];
    asks(field, &nothing).await;
    asks(whole, &nothing).await;
}

/// A variable is looked into once, so a short query cannot make this take long.
#[tokio::test]
async fn a_variable_that_is_used_often() {
    let uses = "{ inner: $it }, ".repeat(500);
    let query = format!("query($it: Filter) {{ find(filter: {{ all: [[{uses}]] }}) }}");
    let many: Vec<_> = (0..100).map(|_| value!({ "most": 1 })).collect();
    let variables = value!({ "it": { "all": [many], "secret": true } });
    let log = Log::default();
    let request = Request::new(query)
        .variables(Variables::from_value(variables))
        .data(log.clone())
        .data(Refuses("many"));
    // Reading the argument is what this limit is for, and that is not what is tested.
    let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
        .limit_input_values(10_000_000)
        .finish()
        .unwrap();
    let response = schema.execute(request).await;
    assert_eq!(response.errors[0].message, "no many");
    assert_eq!(log.take(), strings(&["ask type", "ask secret", "ask many"]));
}

/// What is in a variable is asked in the order that it would have in the query itself, also
/// for a second field that gives it.
#[tokio::test]
async fn the_order_is_that_without_a_variable() {
    let inside = "{ all: IT, inner: { inner: { most: 1 } } }";
    let literal = inside.replace("IT", "[[{ secret: true }]]");
    let variable = inside.replace("IT", "$it");
    let once = ["ask type", "ask many", "ask secret", "ask field", "resolve"];
    asks(format!("{{ find(filter: {literal}) }}"), &once).await;
    let find = format!("find(filter: {variable})");
    let query = format!("query($it: [[Filter!]!]) {{ {find} again: {find} }}");
    let variables = value!({ "it": [[{ "secret": true }]] });
    let request = Request::new(query).variables(Variables::from_value(variables));
    // Both wait at the same time.
    let (mut log, response) = run(request, "").await;
    assert_eq!(response.errors, []);
    log.retain(|it| ["ask many", "ask secret"].contains(&it.as_str()));
    assert_eq!(log, ["ask many", "ask many", "ask secret", "ask secret"]);
}

#[tokio::test]
async fn a_variant_of_a_oneof_object() {
    asks(r#"{ by(by: { name: "a" }) }"#, &["ask type", "resolve"]).await;
    let query = r#"{ by(by: { id: "a" }) }"#;
    stops(query, "id", &["ask type", "ask id"], value!(["by"])).await;
    let query = "{ by(by: { filter: { secret: true } }) }";
    stops(query, "secret", &["ask type", "ask secret"], value!(["by"])).await;
}

#[tokio::test]
async fn fields_that_are_flat() {
    asks("{ page(page: { size: 1 }) }", &["ask type", "resolve"]).await;
    let asked = ["ask type", "ask secret"];
    let query = "{ page(page: { size: 1, secret: true }) }";
    stops(query, "secret", &asked, value!(["page"])).await;
    // These are arguments then.
    asks(r#"{ flat(name: "a") }"#, &["ask type", "resolve"]).await;
    stops("{ flat(secret: true) }", "secret", &asked, value!(["flat"])).await;
    let query = "{ flat(inner: { secret: true }) }";
    stops(query, "secret", &asked, value!(["flat"])).await;
    let query = "{ flat(filters: [{ secret: true }]) }";
    stops(query, "secret", &asked, value!(["flat"])).await;
}

#[tokio::test]
async fn a_type_without_a_table() {
    asks("{ range(range: { low: 1 }) }", &["ask type", "resolve"]).await;
    let query = "{ range(range: { high: 1 }) }";
    stops(query, "high", &["ask type", "ask high"], value!(["range"])).await;
}

#[tokio::test]
async fn a_type_that_is_an_output_too() {
    asks(
        "{ both(both: { open: 1 }) { open } }",
        &["ask type", "resolve"],
    )
    .await;
    let asked = ["ask type", "ask both"];
    stops(
        "{ both(both: { closed: 1 }) { open } }",
        "both",
        &asked,
        value!(["both"]),
    )
    .await;
    let asked = ["ask type", "resolve", "ask both"];
    let query = "{ both(both: { open: 1 }) { closed } }";
    stops(query, "both", &asked, value!(["both", "closed"])).await;
}

#[tokio::test]
async fn a_field_of_a_complex_object() {
    let query = "{ item { added(filter: { secret: true }) } }";
    asks(query, &["ask complex", "ask secret", "resolve"]).await;
    let at = value!(["item", "added"]);
    stops(query, "secret", &["ask complex", "ask secret"], at).await;
}

#[tokio::test]
async fn a_field_of_a_flattened_part() {
    let query = "{ ofPart(filter: { secret: true }) }";
    let asked = ["ask type", "ask secret"];
    stops(query, "secret", &asked, value!(["ofPart"])).await;
}

#[tokio::test]
async fn a_field_for_many_objects() {
    // The guards are asked once, as they have nothing of an object.
    let query = "{ items { together(filter: { secret: true }) } }";
    asks(query, &["ask complex", "ask secret", "resolve"]).await;
    let (log, response) = run(query, "secret").await;
    assert_eq!(log, ["ask complex", "ask secret"]);
    assert_eq!(
        response.data,
        value!({ "items": [{ "together": null }, { "together": null }] })
    );
    let messages: Vec<_> = response.errors.iter().map(|error| &error.message).collect();
    assert_eq!(messages, ["no secret", "no secret"]);

    let query = "{ items { guardedTogether(filter: { secret: true }) } }";
    let (log, response) = run(query, "secret").await;
    assert_eq!(log, ["ask secret"]);
    assert_eq!(response.errors.len(), 2);
    let (log, response) = run(query, "own of batch").await;
    assert!(!log.contains(&"resolve".to_owned()), "{log:?}");
    assert_eq!(log[..2], ["ask secret", "ask own of batch"]);
    assert_eq!(response.errors.len(), 2);
    // With one object.
    let query = "{ item { together(filter: { secret: true }) } }";
    let at = value!(["item", "together"]);
    stops(query, "secret", &["ask complex", "ask secret"], at).await;
}

#[tokio::test]
async fn an_argument_of_a_directive() {
    let open = r#"{ plain @traced(filter: { name: "a" }) }"#;
    asks(open, &["directive", "resolve"]).await;
    let query = "{ plain @traced(filter: { inner: { secret: true } }) }";
    asks(query, &["ask secret", "directive", "resolve"]).await;
    stops(query, "secret", &["ask secret"], value!(["plain"])).await;
    // It is asked before those of the field.
    let query = "{ sync(filter: { most: 1 }) @traced(filter: { secret: true }) }";
    let all = ["ask secret", "directive", "ask type", "ask many", "resolve"];
    asks(query, &all).await;
    stops(query, "secret", &all[..1], value!(["sync"])).await;
    stops(query, "many", &all[..4], value!(["sync"])).await;
}

#[tokio::test]
async fn a_resolver_for_an_entity() {
    let run = |representation: &'static str, refuses: &'static str| {
        let query = format!(
            r#"{{ _entities(representations: [{{ __typename: "Thing", id: "a" {representation} }}]) {{
                ... on Thing {{ id }}
            }} }}"#
        );
        run(query, refuses)
    };
    let (log, response) = run("", "").await;
    assert_eq!(response.errors, []);
    assert_eq!(response.data, value!({ "_entities": [{ "id": "a" }] }));
    assert_eq!(log, ["ask type", "resolve"]);

    for (representation, refuses) in [
        (", filter: { all: [{ secret: true }] }", "secret"),
        // The schema does not have the type of this one.
        (r#", hidden: [{ region: "a" }]"#, "hidden"),
        (", hidden: [{}, { inner: { secret: true } }]", "secret"),
    ] {
        let asked = format!("ask {refuses}");
        let (log, response) = run(representation, "").await;
        assert_eq!(response.errors, [], "{representation}");
        assert_eq!(log, ["ask type", &asked, "resolve"]);
        let (log, response) = run(representation, refuses).await;
        assert_eq!(log, ["ask type", &asked], "{representation}");
        assert_eq!(response.errors[0].message, format!("no {refuses}"));
    }
    let schema = schema();
    assert!(!schema.sdl().contains("Hidden"));
}

/// Each guard is asked once for the call. That of an input field refuses the representations
/// that give the field, as it does for a resolver that takes one of them.
#[tokio::test]
async fn a_resolver_for_many_entities() {
    async fn entities(representations: &str, refuses: &'static str) -> (Vec<String>, Response) {
        let query = format!(
            "{{ _entities(representations: [{representations}]) {{
                ... on Stock {{ id }}
                ... on Area {{ code }}
            }} }}"
        );
        run(query, refuses).await
    }
    let paths = |response: &Response| {
        let errors = response.errors.iter();
        let mut paths: Vec<_> = errors
            .map(|error| (error.path().to_vec(), error.message.clone()))
            .collect();
        paths.sort_by_key(|(path, _)| format!("{path:?}"));
        paths
    };
    let at = |index: usize, message: &str| {
        let path = vec![
            PathSegment::Field("_entities".into()),
            PathSegment::Index(index),
        ];
        (path, message.to_owned())
    };

    let nothing_guarded = r#"{ __typename: "Stock", id: "a", filter: { name: "b" } }"#;
    // It is not asked, so it cannot refuse.
    for refuses in ["", "secret"] {
        let (log, response) = entities(nothing_guarded, refuses).await;
        assert_eq!(response.errors, []);
        assert_eq!(log, ["ask type", "ask own", "resolve"]);
    }

    // `Hidden` is not in the schema, `Filter` is.
    let three = r#"
        { __typename: "Stock", id: "a" }
        { __typename: "Stock", id: "b", filter: { secret: true }, hidden: { region: "x" } }
        { __typename: "Stock", id: "c", filter: { secret: true }, hidden: { region: "y" } }"#;
    let all = ["ask type", "ask secret", "ask hidden", "ask own", "resolve"];
    let (log, response) = entities(three, "").await;
    assert_eq!(response.errors, []);
    assert_eq!(
        response.data,
        value!({ "_entities": [{ "id": "a" }, { "id": "b" }, { "id": "c" }] })
    );
    assert_eq!(log, all);
    for (asked, refuses) in [(2, "secret"), (3, "hidden")] {
        let (log, response) = entities(three, refuses).await;
        assert_eq!(log, [&all[..asked], &all[3..]].concat());
        assert_eq!(
            response.data,
            value!({ "_entities": [{ "id": "a" }, null, null] })
        );
        let message = format!("no {refuses}");
        assert_eq!(paths(&response), [1, 2].map(|index| at(index, &message)));
    }
    // Those that are for the whole call.
    for (asked, refuses) in [(1, "type"), (4, "own")] {
        let (log, response) = entities(three, refuses).await;
        assert_eq!(log, all[..asked]);
        assert_eq!(response.data, value!({ "_entities": [null, null, null] }));
        let message = format!("no {refuses}");
        assert_eq!(paths(&response), [0, 1, 2].map(|index| at(index, &message)));
    }

    // The one in the middle is left out, and each of the others has the value that is its own.
    let each_another = r#"
        { __typename: "Stock", id: "a", hidden: { region: "x" } }
        { __typename: "Stock", id: "b", hidden: { inner: { secret: true } } }
        { __typename: "Stock", id: "c", filter: { most: 1 } }"#;
    for (refuses, data, refused) in [
        (
            "hidden",
            value!({ "_entities": [null, { "id": "b" }, { "id": "c" }] }),
            0,
        ),
        (
            "secret",
            value!({ "_entities": [{ "id": "a" }, null, { "id": "c" }] }),
            1,
        ),
        (
            "many",
            value!({ "_entities": [{ "id": "a" }, { "id": "b" }, null] }),
            2,
        ),
    ] {
        let (log, response) = entities(each_another, refuses).await;
        let asked = ["type", "hidden", "secret", "many", "own"];
        let mut expected = asked.map(|name| format!("ask {name}")).to_vec();
        expected.push("resolve".to_owned());
        assert_eq!(log, expected);
        assert_eq!(response.data, data);
        assert_eq!(paths(&response), [at(refused, &format!("no {refuses}"))]);
    }

    // With none left the resolver does not run.
    let both = r#"
        { __typename: "Stock", id: "a", filter: { secret: true } }
        { __typename: "Stock", id: "b", filter: { secret: false } }"#;
    let (log, response) = entities(both, "secret").await;
    assert_eq!(log, ["ask type", "ask secret"]);
    assert_eq!(response.data, value!({ "_entities": [null, null] }));
    assert_eq!(paths(&response), [0, 1].map(|index| at(index, "no secret")));

    // The resolver does not get the second one, so what that has is not asked for.
    let one_is_wrong = r#"
        { __typename: "Stock", id: "a" }
        { __typename: "Stock", id: {}, filter: { secret: true }, hidden: { region: "x" } }"#;
    let (log, response) = entities(one_is_wrong, "secret").await;
    assert_eq!(log, ["ask type", "ask own", "resolve"]);
    assert_eq!(
        response.data,
        value!({ "_entities": [{ "id": "a" }, null] })
    );
    let errors = paths(&response);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].0, at(1, "").0);

    // A key itself, and another resolver that is not stopped by it.
    let keys = r#"
        { __typename: "Area", place: { code: "a", region: "b" } }
        { __typename: "Stock", id: "a" }
        { __typename: "Area", place: { code: "c", region: "d" } }"#;
    let (log, response) = entities(keys, "").await;
    assert_eq!(response.errors, []);
    let count = |what: &str| log.iter().filter(|it| *it == what).count();
    assert_eq!((count("ask region"), count("resolve")), (1, 2), "{log:?}");
    assert_eq!(
        response.data,
        value!({ "_entities": [{ "code": "ab" }, { "id": "a" }, { "code": "cd" }] })
    );
    let (log, response) = entities(keys, "region").await;
    let count = |what: &str| log.iter().filter(|it| *it == what).count();
    assert_eq!((count("ask region"), count("resolve")), (1, 1), "{log:?}");
    assert_eq!(
        response.data,
        value!({ "_entities": [null, { "id": "a" }, null] })
    );
    assert_eq!(paths(&response), [at(0, "no region"), at(2, "no region")]);
}

/// It asks the guard of its own object and those of its arguments. Nothing of the other
/// flattened objects is asked or called.
#[tokio::test]
async fn a_field_of_one_of_many_flattened_objects() {
    macro_rules! part {
        ($name:ident, $field:ident, $guard:literal, { $($more:tt)* }) => {
            struct $name;

            #[Object(guard = $guard)]
            impl $name {
                async fn $field(
                    &self,
                    ctx: &Context<'_>,
                    _filter: Option<Filter>,
                ) -> Option<i32> {
                    Some(ran(ctx))
                }

                $($more)*
            }
        };
    }
    fn call(ctx: &Context<'_>, name: &str) {
        ctx.data_unchecked::<Log>().add(format!("call {name}"));
    }

    part!(First, of_first, r#"Ask("first")"#, {});
    part!(Third, of_third, r#"Ask("third")"#, {});
    part!(Second, of_second, r#"Ask("second")"#, {
        #[graphql(flatten)]
        async fn third(&self, ctx: &Context<'_>) -> Third {
            call(ctx, "third");
            Third
        }
    });
    struct Root;

    #[Object(guard = r#"Ask("root")"#)]
    impl Root {
        #[graphql(flatten)]
        async fn first(&self, ctx: &Context<'_>) -> First {
            call(ctx, "first");
            First
        }

        #[graphql(flatten)]
        async fn second(&self, ctx: &Context<'_>) -> Second {
            call(ctx, "second");
            Second
        }
    }

    let schema = Schema::new(Root, EmptyMutation, EmptySubscription).unwrap();
    for (query, asked) in [
        (
            "{ ofSecond(filter: { secret: true }) }",
            &[
                "ask root",
                "call second",
                "ask second",
                "ask secret",
                "resolve",
            ][..],
        ),
        (
            "{ ofThird(filter: { secret: true }) }",
            &[
                "ask root",
                "call second",
                "ask second",
                "call third",
                "ask third",
                "ask secret",
                "resolve",
            ],
        ),
    ] {
        let run = async |refuses| {
            let log = Log::default();
            let request = Request::new(query).data(log.clone()).data(Refuses(refuses));
            let response = schema.execute(request).await;
            (log.take(), response)
        };
        let (log, response) = run("").await;
        assert_eq!(response.errors, []);
        assert_eq!(log, asked);
        let (log, response) = run("secret").await;
        assert_eq!(log, asked[..asked.len() - 1]);
        assert_eq!(response.errors.len(), 1);
        assert_eq!(response.errors[0].message, "no secret");
    }
}

#[tokio::test]
async fn a_subscription() {
    let run = async |query: &str, refuses: &'static str| {
        let log = Log::default();
        let request = Request::new(query).data(log.clone()).data(Refuses(refuses));
        let responses: Vec<_> = schema().execute_stream(request).collect().await;
        (log.take(), responses)
    };
    // It is asked when it starts, and not for each event.
    let query = "subscription { events(filter: { secret: true }) }";
    let (log, responses) = run(query, "").await;
    assert_eq!(log, ["ask secret", "ask field", "resolve"]);
    assert_eq!(responses.len(), 2);
    assert_eq!(responses[1].data, value!({ "events": 2 }));

    let (log, responses) = run(query, "secret").await;
    assert_eq!(log, ["ask secret"]);
    assert_eq!(responses.len(), 1);
    assert_eq!(responses[0].errors[0].message, "no secret");
    assert_eq!(
        responses[0].errors[0].path(),
        [PathSegment::Field("events".to_owned())]
    );

    let query = "subscription { events @traced(filter: { secret: true }) }";
    let (log, responses) = run(query, "secret").await;
    assert_eq!(log, ["ask secret"]);
    assert_eq!(responses[0].errors[0].message, "no secret");
}

/// The same with an extension that is told of each field.
#[tokio::test]
async fn with_an_extension() {
    #[derive(Clone, Default)]
    struct Told(Arc<AtomicUsize>);

    impl ExtensionFactory for Told {
        fn create(&self) -> Arc<dyn Extension> {
            Arc::new(self.clone())
        }
    }

    impl Extension for Told {
        fn resolve<'a>(
            &'a self,
            ctx: &'a ExtensionContext<'_>,
            info: ResolveInfo<'a>,
            next: NextResolve<'a>,
        ) -> BoxFuture<'a, ServerResult<Option<Value>>> {
            self.0.fetch_add(1, Ordering::Relaxed);
            Box::pin(next.run(ctx, info))
        }
    }

    let told = Told::default();
    let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
        .extension(told.clone())
        .finish()
        .unwrap();
    let log = Log::default();
    let request = Request::new("{ find(filter: { secret: true }) }");
    let request = request.data(log.clone()).data(Refuses("secret"));
    let response = schema.execute(request).await;
    assert_eq!(response.errors[0].message, "no secret");
    assert_eq!(log.take(), ["ask type", "ask secret"]);
    assert_eq!(told.0.load(Ordering::Relaxed), 1);
}

/// The error of a deferred field is in the part that has the field. A list that a guard
/// refuses is never there, so nothing of it comes later.
#[cfg(feature = "incremental-delivery")]
#[tokio::test]
async fn a_field_that_is_left_for_later() {
    let literal = "{ __typename ... @defer { find(filter: { secret: true }) } }";
    let variable = "query($it: Filter) { __typename ... @defer { find(filter: $it) } }";
    let list = "{ list(filter: { secret: true }) @stream(initialCount: 1) }";
    let told = r#"{"data":{"__typename":"Query"},"pending":[{"id":"0","path":[]}],"hasNext":true}"#;
    let first = r#"{"data":{"list":[1]},"pending":[{"id":"0","path":["list"]}],"hasNext":true}"#;
    let part = |rest: &str| {
        format!(
            r#"{{"incremental":[{{"id":"0",{rest}}}],"completed":[{{"id":"0"}}],"hasNext":false}}"#
        )
    };
    let error = |query: &str, field: &str| {
        let column = query.find(&format!("{field}(")).unwrap() + 1;
        format!(
            r#"[{{"message":"no secret","locations":[{{"line":1,"column":{column}}}],"path":["{field}"]}}]"#
        )
    };
    let deferred = |query| {
        let errors = error(query, "find");
        let refused = part(&format!(r#""data":{{"find":null}},"errors":{errors}"#));
        let answered = part(r#""data":{"find":1}"#);
        (
            vec![told.to_owned(), refused],
            vec![told.to_owned(), answered],
            &["ask type", "ask secret", "ask field", "resolve"][..],
        )
    };
    let errors = error(list, "list");
    let streamed = (
        vec![format!(r#"{{"errors":{errors},"data":{{"list":null}}}}"#)],
        vec![first.to_owned(), part(r#""items":[2]"#)],
        &["ask type", "ask secret", "resolve"][..],
    );
    let schema = schema();
    for (query, (refused, answered, all)) in [
        (literal, deferred(literal)),
        (variable, deferred(variable)),
        (list, streamed),
    ] {
        for (refuses, expected, asked) in [("secret", refused, 2), ("", answered, all.len())] {
            let log = Log::default();
            let variables = value!({ "it": { "secret": true } });
            let request = Request::new(query)
                .variables(Variables::from_value(variables))
                .data(log.clone())
                .data(Refuses(refuses));
            let responses = schema.execute_stream(request.accept_parts());
            let json = responses.map(|response| serde_json::to_string(&response).unwrap());
            assert_eq!(json.collect::<Vec<_>>().await, expected, "{query}");
            assert_eq!(log.take(), all[..asked], "{query}");
        }
    }
}

#[cfg(feature = "dynamic-schema")]
mod with_a_dynamic_schema {
    use graphql_turbo::{Variables, dynamic::*, value};

    use super::{Ask, Log, Refuses, StreamExt, ran, stream, strings};

    fn schema() -> Schema {
        let int = || TypeRef::named(TypeRef::INT);
        let filter = InputObject::new("Filter")
            .field(InputValue::new("name", TypeRef::named(TypeRef::STRING)))
            .field(
                InputValue::new("secret", int())
                    .guard(Ask("secret"))
                    .guard(Ask("second")),
            )
            .field(InputValue::new("inner", TypeRef::named("Filter")))
            .field(InputValue::new("all", TypeRef::named_list("Filter")));
        let filter_of = || InputValue::new("filter", TypeRef::named("Filter"));
        let find = Field::new("find", int(), |ctx| {
            FieldFuture::from_value(Some(ran(ctx.ctx).into()))
        });
        let find = find
            .argument(filter_of())
            .argument(InputValue::new("most", int()).guard(Ask("argument")))
            .guard(Ask("field"));
        let events = SubscriptionField::new("events", int(), |ctx| {
            ran(ctx.ctx);
            SubscriptionFieldFuture::new(async { Ok(stream::iter([Ok(FieldValue::value(1))])) })
        });
        let events = events.argument(filter_of()).guard(Ask("field"));
        Schema::build("Query", None, Some("Subscription"))
            .register(filter)
            .register(Object::new("Query").field(find).guard(Ask("type")))
            .register(
                Subscription::new("Subscription")
                    .field(events)
                    .guard(Ask("type")),
            )
            .finish()
            .unwrap()
    }

    /// The guards of the object that is there are asked, and nothing would ask one of the
    /// interface.
    #[tokio::test]
    async fn an_argument_of_an_interface() {
        let int = || TypeRef::named(TypeRef::INT);
        let build = |guarded: bool| {
            let first = || InputValue::new("first", int());
            let of_interface = match guarded {
                true => first().guard(Ask("interface")),
                false => first(),
            };
            let shelf = Field::new("books", int(), |ctx| {
                FieldFuture::from_value(Some(ran(ctx.ctx).into()))
            });
            let query = Field::new("shelf", TypeRef::named("Holds"), |_| {
                FieldFuture::Value(Some(FieldValue::NULL.with_type("Shelf")))
            });
            Schema::build("Query", None, None)
                .register(
                    Interface::new("Holds")
                        .field(InterfaceField::new("books", int()).argument(of_interface)),
                )
                .register(
                    Object::new("Shelf")
                        .implement("Holds")
                        .field(shelf.argument(first().guard(Ask("object")))),
                )
                .register(Object::new("Query").field(query))
                .finish()
        };
        let error = build(true).err().unwrap();
        assert_eq!(
            error,
            SchemaError::GuardOnInterface {
                at: "Holds.books(first:)".into()
            }
        );
        assert_eq!(
            error.to_string(),
            "\"Holds.books(first:)\" has a guard, which has to be on the argument of the objects \
             that implement the interface"
        );
        let log = Log::default();
        let request =
            graphql_turbo::Request::new("{ shelf { books(first: 1) } }").data(log.clone());
        let response = build(false).unwrap().execute(request).await;
        assert_eq!(response.errors, []);
        assert_eq!(log.take(), strings(&["ask object", "resolve"]));
    }

    /// These are asked in this order, and one that refuses is the last one. The resolver runs
    /// if none does.
    async fn check(query: &str, variables: graphql_turbo::Value, asked: &[&'static str]) {
        let schema = schema();
        let mut all: Vec<_> = asked.iter().map(|name| format!("ask {name}")).collect();
        let request = |log: &Log, refuses| {
            graphql_turbo::Request::new(query)
                .variables(Variables::from_value(variables.clone()))
                .data(log.clone())
                .data(Refuses(refuses))
        };
        for (at, refuses) in asked.iter().enumerate() {
            let log = Log::default();
            let responses = schema.execute_stream(request(&log, refuses));
            let responses: Vec<_> = responses.collect().await;
            assert_eq!(log.take(), all[..=at], "{query}");
            assert_eq!(responses.len(), 1);
            assert_eq!(responses[0].errors[0].message, format!("no {refuses}"));
        }
        let log = Log::default();
        let responses: Vec<_> = schema.execute_stream(request(&log, "")).collect().await;
        assert_eq!(responses[0].errors, [], "{query}");
        all.push("resolve".to_owned());
        assert_eq!(log.take(), all, "{query}");
    }

    #[tokio::test]
    async fn a_field_and_a_subscription() {
        for (query, asked) in [
            (r#"{ find(filter: { name: "a" }) }"#, &["type", "field"][..]),
            (
                "{ find(filter: { all: [{ inner: { secret: 1 } }] }) }",
                &["type", "secret", "second", "field"],
            ),
            ("{ find(most: 1) }", &["type", "argument", "field"]),
            (
                "subscription { events(filter: { secret: 1 }) }",
                &["type", "secret", "second", "field"],
            ),
        ] {
            check(query, value!({}), asked).await;
        }
    }

    /// What a variable or its default has is as if it was written there. One that is left
    /// out gives nothing.
    #[tokio::test]
    async fn variables() {
        let whole = "query($it: Filter) { find(filter: $it) }";
        let with_default = "query($it: Filter = { inner: { secret: 1 } }) { find(filter: $it) }";
        let one = "query($it: Int) { find(filter: { secret: $it }) }";
        let argument = "query($it: Int) { find(most: $it) }";
        let argument_with_default = "query($it: Int = 5) { find(most: $it) }";
        let event = "subscription($it: Filter) { events(filter: $it) }";
        let open = &["type", "field"][..];
        let guarded = &["type", "secret", "second", "field"][..];
        let of_argument = &["type", "argument", "field"][..];
        for (query, variables, asked) in [
            (
                whole,
                value!({ "it": { "all": [{ "inner": { "secret": 1 } }] } }),
                guarded,
            ),
            (whole, value!({ "it": { "all": [{ "name": "a" }] } }), open),
            (whole, value!({ "it": null }), open),
            (whole, value!({}), open),
            (with_default, value!({}), guarded),
            (with_default, value!({ "it": { "name": "a" } }), open),
            (one, value!({ "it": 1 }), guarded),
            (one, value!({ "it": null }), guarded),
            (one, value!({}), open),
            (argument, value!({ "it": 1 }), of_argument),
            (argument, value!({}), open),
            (argument_with_default, value!({}), of_argument),
            (event, value!({ "it": { "secret": 1 } }), guarded),
            (event, value!({}), open),
        ] {
            check(query, variables, asked).await;
        }
    }
}
