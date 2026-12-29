// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The query that tools send, over a schema with everything a schema can have.

#![cfg(feature = "resolvers")]

use futures_util::stream::{self, Stream};
use graphql_turbo::*;
use serde_json::{Value as Json, json};

const QUERY: &str = "
query IntrospectionQuery {
  __schema {
    description
    queryType { name kind }
    mutationType { name kind }
    subscriptionType { name kind }
    types { ...FullType }
    directives(includeDeprecated: true) {
      name
      description
      isRepeatable
      locations
      args(includeDeprecated: true) { ...InputValue }
      isDeprecated
      deprecationReason
    }
  }
}
fragment FullType on __Type {
  kind
  name
  description
  specifiedByURL
  isOneOf
  fields(includeDeprecated: true) {
    name
    description
    args(includeDeprecated: true) { ...InputValue }
    type { ...TypeRef }
    isDeprecated
    deprecationReason
  }
  inputFields(includeDeprecated: true) { ...InputValue }
  interfaces { ...TypeRef }
  enumValues(includeDeprecated: true) {
    name
    description
    isDeprecated
    deprecationReason
  }
  possibleTypes { ...TypeRef }
}
fragment InputValue on __InputValue {
  name
  description
  type { ...TypeRef }
  defaultValue
  isDeprecated
  deprecationReason
}
fragment TypeRef on __Type {
  kind
  name
  ofType { kind name ofType { kind name ofType { kind name ofType { kind name } } } }
}
";

/// The types of the introspection system, as the specification has them.
const SYSTEM_TYPES: &str = "\
OBJECT __Directive
  name: String!
  description: String
  isRepeatable: Boolean!
  locations: [__DirectiveLocation!]!
  args(includeDeprecated: Boolean! = false): [__InputValue!]!
  isDeprecated: Boolean!
  deprecationReason: String
ENUM __DirectiveLocation
  QUERY
  MUTATION
  SUBSCRIPTION
  FIELD
  FRAGMENT_DEFINITION
  FRAGMENT_SPREAD
  INLINE_FRAGMENT
  VARIABLE_DEFINITION
  SCHEMA
  SCALAR
  OBJECT
  FIELD_DEFINITION
  ARGUMENT_DEFINITION
  INTERFACE
  UNION
  ENUM
  ENUM_VALUE
  INPUT_OBJECT
  INPUT_FIELD_DEFINITION
  DIRECTIVE_DEFINITION
OBJECT __EnumValue
  name: String!
  description: String
  isDeprecated: Boolean!
  deprecationReason: String
OBJECT __Field
  name: String!
  description: String
  args(includeDeprecated: Boolean! = false): [__InputValue!]!
  type: __Type!
  isDeprecated: Boolean!
  deprecationReason: String
OBJECT __InputValue
  name: String!
  description: String
  type: __Type!
  defaultValue: String
  isDeprecated: Boolean!
  deprecationReason: String
OBJECT __Schema
  description: String
  types: [__Type!]!
  queryType: __Type!
  mutationType: __Type
  subscriptionType: __Type
  directives(includeDeprecated: Boolean! = false): [__Directive!]!
OBJECT __Type
  kind: __TypeKind!
  name: String
  description: String
  specifiedByURL: String
  fields(includeDeprecated: Boolean! = false): [__Field!]
  interfaces: [__Type!]
  possibleTypes: [__Type!]
  enumValues(includeDeprecated: Boolean! = false): [__EnumValue!]
  inputFields(includeDeprecated: Boolean! = false): [__InputValue!]
  ofType: __Type
  isOneOf: Boolean
ENUM __TypeKind
  SCALAR
  OBJECT
  INTERFACE
  UNION
  ENUM
  INPUT_OBJECT
  LIST
  NON_NULL
";

struct Url;

/// An address
#[Scalar(specified_by_url = "https://url.spec.whatwg.org/")]
impl ScalarType for Url {
    fn parse(_value: Value) -> InputValueResult<Self> {
        Ok(Self)
    }

    fn to_value(&self) -> Value {
        Value::from("https://example.com")
    }
}

/// How to order
#[derive(Enum, Copy, Clone, Eq, PartialEq)]
enum Order {
    /// Up
    Ascending,
    #[graphql(deprecation = "use \"ASCENDING\"")]
    Descending,
    #[graphql(deprecation)]
    Random,
}

/// A page
#[derive(InputObject)]
struct Page {
    /// How many
    #[graphql(default = 10)]
    first: i32,
    #[graphql(default_with = "Order::Ascending")]
    order: Order,
    #[graphql(default_with = "vec![0.5, 2.0]")]
    weights: Vec<f64>,
    #[graphql(default_with = "Some(\"a \\\"b\\\"\\n\".to_string())")]
    after: Option<String>,
    #[graphql(deprecation = "not used")]
    before: Option<ID>,
    next: Option<Box<Page>>,
}

/// One way
#[derive(OneofObject)]
enum By {
    /// The id
    Id(ID),
    Name(String),
}

#[derive(Interface)]
#[graphql(field(name = "id", ty = "ID", desc = "Which one"))]
enum Node {
    Named(Named),
}

/// Has a name
#[derive(Interface)]
#[graphql(
    field(name = "id", ty = "ID"),
    field(
        name = "name",
        ty = "String",
        deprecation = "use `id`",
        arg(name = "upper", ty = "bool", default = true)
    )
)]
enum Named {
    Film(Film),
    Person(Person),
}

struct Film;

/// A film
#[Object(directive = tagged::apply("x".to_string(), None), directive = tagged::apply("y".to_string(), None))]
impl Film {
    async fn id(&self) -> ID {
        "1".into()
    }

    /// The name
    async fn name(&self, #[graphql(desc = "In capitals", default = true)] _upper: bool) -> String {
        String::new()
    }

    #[graphql(deprecation)]
    async fn url(&self) -> Option<Url> {
        None
    }
}

struct Person;

#[Object]
impl Person {
    async fn id(&self) -> ID {
        "2".into()
    }

    async fn name(&self, #[graphql(default = true)] _upper: bool) -> String {
        String::new()
    }
}

/// What a search finds
#[derive(Union)]
enum Found {
    Film(Film),
    Person(Person),
}

struct Query;

#[Object]
impl Query {
    async fn node(&self, by: By) -> Option<Node> {
        match by {
            By::Id(_) => None,
            By::Name(_) => Some(Named::from(Film).into()),
        }
    }

    async fn search(
        &self,
        _page: Option<Page>,
        #[graphql(deprecation = "use `page`")] _limit: Option<i32>,
    ) -> Vec<Option<Found>> {
        vec![]
    }
}

struct Mutation;

#[Object]
impl Mutation {
    async fn rate(
        &self,
        #[graphql(default_with = "vec![Some(1), None]")] _stars: Vec<Option<i32>>,
    ) -> f64 {
        1.0
    }
}

struct Subscription;

#[Subscription]
impl Subscription {
    async fn ticks(&self) -> impl Stream<Item = i32> {
        stream::empty()
    }
}

/// Says what something is
#[TypeDirective(location = "Object", location = "FieldDefinition", repeatable)]
fn tagged(
    #[graphql(desc = "The tag")] name: String,
    #[graphql(deprecation = "none")] note: Option<String>,
) {
}

struct Traced;

impl CustomDirective for Traced {}

#[Directive(location = "Field", deprecation = "use @tagged")]
fn traced(#[graphql(default = 1)] level: i32) -> impl CustomDirective {
    let _ = level;
    Traced
}

fn schema() -> Schema<Query, Mutation, Subscription> {
    Schema::build(Query, Mutation, Subscription)
        .description("Films and people")
        .directive(traced)
        .finish()
        .unwrap()
}

fn named(kind: &str, name: &str) -> Json {
    json!({ "kind": kind, "name": name, "ofType": null })
}

fn scalar(name: &str) -> Json {
    named("SCALAR", name)
}

/// What is within has no `ofType` at the depth where the query stops.
fn non_null(of: Json) -> Json {
    json!({ "kind": "NON_NULL", "name": null, "ofType": of })
}

fn list(of: Json) -> Json {
    json!({ "kind": "LIST", "name": null, "ofType": of })
}

fn input(name: &str, description: Option<&str>, ty: Json, default: Option<&str>) -> Json {
    json!({
        "name": name,
        "description": description,
        "type": ty,
        "defaultValue": default,
        "isDeprecated": false,
        "deprecationReason": null,
    })
}

fn field(name: &str, description: Option<&str>, args: Json, ty: Json) -> Json {
    json!({
        "name": name,
        "description": description,
        "args": args,
        "type": ty,
        "isDeprecated": false,
        "deprecationReason": null,
    })
}

fn deprecated(mut what: Json, reason: &str) -> Json {
    what["isDeprecated"] = json!(true);
    what["deprecationReason"] = json!(reason);
    what
}

/// A type with nothing but what is in `rest`.
fn ty(kind: &str, name: &str, description: Option<&str>, rest: Json) -> Json {
    let mut ty = json!({
        "kind": kind,
        "name": name,
        "description": description,
        "specifiedByURL": null,
        "isOneOf": null,
        "fields": null,
        "inputFields": null,
        "interfaces": null,
        "enumValues": null,
        "possibleTypes": null,
    });
    for (key, value) in rest.as_object().unwrap() {
        ty[key] = value.clone();
    }
    ty
}

fn types() -> Vec<Json> {
    let id = || field("id", None, json!([]), non_null(scalar("ID")));
    let upper = |description| {
        input(
            "upper",
            description,
            non_null(scalar("Boolean")),
            Some("true"),
        )
    };
    let text = || non_null(scalar("String"));
    vec![
        ty(
            "SCALAR",
            "Boolean",
            Some("The `Boolean` scalar type represents `true` or `false`."),
            json!({}),
        ),
        ty(
            "INPUT_OBJECT",
            "By",
            Some("One way"),
            json!({
                "isOneOf": true,
                "inputFields": [
                    input("id", Some("The id"), scalar("ID"), None),
                    input("name", None, scalar("String"), None),
                ],
            }),
        ),
        ty(
            "OBJECT",
            "Film",
            Some("A film"),
            json!({
                "fields": [
                    id(),
                    field("name", Some("The name"), json!([upper(Some("In capitals"))]), text()),
                    deprecated(field("url", None, json!([]), scalar("Url")), "No longer supported"),
                ],
                "interfaces": [named("INTERFACE", "Named"), named("INTERFACE", "Node")],
            }),
        ),
        ty(
            "SCALAR",
            "Float",
            Some(
                "The `Float` scalar type represents signed double-precision fractional values as specified by [IEEE 754](https://en.wikipedia.org/wiki/IEEE_floating_point).",
            ),
            json!({}),
        ),
        ty(
            "UNION",
            "Found",
            Some("What a search finds"),
            json!({
                "possibleTypes": [named("OBJECT", "Film"), named("OBJECT", "Person")],
            }),
        ),
        ty("SCALAR", "ID", None, json!({})),
        ty(
            "SCALAR",
            "Int",
            Some("The `Int` scalar type represents non-fractional whole numeric values."),
            json!({}),
        ),
        ty(
            "OBJECT",
            "Mutation",
            None,
            json!({
                "fields": [field(
                    "rate",
                    None,
                    json!([input("stars", None, non_null(list(scalar("Int"))), Some("[1, null]"))]),
                    non_null(scalar("Float")),
                )],
                "interfaces": [],
            }),
        ),
        ty(
            "INTERFACE",
            "Named",
            Some("Has a name"),
            json!({
                "fields": [
                    id(),
                    deprecated(field("name", None, json!([upper(None)]), text()), "use `id`"),
                ],
                "interfaces": [named("INTERFACE", "Node")],
                "possibleTypes": [named("OBJECT", "Film"), named("OBJECT", "Person")],
            }),
        ),
        ty(
            "INTERFACE",
            "Node",
            None,
            json!({
                "fields": [field("id", Some("Which one"), json!([]), non_null(scalar("ID")))],
                "interfaces": [],
                "possibleTypes": [named("OBJECT", "Film"), named("OBJECT", "Person")],
            }),
        ),
        ty(
            "ENUM",
            "Order",
            Some("How to order"),
            json!({
                "enumValues": [
                    { "name": "ASCENDING", "description": "Up", "isDeprecated": false, "deprecationReason": null },
                    { "name": "DESCENDING", "description": null, "isDeprecated": true, "deprecationReason": "use \"ASCENDING\"" },
                    { "name": "RANDOM", "description": null, "isDeprecated": true, "deprecationReason": "No longer supported" },
                ],
            }),
        ),
        ty(
            "INPUT_OBJECT",
            "Page",
            Some("A page"),
            json!({
                "isOneOf": false,
                "inputFields": [
                    input("first", Some("How many"), non_null(scalar("Int")), Some("10")),
                    input("order", None, non_null(named("ENUM", "Order")), Some("ASCENDING")),
                    input("weights", None, non_null(list(non_null(scalar("Float")))), Some("[0.5, 2.0]")),
                    input("after", None, scalar("String"), Some(r#""a \"b\"\n""#)),
                    deprecated(input("before", None, scalar("ID"), None), "not used"),
                    input("next", None, named("INPUT_OBJECT", "Page"), None),
                ],
            }),
        ),
        ty(
            "OBJECT",
            "Person",
            None,
            json!({
                "fields": [id(), field("name", None, json!([upper(None)]), text())],
                "interfaces": [named("INTERFACE", "Named"), named("INTERFACE", "Node")],
            }),
        ),
        ty(
            "OBJECT",
            "Query",
            None,
            json!({
                "fields": [
                    field(
                        "node",
                        None,
                        json!([input("by", None, non_null(named("INPUT_OBJECT", "By")), None)]),
                        named("INTERFACE", "Node"),
                    ),
                    field(
                        "search",
                        None,
                        json!([
                            input("page", None, named("INPUT_OBJECT", "Page"), None),
                            deprecated(input("limit", None, scalar("Int"), None), "use `page`"),
                        ]),
                        non_null(list(named("UNION", "Found"))),
                    ),
                ],
                "interfaces": [],
            }),
        ),
        ty(
            "SCALAR",
            "String",
            Some(
                "The `String` scalar type represents textual data, represented as UTF-8\ncharacter sequences. The String type is most often used by GraphQL to\nrepresent free-form human-readable text.",
            ),
            json!({}),
        ),
        ty(
            "OBJECT",
            "Subscription",
            None,
            json!({
                "fields": [field("ticks", None, json!([]), non_null(scalar("Int")))],
                "interfaces": [],
            }),
        ),
        ty(
            "SCALAR",
            "Url",
            Some("An address"),
            json!({ "specifiedByURL": "https://url.spec.whatwg.org/" }),
        ),
    ]
}

fn directives() -> Json {
    let directive = |name: &str,
                     description: Option<&str>,
                     repeatable: bool,
                     locations: &[&str],
                     args: Vec<Json>| {
        json!({
            "name": name,
            "description": description,
            "isRepeatable": repeatable,
            "locations": locations,
            "args": args,
            "isDeprecated": false,
            "deprecationReason": null,
        })
    };
    let selections = ["FIELD", "FRAGMENT_SPREAD", "INLINE_FRAGMENT"];
    let boolean = || non_null(scalar("Boolean"));
    #[cfg_attr(not(feature = "incremental-delivery"), expect(unused_mut))]
    let mut all = vec![
        directive(
            "deprecated",
            Some("Marks an element of a GraphQL schema as no longer supported."),
            false,
            &[
                "FIELD_DEFINITION",
                "ARGUMENT_DEFINITION",
                "INPUT_FIELD_DEFINITION",
                "ENUM_VALUE",
                "DIRECTIVE_DEFINITION",
            ],
            vec![input(
                "reason",
                Some("A reason for why it is deprecated, formatted using Markdown syntax"),
                non_null(scalar("String")),
                Some("\"No longer supported\""),
            )],
        ),
        directive(
            "include",
            Some(
                "Directs the executor to include this field or fragment only when the `if` argument is true.",
            ),
            false,
            &selections,
            vec![input("if", Some("Included when true."), boolean(), None)],
        ),
        directive(
            "oneOf",
            Some(
                "Indicates that an Input Object is a OneOf Input Object (and thus requires exactly one of its field be provided)",
            ),
            false,
            &["INPUT_OBJECT"],
            vec![],
        ),
        directive(
            "skip",
            Some(
                "Directs the executor to skip this field or fragment when the `if` argument is true.",
            ),
            false,
            &selections,
            vec![input("if", Some("Skipped when true."), boolean(), None)],
        ),
        directive(
            "specifiedBy",
            Some(
                "Provides a scalar specification URL for specifying the behavior of custom scalar types.",
            ),
            false,
            &["SCALAR"],
            vec![input(
                "url",
                Some("URL that specifies the behavior of this scalar."),
                non_null(scalar("String")),
                None,
            )],
        ),
        directive(
            "tagged",
            Some("Says what something is"),
            true,
            &["OBJECT", "FIELD_DEFINITION"],
            vec![
                input("name", Some("The tag"), non_null(scalar("String")), None),
                deprecated(input("note", None, scalar("String"), None), "none"),
            ],
        ),
        deprecated(
            directive(
                "traced",
                None,
                false,
                &["FIELD"],
                vec![input("level", None, non_null(scalar("Int")), Some("1"))],
            ),
            "use @tagged",
        ),
    ];
    #[cfg(feature = "incremental-delivery")]
    {
        let arguments = || {
            vec![
                input("if", None, boolean(), Some("true")),
                input("label", None, scalar("String"), None),
            ]
        };
        let defer = directive(
            "defer",
            Some("Allows the executor to send this fragment after the first response."),
            false,
            &["FRAGMENT_SPREAD", "INLINE_FRAGMENT"],
            arguments(),
        );
        let number = input("initialCount", None, non_null(scalar("Int")), Some("0"));
        let stream = directive(
            "stream",
            Some("Allows the executor to send the items of this list after the first response."),
            false,
            &["FIELD"],
            arguments().into_iter().chain([number]).collect(),
        );
        all.insert(0, defer);
        all.insert(6, stream);
    }
    Json::Array(all)
}

/// The type as it is written in a schema.
fn written(ty: &Json) -> String {
    match ty["kind"].as_str().unwrap() {
        "NON_NULL" => format!("{}!", written(&ty["ofType"])),
        "LIST" => format!("[{}]", written(&ty["ofType"])),
        _ => ty["name"].as_str().unwrap().to_string(),
    }
}

fn outline(ty: &Json) -> String {
    let mut text = format!(
        "{} {}\n",
        ty["kind"].as_str().unwrap(),
        ty["name"].as_str().unwrap()
    );
    for field in ty["fields"].as_array().into_iter().flatten() {
        let args = field["args"].as_array().unwrap().iter().map(|arg| {
            let default = arg["defaultValue"].as_str().unwrap();
            format!(
                "({}: {} = {default})",
                arg["name"].as_str().unwrap(),
                written(&arg["type"])
            )
        });
        text += &format!(
            "  {}{}: {}\n",
            field["name"].as_str().unwrap(),
            args.collect::<String>(),
            written(&field["type"]),
        );
    }
    for value in ty["enumValues"].as_array().into_iter().flatten() {
        text += &format!("  {}\n", value["name"].as_str().unwrap());
    }
    text
}

#[tokio::test]
async fn everything_in_a_schema() {
    let response = schema().execute(QUERY).await;
    assert!(response.errors.is_empty(), "{:?}", response.errors);
    let mut data = serde_json::to_value(&response.data).unwrap();
    let found = data["__schema"]["types"].take();
    let (system, own): (Vec<_>, Vec<_>) = found
        .as_array()
        .unwrap()
        .iter()
        .cloned()
        .partition(|ty| ty["name"].as_str().unwrap().starts_with("__"));

    for (found, expected) in own.iter().zip(types()) {
        assert_eq!(*found, expected, "{found:#}");
    }
    assert_eq!(own.len(), types().len());
    assert_eq!(system.iter().map(outline).collect::<String>(), SYSTEM_TYPES);
    assert_eq!(
        data,
        json!({
            "__schema": {
                "description": "Films and people",
                "queryType": { "name": "Query", "kind": "OBJECT" },
                "mutationType": { "name": "Mutation", "kind": "OBJECT" },
                "subscriptionType": { "name": "Subscription", "kind": "OBJECT" },
                "types": null,
                "directives": directives(),
            }
        })
    );
}

/// What is deprecated is left out unless the query asks for it.
#[tokio::test]
async fn deprecated_is_left_out() {
    let query = r#"{
        film: __type(name: "Film") { fields { name } }
        page: __type(name: "Page") { inputFields(includeDeprecated: false) { name } }
        order: __type(name: "Order") { enumValues { name } }
        query: __type(name: "Query") { fields { args { name } } }
        none: __type(name: "None") { name }
        __schema { directives { args { name } } }
    }"#;
    let response = schema().execute(query).await;
    let name = |name: &str| json!({ "name": name });
    #[cfg_attr(not(feature = "incremental-delivery"), expect(unused_mut))]
    let mut directives = vec![
        json!({ "args": [name("reason")] }),
        json!({ "args": [name("if")] }),
        json!({ "args": [] }),
        json!({ "args": [name("if")] }),
        json!({ "args": [name("url")] }),
        json!({ "args": [name("name")] }),
    ];
    #[cfg(feature = "incremental-delivery")]
    {
        let later = [name("if"), name("label"), name("initialCount")];
        directives.insert(0, json!({ "args": later[..2] }));
        directives.insert(6, json!({ "args": later }));
    }
    assert_eq!(
        serde_json::to_value(&response).unwrap(),
        json!({ "data": {
            "film": { "fields": [name("id"), name("name")] },
            "page": { "inputFields": [name("first"), name("order"), name("weights"), name("after"), name("next")] },
            "order": { "enumValues": [name("ASCENDING")] },
            "query": { "fields": [{ "args": [name("by")] }, { "args": [name("page")] }] },
            "none": null,
            "__schema": { "directives": directives },
        } })
    );
}

#[tokio::test]
async fn directives_that_are_not_visible() {
    #[TypeDirective(location = "Object", visible = false)]
    fn secret() {}

    #[TypeDirective(location = "Object")]
    fn public(name: String, #[graphql(visible = false)] other: Option<String>) {}

    #[derive(SimpleObject)]
    #[graphql(directive = secret::apply(), directive = public::apply("a".to_string(), None))]
    struct Query {
        a: i32,
    }

    let schema = Schema::new(Query { a: 1 }, EmptyMutation, EmptySubscription).unwrap();
    let response = schema
        .execute("{ __schema { directives { name args { name } } } }")
        .await;
    let found = serde_json::to_value(&response.data).unwrap();
    let found = found["__schema"]["directives"].as_array().unwrap();
    assert!(
        found.contains(&json!({ "name": "public", "args": [{ "name": "name" }] })),
        "{found:?}"
    );
    assert!(
        found.iter().all(|directive| directive["name"] != "secret"),
        "{found:?}"
    );
}

/// An object is of every interface that its interfaces implement.
#[tokio::test]
async fn interfaces_of_interfaces() {
    let query = r#"{ node(by: { name: "a" }) {
        __typename
        ... on Film { film: id }
        ... on Named { named: id }
        ... on Node { node: id }
        ... on Person { person: id }
    } }"#;
    let response = schema().execute(query).await;
    assert_eq!(
        serde_json::to_value(&response).unwrap(),
        json!({ "data": {
            "node": { "__typename": "Film", "film": "1", "named": "1", "node": "1" },
        } })
    );
}

/// The same for an interface that nothing returns.
#[tokio::test]
async fn interfaces_that_are_registered() {
    struct Query;

    #[Object]
    impl Query {
        async fn film(&self) -> Film {
            Film
        }
    }

    let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
        .register_output_type::<Node>()
        .finish()
        .unwrap();
    let query = r#"{
        film: __type(name: "Film") { interfaces { name } }
        node: __type(name: "Node") { possibleTypes { name } }
    }"#;
    let response = schema.execute(query).await;
    assert_eq!(
        serde_json::to_value(&response).unwrap(),
        json!({ "data": {
            "film": { "interfaces": [{ "name": "Named" }, { "name": "Node" }] },
            "node": { "possibleTypes": [{ "name": "Film" }, { "name": "Person" }] },
        } })
    );
}
