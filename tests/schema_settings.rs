// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What is set on a schema does the same whether its types are of Rust or made at run
//! time.

#![cfg(all(feature = "dynamic-schema", feature = "big-numbers"))]

#[path = "support/own_sdl.rs"]
mod own_sdl;

use std::borrow::Cow;

use futures_util::Stream;
use graphql_turbo::{
    Bytes, ContextDirective, CustomDirective, CustomDirectiveFactory, Directive, EmptyMutation,
    EmptySubscription, Enum, ErrorCode, Executor, ID, InputType, InputValueError, InputValueResult,
    IntWidth, LimitMode, PathSegment, Request, Response, SDLExportOptions, SchemaError,
    ServerResult, SimpleObject, TypeName, Value, Variables,
    dynamic::{self, FieldFuture, FieldValue, InputValue, TypeRef},
    registry::{
        __DirectiveLocation, MetaDirective, MetaDirectiveInvocation, MetaField, MetaInputValue,
        MetaType, ObjectBuilder, Registry, Text,
    },
    value,
};

struct Query;

#[graphql_turbo::Object]
impl Query {
    async fn me(&self) -> Query {
        Query
    }

    async fn value(&self) -> i32 {
        1
    }

    async fn wide(&self) -> i64 {
        2147483648
    }

    async fn text(&self) -> String {
        "a".repeat(600)
    }

    async fn fails(&self) -> graphql_turbo::Result<Option<i32>> {
        Err("no".into())
    }

    async fn count(&self, numbers: Vec<i32>) -> usize {
        // It holds its argument while the others are asked.
        tokio::task::yield_now().await;
        numbers.len()
    }

    async fn len(&self, data: Bytes) -> usize {
        data.0.len()
    }

    async fn digits(&self, value: graphql_turbo::BigInt) -> usize {
        value.to_string().len()
    }
}

struct Plain;

impl CustomDirective for Plain {}

/// `@edits(by: String! = "me")`, which adds a type and a field, and changes `value`.
struct Edits;

impl CustomDirectiveFactory for Edits {
    fn name(&self) -> Cow<'static, str> {
        "edits".into()
    }

    fn register(&self, registry: &mut Registry) {
        let mut by = MetaInputValue::new("by", "String!");
        by.set_default_value(Some("\"me\"".into()));
        registry.add_directive(MetaDirective {
            name: "edits".into(),
            description: None,
            locations: vec![__DirectiveLocation::FIELD],
            args: [("by".into(), by)].into_iter().collect(),
            is_repeatable: false,
            deprecation: Default::default(),
            visible: None,
            composable: None,
        });
        let mut at = MetaField::new("at", "String");
        at.set_description(Some("When".into()));
        let fields = [("at".into(), at)].into_iter().collect();
        let edit = ObjectBuilder::new("Edit", fields)
            .description(Some("What is edited".into()))
            .build();
        registry.types.insert("Edit".into(), edit);
        let query = registry.types.get_mut("Query").unwrap();
        query.set_description(Some(format!("Edited {}", query.name()).into()));
        query.set_tags(vec!["edited".into()]);
        let MetaType::Object { fields, .. } = query else {
            panic!("it is an object");
        };
        fields.insert("edit".into(), MetaField::new("edit".to_owned(), "Edit"));
        let value = fields.get_mut("value").unwrap();
        value.set_description(Some(format!("Edited {}", value.name()).into()));
        value.set_tags(vec!["edited".into()]);
        let limit = MetaInputValue::new("limit", "Int");
        value.args_mut().insert("limit".into(), limit);
    }

    fn create(
        &self,
        _ctx: &ContextDirective<'_>,
        _directive: &graphql_turbo::parser::types::Directive,
    ) -> ServerResult<Box<dyn CustomDirective>> {
        Ok(Box::new(Plain))
    }
}

/// A directive changes what is registered, of the program and of a dynamic schema, and
/// the registry of the latter is read.
#[tokio::test]
async fn a_directive_edits_the_registry() {
    struct Small;

    #[graphql_turbo::Object(name = "Query")]
    impl Small {
        async fn value(&self) -> i32 {
            1
        }
    }

    const SDL: &str = r#""""
What is edited
"""
type Edit {
	"""
	When
	"""
	at: String
}

"""
Edited Query
"""
type Query {
	"""
	Edited value
	"""
	value(limit: Int): Int!
	edit: Edit
}

directive @edits(by: String! = "me") on FIELD
"#;
    let of_types = graphql_turbo::Schema::build(Small, EmptyMutation, EmptySubscription)
        .directive(Edits)
        .finish()
        .unwrap();
    assert_eq!(own_sdl::own_sdl(of_types.sdl()), SDL);
    let value = dynamic::Field::new("value", TypeRef::named_nn(TypeRef::INT), |_| {
        FieldFuture::new(async { Ok(Some(FieldValue::value(1))) })
    });
    let made = dynamic::Schema::build("Query", None, None)
        .register(dynamic::Object::new("Query").field(value))
        .directive(Edits)
        .finish()
        .unwrap();
    assert_eq!(own_sdl::own_sdl(made.sdl()), SDL);

    let query = &made.registry().types["Query"];
    assert_eq!(
        (query.name(), query.tags()),
        ("Query", &["edited".into()][..])
    );
    assert!(query.resolvable() && query.keys().is_empty() && query.visible().is_none());
    let field = query.field_by_name("value").unwrap();
    assert_eq!((field.name(), field.ty()), ("value", "Int!"));
    assert_eq!(field.description(), Some("Edited value"));
    assert_eq!(field.tags(), ["edited"]);
    assert_eq!(field.args()["limit"].ty(), "Int");
    assert!(!field.deprecation().is_deprecated() && field.directive_invocations().is_empty());

    const REQUEST: &str = "{ value(limit: 2) @edits __type(name: \"Edit\") { fields { name } } }";
    for response in [of_types.execute(REQUEST).await, made.execute(REQUEST).await] {
        assert_eq!(response.errors, []);
        assert_eq!(
            response.data,
            value!({ "value": 1, "__type": { "fields": [{ "name": "at" }] } })
        );
    }
}

#[Directive(location = "Field")]
fn plain() -> impl CustomDirective {
    Plain
}

fn field(name: &str, ty: TypeRef, value: Value) -> dynamic::Field {
    dynamic::Field::new(name, ty, move |_| {
        FieldFuture::from_value(Some(value.clone()))
    })
}

fn query() -> dynamic::Object {
    let int = || TypeRef::named_nn(TypeRef::INT);
    let takes = |name, argument, ty| {
        dynamic::Field::new(name, TypeRef::named_nn(TypeRef::INT), |_| {
            FieldFuture::new(async {
                tokio::task::yield_now().await;
                Ok(Some(value!(0)))
            })
        })
        .argument(InputValue::new(argument, ty))
    };
    dynamic::Object::new("Query")
        .field(dynamic::Field::new(
            "me",
            TypeRef::named_nn("Query"),
            |_| FieldFuture::Value(Some(FieldValue::owned_any(()))),
        ))
        .field(field("value", int(), value!(1)))
        .field(field("wide", int(), value!(2147483648_i64)))
        .field(field(
            "text",
            TypeRef::named_nn(TypeRef::STRING),
            Value::from("a".repeat(600)),
        ))
        .field(dynamic::Field::new(
            "fails",
            TypeRef::named(TypeRef::INT),
            |_| FieldFuture::new(async { Err::<Option<Value>, _>("no".into()) }),
        ))
        .field(takes(
            "count",
            "numbers",
            TypeRef::named_nn_list_nn(TypeRef::INT),
        ))
        .field(takes("len", "data", TypeRef::named_nn("Bytes")))
        .field(takes("digits", "value", TypeRef::named_nn("BigInt")))
}

/// A schema of each kind, on whose builder the same is called.
macro_rules! both {
    ($($setters:tt)*) => {
        [
            graphql_turbo::Schema::build(Query, EmptyMutation, EmptySubscription)
                $($setters)*
                .finish()
                .unwrap()
                .into_any(),
            dynamic::Schema::build("Query", None, None)
                .register(query())
                $($setters)*
                .finish()
                .unwrap()
                .into_any(),
        ]
    };
}

/// The limit that the error with this code says. Other errors may be around it.
#[track_caller]
fn limit_of(response: &Response, code: ErrorCode) -> Option<u64> {
    let mut errors = response.errors.iter();
    let error = errors.find(|error| error.code == Some(code));
    let sent = serde_json::to_value(error.expect("it is refused")).unwrap();
    sent["extensions"]["limit"].as_u64()
}

/// Each limit, with a request that is one over it.
#[tokio::test]
async fn each_limit_is_the_same() {
    use ErrorCode::*;

    let cases = [
        (
            both!(.limit_complexity(1)),
            "{ a: value b: value }",
            QueryTooComplex,
            Some(1),
        ),
        (
            both!(.limit_aliases(1)),
            "{ a: value b: value }",
            AliasLimitExceeded,
            Some(1),
        ),
        (
            both!(.limit_depth(2)),
            "{ me { me { value } } }",
            QueryTooDeep,
            Some(2),
        ),
        (
            both!(.limit_recursive_depth(2)),
            "{ me { me { me { value } } } }",
            RecursionLimitExceeded,
            Some(2),
        ),
        (
            both!(.limit_nested_selections(2)),
            "{ me { ... { ... { value } } } }",
            TooManyNestedSelections,
            Some(2),
        ),
        (
            both!(.limit_directives(1)),
            "{ value @skip(if: false) @include(if: true) }",
            DirectiveLimitExceeded,
            Some(1),
        ),
        (
            both!(.directive(plain).limit_nested_directives(1)),
            "{ me @plain { value @plain } }",
            TooManyNestedDirectives,
            Some(1),
        ),
        (
            both!(.limit_execution_errors(1)),
            "{ a: fails b: fails }",
            TooManyExecutionErrors,
            Some(1),
        ),
        (
            both!(.limit_response_bytes(1_000)),
            "{ a: text b: text }",
            ResponseTooLarge,
            Some(1_000),
        ),
        (
            both!(.limit_selections(3)),
            "{ ...F ...F } fragment F on Query { a: value b: value }",
            TooManySelections,
            Some(3),
        ),
        (
            both!(.limit_document_items(3)),
            "{ a: value b: value c: value }",
            TooManyDocumentItems,
            Some(3),
        ),
        (
            both!(.limit_introspection_depth(1)),
            "{ __schema { types { fields { type { fields { name } } } } } }",
            IntrospectionTooDeep,
            Some(1),
        ),
        (
            both!(.limit_validation_errors(1)),
            "{ a b c }",
            TooManyValidationErrors,
            Some(1),
        ),
        (
            both!(.limit_field_comparisons(1)),
            "{ me { a: value } me { b: value } }",
            TooManyFieldComparisons,
            Some(1),
        ),
        // A scalar refuses these as it does other text that is not one.
        (
            both!(.limit_decoded_bytes(3)),
            r#"{ len(data: "Zm9vYg==") }"#,
            BadUserInput,
            None,
        ),
        (
            both!(.limit_big_number_digits(4)),
            r#"{ digits(value: "12345") }"#,
            BadUserInput,
            None,
        ),
    ];
    for (schemas, query, code, limit) in cases {
        for (schema, kind) in schemas.iter().zip(["static", "dynamic"]) {
            let response = schema.execute(Request::new(query)).await;
            assert_eq!(limit_of(&response, code), limit, "{kind}: {query}");
        }
    }

    let query = "query($n: [Int!]!) { a: count(numbers: $n) b: count(numbers: $n) }";
    for schema in both!(.limit_input_values(500)) {
        let variables = Variables::from_value(value!({ "n": (vec![1; 600]) }));
        let response = schema
            .execute(Request::new(query).variables(variables))
            .await;
        assert_eq!(limit_of(&response, TooManyInputValues), Some(500));
    }
    // Each list counts for 601, and one of them is that of the request.
    for schema in both!(.limit_input_reads(500)) {
        let variables = Variables::from_value(value!({ "n": (vec![1; 600]) }));
        let request = Request::new(query).variables(variables);
        let safe = Request::new(query)
            .variables(request.variables.clone())
            .limit_mode(LimitMode::SafeMax);
        let response = schema.execute(request).await;
        assert_eq!(limit_of(&response, TooManyInputReads), Some(500));
        assert_eq!(schema.execute(safe).await.errors, []);
    }
}

/// What is within the limits is not refused.
#[tokio::test]
async fn each_limit_lets_as_much_pass() {
    let schemas = both!(
        .limit_complexity(2)
        .limit_aliases(2)
        .limit_depth(1)
        .limit_recursive_depth(1)
        .limit_execution_errors(1)
        .limit_selections(2)
        .limit_document_items(3)
        .limit_waiting(1)
    );
    for schema in schemas {
        let response = schema.execute(Request::new("{ a: value b: value }")).await;
        assert_eq!(
            response.into_result().unwrap().data,
            value!({ "a": 1, "b": 1 })
        );
    }
}

#[tokio::test]
async fn numbers_have_the_width_that_is_set() {
    let request = || Request::new("{ wide }");
    for schema in both!() {
        let response = schema.execute(request()).await;
        assert_eq!(response.data, Value::Null);
        assert_eq!(response.errors.len(), 1);
    }
    for schema in both!(.int_width(IntWidth::Bits64)) {
        let response = schema.execute(request()).await;
        assert_eq!(
            response.into_result().unwrap().data,
            value!({ "wide": 2147483648_i64 })
        );
    }
}

/// The validation of a dynamic schema refused the whole request, for a field that the
/// query object did not have.
#[tokio::test]
async fn introspection_is_disabled() {
    for schema in both!(.disable_introspection()) {
        for (query, field, data) in [
            (
                r#"{ value t: __type(name: "Query") { name } }"#,
                "t",
                value!({ "value": 1, "t": null }),
            ),
            // It is not nullable.
            (
                "{ value __schema { types { name } } }",
                "__schema",
                Value::Null,
            ),
        ] {
            let response = schema.execute(Request::new(query)).await;
            assert_eq!(response.data, data);
            assert_eq!(response.errors.len(), 1);
            let error = &response.errors[0];
            assert_eq!(error.message, "Introspection is disabled.");
            assert_eq!(error.code, Some(ErrorCode::IntrospectionDisabled));
            assert_eq!(error.path(), [PathSegment::Field(field.into())]);
        }
        // The query object has the fields that are refused. On another one they are as
        // unknown as any.
        let request = Request::new("{ __schema { __type } }");
        let response = schema.execute(request).await;
        assert_eq!(response.data, Value::Null);
        assert_eq!(response.errors.len(), 1);
        let error = &response.errors[0];
        assert_eq!(
            error.message,
            "Unknown field \"__type\" on type \"__Schema\"."
        );
        assert_eq!(error.code, Some(ErrorCode::ValidationFailed));
    }
    for schema in both!(.introspection_only()) {
        let response = schema
            .execute(Request::new(r#"{ __type(name: "Query") { name } }"#))
            .await;
        assert_eq!(
            response.into_result().unwrap().data,
            value!({ "__type": { "name": "Query" } })
        );
    }
}

#[derive(SimpleObject)]
#[graphql(name = "User")]
struct User {
    id: ID,
}

struct Users;

#[graphql_turbo::Object(name = "Query")]
impl Users {
    async fn user(&self) -> User {
        User { id: "1".into() }
    }

    #[graphql(entity)]
    async fn find_user(&self, id: ID) -> User {
        User { id }
    }
}

/// With the settings that the SDL shows, and those that it does not.
#[test]
fn the_sdl_is_the_same() {
    macro_rules! set {
        ($builder:expr) => {{
            let schema = $builder
                .description("All of it.")
                .default_max_age(60)
                .int_width(IntWidth::Bits64)
                .disable_introspection()
                .disable_suggestions()
                .enable_federation()
                .directive(plain)
                .finish()
                .unwrap();
            let federation = SDLExportOptions::new().federation();
            (schema.sdl(), schema.sdl_with_options(federation))
        }};
    }

    let of_types = set!(graphql_turbo::Schema::build(
        Users,
        EmptyMutation,
        EmptySubscription
    ));
    let made = set!(
        dynamic::Schema::build("Query", None, None)
            .register(dynamic::Object::new("Query").field(dynamic::Field::new(
                "user",
                TypeRef::named_nn("User"),
                |_| FieldFuture::Value(None),
            )))
            .register(
                dynamic::Object::new("User")
                    .field(field("id", TypeRef::named_nn(TypeRef::ID), value!("1")))
                    .key("id"),
            )
            .entity_resolver(|_| FieldFuture::Value(None))
    );
    for (sdl, federation) in [of_types, made] {
        assert_eq!(
            own_sdl::own_sdl(sdl),
            r#"type Query {
	user: User!
	_service: _Service!
	_entities(representations: [_Any!]!): [_Entity]!
}

type User {
	id: ID!
}

"""
The `_Any` scalar is used to pass representations of entities from external
services into the root `_entities` field for execution.
"""
scalar _Any

union _Entity = User

type _Service {
	sdl: String!
}

directive @plain on FIELD
"""
All of it.
"""
schema {
	query: Query
}
"#
        );
        assert_eq!(
            federation,
            r#"type Query {
	user: User!
}

type User @key(fields: "id") {
	id: ID!
}

directive @plain on FIELD
extend schema @link(
	url: "https://specs.apollo.dev/federation/v2.5",
	import: ["@key", "@tag", "@shareable", "@inaccessible", "@override", "@external", "@provides", "@requires", "@composeDirective", "@interfaceObject", "@requiresScopes"]
)
"""
All of it.
"""
schema {
	query: Query
}
"#
        );
    }
}

#[derive(Enum, Copy, Clone, PartialEq, Eq)]
enum Size {
    Small,
    Large,
}

#[derive(SimpleObject)]
struct Shirt {
    size: Size,
    color: String,
}

/// `Shirt`, with nothing in the order of its name.
fn shirt() -> [dynamic::Type; 2] {
    [
        dynamic::Enum::new("Size")
            .item("SMALL")
            .item("LARGE")
            .into(),
        dynamic::Object::new("Shirt")
            .field(field("size", TypeRef::named_nn("Size"), value!(null)))
            .field(field(
                "color",
                TypeRef::named_nn(TypeRef::STRING),
                value!(""),
            ))
            .into(),
    ]
}

/// Those of a type that is registered after it are too.
#[test]
fn all_fields_and_enum_values_are_sorted() {
    const AS_WRITTEN: &str = "type Query {\n\tone: Int!\n}\n\n\
        type Shirt {\n\tsize: Size!\n\tcolor: String!\n}\n\n\
        enum Size {\n\tSMALL\n\tLARGE\n}\n\n";
    const SORTED: &str = "type Query {\n\tone: Int!\n}\n\n\
        type Shirt {\n\tcolor: String!\n\tsize: Size!\n}\n\n\
        enum Size {\n\tLARGE\n\tSMALL\n}\n\n";

    let of_types = || graphql_turbo::Schema::build(One, EmptyMutation, EmptySubscription);
    let made = || {
        let one = dynamic::Object::new("Query");
        dynamic::Schema::build("Query", None, None).register(one.field(field(
            "one",
            TypeRef::named_nn(TypeRef::INT),
            value!(1),
        )))
    };
    let with_shirt = |builder: dynamic::SchemaBuilder| {
        let register = dynamic::SchemaBuilder::register;
        shirt().into_iter().fold(builder, register)
    };

    for sdl in [
        of_types()
            .register_output_type::<Shirt>()
            .finish()
            .unwrap()
            .sdl(),
        with_shirt(made()).finish().unwrap().sdl(),
    ] {
        assert_eq!(own_sdl::own_sdl(sdl), AS_WRITTEN);
    }
    for sdl in [
        of_types()
            .register_output_type::<Shirt>()
            .with_sorted_fields()
            .with_sorted_enums()
            .finish()
            .unwrap()
            .sdl(),
        of_types()
            .with_sorted_fields()
            .with_sorted_enums()
            .register_output_type::<Shirt>()
            .finish()
            .unwrap()
            .sdl(),
        with_shirt(made())
            .with_sorted_fields()
            .with_sorted_enums()
            .finish()
            .unwrap()
            .sdl(),
        with_shirt(made().with_sorted_fields().with_sorted_enums())
            .finish()
            .unwrap()
            .sdl(),
    ] {
        assert_eq!(own_sdl::own_sdl(sdl), SORTED);
    }
}

struct One;

#[graphql_turbo::Object(name = "Query")]
impl One {
    async fn one(&self) -> i32 {
        1
    }
}

struct Ticks;

#[graphql_turbo::Subscription(name = "Subscription")]
impl Ticks {
    async fn ticks(&self) -> impl Stream<Item = i32> {
        futures_util::stream::iter([1])
    }
}

/// The SDL for federation leaves it out unless it is asked for.
#[test]
fn the_subscription_is_in_the_sdl_for_federation_if_asked_for() {
    const LINK: &str = r#"extend schema @link(
	url: "https://specs.apollo.dev/federation/v2.5",
	import: ["@key", "@tag", "@shareable", "@inaccessible", "@override", "@external", "@provides", "@requires", "@composeDirective", "@interfaceObject", "@requiresScopes"]
)
"#;

    let of_types = || graphql_turbo::Schema::build(One, EmptyMutation, Ticks);
    let made = || {
        let int = || TypeRef::named_nn(TypeRef::INT);
        let ticks = dynamic::SubscriptionField::new("ticks", int(), |_| {
            dynamic::SubscriptionFieldFuture::new(async {
                Ok(futures_util::stream::iter([Ok(Value::from(1))]))
            })
        });
        dynamic::Schema::build("Query", None, Some("Subscription"))
            .register(dynamic::Object::new("Query").field(field("one", int(), value!(1))))
            .register(dynamic::Subscription::new("Subscription").field(ticks))
    };
    let federation = || SDLExportOptions::new().federation();

    for sdl in [
        of_types().finish().unwrap().sdl_with_options(federation()),
        made().finish().unwrap().sdl_with_options(federation()),
    ] {
        assert_eq!(sdl, format!("type Query {{\n\tone: Int!\n}}\n\n{LINK}"));
    }
    for sdl in [
        of_types()
            .enable_subscription_in_federation()
            .finish()
            .unwrap()
            .sdl_with_options(federation()),
        made()
            .enable_subscription_in_federation()
            .finish()
            .unwrap()
            .sdl_with_options(federation()),
    ] {
        assert_eq!(
            sdl,
            format!(
                "type Query {{\n\tone: Int!\n}}\n\n\
                 type Subscription {{\n\tticks: Int!\n}}\n\n{LINK}"
            )
        );
    }
}

/// Says that `User` has a directive that the schema does not define.
struct Shareable;

impl InputType for Shareable {
    type RawValueType = Self;

    fn type_name() -> Cow<'static, str> {
        "Int".into()
    }

    fn create_type_info(registry: &mut Registry) -> Text {
        let user = registry.types.get_mut("User").unwrap();
        user.set_directive_invocations(vec![MetaDirectiveInvocation {
            name: "shareable".into(),
            args: Default::default(),
        }]);
        <i32 as InputType>::create_type_info(registry)
    }

    fn parse(value: Option<Value>) -> InputValueResult<Self> {
        Err(InputValueError::expected_type(value.unwrap_or_default()))
    }

    fn to_value(&self) -> graphql_turbo::Result<Value> {
        Ok(Value::Null)
    }

    fn as_raw_value(&self) -> Option<&Self> {
        None
    }
}

struct NoEntity;

#[graphql_turbo::Object(name = "Query")]
impl NoEntity {
    async fn user(&self) -> User {
        User { id: "1".into() }
    }
}

/// The same as if `enable_federation` was called.
#[tokio::test]
async fn an_entity_enables_federation() {
    const SDL: &str = r#"type Query {
	user: User!
}

type User @key(fields: "id") {
	id: ID!
}

extend schema @link(
	url: "https://specs.apollo.dev/federation/v2.5",
	import: ["@key", "@tag", "@shareable", "@inaccessible", "@override", "@external", "@provides", "@requires", "@composeDirective", "@interfaceObject", "@requiresScopes"]
)
"#;

    let of_types = || graphql_turbo::Schema::build(Users, EmptyMutation, EmptySubscription);
    let user = || {
        dynamic::Object::new("User").field(field("id", TypeRef::named_nn(TypeRef::ID), value!("1")))
    };
    let made = |user: dynamic::Object| {
        dynamic::Schema::build("Query", None, None)
            .register(dynamic::Object::new("Query").field(dynamic::Field::new(
                "user",
                TypeRef::named_nn("User"),
                |_| FieldFuture::Value(None),
            )))
            .register(user)
            .entity_resolver(|_| FieldFuture::Value(None))
    };

    let schemas = [
        of_types().finish().unwrap().into_any(),
        of_types().enable_federation().finish().unwrap().into_any(),
        made(user().key("id")).finish().unwrap().into_any(),
        made(user().key("id"))
            .enable_federation()
            .finish()
            .unwrap()
            .into_any(),
    ];
    for schema in schemas {
        let query = r#"{ _service { sdl } __type(name: "_Entity") { possibleTypes { name } } }"#;
        let response = schema.execute(Request::new(query)).await;
        assert_eq!(
            response.into_result().unwrap().data,
            value!({
                "_service": { "sdl": (format!("{SDL}\n")) },
                "__type": { "possibleTypes": [{ "name": "User" }] },
            })
        );
    }

    // The SDL imports its directives, which have no definition then.
    let of_types = of_types().register_input_type::<Shareable>().finish();
    let sdl = SDL.replace("type User ", "type User @shareable ");
    let federation = || SDLExportOptions::new().federation();
    assert_eq!(of_types.unwrap().sdl_with_options(federation()), sdl);
    let shareable = || user().directive(dynamic::Directive::new("shareable"));
    let made_schema = made(shareable().key("id")).finish().unwrap();
    assert_eq!(made_schema.sdl_with_options(federation()), sdl);

    // Without an entity there is no federation.
    let unknown = || SchemaError::UnknownDirective {
        at: "User".into(),
        directive: "@shareable".into(),
    };
    let of_types = graphql_turbo::Schema::build(NoEntity, EmptyMutation, EmptySubscription)
        .register_input_type::<Shareable>()
        .finish();
    assert_eq!(of_types.map(drop), Err(unknown()));
    assert_eq!(made(shareable()).finish().map(drop), Err(unknown()));
}

/// The macro does not see its name.
#[derive(SimpleObject)]
#[graphql(name_type)]
struct Taken {
    a: i32,
}

impl TypeName for Taken {
    fn type_name() -> std::borrow::Cow<'static, str> {
        "__Type".into()
    }
}

struct GivesTaken;

#[graphql_turbo::Object(name = "Mutation")]
impl GivesTaken {
    async fn taken(&self) -> Taken {
        Taken { a: 1 }
    }
}

/// Also for a type that the query does not have.
#[test]
fn the_types_of_introspection_have_their_names() {
    let made = |mutation| {
        let int = || TypeRef::named_nn(TypeRef::INT);
        dynamic::Schema::build("Query", mutation, None)
            .register(dynamic::Object::new("Query").field(field("one", int(), value!(1))))
            .register(dynamic::Object::new("__Type").field(field("a", int(), value!(1))))
    };
    let taken = field("taken", TypeRef::named_nn("__Type"), Value::Null);
    let mutation = dynamic::Object::new("Mutation").field(taken);

    let ignored = graphql_turbo::Schema::build_with_ignore_name_conflicts;
    let errors = [
        ignored(One, EmptyMutation, EmptySubscription, ["__Type"])
            .register_output_type::<Taken>()
            .finish()
            .map(drop),
        // The type that introspection has.
        graphql_turbo::Schema::build(One, EmptyMutation, EmptySubscription)
            .register_output_type::<Taken>()
            .register_output_type::<__DirectiveLocation>()
            .finish()
            .map(drop),
        graphql_turbo::Schema::build(One, GivesTaken, EmptySubscription)
            .finish()
            .map(drop),
        graphql_turbo::Schema::build(One, EmptyMutation, EmptySubscription)
            .register_output_type::<Taken>()
            .finish()
            .map(drop),
        made(Some("Mutation")).register(mutation).finish().map(drop),
        made(None).finish().map(drop),
    ];
    for error in errors {
        let at = "__Type".into();
        assert_eq!(error, Err(SchemaError::ReservedName { at }));
    }
}

/// It was a panic, where the check of the schema has an error for it.
#[test]
fn federation_without_the_query_object() {
    let schema = dynamic::Schema::build("Query", None, None).enable_federation();
    assert_eq!(
        schema.finish().map(drop),
        Err(SchemaError::UnknownType {
            at: "schema".into(),
            name: "Query".into()
        })
    );
}
