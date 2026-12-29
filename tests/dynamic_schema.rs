// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

#[cfg(feature = "dynamic-schema")]
#[path = "support/own_sdl.rs"]
mod own_sdl;

#[cfg(feature = "dynamic-schema")]
mod tests {
    use graphql_turbo::{
        Context, Request, Value,
        dynamic::{
            Directive, DirectiveDefinition, DirectiveLocation, Enum, EnumItem, Field, FieldFuture,
            InputObject, InputValue, Interface, InterfaceField, Object, ResolverContext, Scalar,
            Schema, SchemaError, Subscription, SubscriptionField, SubscriptionFieldFuture, TypeRef,
            Union,
        },
        parser::parse_query,
        value,
    };

    fn mock_resolver_fn(_ctx: ResolverContext) -> FieldFuture {
        FieldFuture::Value(None)
    }

    pub fn schema() -> Result<Schema, SchemaError> {
        let test_enum = Enum::new("TestEnum")
            .item(EnumItem::new("A"))
            .item(EnumItem::new("B").directive(Directive::new("default")))
            .item(EnumItem::new("C"))
            .directive(Directive::new("some_of"));

        let interface = Interface::new("TestInterface")
            .field(
                InterfaceField::new("id", TypeRef::named_nn(TypeRef::STRING))
                    .directive(Directive::new("id")),
            )
            .field(InterfaceField::new(
                "name",
                TypeRef::named_nn(TypeRef::STRING),
            ))
            .directive(
                Directive::new("test")
                    .argument("a", Value::from(5))
                    .argument("b", Value::from(true))
                    .argument("c", Value::from("str")),
            );

        let output_type = Object::new("OutputType")
            .implement(interface.type_name())
            .field(
                Field::new("id", TypeRef::named_nn(TypeRef::STRING), mock_resolver_fn)
                    .directive(Directive::new("test")),
            )
            .field(Field::new(
                "name",
                TypeRef::named_nn(TypeRef::STRING),
                mock_resolver_fn,
            ))
            .field(Field::new(
                "body",
                TypeRef::named(TypeRef::STRING),
                mock_resolver_fn,
            ))
            .directive(Directive::new("type"));

        let output_type_2 = Object::new("OutputType2").field(Field::new(
            "a",
            TypeRef::named_nn_list_nn(TypeRef::INT),
            mock_resolver_fn,
        ));

        let union_type = Union::new("TestUnion")
            .possible_type(output_type.type_name())
            .possible_type(output_type_2.type_name())
            .directive(Directive::new("wrap"));

        let input_type = InputObject::new("InputType")
            .field(
                InputValue::new("a", TypeRef::named_nn(TypeRef::STRING))
                    .directive(Directive::new("input_a").argument("test", Value::from(5))),
            )
            .directive(Directive::new("a"))
            .directive(Directive::new("b"));

        let scalar = Scalar::new("TestScalar").directive(Directive::new("json"));

        let query = Object::new("Query")
            .field(
                Field::new(
                    "interface",
                    TypeRef::named_nn(interface.type_name()),
                    mock_resolver_fn,
                )
                .argument(
                    InputValue::new("x", TypeRef::named(test_enum.type_name()))
                        .directive(Directive::new("validate")),
                ),
            )
            .field(
                Field::new(
                    "output_type",
                    TypeRef::named(output_type.type_name()),
                    mock_resolver_fn,
                )
                .argument(InputValue::new(
                    "input",
                    TypeRef::named_nn(input_type.type_name()),
                )),
            )
            .field(
                Field::new(
                    "enum",
                    TypeRef::named(test_enum.type_name()),
                    mock_resolver_fn,
                )
                .argument(InputValue::new(
                    "input",
                    TypeRef::named_list_nn(test_enum.type_name()),
                ))
                .directive(Directive::new("pin")),
            )
            .field(Field::new(
                "union",
                TypeRef::named_nn(union_type.type_name()),
                mock_resolver_fn,
            ))
            .field(Field::new(
                "scalar",
                TypeRef::named(scalar.type_name()),
                mock_resolver_fn,
            ));

        let defined = |name: &str, locations: &[DirectiveLocation]| {
            let definition = DirectiveDefinition::new(name);
            locations
                .iter()
                .fold(definition, |all, location| all.location(*location))
        };
        let argument = |name: &str, ty: &str| InputValue::new(name, TypeRef::named(ty));
        use DirectiveLocation as At;
        let test = defined("test", &[At::INTERFACE, At::FIELD_DEFINITION])
            .argument(argument("a", TypeRef::INT))
            .argument(argument("b", TypeRef::BOOLEAN))
            .argument(argument("c", TypeRef::STRING));
        let input_a = defined("input_a", &[At::INPUT_FIELD_DEFINITION])
            .argument(argument("test", TypeRef::INT));

        Schema::build(query.type_name(), None, None)
            .type_directive(test)
            .type_directive(input_a)
            .type_directive(defined("default", &[At::ENUM_VALUE]))
            .type_directive(defined("some_of", &[At::ENUM]))
            .type_directive(defined("id", &[At::FIELD_DEFINITION]))
            .type_directive(defined("type", &[At::OBJECT]))
            .type_directive(defined("wrap", &[At::UNION]))
            .type_directive(defined("a", &[At::INPUT_OBJECT]))
            .type_directive(defined("b", &[At::INPUT_OBJECT]))
            .type_directive(defined("json", &[At::SCALAR]))
            .type_directive(defined("validate", &[At::ARGUMENT_DEFINITION]))
            .type_directive(defined("pin", &[At::FIELD_DEFINITION]))
            .register(test_enum)
            .register(interface)
            .register(input_type)
            .register(output_type)
            .register(output_type_2)
            .register(union_type)
            .register(scalar)
            .register(query)
            .finish()
    }

    #[test]
    fn test_schema_sdl() {
        let schema = schema().unwrap();
        let sdl = crate::own_sdl::own_sdl(schema.sdl());

        let expected = include_str!("schemas/test_dynamic_schema.graphql");

        assert_eq!(sdl, expected);
    }

    /// The fields of an object are numbered.
    #[test]
    fn an_object_has_so_many_fields_only() {
        let build = |fields: usize| {
            let ty = TypeRef::named(TypeRef::INT);
            let fields = (0..fields).map(|at| Field::new(format!("f{at}"), ty.clone(), none));
            let query = fields.fold(Object::new("Query"), Object::field);
            Schema::build("Query", None, None).register(query).finish()
        };
        assert!(build(65_535).is_ok());
        let error = build(65_536).err();
        assert_eq!(
            error,
            Some(SchemaError::TooManyFields { at: "Query".into() })
        );
    }

    /// So are those of an interface and of a subscription.
    #[test]
    fn an_interface_and_a_subscription_have_so_many_fields_only() {
        let int = || TypeRef::named(TypeRef::INT);
        let query = || Object::new("Query").field(Field::new("value", int(), none));
        let interface = (0..65_536).fold(Interface::new("Wide"), |wide, at| {
            wide.field(InterfaceField::new(format!("f{at}"), int()))
        });
        let error = Schema::build("Query", None, None)
            .register(query())
            .register(interface)
            .finish()
            .err();
        assert_eq!(
            error,
            Some(SchemaError::TooManyFields { at: "Wide".into() })
        );
        let subscription = (0..65_536).fold(Subscription::new("Subscription"), |wide, at| {
            wide.field(SubscriptionField::new(format!("f{at}"), int(), |_| {
                SubscriptionFieldFuture::new(async {
                    Ok(futures_util::stream::empty::<graphql_turbo::Result<Value>>())
                })
            }))
        });
        let error = Schema::build("Query", None, Some("Subscription"))
            .register(query())
            .register(subscription)
            .finish()
            .err();
        assert_eq!(
            error,
            Some(SchemaError::TooManyFields {
                at: "Subscription".into()
            })
        );
    }

    fn refuse(_: &Context<'_>) -> graphql_turbo::Result<()> {
        Err("no".into())
    }

    fn none(_: ResolverContext) -> FieldFuture {
        FieldFuture::Value(None)
    }

    /// The document is there for longer than a schema, and has a plan of its fields.
    #[tokio::test]
    async fn a_document_runs_on_one_schema_after_another() {
        let parsed = parse_query("{ a b }").unwrap();
        for at in 0..20 {
            let field = |name: &'static str| {
                let field = Field::new(name, TypeRef::named(TypeRef::STRING), move |_| {
                    FieldFuture::from_value(Some(Value::from(name)))
                });
                if name == "b" && at % 4 < 2 {
                    field.guard(refuse)
                } else {
                    field
                }
            };
            let names = if at % 2 == 0 { ["a", "b"] } else { ["b", "a"] };
            let query = names.map(field).into_iter();
            let query = query.fold(Object::new("Query"), Object::field);
            let schema = Schema::build("Query", None, None).register(query);
            let mut request = Request::new("");
            request.set_parsed_query(parsed.clone());
            let response = schema.finish().unwrap().execute(request).await;
            let (b, errors) = if at % 4 < 2 {
                (Value::Null, 1)
            } else {
                (Value::from("b"), 0)
            };
            assert_eq!(response.data, value!({ "a": "a", "b": b }), "{at}");
            assert_eq!(response.errors.len(), errors, "{at}");
        }
    }

    /// Nothing leads to it, but it was asked for.
    #[test]
    fn a_registered_type_stays() {
        let query =
            Object::new("Query").field(Field::new("a", TypeRef::named(TypeRef::INT), |_| {
                FieldFuture::Value(None)
            }));
        let schema = Schema::build("Query", None, None)
            .register(query)
            .register(Enum::new("Alone").item("ONE"))
            .finish()
            .unwrap();
        let sdl = schema.sdl();
        assert!(sdl.contains("enum Alone {\n\tONE\n}"), "{sdl}");
    }
}
