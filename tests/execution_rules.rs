// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The rules of section 6 of the specification, for how a request is run, and of
//! section 3 for what is made of values. Each holds for a schema of Rust types and
//! for the same one made at run time.

#![cfg(all(feature = "resolvers", feature = "dynamic-schema"))]

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use futures_util::{StreamExt, stream};
use graphql_turbo::{
    Context, Enum, Error, ID, InputObject, Interface, Name, Object, Request, Response, Result,
    Schema, Subscription, Union, Value, Variables, dynamic, value,
};
use serde_json::{Value as Json, json};
use tokio::sync::Barrier;

#[derive(Enum, Clone, Copy, PartialEq, Eq)]
enum Color {
    Red,
    Blue,
}

struct Dog;

#[Object]
impl Dog {
    async fn name(&self) -> &str {
        "Rex"
    }

    async fn barks(&self) -> bool {
        true
    }
}

struct Cat;

#[Object]
impl Cat {
    async fn name(&self) -> &str {
        "Tom"
    }

    async fn lives(&self) -> i32 {
        9
    }
}

#[derive(Interface)]
#[graphql(field(name = "name", ty = "&str"))]
enum Pet {
    Dog(Dog),
    Cat(Cat),
}

#[derive(Union)]
enum CatOrDog {
    Dog(Dog),
    Cat(Cat),
}

/// Fields that fail and fields that do not, of every nullability.
struct Node;

#[Object]
impl Node {
    async fn id(&self) -> i32 {
        1
    }

    async fn fail(&self) -> Result<i32> {
        Err(Error::new("fail"))
    }

    async fn fail_opt(&self) -> Option<Result<i32>> {
        Some(Err(Error::new("fail")))
    }

    async fn node(&self) -> Node {
        Node
    }

    async fn node_opt(&self) -> Option<Node> {
        Some(Node)
    }

    async fn nodes(&self) -> Vec<Node> {
        vec![Node, Node]
    }

    async fn nodes_opt(&self) -> Option<Vec<Option<Node>>> {
        Some(vec![Some(Node), None, Some(Node)])
    }

    async fn nodes_opt_of_some(&self) -> Option<Vec<Node>> {
        Some(vec![Node, Node])
    }

    async fn nested(&self) -> Option<Vec<Option<Vec<Node>>>> {
        Some(vec![Some(vec![Node]), Some(vec![Node, Node])])
    }
}

#[derive(InputObject)]
struct Values {
    int: Option<i32>,
    float: Option<f64>,
    id: Option<ID>,
    string: Option<String>,
    boolean: Option<bool>,
    color: Option<Color>,
    ints: Option<Vec<Option<i32>>>,
    lists: Option<Vec<Vec<i32>>>,
}

struct Query;

#[Object]
impl Query {
    async fn node(&self) -> Node {
        Node
    }

    async fn node_opt(&self) -> Option<Node> {
        Some(Node)
    }

    async fn fail(&self) -> Result<i32> {
        Err(Error::new("fail"))
    }

    async fn pets(&self) -> Vec<Pet> {
        vec![Dog.into(), Cat.into()]
    }

    async fn any(&self) -> Vec<CatOrDog> {
        vec![Dog.into(), Cat.into()]
    }

    async fn id_of_number(&self) -> ID {
        7.into()
    }

    async fn color(&self) -> Color {
        Color::Red
    }

    async fn colors(&self, colors: Vec<Color>) -> Vec<Color> {
        colors
    }

    async fn echo(&self, by: Values) -> String {
        let mut text = Vec::new();
        text.extend(by.int.map(|value| format!("int {value}")));
        text.extend(by.float.map(|value| format!("float {value:?}")));
        text.extend(by.id.map(|value| format!("id {}", value.0)));
        text.extend(by.string.map(|value| format!("string {value}")));
        text.extend(by.boolean.map(|value| format!("boolean {value}")));
        text.extend(by.color.map(|value| {
            format!(
                "color {}",
                match value {
                    Color::Red => "RED",
                    Color::Blue => "BLUE",
                }
            )
        }));
        text.extend(by.ints.map(|value| format!("ints {value:?}")));
        text.extend(by.lists.map(|value| format!("lists {value:?}")));
        text.join(", ")
    }

    /// Ends when two of it run at once.
    async fn meet(&self, ctx: &Context<'_>) -> bool {
        ctx.data_unchecked::<Barrier>().wait().await;
        true
    }
}

struct Mutation;

#[Object]
impl Mutation {
    async fn wait(&self, ctx: &Context<'_>, name: String, turns: u32) -> Result<String> {
        run_in_turn(ctx.data_unchecked::<Log>(), &name, turns).await;
        match name.as_str() {
            "fail" => Err(Error::new("fail")),
            _ => Ok(name),
        }
    }

    async fn wait_opt(&self, ctx: &Context<'_>, name: String) -> Option<Result<String>> {
        run_in_turn(ctx.data_unchecked::<Log>(), &name, 0).await;
        Some(match name.as_str() {
            "fail" => Err(Error::new("fail")),
            _ => Ok(name),
        })
    }
}

type Log = Arc<Mutex<Vec<String>>>;

async fn run_in_turn(log: &Log, name: &str, turns: u32) {
    log.lock().unwrap().push(format!("{name} begins"));
    for _ in 0..turns {
        tokio::task::yield_now().await;
    }
    log.lock().unwrap().push(format!("{name} ends"));
}

struct Events;

#[Subscription]
impl Events {
    async fn numbers(&self) -> impl futures_util::Stream<Item = Result<i32>> {
        stream::iter([Ok(1), Err(Error::new("fail")), Ok(3)])
    }

    async fn nodes(&self) -> impl futures_util::Stream<Item = Node> {
        stream::iter([Node, Node])
    }

    async fn fails(&self) -> Result<impl futures_util::Stream<Item = i32>> {
        Err::<stream::Empty<i32>, _>(Error::new("fail"))
    }
}

fn dynamic_schema() -> dynamic::SchemaBuilder {
    use dynamic::*;

    fn field(
        name: &str,
        ty: TypeRef,
        value: impl Fn() -> Result<Option<FieldValue<'static>>> + Send + Sync + 'static,
    ) -> Field {
        Field::new(name, ty, move |_| {
            let value = value();
            FieldFuture::new(async move { value })
        })
    }
    fn node() -> FieldValue<'static> {
        FieldValue::owned_any(())
    }
    fn fail() -> Result<Option<FieldValue<'static>>> {
        Err(Error::new("fail"))
    }
    fn list(
        items: impl IntoIterator<Item = FieldValue<'static>>,
    ) -> Result<Option<FieldValue<'static>>> {
        Ok(Some(FieldValue::list(items)))
    }
    fn pets() -> Result<Option<FieldValue<'static>>> {
        list(["Dog", "Cat"].map(|name| node().with_type(name)))
    }
    fn text(value: &str) -> Result<Option<FieldValue<'static>>> {
        Ok(Some(Value::from(value).into()))
    }
    fn number(value: i32) -> Result<Option<FieldValue<'static>>> {
        Ok(Some(Value::from(value).into()))
    }
    let int = || TypeRef::named_nn(TypeRef::INT);

    let object = Object::new("Node")
        .field(field("id", int(), || number(1)))
        .field(field("fail", int(), fail))
        .field(field("failOpt", TypeRef::named(TypeRef::INT), fail))
        .field(field("node", TypeRef::named_nn("Node"), || {
            Ok(Some(node()))
        }))
        .field(field("nodeOpt", TypeRef::named("Node"), || {
            Ok(Some(node()))
        }))
        .field(field("nodes", TypeRef::named_nn_list_nn("Node"), || {
            list([node(), node()])
        }))
        .field(field("nodesOpt", TypeRef::named_list("Node"), || {
            list([node(), FieldValue::NULL, node()])
        }))
        .field(field(
            "nodesOptOfSome",
            TypeRef::named_nn_list("Node"),
            || list([node(), node()]),
        ))
        .field(field(
            "nested",
            TypeRef::List(Box::new(TypeRef::named_nn_list("Node"))),
            || {
                list([
                    FieldValue::list([node()]),
                    FieldValue::list([node(), node()]),
                ])
            },
        ));
    let string = || TypeRef::named_nn(TypeRef::STRING);
    let dog = Object::new("Dog")
        .implement("Pet")
        .field(field("name", string(), || text("Rex")))
        .field(field("barks", TypeRef::named_nn(TypeRef::BOOLEAN), || {
            Ok(Some(Value::from(true).into()))
        }));
    let cat = Object::new("Cat")
        .implement("Pet")
        .field(field("name", string(), || text("Tom")))
        .field(field("lives", int(), || number(9)));
    let colors = InputValue::new("colors", TypeRef::named_nn_list_nn("Color"));
    let query = Object::new("Query")
        .field(field("node", TypeRef::named_nn("Node"), || {
            Ok(Some(node()))
        }))
        .field(field("nodeOpt", TypeRef::named("Node"), || {
            Ok(Some(node()))
        }))
        .field(field("fail", int(), fail))
        .field(field("pets", TypeRef::named_nn_list_nn("Pet"), pets))
        .field(field("any", TypeRef::named_nn_list_nn("CatOrDog"), pets))
        .field(field("idOfNumber", TypeRef::named_nn(TypeRef::ID), || {
            number(7)
        }))
        .field(field("color", TypeRef::named_nn("Color"), || {
            Ok(Some(Value::Enum(Name::new("RED")).into()))
        }))
        .field(
            Field::new("colors", TypeRef::named_nn_list_nn("Color"), |ctx| {
                FieldFuture::new(
                    async move { Ok(Some(ctx.args.try_get("colors")?.as_value().clone())) },
                )
            })
            .argument(colors),
        )
        .field(Field::new(
            "meet",
            TypeRef::named_nn(TypeRef::BOOLEAN),
            |ctx| {
                FieldFuture::new(async move {
                    ctx.data_unchecked::<Barrier>().wait().await;
                    Ok(Some(Value::from(true)))
                })
            },
        ));
    let wait = |name: &str, ty| {
        Field::new(name, ty, |ctx| {
            FieldFuture::new(async move {
                let name = ctx.args.try_get("name")?.string()?.to_string();
                let turns = match ctx.args.get("turns") {
                    Some(turns) => turns.u64()? as u32,
                    None => 0,
                };
                run_in_turn(ctx.data_unchecked::<Log>(), &name, turns).await;
                match name.as_str() {
                    "fail" => Err(Error::new("fail")),
                    _ => Ok(Some(Value::from(name))),
                }
            })
        })
        .argument(InputValue::new("name", TypeRef::named_nn(TypeRef::STRING)))
    };
    let mutation = Object::new("Mutation")
        .field(wait("wait", string()).argument(InputValue::new("turns", int())))
        .field(wait("waitOpt", TypeRef::named(TypeRef::STRING)));
    let events = Subscription::new("Events")
        .field(SubscriptionField::new("numbers", int(), |_| {
            SubscriptionFieldFuture::new(async {
                Ok(stream::iter([
                    Ok(Value::from(1)),
                    Err(Error::new("fail")),
                    Ok(Value::from(3)),
                ]))
            })
        }))
        .field(SubscriptionField::new(
            "nodes",
            TypeRef::named_nn("Node"),
            |_| SubscriptionFieldFuture::new(async { Ok(stream::iter([Ok(node()), Ok(node())])) }),
        ))
        .field(SubscriptionField::new("fails", int(), |_| {
            SubscriptionFieldFuture::new(async {
                Err::<stream::Empty<Result<Value>>, _>(Error::new("fail"))
            })
        }));
    dynamic::Schema::build("Query", Some("Mutation"), Some("Events"))
        .register(Interface::new("Pet").field(InterfaceField::new("name", string())))
        .register(
            Union::new("CatOrDog")
                .possible_type("Cat")
                .possible_type("Dog"),
        )
        .register(dynamic::Enum::new("Color").item("RED").item("BLUE"))
        .register(object)
        .register(dog)
        .register(cat)
        .register(query)
        .register(mutation)
        .register(events)
}

/// Both schemas, one after the other.
struct Schemas {
    of_types: Schema<Query, Mutation, Events>,
    dynamic: dynamic::Schema,
    log: Log,
}

fn schemas() -> Schemas {
    let log = Log::default();
    Schemas {
        of_types: Schema::build(Query, Mutation, Events)
            .data(log.clone())
            .data(Barrier::new(2))
            .finish()
            .unwrap(),
        dynamic: dynamic_schema()
            .data(log.clone())
            .data(Barrier::new(2))
            .finish()
            .unwrap(),
        log,
    }
}

fn as_json(response: &Response) -> Json {
    serde_json::to_value(response).unwrap()
}

/// Runs a request in both schemas, and checks all of the response, as text: the
/// order of the fields is a part of it.
#[track_caller]
fn check(request: impl Into<Request>, expected: &str) {
    let request = request.into();
    let schemas = schemas();
    let run = |request: Request| async {
        [
            schemas.of_types.execute(clone(&request)).await,
            schemas.dynamic.execute(request).await,
        ]
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    let responses = runtime.block_on(run(clone(&request)));
    for (kind, response) in ["types", "dynamic"].into_iter().zip(responses) {
        let text = serde_json::to_string(&response).unwrap();
        assert_eq!(text, expected, "{kind}: {}", request.query);
    }
}

fn clone(request: &Request) -> Request {
    Request::new(request.query.clone()).variables(request.variables.clone())
}

/// The text of a response in which one field fails.
fn failed(data: &str, line_column: (usize, usize), path: Json) -> String {
    let (line, column) = line_column;
    format!(
        r#"{{"errors":[{{"message":"fail","locations":[{{"line":{line},"column":{column}}}],"path":{path}}}],"data":{data}}}"#
    )
}

#[test]
fn an_error_makes_the_nearest_nullable_parent_null() {
    check(
        "{ nodeOpt { id failOpt node { id } } }",
        &failed(
            r#"{"nodeOpt":{"id":1,"failOpt":null,"node":{"id":1}}}"#,
            (1, 16),
            json!(["nodeOpt", "failOpt"]),
        ),
    );
    check(
        "{ nodeOpt { id fail } color }",
        &failed(
            r#"{"nodeOpt":null,"color":"RED"}"#,
            (1, 16),
            json!(["nodeOpt", "fail"]),
        ),
    );
    check(
        "{ node { a: nodeOpt { node { node { fail } } } id } }",
        &failed(
            r#"{"node":{"a":null,"id":1}}"#,
            (1, 37),
            json!(["node", "a", "node", "node", "fail"]),
        ),
    );
}

#[test]
fn an_error_with_no_nullable_parent_makes_the_data_null() {
    check("{ color fail }", &failed("null", (1, 9), json!(["fail"])));
    check(
        "{\n  color\n  node { node { x: fail } }\n}",
        &failed("null", (3, 17), json!(["node", "node", "x"])),
    );
    check(
        "{ node { nodes { fail } } }",
        &failed("null", (1, 18), json!(["node", "nodes", 0, "fail"])),
    );
}

#[test]
fn errors_in_lists() {
    // The items may be null: each that fails is, with an error of its own.
    check(
        "{ nodeOpt { nodesOpt { fail } } }",
        r#"{"errors":[{"message":"fail","locations":[{"line":1,"column":24}],"path":["nodeOpt","nodesOpt",0,"fail"]},{"message":"fail","locations":[{"line":1,"column":24}],"path":["nodeOpt","nodesOpt",2,"fail"]}],"data":{"nodeOpt":{"nodesOpt":[null,null,null]}}}"#,
    );
    // The items may not be, but the list may. It is null once, for one error.
    check(
        "{ nodeOpt { id nodesOptOfSome { fail } } }",
        &failed(
            r#"{"nodeOpt":{"id":1,"nodesOptOfSome":null}}"#,
            (1, 33),
            json!(["nodeOpt", "nodesOptOfSome", 0, "fail"]),
        ),
    );
    // Neither may be.
    check(
        "{ nodeOpt { id nodes { fail } } color }",
        &failed(
            r#"{"nodeOpt":null,"color":"RED"}"#,
            (1, 24),
            json!(["nodeOpt", "nodes", 0, "fail"]),
        ),
    );
    // Each of the inner lists is null.
    check(
        "{ nodeOpt { nested { fail } } }",
        r#"{"errors":[{"message":"fail","locations":[{"line":1,"column":22}],"path":["nodeOpt","nested",0,0,"fail"]},{"message":"fail","locations":[{"line":1,"column":22}],"path":["nodeOpt","nested",1,0,"fail"]}],"data":{"nodeOpt":{"nested":[null,null]}}}"#,
    );
}

#[test]
fn several_errors() {
    check(
        "{ a: nodeOpt { failOpt } b: nodeOpt { fail } }",
        r#"{"errors":[{"message":"fail","locations":[{"line":1,"column":16}],"path":["a","failOpt"]},{"message":"fail","locations":[{"line":1,"column":39}],"path":["b","fail"]}],"data":{"a":{"failOpt":null},"b":null}}"#,
    );
}

#[test]
fn the_error_of_a_merged_field_is_reported_once() {
    check(
        "{ nodeOpt { failOpt } nodeOpt { failOpt id } }",
        &failed(
            r#"{"nodeOpt":{"failOpt":null,"id":1}}"#,
            (1, 13),
            json!(["nodeOpt", "failOpt"]),
        ),
    );
}

#[test]
fn fields_are_in_the_order_of_the_request() {
    check(
        "{ z: color a: color node { nodeOpt { id } id } m: color }",
        r#"{"data":{"z":"RED","a":"RED","node":{"nodeOpt":{"id":1},"id":1},"m":"RED"}}"#,
    );
    // Where a name is first, also in a fragment.
    check(
        "{ ...F color node { id } a: color } fragment F on Query { node { node { id } } color b: color }",
        r#"{"data":{"node":{"node":{"id":1},"id":1},"color":"RED","b":"RED","a":"RED"}}"#,
    );
}

#[test]
fn fields_of_fragments_are_merged() {
    check(
        "{ node { ...F ... on Node { nodeOpt { a: id } } ... { nodeOpt { b: id } } } }
         fragment F on Node { nodeOpt { id ...G } }
         fragment G on Node { c: id }",
        r#"{"data":{"node":{"nodeOpt":{"id":1,"c":1,"a":1,"b":1}}}}"#,
    );
    check(
        "{ pets { name ... on Dog { barks } ... on Cat { lives } ... on Pet { n: name } } }",
        r#"{"data":{"pets":[{"name":"Rex","barks":true,"n":"Rex"},{"name":"Tom","lives":9,"n":"Tom"}]}}"#,
    );
    check(
        "{ any { ... on Pet { name } ... on Cat { lives } ... on CatOrDog { __typename } } }",
        r#"{"data":{"any":[{"name":"Rex","__typename":"Dog"},{"name":"Tom","lives":9,"__typename":"Cat"}]}}"#,
    );
}

#[test]
fn skip_and_include() {
    // Selected unless `skip` is true or `include` is false.
    for (skip, include, is_selected) in [
        (false, true, true),
        (false, false, false),
        (true, true, false),
        (true, false, false),
    ] {
        let expected = match is_selected {
            true => r#"{"data":{"node":{"a":1,"id":1}}}"#,
            false => r#"{"data":{"node":{"id":1}}}"#,
        };
        for selection in [
            "a: id @skip(if: $s) @include(if: $i)",
            "a: id @include(if: $i) @skip(if: $s)",
            "... @skip(if: $s) @include(if: $i) { a: id }",
            "... on Node @include(if: $i) @skip(if: $s) { a: id }",
            "...F @skip(if: $s) @include(if: $i)",
        ] {
            let fragment = match selection.starts_with("...F") {
                true => " fragment F on Node { a: id }",
                false => "",
            };
            let request = Request::new(format!(
                "query($s: Boolean!, $i: Boolean! = true) {{ node {{ {selection} id }} }}{fragment}"
            ))
            .variables(Variables::from_value(value!({ "s": skip, "i": include })));
            check(request, expected);
        }
    }
    // The field is still selected by another selection of it.
    check(
        "{ node { id @skip(if: true) id } }",
        r#"{"data":{"node":{"id":1}}}"#,
    );
    // A fragment that is left out once is not left out for good.
    check(
        "{ node { ...F @skip(if: true) ...F } } fragment F on Node { id }",
        r#"{"data":{"node":{"id":1}}}"#,
    );
    check("{ node @include(if: false) { id } }", r#"{"data":{}}"#);
}

/// An object that is asked for with `{}` is resolved, and is an empty one.
#[test]
fn empty_selection_sets() {
    for (query, expected) in [
        ("{}", r#"{"data":{}}"#),
        ("mutation {}", r#"{"data":{}}"#),
        ("{ node {} }", r#"{"data":{"node":{}}}"#),
        (
            "{ node { nodes {} nodesOpt {} nested {} nodeOpt {} } }",
            r#"{"data":{"node":{"nodes":[{},{}],"nodesOpt":[{},null,{}],"nested":[[{}],[{},{}]],"nodeOpt":{}}}}"#,
        ),
        (
            "{ pets {} any {} }",
            r#"{"data":{"pets":[{},{}],"any":[{},{}]}}"#,
        ),
        (
            "{ __schema {} __type(name: \"Node\") {} }",
            r#"{"data":{"__schema":{},"__type":{}}}"#,
        ),
        (
            "{ node { ... {} ... on Node {} } }",
            r#"{"data":{"node":{}}}"#,
        ),
        (
            "{ node { ...F id } ...G } fragment F on Node {} fragment G on Query {}",
            r#"{"data":{"node":{"id":1}}}"#,
        ),
        ("{ node {} node { id } }", r#"{"data":{"node":{"id":1}}}"#),
        ("{ node { id } node {} }", r#"{"data":{"node":{"id":1}}}"#),
        ("{ node @include(if: true) {} }", r#"{"data":{"node":{}}}"#),
        ("{ node @skip(if: true) {} }", r#"{"data":{}}"#),
        (
            "{ node { ... @skip(if: true) {} a: nodeOpt @skip(if: false) {} } }",
            r#"{"data":{"node":{"a":{}}}}"#,
        ),
    ] {
        check(query, expected);
    }
    for (skip, expected) in [
        (true, r#"{"data":{"pets":[{},{}]}}"#),
        (false, r#"{"data":{"node":{},"pets":[{},{}]}}"#),
    ] {
        let request = Request::new("query($s: Boolean!) { node @skip(if: $s) {} pets {} }");
        check(
            request.variables(Variables::from_value(value!({ "s": skip }))),
            expected,
        );
    }
}

#[test]
fn typename() {
    check(
        "{ __typename t: __typename node { __typename } pets { __typename } any { t: __typename } }",
        r#"{"data":{"__typename":"Query","t":"Query","node":{"__typename":"Node"},"pets":[{"__typename":"Dog"},{"__typename":"Cat"}],"any":[{"t":"Dog"},{"t":"Cat"}]}}"#,
    );
    check(
        "mutation { __typename }",
        r#"{"data":{"__typename":"Mutation"}}"#,
    );
}

#[test]
fn results_of_scalars_and_enums() {
    check(
        "{ idOfNumber color }",
        r#"{"data":{"idOfNumber":"7","color":"RED"}}"#,
    );
    check(
        Request::new("query($c: [Color!]!) { colors(colors: $c) one: colors(colors: BLUE) }")
            .variables(Variables::from_value(value!({ "c": ["RED", "BLUE"] }))),
        r#"{"data":{"colors":["RED","BLUE"],"one":["BLUE"]}}"#,
    );
}

/// The first message for a value of `Values`, or what was made of it.
async fn echo(value: &str, variables: Option<Value>) -> String {
    let query = match &variables {
        Some(_) => format!(
            "query($v: {value}) {{ echo(by: {{ {} : $v }}) }}",
            field_of(value)
        ),
        None => format!("{{ echo(by: {{ {value} }}) }}"),
    };
    let variables = variables.map(|value| Variables::from_value(value!({ "v": value })));
    let request = Request::new(query).variables(variables.unwrap_or_default());
    let response = schemas().of_types.execute(request).await;
    match response.errors.first() {
        Some(error) => format!("error: {}", error.message),
        None => as_json(&response)["data"]["echo"]
            .as_str()
            .unwrap()
            .to_string(),
    }
}

fn field_of(ty: &str) -> &'static str {
    match ty {
        "Int" => "int",
        "Float" => "float",
        "ID" => "id",
        "String" => "string",
        "Boolean" => "boolean",
        "Color" => "color",
        "[Int]" => "ints",
        "[[Int!]!]" => "lists",
        _ => unreachable!("{ty}"),
    }
}

#[tokio::test]
async fn input_values() {
    for (value, expected) in [
        ("int: 1", "int 1"),
        ("int: -2147483648", "int -2147483648"),
        ("float: 1", "float 1.0"),
        ("float: 1.5e2", "float 150.0"),
        ("id: 1", "id 1"),
        ("id: -4", "id -4"),
        ("id: \"a\"", "id a"),
        ("string: \"a\"", "string a"),
        ("boolean: true", "boolean true"),
        ("color: BLUE", "color BLUE"),
        ("ints: 1", "ints [Some(1)]"),
        ("ints: [1, null]", "ints [Some(1), None]"),
        ("ints: null", ""),
        ("ints: []", "ints []"),
        ("lists: 1", "lists [[1]]"),
        ("lists: [[1], [2, 3]]", "lists [[1], [2, 3]]"),
        ("lists: [1, 2]", "lists [[1], [2]]"),
    ] {
        assert_eq!(echo(value, None).await, expected, "{value}");
    }
    for value in [
        "int: 1.0",
        "int: \"1\"",
        "int: true",
        "int: 2147483648",
        "int: -2147483649",
        "float: \"1\"",
        "float: true",
        "id: 1.5",
        "id: 4.0",
        "id: true",
        "id: RED",
        "string: 1",
        "string: true",
        "string: RED",
        "boolean: 1",
        "boolean: \"true\"",
        "color: \"RED\"",
        "color: GREEN",
        "color: 1",
        "ints: [1, \"2\"]",
        "ints: [[1]]",
        "lists: [null]",
        "lists: [[null]]",
    ] {
        let echoed = echo(value, None).await;
        assert!(echoed.starts_with("error: "), "{value}: {echoed}");
    }
}

#[tokio::test]
async fn input_values_of_variables() {
    for (ty, value, expected) in [
        ("Int", value!(1), "int 1"),
        ("Float", value!(1), "float 1.0"),
        ("Float", value!(1.5), "float 1.5"),
        ("ID", value!(1), "id 1"),
        ("ID", value!(-4), "id -4"),
        ("ID", value!("a"), "id a"),
        ("Color", value!("BLUE"), "color BLUE"),
        ("[Int]", value!(1), "ints [Some(1)]"),
        ("[Int]", value!([1, null]), "ints [Some(1), None]"),
        ("[Int]", value!(null), ""),
        ("[[Int!]!]", value!(1), "lists [[1]]"),
    ] {
        let expected = expected.to_string();
        assert_eq!(
            echo(ty, Some(value.clone())).await,
            expected,
            "{ty} {value}"
        );
    }
    for (ty, value) in [
        ("Int", value!(1.5)),
        ("Int", value!(1.0)),
        ("Int", value!("1")),
        ("Int", value!(true)),
        ("Int", value!(2147483648_i64)),
        ("Float", value!("1")),
        ("ID", value!(1.5)),
        ("ID", value!(4.0)),
        ("String", value!(1)),
        ("Boolean", value!(1)),
        ("Color", value!("GREEN")),
        ("Color", value!(1)),
        ("[Int]", value!([1, "2"])),
        ("[[Int!]!]", value!([null])),
    ] {
        let echoed = echo(ty, Some(value.clone())).await;
        assert!(echoed.starts_with("error: "), "{ty} {value}: {echoed}");
    }
}

#[tokio::test]
async fn fields_of_a_query_run_side_by_side() {
    let schemas = schemas();
    let query = "{ a: meet b: meet }";
    let responses = async {
        [
            schemas.of_types.execute(query).await,
            schemas.dynamic.execute(query).await,
        ]
    };
    let responses = tokio::time::timeout(Duration::from_secs(60), responses);
    for response in responses.await.expect("one waits for the other") {
        assert_eq!(
            as_json(&response),
            json!({ "data": { "a": true, "b": true } })
        );
    }
}

#[tokio::test]
async fn fields_of_a_mutation_run_in_turn() {
    let schemas = schemas();
    let query = r#"mutation {
        a: wait(name: "a", turns: 9)
        ...F
        c: wait(name: "c", turns: 0)
        a: wait(name: "a", turns: 9)
    }
    fragment F on Mutation { b: wait(name: "b", turns: 3) }"#;
    for is_dynamic in [false, true] {
        let response = match is_dynamic {
            false => schemas.of_types.execute(query).await,
            true => schemas.dynamic.execute(query).await,
        };
        assert_eq!(
            serde_json::to_string(&response).unwrap(),
            r#"{"data":{"a":"a","b":"b","c":"c"}}"#
        );
        let log = std::mem::take(&mut *schemas.log.lock().unwrap());
        assert_eq!(
            log,
            [
                "a begins", "a ends", "b begins", "b ends", "c begins", "c ends"
            ]
        );
    }
}

#[tokio::test]
async fn an_error_in_a_mutation() {
    let schemas = schemas();
    // The field may be null: those after it run.
    let query = r#"mutation { fail: waitOpt(name: "fail") b: waitOpt(name: "b") }"#;
    for is_dynamic in [false, true] {
        let response = match is_dynamic {
            false => schemas.of_types.execute(query).await,
            true => schemas.dynamic.execute(query).await,
        };
        assert_eq!(
            serde_json::to_string(&response).unwrap(),
            failed(r#"{"fail":null,"b":"b"}"#, (1, 12), json!(["fail"]))
        );
        let log = std::mem::take(&mut *schemas.log.lock().unwrap());
        assert_eq!(log, ["fail begins", "fail ends", "b begins", "b ends"]);
    }
    // It may not: there is no data, and what comes after it need not run.
    let query = r#"mutation { fail: wait(name: "fail", turns: 0) b: waitOpt(name: "b") }"#;
    for is_dynamic in [false, true] {
        let response = match is_dynamic {
            false => schemas.of_types.execute(query).await,
            true => schemas.dynamic.execute(query).await,
        };
        assert_eq!(
            serde_json::to_string(&response).unwrap(),
            failed("null", (1, 12), json!(["fail"]))
        );
        let log = std::mem::take(&mut *schemas.log.lock().unwrap());
        assert_eq!(log, ["fail begins", "fail ends"]);
    }
}

#[tokio::test]
async fn events_of_a_subscription() {
    let schemas = schemas();
    for (query, expected) in [
        (
            "subscription { n: numbers }",
            vec![
                r#"{"data":{"n":1}}"#.to_string(),
                failed("null", (1, 16), json!(["n"])),
            ],
        ),
        (
            "subscription { nodes { id failOpt __typename } }",
            vec![
                failed(
                    r#"{"nodes":{"id":1,"failOpt":null,"__typename":"Node"}}"#,
                    (1, 27),
                    json!(["nodes", "failOpt"]),
                );
                2
            ],
        ),
        (
            "subscription { nodes { id fail } }",
            vec![failed("null", (1, 27), json!(["nodes", "fail"])); 2],
        ),
        // There is no stream of events: one response with the error.
        (
            "subscription { fails }",
            vec![failed("null", (1, 16), json!(["fails"])).replace(r#","data":null"#, "")],
        ),
    ] {
        let of_types = schemas.of_types.execute_stream(query);
        let of_types: Vec<_> = of_types.collect().await;
        let dynamic: Vec<_> = schemas.dynamic.execute_stream(query).collect().await;
        for (kind, responses) in [("types", of_types), ("dynamic", dynamic)] {
            let texts: Vec<_> = responses
                .iter()
                .map(|response| serde_json::to_string(response).unwrap())
                .collect();
            assert_eq!(texts, expected, "{kind}: {query}");
        }
    }
}

#[tokio::test]
async fn a_field_is_resolved_once() {
    struct Query(AtomicUsize);

    #[Object]
    impl Query {
        async fn count(&self) -> usize {
            self.0.fetch_add(1, Ordering::Relaxed) + 1
        }
    }
    let schema = Schema::new(
        Query(AtomicUsize::new(0)),
        graphql_turbo::EmptyMutation,
        graphql_turbo::EmptySubscription,
    )
    .unwrap();
    let query = "{ count ...F ... { count } count } fragment F on Query { count }";
    assert_eq!(
        as_json(&schema.execute(query).await),
        json!({ "data": { "count": 1 } })
    );
}

#[tokio::test]
async fn results_that_are_not_of_their_type() {
    use dynamic::{Field, FieldFuture, FieldValue, Object, TypeRef};

    let run = |ty: &'static str, value: FieldValue<'static>| async move {
        let value = Mutex::new(Some(value));
        let query = Object::new("Query").field(Field::new("a", TypeRef::named(ty), move |_| {
            FieldFuture::Value(value.lock().unwrap().take())
        }));
        let schema = dynamic::Schema::build("Query", None, None)
            .register(dynamic::Enum::new("Color").item("RED"))
            .register(query)
            .finish()
            .unwrap();
        let query = match ty {
            "Query" => "{ a { __typename } }",
            _ => "{ a }",
        };
        as_json(&schema.execute(query).await)
    };
    for (ty, value, expected) in [
        ("Int", value!(1), json!(1)),
        ("Float", value!(1), json!(1)),
        ("Float", value!(1.5), json!(1.5)),
        ("ID", value!(1), json!("1")),
        ("ID", value!("a"), json!("a")),
        ("Color", value!("RED"), json!("RED")),
        ("Color", value!(null), json!(null)),
        ("Query", value!(null), json!(null)),
    ] {
        let response = run(ty, value.into()).await;
        assert_eq!(response, json!({ "data": { "a": expected } }), "{ty}");
    }
    for (ty, value) in [
        ("Int", value!("1")),
        ("Int", value!(1.5)),
        ("Int", value!(true)),
        ("Int", value!([1])),
        ("Float", value!("1.5")),
        ("String", value!(1)),
        ("Boolean", value!(1)),
        ("ID", value!(1.5)),
        ("Color", value!("BLUE")),
        ("Color", value!(1)),
    ] {
        let response = run(ty, value.clone().into()).await;
        assert_eq!(response["data"], json!({ "a": null }), "{ty} {value}");
        assert_eq!(
            response["errors"].as_array().unwrap().len(),
            1,
            "{ty} {value}"
        );
        assert_eq!(response["errors"][0]["path"], json!(["a"]), "{ty} {value}");
        let locations = json!([{ "line": 1, "column": 3 }]);
        assert_eq!(
            response["errors"][0]["locations"], locations,
            "{ty} {value}"
        );
    }
}

/// What the specification says of numbers that are not in the range of their type.
#[tokio::test]
async fn results_that_are_out_of_range() {
    struct Query;

    #[Object]
    impl Query {
        async fn big(&self) -> Option<i64> {
            Some(1 << 31)
        }

        async fn small(&self) -> Option<i64> {
            Some(-(1 << 31) - 1)
        }

        async fn infinite(&self) -> Option<f64> {
            Some(f64::INFINITY)
        }

        async fn not_a_number(&self) -> Option<f64> {
            Some(f64::NAN)
        }

        async fn floats(&self) -> Vec<f64> {
            vec![1.0, f64::NAN]
        }
    }
    let schema = Schema::new(
        Query,
        graphql_turbo::EmptyMutation,
        graphql_turbo::EmptySubscription,
    )
    .unwrap();
    for field in ["big", "small", "infinite", "notANumber"] {
        let response = as_json(&schema.execute(format!("{{ {field} }}")).await);
        assert_eq!(response["data"], json!({ field: null }));
        assert_eq!(response["errors"][0]["path"], json!([field]));
        let code = &response["errors"][0]["extensions"]["code"];
        assert_eq!(*code, json!("INTERNAL_SERVER_ERROR"));
    }
    let response = as_json(&schema.execute("{ floats }").await);
    assert_eq!(response["data"], json!(null));
    assert_eq!(response["errors"][0]["path"], json!(["floats", 1]));
}

/// What the resolvers of a dynamic schema are given.
#[tokio::test]
async fn arguments_of_dynamic_schemas() {
    use dynamic::{Field, FieldFuture, InputObject, InputValue, Object, TypeRef};

    let ints = || InputValue::new("ints", TypeRef::named_nn_list(TypeRef::INT));
    let lists = TypeRef::List(Box::new(TypeRef::named_list(TypeRef::ID)));
    let field = Field::new("a", TypeRef::named(TypeRef::STRING), |ctx| {
        let text = Value::Object(
            ctx.args
                .iter()
                .map(|(name, value)| (name.clone(), value.as_value().clone()))
                .collect(),
        );
        FieldFuture::from_value(Some(Value::from(text.to_string())))
    });
    let field = field
        .argument(ints())
        .argument(InputValue::new("lists", lists))
        .argument(InputValue::new("by", TypeRef::named("By")));
    let schema = dynamic::Schema::build("Query", None, None)
        .register(InputObject::new("By").field(ints().default_value(1)))
        .register(Object::new("Query").field(field))
        .finish()
        .unwrap();
    for (arguments, expected) in [
        ("ints: 1", "{ints: [1]}"),
        ("ints: [1]", "{ints: [1]}"),
        ("ints: null", "{ints: null}"),
        ("lists: 1", "{lists: [[\"1\"]]}"),
        (
            "lists: [1, null, [\"a\", 2]]",
            "{lists: [[\"1\"], null, [\"a\", \"2\"]]}",
        ),
        ("by: { ints: 2 }", "{by: {ints: [2]}}"),
        ("by: {}", "{by: {ints: [1]}}"),
        ("ints: $v", "{ints: [3]}"),
    ] {
        let variables = if arguments.contains('$') {
            "query($v: [Int!] = 3)"
        } else {
            ""
        };
        let response = schema
            .execute(format!("{variables} {{ a({arguments}) }}"))
            .await;
        assert_eq!(
            as_json(&response),
            json!({ "data": { "a": expected } }),
            "{arguments}"
        );
    }
}

/// More fields than are looked for one after the other, in the object that is
/// selected from as in the one that is given.
#[tokio::test]
async fn objects_with_many_fields() {
    #[derive(InputObject)]
    struct Inner {
        a: i32,
        #[graphql(default = 7)]
        b: i32,
    }

    #[derive(InputObject)]
    struct Many {
        f0: i32,
        f1: Option<i32>,
        f2: i32,
        f3: i32,
        f4: i32,
        f5: i32,
        f6: i32,
        f7: i32,
        #[graphql(default = 80)]
        f8: i32,
        inner: Inner,
        #[graphql(default)]
        list: Vec<i32>,
    }

    struct Root;

    #[Object]
    impl Root {
        async fn sum(&self, by: Many) -> Vec<Option<i32>> {
            vec![
                Some(by.f0),
                by.f1,
                Some(by.f2 + by.f3 + by.f4 + by.f5 + by.f6 + by.f7),
                Some(by.f8),
                Some(by.inner.a),
                Some(by.inner.b),
                Some(by.list.len() as i32),
            ]
        }

        async fn me(&self) -> Root {
            Root
        }

        async fn one(&self) -> i32 {
            1
        }
    }

    let schema = Schema::new(
        Root,
        graphql_turbo::EmptyMutation,
        graphql_turbo::EmptySubscription,
    )
    .unwrap();
    let first = "f0: 1, f2: 1, f3: 1, f4: 1, f5: 1, f6: 1, f7: 1";
    for (fields, expected) in [
        ("inner: { a: 3 }", json!([1, null, 6, 80, 3, 7, 0])),
        (
            "f1: 5, f8: 8, inner: { b: 1, a: 2 }, list: [1, 2]",
            json!([1, 5, 6, 8, 2, 1, 2]),
        ),
        (
            "f1: null, inner: { a: 3 }",
            json!([1, null, 6, 80, 3, 7, 0]),
        ),
    ] {
        let response = schema
            .execute(format!("{{ sum(by: {{ {first}, {fields} }}) }}"))
            .await;
        assert_eq!(as_json(&response), json!({ "data": { "sum": expected } }));
    }
    let query = format!("{{ sum(by: {{ {first}, inner: {{ a: 1 }}, f9: 1 }}) }}");
    let response = schema.execute(query).await;
    assert!(response.errors[0].message.contains("f9"), "{response:?}");

    // Forty names, half of them again in a fragment that adds to what is selected.
    let names: String = (0..40)
        .map(|at| format!("n{at}: me {{ a: one }} "))
        .collect();
    let again: String = (0..60)
        .step_by(2)
        .map(|at| format!("n{at}: me {{ b: one }} "))
        .collect();
    let query = format!("{{ {names} ...F ...F }} fragment F on Root {{ {again} }}");
    let response = schema.execute(query).await;
    let data = as_json(&response);
    let data = data["data"].as_object().unwrap();
    assert_eq!(data.len(), 50);
    for at in 0..60 {
        let expected = match (at < 40, at % 2 == 0) {
            (true, true) => json!({ "a": 1, "b": 1 }),
            (true, false) => json!({ "a": 1 }),
            (false, true) => json!({ "b": 1 }),
            (false, false) => continue,
        };
        assert_eq!(data[&format!("n{at}")], expected, "{at}");
    }
    let text = serde_json::to_string(&response).unwrap();
    let places: Vec<_> = (0..40).chain((40..60).step_by(2)).collect();
    assert!(places.is_sorted_by_key(|at| text.find(&format!("\"n{at}\":")).unwrap()));
}
