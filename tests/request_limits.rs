// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! A small request does not make the server do a lot.

#![cfg(feature = "resolvers")]

use futures_util::stream::{self, Stream, StreamExt};
use graphql_turbo::*;

struct Item;

#[Object]
impl Item {
    async fn id(&self) -> i32 {
        1
    }

    async fn item(&self) -> Item {
        Item
    }

    async fn sum(&self, numbers: Vec<i32>) -> i32 {
        // It holds its argument while the others are asked.
        tokio::task::yield_now().await;
        numbers.into_iter().sum()
    }

    async fn broken(&self) -> Result<Option<i32>> {
        Err("no".into())
    }
}

struct Query;

#[derive(InputObject)]
struct Numbers {
    numbers: Option<Vec<i32>>,
}

#[Object]
impl Query {
    async fn count(&self, numbers: Vec<Numbers>) -> usize {
        let numbers = numbers.into_iter().filter_map(|item| item.numbers);
        numbers.map(|numbers| numbers.len()).sum()
    }

    async fn length(&self, text: String) -> usize {
        tokio::task::yield_now().await;
        text.len()
    }

    async fn size(&self, any: Json<serde_json::Value>) -> usize {
        any.as_array().map_or(0, Vec::len)
    }

    async fn item(&self) -> Item {
        Item
    }

    async fn items(&self) -> Vec<Item> {
        (0..100).map(|_| Item).collect()
    }
}

struct Subscription;

#[Subscription]
impl Subscription {
    async fn items(&self) -> impl Stream<Item = Vec<Item>> {
        stream::iter([10, 10, 11]).map(|count| (0..count).map(|_| Item).collect())
    }
}

fn build() -> SchemaBuilder<Query, EmptyMutation, Subscription> {
    Schema::build(Query, EmptyMutation, Subscription)
}

/// The code of the only error, and its limit.
#[track_caller]
fn refusal(response: Response) -> (ErrorCode, usize) {
    assert_eq!(response.errors.len(), 1, "{:?}", response.errors);
    let error = serde_json::to_value(&response.errors[0]).unwrap();
    let limit = error["extensions"]["limit"].as_u64().unwrap();
    (response.errors[0].code.unwrap(), limit as usize)
}

/// `levels` fragments that each ask for the next one in two fields.
fn doubling(levels: usize) -> String {
    let mut query = format!("{{ item {{ ...F0 }} }} fragment F{levels} on Item {{ id }}");
    for at in 0..levels {
        let next = at + 1;
        query += &format!(
            " fragment F{at} on Item {{ a: item {{ ...F{next} }} b: item {{ ...F{next} }} }}"
        );
    }
    query
}

#[tokio::test]
async fn fragments_do_not_multiply_without_an_end() {
    let schema = build().finish().unwrap();
    let response = schema.execute(doubling(30)).await;
    assert_eq!(refusal(response), (ErrorCode::TooManySelections, 50_000));
}

#[tokio::test]
async fn selections_count_wherever_a_fragment_is_spread() {
    // The item and its spread, two fields with a spread in each of the fragments,
    // and the last one at the end of the four ways there.
    let selections = 2 + 4 + 2 * 4 + 4;
    let schema = build().limit_selections(selections).finish().unwrap();
    assert_eq!(schema.execute(doubling(2)).await.errors, []);
    let schema = build().limit_selections(selections - 1).finish().unwrap();
    assert_eq!(
        refusal(schema.execute(doubling(2)).await),
        (ErrorCode::TooManySelections, selections - 1)
    );
}

fn nested_introspection(lists: &[&str]) -> String {
    let nested = lists.iter().rev().fold("name".to_string(), |inner, list| {
        // The type of a field is behind one more name.
        match *list {
            "fields" | "inputFields" => format!("{list} {{ type {{ ofType {{ {inner} }} }} }}"),
            _ => format!("{list} {{ {inner} }}"),
        }
    });
    format!("{{ __schema {{ types {{ ...T }} }} }} fragment T on __Type {{ {nested} }}")
}

#[tokio::test]
async fn introspection_does_not_go_around_in_the_schema() {
    let schema = build().finish().unwrap();
    for lists in [&["fields", "fields"][..], &["possibleTypes", "interfaces"]] {
        let response = schema.execute(nested_introspection(lists)).await;
        assert_eq!(response.errors, []);
    }
    for lists in [
        &["fields", "fields", "fields"][..],
        &["possibleTypes", "interfaces", "possibleTypes"],
        &["inputFields", "interfaces", "fields", "possibleTypes"],
    ] {
        let response = schema.execute(nested_introspection(lists)).await;
        assert_eq!(refusal(response), (ErrorCode::IntrospectionTooDeep, 2));
    }
    let schema = build().limit_introspection_depth(3).finish().unwrap();
    let query = nested_introspection(&["fields", "fields", "fields"]);
    assert_eq!(schema.execute(query).await.errors, []);
}

/// Whether the response has no data, but that there are too many errors and a few
/// of them.
#[track_caller]
fn assert_cut(response: &Response, limit: usize) {
    assert_eq!(response.data, Value::Null);
    let (first, others) = response.errors.split_first().unwrap();
    assert_eq!(first.code, Some(ErrorCode::TooManyExecutionErrors));
    let extensions = serde_json::to_value(first).unwrap()["extensions"].clone();
    assert_eq!(extensions["limit"], limit);
    assert!(others.len() <= 10 && others.iter().all(|err| err.message == "no"));
}

#[tokio::test]
async fn a_response_has_so_many_errors_only() {
    let query = "{ items { a: broken b: broken } }";
    let schema = build().limit_execution_errors(200).finish().unwrap();
    let response = schema.execute(query).await;
    assert_eq!(response.errors.len(), 200);
    assert!(response.errors.iter().all(|err| err.message == "no"));

    let schema = build().limit_execution_errors(199).finish().unwrap();
    let response = schema.execute(query).await;
    assert_cut(&response, 199);
    assert!(response.is_request_error());

    // There are 100 items.
    let aliases = (0..101)
        .map(|n| format!("a{n}: broken "))
        .collect::<String>();
    let schema = build().finish().unwrap();
    let response = schema.execute(format!("{{ items {{ {aliases} }} }}")).await;
    assert_cut(&response, 10_000);
}

#[tokio::test]
async fn the_requests_of_a_batch_have_so_many_errors_only() {
    let schema = build().limit_execution_errors(250).finish().unwrap();
    let batch = BatchRequest::Batch(
        (0..4)
            .map(|_| Request::new("{ items { broken } }"))
            .collect(),
    );
    let BatchResponse::Batch(responses) = schema.execute_batch(batch).await else {
        panic!("one response");
    };
    let errors = responses.iter().map(|response| response.errors.len());
    assert_eq!(errors.collect::<Vec<_>>(), [100, 100, 11, 1]);
    assert_cut(&responses[2], 250);
    assert_cut(&responses[3], 250);
}

#[tokio::test]
async fn each_event_has_errors_of_its_own() {
    let schema = build().limit_execution_errors(10).finish().unwrap();
    let mut events = schema.execute_stream("subscription { items { broken } }");
    for _ in 0..2 {
        let event = events.next().await.unwrap();
        assert_eq!(event.errors.len(), 10);
        assert!(event.errors.iter().all(|err| err.message == "no"));
    }
    let event = events.next().await.unwrap();
    assert_cut(&event, 10);
    assert!(!event.is_request_error());
}

fn numbers(count: usize) -> Variables {
    Variables::from_value(value!({ "n": (vec![1; count]) }))
}

/// A field that takes too many values is null, and what is wrong is said there.
#[track_caller]
fn assert_too_many_values(response: &Response, limit: usize) {
    let error = response.errors.last().expect("an error");
    assert_eq!(error.code, Some(ErrorCode::TooManyInputValues));
    let extensions = serde_json::to_value(error).unwrap()["extensions"].clone();
    assert_eq!(extensions["limit"], limit);
}

#[tokio::test]
async fn a_variable_is_not_read_without_an_end() {
    let schema = build().finish().unwrap();
    let query = |uses: usize| {
        let items = "{numbers: $n}".repeat(uses);
        Request::new(format!("query($n: [Int!]) {{ count(numbers: [{items}]) }}"))
    };
    // 40 KB for 12,000,000 numbers, and those of the request.
    let response = schema.execute(query(2000).variables(numbers(6000))).await;
    assert_too_many_values(&response, 250_000);
    let response = schema.execute(query(40).variables(numbers(6000))).await;
    assert_eq!(response.data, value!({ "count": 240_000 }));

    // The same as defaults, and in fields of their own.
    let default = vec!["1"; 6000].join(" ");
    let fields = (0..2000).map(|n| format!("a{n}: length(text: $t) "));
    let text = Variables::from_value(value!({ "t": ("a".repeat(400_000)) }));
    let request = Request::new(format!(
        "query($t: String!) {{ {} }}",
        fields.collect::<String>()
    ));
    assert_too_many_values(&schema.execute(request.variables(text)).await, 250_000);
    let items = "{numbers: $n}".repeat(2000);
    let query = format!("query($n: [Int!] = [{default}]) {{ count(numbers: [{items}]) }}");
    assert_too_many_values(&schema.execute(query).await, 250_000);
}

#[tokio::test]
async fn an_argument_is_not_read_for_each_object_without_an_end() {
    let schema = build().limit_input_values(50_000).finish().unwrap();
    let query = |numbers| format!("{{ items {{ sum(numbers: [{}]) }} }}", "1 ".repeat(numbers));
    assert_eq!(schema.execute(query(400)).await.errors, []);
    assert_too_many_values(&schema.execute(query(700)).await, 50_000);
}

#[tokio::test]
async fn validation_does_not_read_a_variable_without_an_end() {
    let schema = build().limit_input_values(50_000).finish().unwrap();
    // The variables of a JSON scalar have no type of their own.
    let query = |uses| {
        format!(
            "query($n: [Int!]) {{ count(numbers: {{numbers: $n}}) size(any: [{}]) }}",
            "$n ".repeat(uses)
        )
    };
    let request = Request::new(query(20)).variables(numbers(1000));
    assert_eq!(schema.execute(request).await.errors, []);
    let request = Request::new(query(100)).variables(numbers(1000));
    let response = schema.execute(request).await;
    assert_eq!(response.data, Value::Null);
    assert_too_many_values(&response, 50_000);
}

#[tokio::test]
async fn a_request_can_always_read_its_own_values() {
    let schema = build().limit_input_values(0).finish().unwrap();
    let query = "query($n: [Int!]!) { item { sum(numbers: $n) } }";
    let request = Request::new(query).variables(numbers(100_000));
    let response = schema.execute(request).await;
    assert_eq!(response.data, value!({ "item": { "sum": 100_000 } }));
    let query = format!("{{ item {{ sum(numbers: [{}]) }} }}", "1 ".repeat(40_000));
    let response = schema.execute(query).await;
    assert_eq!(response.data, value!({ "item": { "sum": 40_000 } }));
}

#[tokio::test]
async fn the_variables_of_a_request_are_beyond_the_limit_once() {
    let schema = build().limit_input_values(1000).finish().unwrap();
    let request = |uses| {
        let uses = (0..uses)
            .map(|n| format!("a{n}: item {{ sum(numbers: $n) }} "))
            .collect::<String>();
        Request::new(format!("query($n: [Int!]!) {{ {uses} }}")).variables(numbers(100_000))
    };
    assert_eq!(schema.execute(request(1)).await.errors, []);
    assert_too_many_values(&schema.execute(request(2)).await, 1000);
    let batch = BatchRequest::Batch(vec![request(1), request(1)]);
    assert!(schema.execute_batch(batch).await.is_ok());
}

#[tokio::test]
async fn the_requests_of_a_batch_read_so_many_values_only() {
    let schema = build().limit_input_values(100_000).finish().unwrap();
    let request = |_| {
        let query = "query($n: [Int!]!) { items { sum(numbers: $n) } }";
        Request::new(query).variables(numbers(600))
    };
    let batch = BatchRequest::Batch((0..3).map(request).collect());
    let BatchResponse::Batch(responses) = schema.execute_batch(batch).await else {
        panic!("one response");
    };
    assert_eq!(responses[0].errors, []);
    assert_too_many_values(&responses[1], 100_000);
    assert_too_many_values(&responses[2], 100_000);
}

/// The type of an input object may have a lot more fields than are written.
#[cfg(feature = "dynamic-schema")]
#[tokio::test]
async fn objects_without_their_fields_count_too() {
    use graphql_turbo::dynamic::{
        Field, FieldFuture, InputObject, InputValue, Object, Schema, TypeRef,
    };

    let wide = (0..400).fold(InputObject::new("Wide"), |wide, n| {
        wide.field(InputValue::new(
            format!("f{n}"),
            TypeRef::named(TypeRef::INT),
        ))
    });
    let items = Field::new("items", TypeRef::named(TypeRef::INT), |ctx| {
        FieldFuture::new(
            async move { Ok(Some(Value::from(ctx.args.try_get("by")?.list()?.len()))) },
        )
    });
    let by = InputValue::new("by", TypeRef::named_list("Wide"));
    let schema = Schema::build("Query", None, None)
        .register(wide)
        .register(Object::new("Query").field(items.argument(by)))
        .limit_input_values(100_000)
        .finish()
        .unwrap();
    let literal = |items: usize| format!("{{ items(by: [{}]) }}", "{f399: 1} ".repeat(items));
    let response = schema.execute(literal(900)).await;
    assert_eq!(response.data, value!({ "items": 900 }));
    assert_too_many_values(&schema.execute(literal(2000)).await, 100_000);
    let variable = |items: usize| {
        let by = vec![value!({ "f399": 1 }); items];
        Request::new("query($by: [Wide]) { items(by: $by) }")
            .variables(Variables::from_value(value!({ "by": by })))
    };
    let response = schema.execute(variable(900)).await;
    assert_eq!(response.data, value!({ "items": 900 }));
    assert_too_many_values(&schema.execute(variable(2000)).await, 100_000);
}

#[tokio::test]
async fn the_requests_of_a_batch_have_so_many_selections_only() {
    // The second time the costs are known.
    let schema = build()
        .limit_selections(5)
        .document_cache(Default::default())
        .finish()
        .unwrap();
    for _ in 0..2 {
        let batch = (0..3).map(|_| Request::new("{ item { id } }")).collect();
        let batch = BatchRequest::Batch(batch);
        let BatchResponse::Batch(responses) = schema.execute_batch(batch).await else {
            panic!("one response");
        };
        let mut responses = responses.into_iter();
        assert_eq!(responses.next().unwrap().errors, []);
        assert_eq!(responses.next().unwrap().errors, []);
        let refused = refusal(responses.next().unwrap());
        assert_eq!(refused, (ErrorCode::TooManySelections, 5));
    }
}

/// A document that is one item too long is refused while it is parsed, and so before the
/// selections are counted.
#[tokio::test]
async fn a_document_has_so_many_items() {
    let schema = build().finish().unwrap();
    let too_many = (ErrorCode::TooManyDocumentItems, 50_000);
    for (open, item, close) in [
        ("{ item { ", "id ", "} }"),
        ("{ item { ", "...{ id } ", "} }"),
        ("{ count(numbers: [", "{} ", "]) }"),
        ("{ size(any: [", "1 ", "]) }"),
        ("{ size(any: {", "a: 1 ", "}) }"),
        ("{ item(", "a: 1 ", ") { id } }"),
        ("{ item ", "@a ", "{ id } }"),
        ("query(", "$a: Int ", ") { item { id } }"),
    ] {
        let query = format!("{open}{}{close}", item.repeat(50_000));
        let response = schema.execute(query).await;
        assert_eq!(refusal(response), too_many, "{open}");
    }

    // The operation, its two fields, the argument and the list with its item.
    let query = "{ item { sum(numbers: [1]) } }";
    let schema = build().limit_document_items(5).finish().unwrap();
    assert_eq!(schema.execute(query).await.errors, []);
    let schema = build().limit_document_items(4).finish().unwrap();
    let response = schema.execute(query).await;
    assert_eq!(
        response.errors[0].locations(),
        [Pos {
            line: 1,
            column: 24
        }]
    );
    assert_eq!(
        response.errors[0].message,
        "the document has too many items"
    );
    assert_eq!(refusal(response), (ErrorCode::TooManyDocumentItems, 4));
    // The variables have a limit of their own.
    let variables = Variables::from_value(value!({ "n": (vec![1; 100]) }));
    let query = "query($n: [Int!]!) { item { sum(numbers: $n) } }";
    let schema = build().limit_document_items(7).finish().unwrap();
    let response = schema
        .execute(Request::new(query).variables(variables))
        .await;
    assert_eq!(response.data, value!({ "item": { "sum": 100 } }));
}

#[tokio::test]
async fn the_documents_of_a_batch_have_so_many_items_only() {
    let schema = build()
        .limit_document_items(7)
        .document_cache(Default::default())
        .finish()
        .unwrap();
    let batch = |queries: [&str; 4]| {
        let batch = queries.into_iter().map(Request::new).collect();
        schema.execute_batch(BatchRequest::Batch(batch))
    };
    let BatchResponse::Batch(responses) = batch([
        "{ item { id } }",
        "{ item { a: id } }",
        "{ item { b: id } }",
        "{ item { id } }",
    ])
    .await
    else {
        panic!("one response");
    };
    let [first, second, third, fourth] = responses.try_into().unwrap();
    assert_eq!(first.errors, []);
    assert_eq!(second.errors, []);
    assert_eq!(refusal(third), (ErrorCode::TooManyDocumentItems, 7));
    // It is known, so there is nothing to parse.
    assert_eq!(fourth.errors, []);

    // The next batch has as many again.
    let BatchResponse::Batch(responses) = batch([
        "{ item { b: id } }",
        "{ item { c: id } }",
        "{ item { id } }",
        "{ item { id } }",
    ])
    .await
    else {
        panic!("one response");
    };
    assert!(responses.iter().all(Response::is_ok));
}

#[test]
fn a_request_is_parsed_with_the_default_limit() {
    let mut request = Request::new(format!("{{{}}}", "a ".repeat(49_999)));
    assert!(request.parsed_query().is_ok());
    let mut request = Request::new(format!("{{{}}}", "a ".repeat(50_000)));
    let error = request.parsed_query().unwrap_err();
    assert_eq!(
        refusal(Response::from_errors(vec![error])),
        (ErrorCode::TooManyDocumentItems, 50_000)
    );
}

struct Kind<const N: usize>;

#[Object(name = "Kind0")]
impl Kind<0> {
    async fn id(&self) -> i32 {
        0
    }
}

#[Object(name = "Kind1")]
impl Kind<1> {
    async fn id(&self) -> i32 {
        1
    }
}

#[Object(name = "Kind2")]
impl Kind<2> {
    async fn id(&self) -> i32 {
        2
    }
}

#[derive(Interface)]
#[graphql(field(name = "id", ty = "i32"))]
enum AnyKind {
    Zero(Kind<0>),
    One(Kind<1>),
    Two(Kind<2>),
}

struct Kinds;

#[Object]
impl Kinds {
    async fn kinds(&self, of: Vec<i32>) -> Vec<AnyKind> {
        let kind = |of| match of {
            0 => AnyKind::Zero(Kind),
            1 => AnyKind::One(Kind),
            _ => AnyKind::Two(Kind),
        };
        of.into_iter().map(kind).collect()
    }
}

/// What a request selects for each type counts, whether it plans that or finds it planned.
#[tokio::test]
async fn plans_of_other_requests_count_for_the_one_that_runs_them() {
    // The field and three for a type.
    let schema = Schema::build(Kinds, EmptyMutation, EmptySubscription)
        .limit_selections(8)
        .finish()
        .unwrap();
    let run = |of: Vec<i32>| {
        let query = "query($of: [Int!]!) { kinds(of: $of) { a: id b: id c: id } }";
        let variables = Variables::from_value(value!({ "of": of }));
        schema.execute(Request::new(query).variables(variables))
    };
    for _ in 0..2 {
        for kinds in [vec![0], vec![1], vec![2], vec![0, 1, 0, 1], vec![2; 20]] {
            assert_eq!(run(kinds).await.errors, []);
        }
        let refused = run(vec![0, 1, 2]).await;
        assert_eq!(refusal(refused), (ErrorCode::TooManySelections, 8));
    }
}
