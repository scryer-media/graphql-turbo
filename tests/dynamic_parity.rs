// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What a static schema has with attributes, on the types of a dynamic one.

#![cfg(feature = "dynamic-schema")]

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use futures_util::StreamExt;
use graphql_turbo::{
    Any, CacheControl, Context, CustomDirective, Directive as CustomDirectiveMacro, Error,
    ErrorCode, InputValueError, PathSegment, Pos, ResolveFut, Response, SDLExportOptions,
    ServerError, ServerResult, ValidationResult, Value,
    dynamic::{
        Directive, DirectiveDefinition, DirectiveLocation, Enum, EnumItem, Field, FieldFuture,
        FieldValue, InputObject, InputValue, Interface, InterfaceField, Object, ObjectAccessor,
        Scalar, Schema, SchemaBuilder, SchemaError, Subscription, SubscriptionField,
        SubscriptionFieldFuture, TypeRef,
    },
    extensions::{
        BoxFuture, Extension, ExtensionContext, ExtensionFactory, NextResolve, NextValidation,
        ResolveInfo,
    },
    validators::{max_items, max_length, maximum},
    value,
};

/// A field that returns its argument `value`.
fn echo(argument: InputValue) -> Field {
    Field::new("echo", TypeRef::named("JSON"), |ctx| {
        FieldFuture::from_value(ctx.args.get("value").map(|it| it.as_value().clone()))
    })
    .argument(argument)
}

fn build(field: Field) -> SchemaBuilder {
    Schema::build("Query", None, None).register(Object::new("Query").field(field))
}

fn only_error(response: &Response) -> &graphql_turbo::ServerError {
    let [error] = response.errors.as_slice() else {
        panic!("{:?}", response.errors);
    };
    error
}

#[tokio::test]
async fn validators_say_the_same_as_those_of_a_static_schema() {
    let first = InputValue::new("value", TypeRef::named_nn(TypeRef::INT))
        .validator(|value: &i32| maximum(value, 10));
    let schema = build(echo(first)).finish().unwrap();

    let response = schema.execute("{ echo(value: 10) }").await;
    assert_eq!(response.into_result().unwrap().data, value!({ "echo": 10 }));

    let response = schema.execute("{ echo(value: 11) }").await;
    let error = only_error(&response);
    assert_eq!(error.code, Some(ErrorCode::ValueTooLarge));
    assert_eq!(
        error.locations(),
        [Pos {
            line: 1,
            column: 15
        }]
    );
    let extensions = error.extensions();
    assert_eq!(extensions.get("actual"), Some(&value!(11)));
    assert_eq!(error.path(), [PathSegment::Field("echo".to_string())]);
}

#[tokio::test]
async fn a_default_is_checked_and_null_is_not() {
    let value = InputValue::new("value", TypeRef::named(TypeRef::INT))
        .default_value(11)
        .validator(|value: &i32| maximum(value, 10));
    let schema = build(echo(value)).finish().unwrap();
    let response = schema.execute("{ echo }").await;
    assert_eq!(only_error(&response).code, Some(ErrorCode::ValueTooLarge));
    let response = schema.execute("{ echo(value: null) }").await;
    assert_eq!(
        response.into_result().unwrap().data,
        value!({ "echo": null })
    );
}

#[tokio::test]
async fn a_validator_of_an_input_field_says_where_it_is() {
    let point = InputObject::new("Point").field(
        InputValue::new("x", TypeRef::named_nn(TypeRef::INT))
            .validator(|value: &i32| maximum(value, 10)),
    );
    let points = InputValue::new("value", TypeRef::named_nn_list_nn("Point"))
        .validator(|value: &Vec<Any>| max_items(value, 2));
    let schema = build(echo(points)).register(point).finish().unwrap();

    let response = schema
        .execute("{ echo(value: [{ x: 1 }, { x: 11 }]) }")
        .await;
    let error = serde_json::to_value(only_error(&response)).unwrap();
    assert_eq!(error["extensions"]["code"], "VALUE_TOO_LARGE");
    assert_eq!(
        error["extensions"]["path"],
        serde_json::json!([1, "x"]),
        "{error}"
    );

    let response = schema
        .execute("{ echo(value: [{ x: 1 }, { x: 2 }, { x: 3 }]) }")
        .await;
    let error = serde_json::to_value(only_error(&response)).unwrap();
    assert_eq!(error["extensions"]["code"], "TOO_MANY_ITEMS", "{error}");
}

#[tokio::test]
async fn an_input_object_is_checked_as_a_whole() {
    let range = InputObject::new("Range")
        .field(InputValue::new("from", TypeRef::named_nn(TypeRef::INT)))
        .field(InputValue::new("to", TypeRef::named_nn(TypeRef::INT)))
        .validator(|range: &Any| {
            let Value::Object(range) = &range.0 else {
                return Ok(());
            };
            let bound = |name: &str| match range.get(name) {
                Some(Value::Number(number)) => number.as_i64(),
                _ => None,
            };
            if bound("from") > bound("to") {
                return Err(InputValueError::custom("ends before it begins"));
            }
            Ok(())
        });
    let value = InputValue::new("value", TypeRef::named_nn("Range"));
    let schema = build(echo(value)).register(range).finish().unwrap();
    let response = schema.execute("{ echo(value: { from: 1, to: 2 }) }").await;
    assert!(response.is_ok(), "{:?}", response.errors);
    let response = schema.execute("{ echo(value: { from: 2, to: 1 }) }").await;
    let error = only_error(&response);
    assert_eq!(error.code, Some(ErrorCode::BadUserInput));
    assert!(error.message.contains("ends before it begins"), "{error}");
}

#[tokio::test]
async fn values_are_processed_and_checked_in_order() {
    let value = InputValue::new("value", TypeRef::named_nn(TypeRef::STRING))
        .process_with(|value| {
            if let Value::String(text) = value {
                *text = text.trim().to_string();
            }
        })
        .validator(|value: &String| max_length(value, 3));
    let schema = build(echo(value)).finish().unwrap();
    let response = schema.execute(r#"{ echo(value: "  abc  ") }"#).await;
    assert_eq!(
        response.into_result().unwrap().data,
        value!({ "echo": "abc" })
    );
}

#[tokio::test]
async fn a_secret_is_not_in_an_error() {
    let code = InputValue::new("value", TypeRef::named_nn(TypeRef::INT))
        .secret()
        .validator(|value: &i32| maximum(value, 10));
    let schema = build(echo(code)).finish().unwrap();
    let response = schema.execute("{ echo(value: 4711) }").await;
    let error = serde_json::to_string(only_error(&response)).unwrap();
    assert!(error.contains("<secret>"), "{error}");
    assert!(!error.contains("4711"), "{error}");

    let login = InputObject::new("Login").field(
        InputValue::new("pin", TypeRef::named_nn(TypeRef::INT))
            .validator(|value: &i32| maximum(value, 10)),
    );
    let login_value = InputValue::new("value", TypeRef::named_nn("Login")).secret();
    let schema = build(echo(login_value)).register(login).finish().unwrap();
    let response = schema.execute("{ echo(value: { pin: 4711 }) }").await;
    let error = serde_json::to_string(only_error(&response)).unwrap();
    assert!(!error.contains("4711"), "{error}");
}

struct SignedIn;

fn signed_in(ctx: &Context<'_>) -> graphql_turbo::Result<()> {
    match ctx.data_opt::<SignedIn>() {
        Some(_) => Ok(()),
        None => Err(Error::coded(ErrorCode::OperationNotSupported, "sign in")),
    }
}

#[tokio::test]
async fn a_guard_is_asked_before_the_arguments_are_checked() {
    let value = InputValue::new("value", TypeRef::named_nn(TypeRef::INT))
        .validator(|value: &i32| maximum(value, 10));
    let schema = build(echo(value).guard(signed_in)).finish().unwrap();
    let response = schema.execute("{ echo(value: 11) }").await;
    assert_eq!(
        only_error(&response).code,
        Some(ErrorCode::OperationNotSupported)
    );
    let request = graphql_turbo::Request::new("{ echo(value: 9) }").data(SignedIn);
    assert!(schema.execute(request).await.is_ok());
}

#[tokio::test]
async fn a_field_of_a_subscription_has_what_other_fields_have() {
    let ticks = SubscriptionField::new("ticks", TypeRef::named_nn(TypeRef::INT), |ctx| {
        let first = ctx.args.get("first").and_then(|it| it.i64().ok());
        SubscriptionFieldFuture::new(async move {
            Ok(futures_util::stream::iter(
                (0..first.unwrap_or(1)).map(|n| Ok(Value::from(n))),
            ))
        })
    })
    .argument(
        InputValue::new("first", TypeRef::named_nn(TypeRef::INT))
            .validator(|value: &i32| maximum(value, 2)),
    )
    .guard(signed_in)
    .complexity(|args, _| {
        let first = args.get("first").and_then(|it| it.u64().ok()).unwrap_or(0);
        usize::try_from(first).unwrap_or(usize::MAX)
    })
    .directive(Directive::new("owner"));
    let owner = DirectiveDefinition::new("owner")
        .location(DirectiveLocation::OBJECT)
        .location(DirectiveLocation::FIELD_DEFINITION);
    let query = Field::new("value", TypeRef::named(TypeRef::INT), |_| {
        FieldFuture::from_value(None)
    });
    let subscription = Subscription::new("Subscription")
        .field(ticks)
        .directive(Directive::new("owner"));
    let schema = Schema::build("Query", None, Some("Subscription"))
        .register(Object::new("Query").field(query))
        .register(subscription)
        .type_directive(owner)
        .limit_complexity(5)
        .finish()
        .unwrap();
    let sdl = schema.sdl();
    assert!(sdl.contains("type Subscription @owner {"), "{sdl}");
    assert!(sdl.contains("ticks(first: Int!): Int! @owner"), "{sdl}");

    let run = |first: i32, signed_in: bool| {
        let mut request =
            graphql_turbo::Request::new(format!("subscription {{ ticks(first: {first}) }}"));
        if signed_in {
            request = request.data(SignedIn);
        }
        schema.execute_stream(request).collect::<Vec<_>>()
    };
    let data: Vec<_> = run(2, true).await.into_iter().map(|it| it.data).collect();
    assert_eq!(data, [value!({ "ticks": 0 }), value!({ "ticks": 1 })]);
    let code = |responses: Vec<Response>| only_error(&responses[0]).code.clone();
    assert_eq!(
        code(run(3, false).await),
        Some(ErrorCode::OperationNotSupported)
    );
    assert_eq!(code(run(3, true).await), Some(ErrorCode::ValueTooLarge));
    assert_eq!(code(run(6, true).await), Some(ErrorCode::QueryTooComplex));
}

#[tokio::test]
async fn the_complexity_is_calculated_from_the_arguments() {
    let users = Field::new("users", TypeRef::named_nn_list_nn("User"), |_| {
        FieldFuture::from_value(Some(Value::List(Vec::new())))
    })
    .argument(InputValue::new("first", TypeRef::named(TypeRef::INT)).default_value(10))
    .complexity(|args, child| {
        let first = args.get("first").and_then(|it| it.u64().ok()).unwrap_or(1);
        usize::try_from(first)
            .unwrap_or(usize::MAX)
            .saturating_mul(child)
    });
    let name = Field::new("name", TypeRef::named(TypeRef::STRING), |_| {
        FieldFuture::from_value(None)
    });
    let schema = build(users)
        .register(Object::new("User").field(name))
        .limit_complexity(9)
        .finish()
        .unwrap();
    assert!(schema.execute("{ users(first: 9) { name } }").await.is_ok());
    let default = schema.execute("{ users { name } }").await;
    assert_eq!(only_error(&default).code, Some(ErrorCode::QueryTooComplex));
    let variable = graphql_turbo::Request::new("query($n: Int) { users(first: $n) { name } }")
        .variables(graphql_turbo::Variables::from_value(value!({ "n": 20 })));
    let response = schema.execute(variable).await;
    assert_eq!(only_error(&response).code, Some(ErrorCode::QueryTooComplex));
}

#[tokio::test]
async fn responses_say_how_long_they_may_be_cached() {
    let field = |name: &str| {
        Field::new(name, TypeRef::named(TypeRef::INT), |_| {
            FieldFuture::from_value(None)
        })
    };
    let control = |max_age| CacheControl {
        public: true,
        max_age,
    };
    let query = Object::new("Query")
        .field(field("long").cache_control(control(60)))
        .field(field("short").cache_control(control(5)))
        .field(field("unset"));
    let build = || Schema::build("Query", None, None);
    let schema = build().register(query).finish().unwrap();
    let header = async |schema: &Schema, query: &str| {
        let response = schema.execute(query).await;
        response.cache_control_header().map(|it| it.into_owned())
    };
    assert_eq!(
        header(&schema, "{ long }").await.as_deref(),
        Some("max-age=60")
    );
    assert_eq!(
        header(&schema, "{ long short }").await.as_deref(),
        Some("max-age=5")
    );
    assert_eq!(
        header(&schema, "{ unset }").await.as_deref(),
        Some("no-store")
    );

    let query = Object::new("Query")
        .field(field("value"))
        .cache_control(control(30));
    let schema = build().register(query).finish().unwrap();
    assert_eq!(
        header(&schema, "{ value }").await.as_deref(),
        Some("max-age=30")
    );

    let query = Object::new("Query").field(field("value"));
    let schema = build().register(query).default_max_age(7).finish().unwrap();
    assert_eq!(
        header(&schema, "{ value }").await.as_deref(),
        Some("max-age=7")
    );
}

fn is_admin(ctx: &Context<'_>) -> bool {
    ctx.data_opt::<SignedIn>().is_some()
}

#[tokio::test]
async fn introspection_shows_what_is_visible() {
    let mock = |name: &str, ty: &str| {
        Field::new(name, TypeRef::named(ty), |_| FieldFuture::from_value(None))
    };
    let query = Object::new("Query")
        .field(
            mock("shown", "Role")
                .argument(
                    InputValue::new("hiddenArg", TypeRef::named(TypeRef::INT)).visible(is_admin),
                )
                .argument(InputValue::new("input", TypeRef::named("Input"))),
        )
        .field(mock("hidden", "Secret").visible(is_admin))
        .field(mock("node", "Node"));
    let role = Enum::new("Role")
        .item("USER")
        .item(EnumItem::new("ADMIN").visible(is_admin));
    let secret = Object::new("Secret")
        .field(mock("id", TypeRef::ID))
        .implement("Node")
        .visible(is_admin);
    let node = Interface::new("Node")
        .field(InterfaceField::new("id", TypeRef::named(TypeRef::ID)).visible(is_admin))
        .field(InterfaceField::new("name", TypeRef::named(TypeRef::ID)));
    let secret = secret.field(mock("name", TypeRef::ID));
    let input = InputObject::new("Input")
        .field(InputValue::new("a", TypeRef::named(TypeRef::INT)))
        .field(InputValue::new("b", TypeRef::named(TypeRef::INT)).visible(is_admin));
    let schema = Schema::build("Query", None, None)
        .register(query)
        .register(role)
        .register(secret)
        .register(node)
        .register(input)
        .finish()
        .unwrap();
    let query = "{ __schema { types { name fields { name args { name } } inputFields { name } \
                 enumValues { name } } } }";
    let names = async |request: graphql_turbo::Request| {
        let data = schema.execute(request).await.into_result().unwrap().data;
        serde_json::to_string(&data).unwrap()
    };
    let hidden = [
        "hiddenArg",
        "\"hidden\"",
        "ADMIN",
        "Secret",
        "\"id\"",
        "\"b\"",
    ];
    let public = names(graphql_turbo::Request::new(query)).await;
    let all = names(graphql_turbo::Request::new(query).data(SignedIn)).await;
    for name in hidden {
        assert!(!public.contains(name), "{name}: {public}");
        assert!(all.contains(name), "{name}: {all}");
    }
}

struct Plus {
    n: i64,
}

impl CustomDirective for Plus {
    fn resolve_field<'a>(
        &'a self,
        _ctx: &'a Context<'_>,
        resolve: ResolveFut<'a>,
    ) -> BoxFuture<'a, ServerResult<Option<Value>>> {
        Box::pin(async move {
            Ok(resolve.await?.map(|value| match value {
                Value::Number(number) => number.as_i64().map(|it| it + self.n).into(),
                value => value,
            }))
        })
    }
}

#[CustomDirectiveMacro(location = "Field")]
fn plus(n: i64) -> impl CustomDirective {
    Plus { n }
}

#[tokio::test]
async fn directives_run_around_resolvers() {
    let value = InputValue::new("value", TypeRef::named_nn(TypeRef::INT));
    let schema = build(echo(value)).directive(plus).finish().unwrap();
    let response = schema
        .execute("{ echo(value: 1) @plus(n: 2) other: echo(value: 1) @plus(n: 2) @plus(n: 3) }")
        .await;
    assert_eq!(
        only_error(&response).code,
        Some(ErrorCode::ValidationFailed)
    );
    let response = schema.execute("{ echo(value: 1) @plus(n: 2) }").await;
    assert_eq!(response.into_result().unwrap().data, value!({ "echo": 3 }));

    let value = InputValue::new("value", TypeRef::named_nn(TypeRef::INT));
    let twice = build(echo(value)).directive(plus).directive(plus).finish();
    assert_eq!(
        twice.err(),
        Some(SchemaError::Duplicate {
            at: "@plus".to_string()
        })
    );
}

/// The fields of an object that is not the root ran one after another.
#[tokio::test(start_paused = true)]
async fn the_fields_of_an_object_run_at_the_same_time() {
    let slow = |name: &str| {
        Field::new(name, TypeRef::named(TypeRef::INT), |_| {
            FieldFuture::new(async {
                tokio::time::sleep(Duration::from_secs(1)).await;
                Ok(Some(Value::from(1)))
            })
        })
    };
    let object = Object::new("Slow").field(slow("a")).field(slow("b"));
    let field = Field::new("slow", TypeRef::named_nn("Slow"), |_| {
        FieldFuture::Value(Some(FieldValue::owned_any(())))
    });
    let schema = Schema::build("Query", None, None)
        .register(Object::new("Query").field(field))
        .register(object)
        .finish()
        .unwrap();
    let start = tokio::time::Instant::now();
    assert!(schema.execute("{ slow { a b } }").await.is_ok());
    assert_eq!(start.elapsed(), Duration::from_secs(1));
}

#[test]
fn a_schema_has_its_names_and_data() {
    let value = InputValue::new("value", TypeRef::named_nn(TypeRef::INT));
    let schema = build(echo(value)).data(5_u8).finish().unwrap();
    assert_eq!(schema.data::<u8>(), Some(&5));
    assert_eq!(schema.data::<u16>(), None);
    assert!(schema.names().contains(&"echo".to_string()));
}

#[test]
fn an_input_field_has_its_own_tags() {
    let input = InputObject::new("Input")
        .field(InputValue::new("a", TypeRef::named(TypeRef::INT)).tags(["field"]))
        .tags(["object"]);
    let value = InputValue::new("value", TypeRef::named("Input"));
    let schema = build(echo(value)).register(input).finish().unwrap();
    let options = graphql_turbo::SDLExportOptions::new().federation();
    let sdl = schema.sdl_with_options(options);
    assert!(sdl.contains(r#"a: Int @tag(name: "field")"#), "{sdl}");
    assert!(sdl.contains(r#"input Input @tag(name: "object")"#), "{sdl}");
}

/// Answers for the field without its resolver.
struct Nobody;

impl CustomDirective for Nobody {
    fn resolve_field<'a>(
        &'a self,
        _ctx: &'a Context<'_>,
        _resolve: ResolveFut<'a>,
    ) -> BoxFuture<'a, ServerResult<Option<Value>>> {
        Box::pin(async { Ok(Some(Value::List(Vec::new()))) })
    }
}

#[CustomDirectiveMacro(location = "Field")]
fn nobody() -> impl CustomDirective {
    Nobody
}

/// Notes the fields of the query that it is told of.
#[derive(Clone, Default)]
struct Told(Arc<Mutex<Vec<String>>>);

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
        Box::pin(async move {
            if info.path_node.parent.is_none() {
                let mut told = self.0.lock().unwrap();
                told.push(format!("{}: {}", info.name, info.return_type));
            }
            next.run(ctx, info).await
        })
    }
}

/// The entity resolver was called past the directives and the extensions.
#[tokio::test]
async fn directives_and_extensions_are_around_the_entities() {
    let calls = Arc::new(AtomicUsize::new(0));
    let told = Told::default();
    let user = Object::new("User")
        .field(Field::new("id", TypeRef::named_nn(TypeRef::ID), |_| {
            FieldFuture::from_value(Some(Value::from("1")))
        }))
        .key("id");
    let value = Field::new("value", TypeRef::named(TypeRef::INT), |_| {
        FieldFuture::from_value(None)
    });
    let counted = calls.clone();
    let schema = Schema::build("Query", None, None)
        .register(Object::new("Query").field(value))
        .register(user)
        .directive(nobody)
        .extension(told.clone())
        .entity_resolver(move |_| {
            counted.fetch_add(1, Ordering::SeqCst);
            let user = FieldValue::owned_any(()).with_type("User");
            FieldFuture::Value(Some(FieldValue::list([user])))
        })
        .finish()
        .unwrap();

    let of = |directive: &str| {
        format!(
            r#"{{ _entities(representations: [{{ __typename: "User", id: "1" }}]) {directive} {{
                ... on User {{ id }}
            }} }}"#
        )
    };
    let response = schema.execute(of("@nobody")).await;
    assert_eq!(
        response.into_result().unwrap().data,
        value!({ "_entities": [] })
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(*told.0.lock().unwrap(), ["_entities: [_Entity]!"]);

    let response = schema.execute(of("")).await;
    assert_eq!(
        response.into_result().unwrap().data,
        value!({ "_entities": [{ "id": "1" }] })
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

/// It is so for the other fields that every query has, as in a schema of types.
#[tokio::test]
async fn directives_and_extensions_are_around_the_fields_of_every_query() {
    let told = Told::default();
    let value = InputValue::new("value", TypeRef::named(TypeRef::INT));
    let schema = build(echo(value))
        .enable_federation()
        .directive(nobody)
        .extension(told.clone())
        .finish()
        .unwrap();
    let query = r#"{
        __typename
        _service { __typename }
        __type(name: "Query") { name }
        other: __type(name: "Query") @nobody { name }
    }"#;
    assert_eq!(
        schema.execute(query).await.into_result().unwrap().data,
        value!({
            "__typename": "Query",
            "_service": { "__typename": "_Service" },
            "__type": { "name": "Query" },
            "other": [],
        })
    );
    assert_eq!(
        *told.0.lock().unwrap(),
        ["_service: _Service!", "__type: __Type", "__type: __Type"]
    );
}

/// Answers for the rules without asking them.
struct Unchecked;

impl Extension for Unchecked {
    fn validation<'a>(
        &'a self,
        _: &'a ExtensionContext<'_>,
        _: NextValidation<'a>,
    ) -> BoxFuture<'a, Result<ValidationResult, Vec<ServerError>>> {
        Box::pin(async { Ok(ValidationResult::default()) })
    }
}

impl ExtensionFactory for Unchecked {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(Unchecked)
    }
}

/// The values of a document that the rules did not see are checked where they are read, as
/// those of a static schema always are.
#[tokio::test]
async fn an_extension_that_skips_the_rules_lets_no_wrong_value_in() {
    let color = || Enum::new("Color").item(EnumItem::new("RED"));
    for (ty, wrong, right) in [
        ("Color", "BLUE", "RED"),
        ("Boolean", "\"yes\"", "true"),
        ("Int", "\"1\"", "1"),
    ] {
        let schema = build(echo(InputValue::new("value", TypeRef::named(ty))))
            .register(color())
            .extension(Unchecked)
            .finish()
            .unwrap();
        let response = schema.execute(format!("{{ echo(value: {wrong}) }}")).await;
        let error = only_error(&response);
        assert_eq!(error.code, Some(ErrorCode::BadUserInput), "{ty}");
        assert_eq!(error.path(), [PathSegment::Field("echo".to_string())]);
        let response = schema.execute(format!("{{ echo(value: {right}) }}")).await;
        assert!(response.is_ok(), "{ty}: {:?}", response.errors);
    }
}

/// The complexity is that of what the resolver gets, and not of what the client wrote.
#[tokio::test]
async fn the_complexity_has_the_arguments_of_the_resolver() {
    type Seen = Arc<Mutex<Vec<Value>>>;
    let (of_complexity, of_resolver) = (Seen::default(), Seen::default());
    let note = |seen: &Seen, args: &ObjectAccessor<'_>| {
        let args = args
            .iter()
            .map(|(name, it)| (name.clone(), it.as_value().clone()));
        seen.lock().unwrap().push(Value::Object(args.collect()));
    };
    let (complexity, resolver) = (of_complexity.clone(), of_resolver.clone());
    let find = Field::new("find", TypeRef::named(TypeRef::INT), move |ctx| {
        note(&resolver, &ctx.args);
        FieldFuture::from_value(None)
    })
    .argument(InputValue::new("ids", TypeRef::named_nn_list(TypeRef::ID)))
    .argument(InputValue::new("by", TypeRef::named("By")))
    .complexity(move |args, _| {
        note(&complexity, args);
        1
    });
    let by = InputObject::new("By")
        .field(InputValue::new("first", TypeRef::named(TypeRef::INT)).default_value(10))
        .field(InputValue::new(
            "tags",
            TypeRef::named_list(TypeRef::STRING),
        ));
    let schema = build(find).register(by).finish().unwrap();

    let variables = value!({ "ids": 7, "by": { "tags": "a" } });
    let request = graphql_turbo::Request::new(
        "query($ids: [ID!], $by: By) { a: find(ids: 7, by: { tags: \"a\" }) b: find(ids: $ids, by: $by) }",
    )
    .variables(graphql_turbo::Variables::from_value(variables));
    let response = schema.execute(request).await;
    assert!(response.is_ok(), "{:?}", response.errors);

    let read = value!({ "ids": ["7"], "by": { "first": 10, "tags": ["a"] } });
    let expected = [read.clone(), read];
    assert_eq!(*of_resolver.lock().unwrap(), expected);
    assert_eq!(*of_complexity.lock().unwrap(), expected);
}

/// What a schema of Rust types says with `requires_scopes` and `composable`.
#[test]
fn a_supergraph_has_the_scopes_and_the_directives() {
    let node = Interface::new("Node")
        .field(
            InterfaceField::new("id", TypeRef::named_nn(TypeRef::ID)).requires_scopes(["node:id"]),
        )
        .requires_scopes(["node:read"]);
    let id = Field::new("id", TypeRef::named_nn(TypeRef::ID), |_| {
        FieldFuture::from_value(None)
    })
    .requires_scopes(["user:read user:id", "admin"])
    .directive(Directive::new("mine"));
    let user = Object::new("User")
        .field(id)
        .implement("Node")
        .requires_scopes(vec!["user:read".to_owned()]);
    let field = |name: &str, ty: &str| {
        Field::new(name, TypeRef::named(ty), |_| FieldFuture::from_value(None))
    };
    let query = Object::new("Query")
        .field(field("user", "User"))
        .field(field("color", "Color"))
        .field(field("money", "Money"));
    let mine = DirectiveDefinition::new("mine")
        .location(DirectiveLocation::FIELD_DEFINITION)
        .composable("https://example.com/mine/v1.0");
    let schema = Schema::build("Query", None, None)
        .register(node)
        .register(user)
        .register(Enum::new("Color").item("RED").requires_scopes(["color"]))
        .register(Scalar::new("Money").requires_scopes(["money"]))
        .register(query)
        .type_directive(mine)
        .enable_federation()
        .finish()
        .unwrap();
    let options = SDLExportOptions::new().federation().compose_directive();
    let sdl = schema.sdl_with_options(options);
    for expected in [
        "interface Node @requiresScopes(scopes: [[\"node:read\"]]) {\n\
         \tid: ID! @requiresScopes(scopes: [[\"node:id\"]])\n}",
        "type User implements Node @requiresScopes(scopes: [[\"user:read\"]]) {\n",
        "@requiresScopes(scopes: [[\"user:read\", \"user:id\"], [\"admin\"]])",
        "enum Color @requiresScopes(scopes: [[\"color\"]]) {",
        "scalar Money @requiresScopes(scopes: [[\"money\"]])",
        "extend schema @link(\n\turl: \"https://example.com/mine/v1.0\"\n\timport: [\"@mine\"]\n)\n\
         \t@composeDirective(name: \"@mine\")\n",
    ] {
        assert!(sdl.contains(expected), "{expected}\n{sdl}");
    }
    // The router checks them. The SDL for a client has neither.
    assert!(!schema.sdl().contains("requiresScopes"));
}
