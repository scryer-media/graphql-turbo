// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Directives of operations in a dynamic schema whose definitions are made at run time.

#![cfg(feature = "dynamic-schema")]

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use futures_util::{StreamExt, stream};
use graphql_turbo::{
    BoxFuture, Context, CustomDirective, ErrorCode, PathSegment, Request, ResolveFut, Response,
    ServerResult, ValidationMode, Value, Variables, dynamic::*, validators::maximum, value,
};

/// Puts something after a text, as often as it says.
struct Concat {
    value: String,
    times: usize,
}

impl CustomDirective for Concat {
    fn resolve_field<'a>(
        &'a self,
        _ctx: &'a Context<'_>,
        resolve: ResolveFut<'a>,
    ) -> BoxFuture<'a, ServerResult<Option<Value>>> {
        Box::pin(async move {
            Ok(match resolve.await? {
                Some(Value::String(text)) => {
                    Some(Value::from(text + &self.value.repeat(self.times)))
                }
                value => value,
            })
        })
    }
}

/// Does not have the field resolved.
struct Instead(Value);

impl CustomDirective for Instead {
    fn resolve_field<'a>(
        &'a self,
        _ctx: &'a Context<'_>,
        _resolve: ResolveFut<'a>,
    ) -> BoxFuture<'a, ServerResult<Option<Value>>> {
        Box::pin(async move { Ok(Some(self.0.clone())) })
    }
}

fn concat() -> DirectiveDefinition {
    DirectiveDefinition::new("concat")
        .description("Puts it after the text")
        .argument(InputValue::new("value", TypeRef::named_nn(TypeRef::STRING)))
        .argument(
            InputValue::new("times", TypeRef::named_nn(TypeRef::INT))
                .default_value(1)
                .validator(|times: &i32| maximum(times, 3)),
        )
        .location(DirectiveLocation::FIELD)
        .repeatable()
}

fn make_concat(arguments: ObjectAccessor<'_>) -> graphql_turbo::Result<Concat> {
    let value = arguments.try_get("value")?.string()?.to_owned();
    if value == "no" {
        return Err("Not this one".into());
    }
    let times = arguments.try_get("times")?.u64()?;
    Ok(Concat {
        value,
        times: usize::try_from(times).unwrap_or(0),
    })
}

fn builder() -> SchemaBuilder {
    let text = |name: &str| {
        Field::new(name, TypeRef::named(TypeRef::STRING), |_| {
            FieldFuture::new(async { Ok(Some(Value::from("a"))) })
        })
    };
    let letters = SubscriptionField::new("letters", TypeRef::named(TypeRef::STRING), |_| {
        SubscriptionFieldFuture::new(async {
            Ok(stream::iter(["a", "b"]).map(|it| Ok(Value::from(it))))
        })
    });
    Schema::build("Query", None, Some("Subscription"))
        .register(
            Object::new("Query")
                .field(text("text"))
                .field(text("other")),
        )
        .register(Subscription::new("Subscription").field(letters))
}

fn schema() -> Schema {
    builder()
        .executable_directive(concat(), make_concat)
        .finish()
        .unwrap()
}

fn refused(builder: SchemaBuilder) -> SchemaError {
    builder.finish().map(|_| ()).unwrap_err()
}

fn only_message(response: &Response) -> &str {
    assert_eq!(response.errors.len(), 1, "{:?}", response.errors);
    &response.errors[0].message
}

#[tokio::test]
async fn it_runs_around_the_resolver() {
    let schema = schema();
    for (document, text) in [
        (r#"{ text @concat(value: "x") }"#, "ax"),
        (r#"{ text @concat(value: "x", times: 3) }"#, "axxx"),
        (r#"{ text @concat(value: "x") @concat(value: "y") }"#, "axy"),
        (
            r#"{ ... F } fragment F on Query { text @concat(value: "x") }"#,
            "ax",
        ),
    ] {
        let response = schema.execute(document).await;
        assert_eq!(response.errors, [], "{document}");
        assert_eq!(response.data, value!({ "text": text }), "{document}");
    }
}

#[tokio::test]
async fn with_variables() {
    let schema = schema();
    let document = r#"query($value: String!, $times: Int! = 2) {
        text @concat(value: $value, times: $times)
    }"#;
    for (variables, text) in [
        (value!({ "value": "x" }), "axx"),
        (value!({ "value": "x", "times": 1 }), "ax"),
    ] {
        let request = Request::new(document).variables(Variables::from_value(variables));
        let response = schema.execute(request).await;
        assert_eq!(response.errors, []);
        assert_eq!(response.data, value!({ "text": text }));
    }
}

#[tokio::test]
async fn it_is_checked() {
    let schema = schema();
    for (document, message) in [
        ("{ text @other }", "Unknown directive \"other\""),
        (
            r#"query @concat(value: "x") { text }"#,
            "Directive \"concat\" may not be used on \"QUERY\"",
        ),
        (
            "{ text @concat }",
            "Directive \"@concat\" argument \"value\" of type \"String!\" is required but not provided",
        ),
    ] {
        let response = schema.execute(document).await;
        assert_eq!(only_message(&response), message, "{document}");
        assert_eq!(response.data, Value::Null);
    }
    for (document, code) in [
        (
            r#"{ text @concat(value: "x", more: 1) }"#,
            ErrorCode::ValidationFailed,
        ),
        ("{ text @concat(value: 1) }", ErrorCode::BadUserInput),
        (
            r#"{ text @concat(value: "x", times: "y") }"#,
            ErrorCode::BadUserInput,
        ),
    ] {
        let response = schema.execute(document).await;
        assert_eq!(response.errors.len(), 1, "{document}");
        assert_eq!(response.errors[0].code, Some(code), "{document}");
        assert_eq!(response.data, Value::Null);
    }
}

#[tokio::test]
async fn what_is_refused_is_an_error_of_the_field() {
    let schema = schema();
    for (document, message) in [
        (
            r#"{ text @concat(value: "x", times: 4) other }"#,
            "less than or equal to 3",
        ),
        (r#"{ text @concat(value: "no") other }"#, "Not this one"),
    ] {
        let response = schema.execute(document).await;
        assert!(only_message(&response).contains(message), "{response:?}");
        assert_eq!(
            response.errors[0].path(),
            [PathSegment::Field("text".to_owned())]
        );
        assert_eq!(response.data, value!({ "text": null, "other": "a" }));
    }
}

/// The types of an input object and an enum are those of the schema, and so are the defaults
/// of the fields, whether the request was checked before or not.
#[tokio::test]
async fn arguments_of_types_of_the_schema() {
    let schema = |mode| {
        builder()
            .register(Enum::new("Shape").item("ROUND").item("FLAT"))
            .register(
                InputObject::new("Style")
                    .field(InputValue::new("shape", TypeRef::named_nn("Shape")))
                    .field(
                        InputValue::new("size", TypeRef::named_nn(TypeRef::INT)).default_value(7),
                    ),
            )
            .executable_directive(
                DirectiveDefinition::new("styled")
                    .argument(InputValue::new("as", TypeRef::named_nn_list_nn("Style")))
                    .location(DirectiveLocation::FIELD),
                |arguments| {
                    let styles = arguments.try_get("as")?.list()?;
                    let mut text = String::new();
                    for style in styles.iter() {
                        let style = style.object()?;
                        text += style.try_get("shape")?.enum_name()?;
                        text += &style.try_get("size")?.i64()?.to_string();
                    }
                    Ok(Instead(Value::from(text)))
                },
            )
            .validation_mode(mode)
            .finish()
            .unwrap()
    };
    for mode in [ValidationMode::Strict, ValidationMode::Fast] {
        let schema = schema(mode);
        let response = schema
            .execute("{ text @styled(as: [{ shape: ROUND }, { shape: FLAT, size: 1 }]) }")
            .await;
        assert_eq!(response.errors, []);
        assert_eq!(response.data, value!({ "text": "ROUND7FLAT1" }));

        let response = schema
            .execute("{ text @styled(as: [{ shape: OVAL }]) }")
            .await;
        assert_eq!(response.errors.len(), 1);
        assert!(!matches!(&response.data, Value::Object(all) if all["text"] != Value::Null));
    }
}

#[tokio::test]
async fn the_resolver_need_not_be_called() {
    let calls = Arc::new(AtomicUsize::new(0));
    let counted = calls.clone();
    let field = Field::new("text", TypeRef::named(TypeRef::STRING), move |_| {
        counted.fetch_add(1, Ordering::SeqCst);
        FieldFuture::from_value(Some(Value::from("a")))
    });
    let schema = Schema::build("Query", None, None)
        .register(Object::new("Query").field(field))
        .executable_directive(
            DirectiveDefinition::new("instead").location(DirectiveLocation::FIELD),
            |_| Ok(Instead(Value::from("b"))),
        )
        .finish()
        .unwrap();
    let response = schema.execute("{ text @instead }").await;
    assert_eq!(response.errors, []);
    assert_eq!(response.data, value!({ "text": "b" }));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn on_the_events_of_a_subscription() {
    let schema = schema();
    let responses: Vec<_> = schema
        .execute_stream(r#"subscription { letters @concat(value: "x") }"#)
        .collect()
        .await;
    let data: Vec<_> = responses.into_iter().map(|it| it.data).collect();
    assert_eq!(
        data,
        [value!({ "letters": "ax" }), value!({ "letters": "bx" })]
    );
}

#[tokio::test]
async fn it_is_in_the_schema() {
    let schema = schema();
    let sdl = schema.sdl();
    assert!(
        sdl.contains("directive @concat(value: String!, times: Int! = 1) repeatable on FIELD"),
        "{sdl}"
    );
    let response = schema
        .execute(
            "{ __schema { directives {
                name description isRepeatable locations args { name defaultValue }
            } } }",
        )
        .await;
    assert_eq!(response.errors, []);
    let response: serde_json::Value = serde_json::from_slice(&response.into_json_text()).unwrap();
    let directives = response["data"]["__schema"]["directives"]
        .as_array()
        .unwrap();
    let concat = directives.iter().find(|it| it["name"] == "concat");
    assert_eq!(
        concat,
        Some(&serde_json::json!({
            "name": "concat",
            "description": "Puts it after the text",
            "isRepeatable": true,
            "locations": ["FIELD"],
            "args": [
                { "name": "value", "defaultValue": null },
                { "name": "times", "defaultValue": "1" },
            ],
        }))
    );
}

/// On anything but a field it is allowed, and nothing runs.
#[tokio::test]
async fn other_locations() {
    let definition = DirectiveDefinition::new("note")
        .argument(InputValue::new("text", TypeRef::named(TypeRef::STRING)))
        .location(DirectiveLocation::QUERY)
        .location(DirectiveLocation::FIELD)
        .location(DirectiveLocation::OBJECT);
    let schema = builder()
        .register(
            Object::new("Noted")
                .field(Field::new("a", TypeRef::named(TypeRef::INT), |_| {
                    FieldFuture::from_value(None)
                }))
                .directive(Directive::new("note").argument("text", value!("b"))),
        )
        .executable_directive(definition, |_| Ok(Instead(Value::from("noted"))))
        .finish()
        .unwrap();
    assert!(schema.sdl().contains(r#"type Noted @note(text: "b")"#));
    let response = schema.execute("query @note { text other @note }").await;
    assert_eq!(response.errors, []);
    assert_eq!(response.data, value!({ "text": "a", "other": "noted" }));
    let response = schema.execute("query @note(text: 1) { text }").await;
    assert_eq!(response.errors[0].code, Some(ErrorCode::BadUserInput));
}

#[test]
fn what_the_schema_refuses() {
    let at_field = |name: &str| DirectiveDefinition::new(name).location(DirectiveLocation::FIELD);
    let of = |definition| {
        refused(builder().executable_directive(definition, |_| Ok(Instead(Value::Null))))
    };
    assert_eq!(
        of(at_field("skip")),
        SchemaError::Duplicate {
            at: "@skip".to_owned()
        }
    );
    assert_eq!(
        of(DirectiveDefinition::new("nowhere")),
        SchemaError::NoLocations {
            at: "@nowhere".to_owned()
        }
    );
    let elsewhere = DirectiveDefinition::new("elsewhere")
        .location(DirectiveLocation::QUERY)
        .location(DirectiveLocation::FIELD_DEFINITION);
    let error = of(elsewhere);
    assert_eq!(
        error,
        SchemaError::NotOnFields {
            at: "@elsewhere".to_owned()
        }
    );
    assert_eq!(
        error.to_string(),
        r#""@elsewhere" is a directive for operations and does not have the location FIELD"#
    );
    let argument = |ty: &str| InputValue::new("a", TypeRef::named(ty));
    assert_eq!(
        of(at_field("twice")
            .argument(argument("Int"))
            .argument(argument("Int"))),
        SchemaError::Duplicate {
            at: "@twice(a:)".to_owned()
        }
    );
    assert!(matches!(
        of(at_field("unknown").argument(argument("Nothing"))),
        SchemaError::UnknownType { at, name } if at == "@unknown(a:)" && name == "Nothing"
    ));
    assert!(matches!(
        of(at_field("not a name")),
        SchemaError::InvalidName { .. }
    ));

    let of_types = DirectiveDefinition::new("both").location(DirectiveLocation::OBJECT);
    let error = refused(
        builder()
            .type_directive(of_types)
            .executable_directive(at_field("both"), |_| Ok(Instead(Value::Null))),
    );
    assert_eq!(
        error,
        SchemaError::Duplicate {
            at: "@both".to_owned()
        }
    );
}
