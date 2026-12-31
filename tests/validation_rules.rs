// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The rules for documents, section 5 of the specification, in its order.

#![cfg(feature = "resolvers")]

use std::borrow::Cow;

use futures_util::stream::{self, Stream};
use graphql_turbo::{
    extensions::{BoxFuture, ResolveFut},
    parser::types::Directive,
    registry::{__DirectiveLocation, Deprecation, MetaDirective, MetaInputValue, Registry},
    *,
};

#[derive(Enum, Copy, Clone, Eq, PartialEq)]
enum Command {
    Sit,
    Down,
}

#[derive(InputObject)]
struct Find {
    name: Option<String>,
    count: i32,
    #[graphql(default = 3)]
    limit: i32,
    commands: Option<Vec<Command>>,
    inner: Option<Box<Find>>,
}

#[derive(OneofObject)]
enum By {
    Id(ID),
    Name(String),
    Find(Find),
}

struct Dog;

#[Object]
impl Dog {
    async fn name(&self) -> String {
        "dog".to_string()
    }
    async fn volume(&self) -> i32 {
        1
    }
    async fn knows(&self, command: Command) -> bool {
        command == Command::Sit
    }
    async fn friend(&self) -> Option<Pet> {
        None
    }
}

struct Cat;

#[Object]
impl Cat {
    async fn name(&self) -> String {
        "cat".to_string()
    }
    async fn volume(&self) -> f64 {
        1.0
    }
}

struct Rock;

#[Object]
impl Rock {
    async fn weight(&self) -> i32 {
        1
    }
}

#[derive(Interface)]
#[graphql(field(name = "name", ty = "String"))]
enum Pet {
    Dog(Dog),
    Cat(Cat),
}

#[derive(Union)]
enum CatOrRock {
    Cat(Cat),
    Rock(Rock),
}

struct Query;

#[Object]
impl Query {
    async fn dog(&self) -> Dog {
        Dog
    }
    async fn pet(&self) -> Pet {
        Pet::Dog(Dog)
    }
    async fn cat_or_rock(&self) -> CatOrRock {
        CatOrRock::Rock(Rock)
    }
    #[allow(clippy::too_many_arguments)]
    async fn takes(
        &self,
        int: Option<i32>,
        float: Option<f64>,
        string: Option<String>,
        boolean: Option<bool>,
        id: Option<ID>,
        command: Option<Command>,
        ints: Option<Vec<i32>>,
        lists: Option<Vec<Option<Vec<Option<i32>>>>>,
        find: Option<Find>,
        by: Option<By>,
    ) -> i32 {
        let _ = (
            int, float, string, boolean, id, command, ints, lists, find, by,
        );
        1
    }
    async fn needs(&self, a: i32, #[graphql(default = 1)] b: i32) -> i32 {
        a + b
    }
}

struct Mutation;

#[Object]
impl Mutation {
    async fn change(&self) -> i32 {
        1
    }
}

struct Subscription;

#[Subscription]
impl Subscription {
    async fn ticks(&self) -> impl Stream<Item = i32> {
        stream::iter([1])
    }
    async fn tocks(&self) -> impl Stream<Item = i32> {
        stream::iter([1])
    }
}

/// `@everywhere(a: Int!, b: [Command!] = [SIT])`, or `@onVariable`, repeatable.
struct Marker(&'static str);

struct Marked;

impl CustomDirective for Marked {
    fn resolve_field<'a>(
        &'a self,
        _ctx: &'a Context<'_>,
        resolve: ResolveFut<'a>,
    ) -> BoxFuture<'a, ServerResult<Option<Value>>> {
        Box::pin(resolve)
    }
}

impl CustomDirectiveFactory for Marker {
    fn name(&self) -> Cow<'static, str> {
        self.0.into()
    }

    fn register(&self, registry: &mut Registry) {
        use __DirectiveLocation::*;
        let everywhere = self.0 == "everywhere";
        let mut a = MetaInputValue::new("a", "Int!");
        a.set_is_secret(false);
        let mut b = MetaInputValue::new("b", "[Command!]");
        b.set_default_value(Some("[SIT]".into()));
        registry.add_directive(MetaDirective {
            name: self.0.into(),
            description: None,
            locations: match everywhere {
                true => vec![
                    QUERY,
                    MUTATION,
                    SUBSCRIPTION,
                    FIELD,
                    FRAGMENT_DEFINITION,
                    FRAGMENT_SPREAD,
                    INLINE_FRAGMENT,
                    VARIABLE_DEFINITION,
                ],
                false => vec![VARIABLE_DEFINITION],
            },
            args: match everywhere {
                true => [("a".into(), a), ("b".into(), b)].into_iter().collect(),
                false => Default::default(),
            },
            is_repeatable: !everywhere,
            deprecation: Deprecation::NoDeprecated,
            visible: None,
            composable: None,
        });
    }

    fn create(
        &self,
        _ctx: &ContextDirective<'_>,
        _directive: &Directive,
    ) -> ServerResult<Box<dyn CustomDirective>> {
        Ok(Box::new(Marked))
    }
}

fn schema() -> SchemaBuilder<Query, Mutation, Subscription> {
    Schema::build(Query, Mutation, Subscription)
        .directive(Marker("everywhere"))
        .directive(Marker("onVariable"))
}

fn messages(response: Response) -> Vec<String> {
    let errors = response.errors.iter();
    errors
        .map(|error| {
            let locations: Vec<_> = error
                .locations()
                .iter()
                .map(|pos| format!("{}:{} ", pos.line, pos.column))
                .collect();
            locations.concat() + &error.message
        })
        .collect()
}

/// Checks the errors of documents, each run as the operation `A` if it has one.
async fn check(cases: &[(&str, &[&str])]) {
    let schema = schema().finish().unwrap();
    let mut wrong = String::new();
    for (query, expected) in cases {
        let mut request = Request::new(*query);
        if query.contains(" A") {
            request = request.operation_name("A");
        }
        // Of these, one that is valid is not run.
        let response = if query.contains("subscription") {
            let mut stream = schema.execute_stream(request);
            futures_util::StreamExt::next(&mut stream).await.unwrap()
        } else {
            schema.execute(request).await
        };
        let found = messages(response);
        if found != *expected {
            wrong += &format!("{query}\n  {found:#?}\n");
        }
    }
    assert!(wrong.is_empty(), "\n{wrong}");
}

// 5.1.1
#[tokio::test]
async fn executable_definitions() {
    check(&[
        (
            "{ dog { name } } type Dog { name: String }",
            &["1:18 syntax error: expected an operation or a fragment, found 't'"],
        ),
        (
            "{ dog { name } } extend type Dog { name: String }",
            &["1:18 syntax error: expected an operation or a fragment, found 'e'"],
        ),
    ])
    .await;
}

// 5.2.1.1
#[tokio::test]
async fn operation_type_existence() {
    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let response = schema.execute("mutation { change }").await;
    assert_eq!(
        messages(response),
        ["1:1 Schema is not configured for mutations."]
    );
    let mut stream = schema.execute_stream("subscription { ticks }");
    let response = futures_util::StreamExt::next(&mut stream).await.unwrap();
    assert_eq!(
        messages(response),
        ["1:1 Schema is not configured for subscriptions."]
    );
}

// 5.2.2.1, 5.2.3.1, 5.5.1.1
#[tokio::test]
async fn names_of_operations_and_fragments() {
    check(&[
        ("query A { dog { name } } mutation B { change }", &[]),
        (
            "query A { dog { name } } mutation A { change }",
            &["1:26 1:1 operation A is defined twice"],
        ),
        (
            "{ dog { name } } query A { dog { name } }",
            &["1:1 1:18 document contains multiple operations"],
        ),
        (
            "{ dog { ...F } } fragment F on Dog { name } fragment F on Dog { volume }",
            &["1:45 1:18 fragment F is defined twice"],
        ),
        // Operations and fragments do not share their names.
        ("query F { dog { ...F } } fragment F on Dog { name }", &[]),
    ])
    .await;
}

// 5.2.4.1
#[tokio::test]
async fn single_root_field() {
    check(&[
        ("subscription { ticks }", &[]),
        (
            "subscription { ...F } fragment F on Subscription { ticks }",
            &[],
        ),
        ("subscription { ticks ticks }", &[]),
        (
            "subscription A { ticks tocks }",
            &["1:24 Subscription \"A\" must select only one root field."],
        ),
        (
            "subscription { ...F } fragment F on Subscription { ticks tocks }",
            &["1:58 An anonymous subscription must select only one root field."],
        ),
    ])
    .await;
}

// 5.3.1
#[tokio::test]
async fn field_selections() {
    check(&[
        ("{ __typename dog { __typename } catOrRock { __typename } pet { __typename name } }", &[]),
        ("{ dog { nam } }", &["1:9 Unknown field \"nam\" on type \"Dog\". Did you mean \"name\"?"]),
        ("{ pet { volume } }", &["1:9 Unknown field \"volume\" on type \"Pet\"."]),
        ("{ catOrRock { name } }", &["1:15 Unknown field \"name\" on type \"CatOrRock\"."]),
        // No directive makes a field known.
        (
            "{ dog { nothing @ifdef } }",
            &[
                "1:9 Unknown field \"nothing\" on type \"Dog\".",
                "1:17 Unknown directive \"ifdef\"",
            ],
        ),
        (
            "subscription { __typename }",
            &["1:16 Unknown field \"__typename\" on type \"Subscription\"."],
        ),
        // It is a field like any other.
        (
            "{ __typename(a: 1) @nothing dog { b: __typename { c } } }",
            &[
                "1:14 Unknown argument \"a\" on field \"__typename\" of type \"Query\".",
                "1:20 Unknown directive \"nothing\"",
                "1:35 Field \"__typename\" must not have a selection since type \"String\" has no subfields",
                "1:51 Unknown field \"c\" on type \"String\".",
            ],
        ),
        ("query A($a: Boolean! = true) { __typename @include(if: $a) }", &[]),
    ])
    .await;
}

// 5.3.3
#[tokio::test]
async fn leaf_field_selections() {
    check(&[
        (
            "{ dog { name { a } } }",
            &[
                "1:9 Field \"name\" must not have a selection since type \"String\" has no subfields",
                "1:16 Unknown field \"a\" on type \"String\".",
            ],
        ),
        (
            "{ dog { name {} } }",
            &["1:9 Field \"name\" must not have a selection since type \"String\" has no subfields"],
        ),
        ("{ dog {} }", &[]),
        ("{ dog }", &["1:3 Field \"dog\" of type \"Dog\" must have a selection of subfields"]),
        ("{ pet }", &["1:3 Field \"pet\" of type \"Pet\" must have a selection of subfields"]),
        (
            "{ catOrRock }",
            &["1:3 Field \"catOrRock\" of type \"CatOrRock\" must have a selection of subfields"],
        ),
    ])
    .await;
}

// 5.4.1, 5.4.2, 5.4.3
#[tokio::test]
async fn arguments() {
    check(&[
        ("{ needs(a: 1) }", &[]),
        ("{ needs(b: 1, a: 1) }", &[]),
        (
            "{ needs(a: 1, bb: 1) }",
            &["1:15 Unknown argument \"bb\" on field \"needs\" of type \"Query\"."],
        ),
        (
            "{ needs(a: 1, a: 1) }",
            &["1:15 There can only be one argument named \"a\""],
        ),
        (
            "{ needs }",
            &["1:3 Field \"needs\" argument \"a\" of type \"Int!\" is required but not provided"],
        ),
        (
            "{ needs(a: null) }",
            &["1:9 Invalid value for argument \"a\", expected type \"Int\""],
        ),
        ("{ needs(a: 1) @everywhere(a: 1, b: SIT) }", &[]),
        (
            "{ needs(a: 1) @everywhere(a: 1, bb: SIT) }",
            &["1:33 Unknown argument \"bb\" on directive \"everywhere\"."],
        ),
        (
            "{ needs(a: 1) @everywhere }",
            &["1:15 Directive \"@everywhere\" argument \"a\" of type \"Int!\" is required but not \
               provided"],
        ),
        (
            "{ needs(a: 1) @everywhere(a: 1, a: 2) }",
            &["1:33 There can only be one argument named \"a\""],
        ),
    ])
    .await;
}

// 5.5.1.2, 5.5.1.3, 5.5.1.4
#[tokio::test]
async fn fragment_definitions() {
    check(&[
        ("{ dog { ... { name } ... on Pet { name } } }", &[]),
        ("{ ...F } fragment F on Nothing { a }", &["1:10 Unknown type \"Nothing\""]),
        ("{ dog { ... on Nothing { a } } }", &["1:9 Unknown type \"Nothing\""]),
        (
            "{ dog { name } ...F } fragment F on Find { name }",
            &[
                "1:23 Fragment \"F\" cannot condition non composite type \"Find\"",
                "1:44 Unknown field \"name\" on type \"Find\".",
                "1:16 Fragment \"F\" cannot be spread here as objects of type \"Query\" can never be of type \"Find\"",
            ],
        ),
        (
            "{ dog { name ... on Int { a } } }",
            &[
                "1:14 Fragment cannot be spread here as objects of type \"Dog\" can never be of type \"Int\"",
                "1:14 Fragment cannot condition non composite type \"Int\"",
                "1:27 Unknown field \"a\" on type \"Int\".",
            ],
        ),
        (
            "{ dog { name } } fragment F on Dog { name }",
            &["1:18 Fragment \"F\" is never used"],
        ),
    ])
    .await;
}

// 5.5.2.1, 5.5.2.2, 5.5.2.3
#[tokio::test]
async fn fragment_spreads() {
    check(&[
        ("{ dog { ...F } }", &["1:9 Unknown fragment: \"F\""]),
        (
            "query A { dog { name } } query B { dog { ...F } } \
             fragment F on Dog { friend { ...F } }",
            &["1:80 Cannot spread fragment \"F\""],
        ),
        // An object on itself, an interface, a union.
        ("{ dog { ... on Dog { name } ... on Pet { name } } }", &[]),
        ("{ pet { ... on Cat { name } ... on CatOrRock { __typename } } }", &[]),
        ("{ catOrRock { ... on Pet { name } ... on Rock { weight } } }", &[]),
        (
            "{ dog { ... on Cat { name } } }",
            &["1:9 Fragment cannot be spread here as objects of type \"Dog\" can never be of type \
               \"Cat\""],
        ),
        (
            "{ pet { ...F } } fragment F on Rock { weight }",
            &["1:9 Fragment \"F\" cannot be spread here as objects of type \"Pet\" can never be of \
               type \"Rock\""],
        ),
        (
            "{ dog { ... on CatOrRock { __typename } } }",
            &["1:9 Fragment cannot be spread here as objects of type \"Dog\" can never be of type \
               \"CatOrRock\""],
        ),
    ])
    .await;
}

// 5.6.1
#[tokio::test]
async fn values_of_correct_type() {
    check(&[
        // What the scalars of the specification take.
        ("{ takes(int: 1, float: 1.5, string: \"a\", boolean: true, id: \"a\") }", &[]),
        ("{ takes(int: -2147483648, float: 1, id: 1) }", &[]),
        ("{ takes(int: null, command: null, ints: null, find: null, by: null) }", &[]),
        ("{ takes(int: 1.0) }", &["1:9 Invalid value for argument \"int\", expected type \"Int\": Only integers of up to 64 bits are accepted."]),
        ("{ takes(int: \"1\") }", &["1:9 Invalid value for argument \"int\", expected type \"Int\""]),
        ("{ takes(int: ONE) }", &["1:9 Invalid value for argument \"int\", expected type \"Int\""]),
        ("{ takes(int: [1]) }", &["1:9 Invalid value for argument \"int\", expected type \"Int\""]),
        ("{ takes(int: {a: 1}) }", &["1:9 Invalid value for argument \"int\", expected type \"Int\""]),
        ("{ takes(float: \"1\") }", &["1:9 Invalid value for argument \"float\", expected type \"Float\""]),
        ("{ takes(string: 1) }", &["1:9 Invalid value for argument \"string\", expected type \"String\""]),
        ("{ takes(string: SIT) }", &["1:9 Invalid value for argument \"string\", expected type \"String\""]),
        ("{ takes(boolean: 1) }", &["1:9 Invalid value for argument \"boolean\", expected type \"Boolean\""]),
        ("{ takes(id: 1.5) }", &["1:9 Invalid value for argument \"id\", expected type \"ID\""]),
        ("{ takes(id: true) }", &["1:9 Invalid value for argument \"id\", expected type \"ID\""]),
        ("{ takes(id: SIT) }", &["1:9 Invalid value for argument \"id\", expected type \"ID\""]),
        // An enum is a name, not a string.
        ("{ takes(command: SIT) }", &[]),
        ("{ takes(command: \"SIT\") }", &["1:9 Invalid value for argument \"command\", expected type \"Command\""]),
        ("{ takes(command: 1) }", &["1:9 Invalid value for argument \"command\", expected type \"Command\""]),
        ("{ takes(command: true) }", &["1:9 Invalid value for argument \"command\", expected type \"Command\""]),
        (
            "{ takes(command: STAY) }",
            &["1:9 Invalid value for argument \"command\", enumeration type \"Command\" does not contain the value \"STAY\""],
        ),
        // One value is a list of it, in a list too.
        ("{ takes(ints: 1, lists: 1) }", &[]),
        ("{ takes(ints: [], lists: [1, [2], null]) }", &[]),
        ("{ takes(ints: [1, null]) }", &["1:9 Invalid value for argument \"ints.1\", expected type \"Int\""]),
        ("{ takes(ints: [1, \"2\"]) }", &["1:9 Invalid value for argument \"ints.1\", expected type \"Int\""]),
        ("{ takes(ints: \"2\") }", &["1:9 Invalid value for argument \"ints\", expected type \"Int\""]),
        ("{ takes(ints: [[1]]) }", &["1:9 Invalid value for argument \"ints.0\", expected type \"Int\""]),
        // An input object is an object.
        ("{ takes(find: {count: 1, name: null, limit: 1, commands: SIT, inner: {count: 1}}) }", &[]),
        ("{ takes(find: 1) }", &["1:9 Invalid value for argument \"find\", expected type \"Find\""]),
        ("{ takes(find: SIT) }", &["1:9 Invalid value for argument \"find\", expected type \"Find\""]),
        ("{ takes(find: \"a\") }", &["1:9 Invalid value for argument \"find\", expected type \"Find\""]),
        ("{ takes(find: [{count: 1}]) }", &["1:9 Invalid value for argument \"find\", expected type \"Find\""]),
        (
            "{ takes(find: {count: 1, inner: {count: 1, inner: 1}}) }",
            &["1:9 Invalid value for argument \"find.inner.inner\", expected type \"Find\""],
        ),
        (
            "{ takes(find: {count: 1, commands: [SIT, \"SIT\"]}) }",
            &["1:9 Invalid value for argument \"find.commands.1\", expected type \"Command\""],
        ),
        // The values of directives.
        ("{ needs(a: 1) @everywhere(a: 1, b: [SIT, DOWN]) }", &[]),
        (
            "{ needs(a: 1) @everywhere(a: 1, b: [SIT, \"DOWN\"]) }",
            &["1:33 Invalid value for argument \"b.1\", expected type \"Command\""],
        ),
        // The defaults of variables are literals too.
        ("query A($a: Command = SIT, $b: [[Int]] = [1, [2]], $c: Find = {count: 1}) \
          { takes(command: $a, lists: $b, find: $c) }", &[]),
        (
            "query A($a: Command = \"SIT\") { takes(command: $a) }",
            &["1:9 Invalid default value for argument: \"a\", expected type \"Command\""],
        ),
        (
            "query A($a: String = SIT) { takes(string: $a) }",
            &["1:9 Invalid default value for argument: \"a\", expected type \"String\""],
        ),
        (
            "query A($a: Find = 1) { takes(find: $a) }",
            &["1:9 Invalid default value for argument: \"a\", expected type \"Find\""],
        ),
        (
            "query A($a: Int! = null) { takes(int: $a) }",
            &["1:9 Invalid default value for argument: \"a\", expected type \"Int\""],
        ),
    ])
    .await;
}

// 5.6.2, 5.6.3, 5.6.4
#[tokio::test]
async fn input_object_fields() {
    check(&[
        (
            "{ takes(find: {count: 1, nam: \"a\"}) }",
            &["1:9 Invalid value for argument \"find\", unknown field \"nam\" of type \"Find\""],
        ),
        ("{ takes(find: {count: 1, count: 1}) }", &["1:26 input field count is given twice"]),
        (
            "{ takes(find: {}) }",
            &["1:9 Invalid value for argument \"find\", field \"count\" of type \"Int!\" is required but not provided"],
        ),
        (
            "{ takes(find: {count: null}) }",
            &["1:9 Invalid value for argument \"find.count\", expected type \"Int\""],
        ),
        // One that has a default can be left out, but cannot be null.
        ("{ takes(find: {count: 1}) }", &[]),
        (
            "{ takes(find: {count: 1, limit: null}) }",
            &["1:9 Invalid value for argument \"find.limit\", expected type \"Int\""],
        ),
    ])
    .await;
}

// 5.6.1 for input objects that take one of their fields.
#[tokio::test]
async fn one_of() {
    check(&[
        ("{ takes(by: {id: 1}) }", &[]),
        ("{ takes(by: {find: {count: 1}}) }", &[]),
        ("query A($a: String! = \"a\") { takes(by: {name: $a}) }", &[]),
        (
            "{ takes(by: {}) }",
            &["1:9 Invalid value for argument \"by\", Oneof input objects require exactly one field"],
        ),
        (
            "{ takes(by: {id: 1, name: \"a\"}) }",
            &["1:9 Invalid value for argument \"by\", Oneof input objects require exactly one field"],
        ),
        (
            "{ takes(by: {id: null}) }",
            &["1:9 Invalid value for argument \"by\", Oneof Input Objects require that exactly one field must be supplied and that field must not be null"],
        ),
        ("{ takes(by: 1) }", &["1:9 Invalid value for argument \"by\", expected type \"By\""]),
        (
            "query A($a: String) { takes(by: {name: $a}) }",
            &["1:9 1:23 Variable \"a\" of type \"String\" must be non-nullable to be used for OneOf Input Object \"By\""],
        ),
    ])
    .await;
}

// 5.7.1, 5.7.2, 5.7.3
#[tokio::test]
async fn directives() {
    check(&[
        (
            "query A($a: Int @everywhere(a: 1) @onVariable @onVariable) @everywhere(a: 1) { \
             takes(int: $a) @everywhere(a: 1) \
             ... @everywhere(a: 1) { b: takes } ...F @everywhere(a: 1) } \
             fragment F on Query @everywhere(a: 1) { c: takes }",
            &[],
        ),
        ("mutation @everywhere(a: 1) { change }", &[]),
        ("subscription @everywhere(a: 1) { ticks }", &[]),
        (
            "query A($a: Int @a) @b { takes(int: $a) @c ... @d { b: takes } ...F @e } \
             fragment F on Query @f { c: takes }",
            &[
                "1:94 Unknown directive \"f\"",
                "1:17 Unknown directive \"a\"",
                "1:21 Unknown directive \"b\"",
                "1:41 Unknown directive \"c\"",
                "1:48 Unknown directive \"d\"",
                "1:69 Unknown directive \"e\"",
            ],
        ),
        (
            "query A($a: Int @skip(if: true)) @onVariable { takes(int: $a) @onVariable \
             ... @onVariable { b: takes } ...F @onVariable } \
             fragment F on Query @onVariable { c: takes }",
            &[
                "1:143 Directive \"onVariable\" may not be used on \"FRAGMENT_DEFINITION\"",
                "1:17 Directive \"skip\" may not be used on \"VARIABLE_DEFINITION\"",
                "1:34 Directive \"onVariable\" may not be used on \"QUERY\"",
                "1:63 Directive \"onVariable\" may not be used on \"FIELD\"",
                "1:79 Directive \"onVariable\" may not be used on \"INLINE_FRAGMENT\"",
                "1:109 Directive \"onVariable\" may not be used on \"FRAGMENT_SPREAD\"",
            ],
        ),
        (
            "mutation @onVariable { change }",
            &["1:10 Directive \"onVariable\" may not be used on \"MUTATION\""],
        ),
        (
            "subscription @onVariable { ticks }",
            &["1:14 Directive \"onVariable\" may not be used on \"SUBSCRIPTION\""],
        ),
        // Those of the schema have no place in a query.
        (
            "{ takes @deprecated }",
            &["1:9 Directive \"deprecated\" may not be used on \"FIELD\""],
        ),
        (
            "query A($a: Int @everywhere(a: 1) @everywhere(a: 2)) { takes(int: $a) }",
            &["1:35 Duplicate directive \"everywhere\""],
        ),
        (
            "{ takes @skip(if: false) @skip(if: false) }",
            &["1:26 Duplicate directive \"skip\""],
        ),
        (
            "query A($a: Int @everywhere(a: \"1\")) { takes(int: $a) }",
            &["1:29 Invalid value for argument \"a\", expected type \"Int\""],
        ),
        (
            "query A($a: Int @everywhere) { takes(int: $a) }",
            &["1:17 Directive \"@everywhere\" argument \"a\" of type \"Int!\" is required but not provided"],
        ),
    ])
    .await;
}

// 5.8.1, 5.8.2, 5.8.3, 5.8.4
#[tokio::test]
async fn variables() {
    check(&[
        ("query A($a: Int, $a: Int) { takes(int: $a) }", &["1:18 There can only be one variable named \"$a\""]),
        ("query A($a: Dog) { takes(int: $a) }", &["1:9 Variable \"a\" cannot be of non-input type \"Dog\"", "1:9 1:20 Variable \"a\" of type \"Dog\" used in position expecting type \"Int\""]),
        ("query A($a: [Pet!]) { takes(int: $a) }", &["1:9 Variable \"a\" cannot be of non-input type \"Pet\"", "1:9 1:23 Variable \"a\" of type \"[Pet!]\" used in position expecting type \"Int\""]),
        ("query A($a: CatOrRock) { takes(int: $a) }", &["1:9 Variable \"a\" cannot be of non-input type \"CatOrRock\"", "1:9 1:26 Variable \"a\" of type \"CatOrRock\" used in position expecting type \"Int\""]),
        ("query A($a: Nothing = 1) { takes(int: $a) }", &["1:9 Unknown type \"Nothing\""]),
        ("query A($a: [Nothing] = [1]) { takes(int: $a) }", &["1:9 Unknown type \"Nothing\""]),
        ("query A { takes(int: $a) }", &["1:1 1:17 Variable \"$a\" is not defined by operation \"A\""]),
        (
            "{ ...F } fragment F on Query { takes(int: $a) }",
            &["1:38 Variable \"$a\" is not defined"],
        ),
        ("query A($a: Int) { takes }", &["1:9 Variable \"$a\" is not used by operation \"A\""]),
        // Used in a list, an object, a directive, a fragment.
        (
            "query A($a: Int! = 1, $b: Int! = 1, $c: Boolean! = false, $d: Int) { \
             takes(ints: [$a], find: {count: $b}) @skip(if: $c) ...F } \
             fragment F on Query { b: takes(int: $d) }",
            &[],
        ),
    ])
    .await;
}

// 5.8.5
#[tokio::test]
async fn variable_usages_are_allowed() {
    // The type of the variable, the argument, and what is expected if it is not
    // allowed there.
    let cases = [
        ("Int", "int: $a", None),
        ("Int!", "int: $a", None),
        ("String", "int: $a", Some("Int")),
        ("ID", "string: $a", Some("String")),
        ("Int", "float: $a", Some("Float")),
        ("String", "command: $a", Some("Command")),
        // A variable is not made a list.
        ("Int", "ints: $a", Some("[Int!]")),
        ("Int!", "ints: $a", Some("[Int!]")),
        ("[Int!]", "ints: $a", None),
        ("[Int!]!", "ints: $a", None),
        ("[Int]", "ints: $a", Some("[Int!]")),
        ("[Int]!", "ints: $a", Some("[Int!]")),
        ("[Int]", "int: $a", Some("Int")),
        ("[[Int!]!]!", "lists: $a", None),
        ("[Int]", "lists: $a", Some("[[Int]]")),
        ("Int", "ints: [$a]", Some("Int!")),
        ("Int!", "ints: [$a]", None),
        ("Int = 1", "ints: [$a]", None),
        ("Int", "find: {count: $a}", Some("Int!")),
        ("Int!", "find: {count: $a}", None),
        // Either default stands in for no value.
        ("Int = 1", "find: {count: $a}", None),
        ("Int", "find: {count: 1, limit: $a}", None),
    ];
    let schema = schema().finish().unwrap();
    for (ty, argument, expected) in cases {
        let query = format!("query A($a: {ty}) {{ takes({argument}) }}");
        let found = messages(schema.execute(&query).await);
        let found: Vec<_> = found
            .iter()
            .filter(|message| message.contains("used in position"))
            .collect();
        let expected = expected.map(|expected| {
            let ty = ty.trim_end_matches(" = 1");
            format!(
                "Variable \"a\" of type \"{ty}\" used in position expecting type \"{expected}\""
            )
        });
        assert_eq!(found.len(), usize::from(expected.is_some()), "{query}");
        if let Some(expected) = expected {
            assert!(found[0].ends_with(&expected), "{query}: {}", found[0]);
        }
    }
}

#[tokio::test]
async fn suggestions_are_not_made_if_they_are_disabled() {
    let schema = schema().disable_suggestions().finish().unwrap();
    for (query, message) in [
        (
            "{ dog { nam } }",
            "1:9 Unknown field \"nam\" on type \"Dog\".",
        ),
        (
            "{ takes(nt: 1) }",
            "1:9 Unknown argument \"nt\" on field \"takes\" of type \"Query\".",
        ),
        (
            "{ takes @include(iff: true, if: true) }",
            "1:18 Unknown argument \"iff\" on directive \"include\".",
        ),
        (
            "{ takes(find: {count: 1, nam: 1}) }",
            "1:9 Invalid value for argument \"find\", unknown field \"nam\" of type \"Find\"",
        ),
    ] {
        assert_eq!(messages(schema.execute(query).await), [message]);
    }
}
