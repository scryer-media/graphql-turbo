// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Schema coordinates, section 2.14 of the specification.

// Only the resolvers read the fields.
#![cfg_attr(not(feature = "resolvers"), allow(dead_code))]

use graphql_turbo::{
    registry::{SchemaCoordinate, SchemaCoordinateError, SchemaElement},
    *,
};

#[derive(Enum, Clone, Copy, PartialEq, Eq)]
enum SearchFilter {
    OpenNow,
    VegetarianMenu,
}

#[derive(InputObject)]
struct SearchCriteria {
    name: Option<String>,
    filter: Option<SearchFilter>,
}

#[derive(SimpleObject)]
struct Business {
    id: ID,
    #[graphql(directive = private::apply("loggedIn".into()))]
    email: Option<String>,
}

#[derive(SimpleObject)]
struct Person {
    name: String,
}

#[derive(Union)]
enum Owner {
    Business(Business),
    Person(Person),
}

#[TypeDirective(location = "FieldDefinition")]
fn private(scope: String) {}

struct Query;

#[Object]
impl Query {
    async fn search_business(&self, criteria: SearchCriteria) -> Vec<Business> {
        let _ = (criteria.name, criteria.filter);
        vec![]
    }

    async fn owner(&self) -> Option<Owner> {
        None
    }
}

/// The kind of what a coordinate names, and the name it has itself.
fn describe(element: SchemaElement<'_>) -> String {
    match element {
        SchemaElement::Type(ty) => format!("type {}", ty.name()),
        SchemaElement::Field(field) => format!("field {}", field.name()),
        SchemaElement::InputField(value) => format!("input field {}", value.name()),
        SchemaElement::EnumValue(value) => format!("enum value {}", value.name()),
        SchemaElement::Argument(value) => format!("argument {}", value.name()),
        SchemaElement::Directive(directive) => format!("directive {}", directive.name),
        SchemaElement::DirectiveArgument(value) => format!("directive argument {}", value.name()),
        _ => "something else".to_owned(),
    }
}

/// The examples of the specification first.
#[test]
fn a_coordinate_names_an_element() {
    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let not_found = |at: &str| Err(SchemaCoordinateError::NotFound { at: at.into() });
    let invalid = |at: &str| Err(SchemaCoordinateError::InvalidKind { at: at.into() });
    for (text, expected) in [
        ("Business", Ok(Some("type Business"))),
        ("Business.email", Ok(Some("field email"))),
        ("SearchCriteria.filter", Ok(Some("input field filter"))),
        ("SearchFilter.OPEN_NOW", Ok(Some("enum value OPEN_NOW"))),
        (
            "Query.searchBusiness(criteria:)",
            Ok(Some("argument criteria")),
        ),
        ("@private", Ok(Some("directive private"))),
        ("@private(scope:)", Ok(Some("directive argument scope"))),
        ("String", Ok(Some("type String"))),
        ("Owner", Ok(Some("type Owner"))),
        (
            "@deprecated(reason:)",
            Ok(Some("directive argument reason")),
        ),
        ("Nothing", Ok(None)),
        ("Business.nothing", Ok(None)),
        ("SearchCriteria.nothing", Ok(None)),
        ("SearchFilter.openNow", Ok(None)),
        ("Query.searchBusiness(nothing:)", Ok(None)),
        ("@nothing", Ok(None)),
        ("@private(nothing:)", Ok(None)),
        ("Nothing.name", not_found("Nothing")),
        ("Nothing.name(of:)", not_found("Nothing")),
        ("Query.nothing(of:)", not_found("Query.nothing")),
        ("@nothing(of:)", not_found("@nothing")),
        ("String.length", invalid("String")),
        ("Owner.Business", invalid("Owner")),
        ("SearchCriteria.name(of:)", invalid("SearchCriteria")),
        ("SearchFilter.OPEN_NOW(of:)", invalid("SearchFilter")),
        // What belongs to introspection is no element of a schema.
        ("__Type", Ok(None)),
        ("__Type.fields", not_found("__Type")),
        ("Query.__schema", Ok(None)),
        ("Business.__typename", Ok(None)),
    ] {
        let coordinate = SchemaCoordinate::parse(text).unwrap();
        assert_eq!(coordinate.to_string(), text);
        let found = schema.resolve_coordinate(coordinate);
        assert_eq!(
            found.map(|element| element.map(describe)),
            expected.map(|name| name.map(str::to_owned)),
            "{text}"
        );
    }
}

#[test]
fn what_is_not_a_coordinate_is_refused() {
    for (text, offset) in [
        ("", 0),
        (" Business", 0),
        ("Business ", 8),
        ("1st", 0),
        ("Business.", 9),
        ("Business.1st", 9),
        ("Business. name", 9),
        ("Business.name.first", 13),
        ("Business(name:)", 8),
        ("Business.name()", 14),
        ("Business.name(of)", 16),
        ("Business.name(of:", 17),
        ("Business.name(of: 1)", 17),
        ("Business.name(of:).x", 18),
        ("@", 1),
        ("@@private", 1),
        ("@private.scope", 8),
        ("@private(scope:)(", 16),
        ("Bu\u{e9}", 2),
        ("\u{e9}", 0),
    ] {
        assert_eq!(
            SchemaCoordinate::parse(text),
            Err(SchemaCoordinateError::Syntax { offset }),
            "{text:?}"
        );
    }
}

/// An error names an element by the same text.
#[cfg(feature = "dynamic-schema")]
#[test]
fn an_error_of_a_schema_has_a_coordinate() {
    use graphql_turbo::dynamic::*;

    let field = || {
        Field::new("a", TypeRef::named(TypeRef::INT), |_| {
            FieldFuture::from_value(None)
        })
    };
    let query = Object::new("Query")
        .field(field().argument(InputValue::new("limit", TypeRef::named("Nothing"))));
    let error = Schema::build("Query", None, None)
        .register(query)
        .finish()
        .map(drop);
    let Err(SchemaError::UnknownType { at, .. }) = error else {
        panic!("the type is not there: {error:?}");
    };

    let schema = Schema::build("Query", None, None)
        .register(Object::new("Query").field(field()))
        .finish()
        .unwrap();
    let coordinate = SchemaCoordinate::parse(&at).unwrap();
    assert_eq!(
        coordinate,
        SchemaCoordinate::Argument {
            ty: "Query",
            field: "a",
            argument: "limit"
        }
    );
    assert!(schema.resolve_coordinate(coordinate).unwrap().is_none());
}
