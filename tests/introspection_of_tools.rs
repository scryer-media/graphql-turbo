// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The introspection queries that tools send pass with the limits a schema has by
//! default.

#![cfg(feature = "resolvers")]

use graphql_turbo::{
    ComplexObject, EmptyMutation, EmptySubscription, Enum, ErrorCode, InputObject, Interface,
    Object, Request, Response, Schema, SchemaBuilder, SimpleObject, Union, ValidationMode, Value,
    Variables, value,
};

#[derive(Enum, Copy, Clone, PartialEq, Eq)]
enum Color {
    Red,
    #[graphql(deprecation = "no longer made")]
    Green,
}

#[derive(InputObject)]
struct Filter {
    #[graphql(default = 10)]
    first: i32,
    colors: Option<Vec<Color>>,
    and: Option<Box<Filter>>,
}

#[derive(SimpleObject, Clone)]
#[graphql(complex)]
struct Car {
    id: i32,
    /// Lists in lists, none of them `null`.
    parts: Vec<Vec<Vec<Vec<i32>>>>,
}

#[derive(SimpleObject, Clone)]
#[graphql(complex)]
struct Boat {
    id: i32,
    #[graphql(deprecation)]
    length: Option<f64>,
}

#[ComplexObject]
impl Car {
    async fn number(&self) -> i32 {
        self.id
    }
}

#[ComplexObject]
impl Boat {
    async fn number(&self) -> i32 {
        self.id
    }
}

#[derive(Interface, Clone)]
#[graphql(field(name = "number", ty = "i32"))]
enum Vehicle {
    Car(Car),
    Boat(Boat),
}

#[derive(Union, Clone)]
enum Found {
    Car(Car),
    Boat(Boat),
}

struct Query;

#[Object]
impl Query {
    async fn vehicles(&self, filter: Filter) -> Vec<Vehicle> {
        let Filter { first, colors, and } = filter;
        assert!(first > 0 && colors.is_none() && and.is_none());
        vec![
            Vehicle::Car(Car {
                id: 1,
                parts: Vec::new(),
            }),
            Vehicle::Boat(Boat {
                id: 2,
                length: None,
            }),
        ]
    }

    async fn find(&self) -> Option<Found> {
        None
    }
}

fn build() -> SchemaBuilder<Query, EmptyMutation, EmptySubscription> {
    Schema::build(Query, EmptyMutation, EmptySubscription)
}

/// From graphql-js 16. Of the options it has only `descriptions`, as by default.
/// Tools in JavaScript send what this function returns, with some of its options.
const GRAPHQL_JS_16: &str = include_str!("introspection_queries/graphql_js_16.graphql");
/// The same from graphql-js 17.
const GRAPHQL_JS_17: &str = include_str!("introspection_queries/graphql_js_17.graphql");
/// With all of its options, one of which is an experiment.
const ALL_OPTIONS: &str = include_str!("introspection_queries/graphql_js_17_all_options.graphql");
/// In two steps, as some clients in other languages do it: first what the server
/// knows, then the rest.
const TWO_STEPS: &str = include_str!("introspection_queries/two_steps.graphql");
/// As deep as it gets: a type, its fields, and the fields of their types.
const FIELD_DETAILS: &str = include_str!("introspection_queries/field_details.graphql");

/// `getIntrospectionQuery` with some of its options, made of the text that has all.
fn with_options(without: &[&str]) -> String {
    ALL_OPTIONS
        .lines()
        .filter(|line| !without.contains(&line.trim()))
        .map(|line| format!("{line}\n"))
        .collect()
}

fn requests() -> Vec<(&'static str, Request)> {
    let all_but_the_experiment =
        ALL_OPTIONS.replace("directives(includeDeprecated: true)", "directives");
    // GraphiQL has these two options, and asks again without the subscription if
    // there is no answer.
    let graphiql = with_options(&["isRepeatable", "specifiedByURL", "isOneOf"]);
    let again = graphiql.replace("subscriptionType { name kind }", "");
    assert_ne!(graphiql, again);
    let phase = |name: &str| Request::new(TWO_STEPS).operation_name(name);
    let details = Variables::from_value(value!({ "name": "Vehicle" }));
    vec![
        ("graphql-js 16", GRAPHQL_JS_16.into()),
        ("graphql-js 17", GRAPHQL_JS_17.into()),
        ("all options", ALL_OPTIONS.into()),
        ("all options but one", all_but_the_experiment.into()),
        ("no descriptions", with_options(&["description"]).into()),
        ("GraphiQL", graphiql.into()),
        ("GraphiQL again", again.into()),
        ("first step", phase("introspection_phase_1")),
        ("second step", phase("introspection_phase_2")),
        ("details", Request::new(FIELD_DETAILS).variables(details)),
    ]
}

#[track_caller]
fn assert_same(name: &str, limited: Response, unlimited: Response) {
    assert_eq!(limited.errors, [], "{name}");
    assert_ne!(limited.data, Value::Null, "{name}");
    assert_eq!(limited.data, unlimited.data, "{name}");
}

#[tokio::test]
async fn queries_of_tools_pass() {
    for mode in [ValidationMode::Strict, ValidationMode::Fast] {
        let schema = build().validation_mode(mode).finish().unwrap();
        let unlimited = build()
            .validation_mode(mode)
            .limit_introspection_depth(usize::MAX)
            .limit_selections(usize::MAX)
            .finish()
            .unwrap();
        for ((name, request), (_, again)) in requests().into_iter().zip(requests()) {
            let limited = schema.execute(request).await;
            assert_same(name, limited, unlimited.execute(again).await);
        }
    }
}

#[cfg(feature = "dynamic-schema")]
#[tokio::test]
async fn queries_of_tools_pass_in_a_dynamic_schema() {
    use graphql_turbo::dynamic::{self, FieldFuture, TypeRef};

    let build = || {
        let field = |name: &str, ty| {
            dynamic::Field::new(name, ty, |_| FieldFuture::from_value(Some(Value::from(1))))
        };
        let vehicle = dynamic::Interface::new("Vehicle").field(dynamic::InterfaceField::new(
            "id",
            TypeRef::named_nn(TypeRef::INT),
        ));
        let car = dynamic::Object::new("Car")
            .implement("Vehicle")
            .field(field("id", TypeRef::named_nn(TypeRef::INT)));
        let query = dynamic::Object::new("Query").field(field("car", TypeRef::named("Car")));
        dynamic::Schema::build("Query", None, None)
            .register(vehicle)
            .register(car)
            .register(query)
    };
    let schema = build().finish().unwrap();
    let unlimited = build()
        .limit_introspection_depth(usize::MAX)
        .finish()
        .unwrap();
    for ((name, request), (_, again)) in requests().into_iter().zip(requests()) {
        let limited = schema.execute(request).await;
        assert_same(name, limited, unlimited.execute(again).await);
    }
}

/// `typeDepth` of graphql-js 17 is 9 unless it is set. This is more than any type
/// needs: a list takes two.
#[tokio::test]
async fn a_type_can_be_a_list_in_many_others() {
    let of_type = (0..24).fold("name kind".to_string(), |inner, _| {
        format!("name kind ofType {{ {inner} }}")
    });
    let query = format!(
        "{{ __schema {{ types {{ fields {{ type {{ ...TypeRef }} }} }} }} }} fragment TypeRef on __Type {{ {of_type} }}"
    );
    let schema = build().finish().unwrap();
    assert_eq!(schema.execute(query).await.errors, []);
}

#[tokio::test]
async fn one_more_list_is_refused() {
    let schema = build().finish().unwrap();
    for query in [
        "{ __schema { types { fields { type { fields { type { fields { name } } } } } } } }",
        "{ __type(name: \"Car\") { interfaces { possibleTypes { interfaces { name } } } } }",
        // All types times those of an interface, again and again.
        "{__schema{types{interfaces{possibleTypes{interfaces{possibleTypes{interfaces{possibleTypes{name}}}}}}}}}",
    ] {
        let response = schema.execute(query).await;
        assert_eq!(response.errors.len(), 1, "{query}");
        let code = response.errors[0].code;
        assert_eq!(code, Some(ErrorCode::IntrospectionTooDeep), "{query}");
    }
}
