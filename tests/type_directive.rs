// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

#![cfg(feature = "resolvers")]

#[path = "support/own_sdl.rs"]
mod own_sdl;

use futures_util::{Stream, stream};
use graphql_turbo::{EmptyMutation, EmptySubscription, SDLExportOptions, Schema, Subscription};
use graphql_turbo_derive::{
    ComplexObject, Enum, InputObject, Interface, Object, OneofObject, SimpleObject, TypeDirective,
};

#[test]
pub fn test_type_directive_1() {
    mod test_mod {
        #[super::TypeDirective(
            location = "FieldDefinition",
            location = "Object",
            composable = "https://custom.spec.dev/extension/v1.0"
        )]
        pub fn testDirective(scope: String, input: u32, opt: Option<u64>) {}
    }

    use test_mod::*;

    #[TypeDirective(
        location = "FieldDefinition",
        composable = "https://custom.spec.dev/extension/v1.0"
    )]
    pub fn noArgsDirective() {}

    struct Query;

    #[derive(SimpleObject)]
    #[graphql(
        directive = testDirective::apply("simple object type".to_string(), 1, Some(3))
    )]
    struct SimpleValue {
        #[graphql(
            directive = testDirective::apply("field and param with \" symbol".to_string(), 2, Some(3))
        )]
        some_data: String,
    }

    #[Object(
        directive = testDirective::apply("object type".to_string(), 3, None),
    )]
    impl Query {
        #[graphql(
            directive = test_mod::testDirective::apply("object field".to_string(), 4, None),
            directive = noArgsDirective::apply()
        )]
        async fn value(&self) -> &'static str {
            "abc"
        }

        async fn another_value(&self) -> SimpleValue {
            SimpleValue {
                some_data: "data".to_string(),
            }
        }
    }

    struct Subscription;

    #[Subscription(
        directive = testDirective::apply("object type".to_string(), 3, None),
    )]
    impl Subscription {
        #[graphql(
        directive = testDirective::apply("object field".to_string(), 4, None),
        directive = noArgsDirective::apply())
        ]
        async fn value(&self) -> impl Stream<Item = &'static str> {
            stream::iter(vec!["abc"])
        }

        async fn another_value(&self) -> impl Stream<Item = SimpleValue> {
            stream::iter(vec![SimpleValue {
                some_data: "data".to_string(),
            }])
        }
    }

    let schema = Schema::build(Query, EmptyMutation, Subscription)
        .enable_subscription_in_federation()
        .finish()
        .unwrap();

    let sdl = schema.sdl_with_options(SDLExportOptions::new().federation().compose_directive());

    let expected = include_str!("schemas/test_fed2_compose.schema.graphql");
    assert_eq!(expected, &sdl)
}

#[test]
fn test_type_directive_2() {
    #[TypeDirective(location = "FieldDefinition")]
    fn type_directive_field_definition(description: String) {}

    #[TypeDirective(location = "ArgumentDefinition")]
    fn type_directive_argument_definition(description: String) {}

    #[TypeDirective(location = "InputFieldDefinition")]
    fn type_directive_input_field_definition(description: String) {}

    #[TypeDirective(location = "Object")]
    fn type_directive_object(description: String) {}

    #[TypeDirective(location = "InputObject")]
    fn type_directive_input_object(description: String) {}

    #[TypeDirective(location = "Enum")]
    fn type_directive_enum(description: String) {}

    #[TypeDirective(location = "EnumValue")]
    fn type_directive_enum_value(description: String) {}

    #[TypeDirective(location = "Interface")]
    fn type_directive_interface(description: String) {}

    #[derive(InputObject)]
    #[graphql(directive = type_directive_input_object::apply("This is INPUT_OBJECT in InputObject".to_string()))]
    struct TestInput {
        #[graphql(directive = type_directive_input_field_definition::apply("This is INPUT_FIELD_DEFINITION".to_string()))]
        field: String,
    }

    #[derive(OneofObject)]
    #[graphql(directive = type_directive_input_object::apply("This is INPUT_OBJECT in OneofObject".to_string()))]
    enum TestOneOfObject {
        #[graphql(directive = type_directive_input_field_definition::apply("This is INPUT_FIELD_DEFINITION in OneofObject".to_string()))]
        Foo(String),
        #[graphql(directive = type_directive_input_field_definition::apply("This is INPUT_FIELD_DEFINITION in OneofObject".to_string()))]
        Bar(i32),
    }

    #[derive(SimpleObject)]
    #[graphql(directive = type_directive_object::apply("This is OBJECT in SimpleObject".to_string()))]
    struct TestSimpleObject {
        #[graphql(directive = type_directive_field_definition::apply("This is FIELD_DEFINITION in SimpleObject".to_string()))]
        field: String,
    }

    #[derive(SimpleObject)]
    #[graphql(complex, directive = type_directive_object::apply("This is OBJECT in (Complex / Simple)Object".to_string()))]
    struct TestComplexObject {
        #[graphql(directive = type_directive_field_definition::apply("This is FIELD_DEFINITION in (Complex / Simple)Object".to_string()))]
        field: String,
    }

    #[ComplexObject]
    impl TestComplexObject {
        #[graphql(directive = type_directive_field_definition::apply("This is FIELD_DEFINITION in ComplexObject".to_string()))]
        async fn test(
            &self,
            #[graphql(directive = type_directive_argument_definition::apply("This is ARGUMENT_DEFINITION in ComplexObject.arg1".to_string()))]
            _arg1: String,
            #[graphql(directive = type_directive_argument_definition::apply("This is ARGUMENT_DEFINITION in ComplexObject.arg2".to_string()))]
            _arg2: String,
        ) -> &'static str {
            "test"
        }
    }

    #[derive(Enum, Copy, Clone, PartialEq, Eq)]
    #[graphql(directive = type_directive_enum::apply("This is ENUM in Enum".to_string()))]
    enum TestEnum {
        #[graphql(directive = type_directive_enum_value::apply("This is ENUM_VALUE in Enum".to_string()))]
        Foo,
        #[graphql(directive = type_directive_enum_value::apply("This is ENUM_VALUE in Enum".to_string()))]
        Bar,
    }

    struct TestObjectForInterface;

    #[Object]
    impl TestObjectForInterface {
        async fn field(
            &self,
            #[graphql(directive = type_directive_argument_definition::apply("This is ARGUMENT_DEFINITION in Interface.arg1".to_string()))]
            _arg1: String,
            #[graphql(directive = type_directive_argument_definition::apply("This is ARGUMENT_DEFINITION in Interface.arg2".to_string()))]
            _arg2: String,
        ) -> &'static str {
            "hello"
        }
    }
    #[derive(Interface)]
    #[graphql(
        field(
            name = "field",
            ty = "String",
            directive = type_directive_field_definition::apply("This is INTERFACE in Interface".to_string()),
            arg(
                name = "_arg1",
                ty = "String",
                directive = type_directive_argument_definition::apply("This is ARGUMENT_DEFINITION in Interface.arg1".to_string())
            ),
            arg(
                name = "_arg2",
                ty = "String",
                directive = type_directive_argument_definition::apply("This is ARGUMENT_DEFINITION in Interface.arg2".to_string())
            )
        ),
        directive = type_directive_interface::apply("This is INTERFACE in Interface".to_string())
    )]
    enum TestInterface {
        TestSimpleObjectForInterface(TestObjectForInterface),
    }

    struct Query;

    #[Object]
    impl Query {
        pub async fn test_argument(
            &self,
            #[graphql(directive = type_directive_argument_definition::apply("This is ARGUMENT_DEFINITION in Object.arg1".to_string()))]
            _arg1: String,
            #[graphql(directive = type_directive_argument_definition::apply("This is ARGUMENT_DEFINITION in Object.arg2".to_string()))]
            _arg2: String,
        ) -> &'static str {
            "hello"
        }

        pub async fn test_input_object(&self, _arg: TestInput) -> &'static str {
            "hello"
        }

        pub async fn test_complex_object(&self) -> TestComplexObject {
            TestComplexObject {
                field: "hello".to_string(),
            }
        }

        pub async fn test_simple_object(&self) -> TestSimpleObject {
            TestSimpleObject {
                field: "hello".to_string(),
            }
        }

        pub async fn test_one_of_object(&self, _arg: TestOneOfObject) -> &'static str {
            "hello"
        }

        pub async fn test_enum(&self, _arg: TestEnum) -> &'static str {
            "hello"
        }

        pub async fn test_interface(&self) -> TestObjectForInterface {
            TestObjectForInterface
        }
    }

    let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
        .register_output_type::<TestInterface>()
        .finish()
        .unwrap();
    let sdl = own_sdl::own_sdl(schema.sdl());
    let expected = include_str!("schemas/test_fed2_compose_2.schema.graphql");
    assert_eq!(expected, sdl);
}

#[test]
fn test_type_directive_on_scalar() {
    use graphql_turbo::{InputValueResult, Scalar, ScalarType, Value};

    #[TypeDirective(location = "Scalar")]
    fn type_directive_scalar(description: String) {}

    struct MyScalar(String);

    #[Scalar(
        directive = type_directive_scalar::apply("This is SCALAR in Scalar".to_string())
    )]
    impl ScalarType for MyScalar {
        fn parse(value: Value) -> InputValueResult<Self> {
            match value {
                Value::String(s) => Ok(MyScalar(s)),
                _ => Err(graphql_turbo::InputValueError::expected_type(value)),
            }
        }

        fn to_value(&self) -> Value {
            Value::String(self.0.clone())
        }
    }

    struct Query;

    #[Object]
    impl Query {
        async fn value(&self) -> MyScalar {
            MyScalar("hello".to_string())
        }
    }

    let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
        .finish()
        .unwrap();
    let sdl = schema.sdl();
    assert!(
        sdl.contains(
            r#"scalar MyScalar @type_directive_scalar(description: "This is SCALAR in Scalar")"#
        ),
        "expected scalar directive in SDL, got:\n{sdl}"
    );
    assert!(
        sdl.contains("directive @type_directive_scalar(description: String!) on SCALAR"),
        "expected directive declaration in SDL, got:\n{sdl}"
    );
}

/// Some module docs
#[deny(missing_docs)]
pub mod test_type_directive_docs {
    use graphql_turbo_derive::TypeDirective;

    /// Some directive docs
    #[TypeDirective(
        location = "FieldDefinition",
        composable = "https://custom.spec.dev/extension/v1.0"
    )]
    pub fn testDirectiveDocLints() {}
}

#[test]
fn directives_of_the_arguments_of_a_directive() {
    #[TypeDirective(location = "ArgumentDefinition")]
    fn note(text: String) {}

    #[TypeDirective(location = "Object")]
    fn owned_by(#[graphql(directive = note::apply("A team.".to_string()))] team: String) {}

    struct Query;

    #[Object(directive = owned_by::apply("core".to_string()))]
    impl Query {
        async fn value(&self) -> i32 {
            1
        }
    }

    let sdl = Schema::new(Query, EmptyMutation, EmptySubscription)
        .unwrap()
        .sdl();
    for line in [
        r#"directive @note(text: String!) on ARGUMENT_DEFINITION"#,
        r#"directive @owned_by(team: String! @note(text: "A team.")) on OBJECT"#,
    ] {
        assert!(sdl.lines().any(|is| is == line), "{line} is not in:\n{sdl}");
    }
}

/// The directives that introspection lists, with what it says of each.
const DIRECTIVES: &str = "{
    __schema {
        directives { name }
        all: directives(includeDeprecated: true) { name isDeprecated deprecationReason }
    }
}";

/// Checks what introspection and the SDL say of `@old`, `@older` and `@current`.
fn check_deprecated(data: graphql_turbo::Value, sdl: &str) {
    let data = serde_json::to_value(&data).unwrap();
    let own = |list: &serde_json::Value| -> Vec<serde_json::Value> {
        let own = ["old", "older", "current"];
        let directives = list.as_array().unwrap().iter();
        let is_own = |it: &&serde_json::Value| own.contains(&it["name"].as_str().unwrap());
        directives.filter(is_own).cloned().collect()
    };
    let schema = &data["__schema"];
    assert_eq!(
        own(&schema["directives"]),
        [serde_json::json!({ "name": "current" })]
    );
    assert_eq!(
        serde_json::Value::from(own(&schema["all"])),
        serde_json::json!([
            { "name": "current", "isDeprecated": false, "deprecationReason": null },
            { "name": "old", "isDeprecated": true, "deprecationReason": "use \"current\"" },
            {
                "name": "older",
                "isDeprecated": true,
                "deprecationReason": "No longer supported"
            },
        ])
    );
    for line in [
        "directive @current on FIELD_DEFINITION\n",
        "directive @old(note: String!) @deprecated(reason: \"use \\\"current\\\"\") \
         repeatable on FIELD_DEFINITION\n",
        "directive @older @deprecated on FIELD_DEFINITION\n",
    ] {
        assert!(sdl.contains(line), "{line}{sdl}");
    }
}

#[TypeDirective(
    location = "FieldDefinition",
    repeatable,
    deprecation = "use \"current\""
)]
fn old(note: String) {}

#[TypeDirective(location = "FieldDefinition", deprecation)]
fn older() {}

#[TypeDirective(location = "FieldDefinition", deprecation = false)]
fn current() {}

#[tokio::test]
async fn a_directive_can_be_deprecated() {
    struct Query;

    #[Object]
    impl Query {
        #[graphql(
            directive = old::apply("a".to_owned()),
            directive = old::apply("b".to_owned()),
            directive = older::apply(),
            directive = current::apply()
        )]
        async fn value(&self) -> i32 {
            1
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let response = schema.execute(DIRECTIVES).await.into_result().unwrap();
    check_deprecated(response.data, &schema.sdl());
    // The grammar of the tools that read this one does not have it.
    let sdl = schema.sdl_with_options(SDLExportOptions::new().federation());
    assert!(
        sdl.contains("directive @older on FIELD_DEFINITION\n"),
        "{sdl}"
    );
}

#[cfg(feature = "dynamic-schema")]
#[tokio::test]
async fn a_dynamic_schema_has_the_directives_that_are_registered() {
    use graphql_turbo::dynamic::*;

    let schema = || {
        let field = Field::new("value", TypeRef::named(TypeRef::INT), |_| {
            FieldFuture::from_value(None)
        });
        let field = field.directive(Directive::new("current"));
        Schema::build("Query", None, None)
            .register(Object::new("Query").field(field))
            .type_directive(old)
            .type_directive(older)
            .type_directive(current)
    };
    let error = schema().type_directive(old).finish().map(drop);
    assert_eq!(error, Err(SchemaError::Duplicate { at: "@old".into() }));

    let schema = schema().finish().unwrap();
    let response = schema.execute(DIRECTIVES).await.into_result().unwrap();
    check_deprecated(response.data, &schema.sdl());
}
