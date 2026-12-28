// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The rules of section 3 of the specification, for what a schema is.

#![cfg(feature = "dynamic-schema")]

use graphql_turbo::{
    EmptyMutation, EmptySubscription, InputObject as StaticInputObject, Interface as Shape, Name,
    Object as StaticObject, SchemaError, Value,
    dynamic::{
        Directive, DirectiveDefinition, DirectiveLocation, Enum, EnumItem, Field, FieldFuture,
        InputObject, InputValue, Interface, InterfaceField, Object, Scalar, Schema, SchemaBuilder,
        Subscription, SubscriptionField, SubscriptionFieldFuture, Type, TypeRef, Union,
    },
    parser::types::OperationType,
    value,
};

/// The type that a text such as `[Int!]!` names.
fn ty(text: &str) -> TypeRef {
    if let Some(ty_) = text.strip_suffix('!') {
        TypeRef::NonNull(Box::new(ty(ty_)))
    } else if let Some(elem) = text.strip_prefix('[') {
        TypeRef::List(Box::new(ty(elem.strip_suffix(']').unwrap())))
    } else {
        TypeRef::named(text)
    }
}

fn field(name: &str, of: &str) -> Field {
    Field::new(name, ty(of), |_| FieldFuture::from_value(None))
}

fn input(name: &str, of: &str) -> InputValue {
    InputValue::new(name, ty(of))
}

fn query() -> Object {
    Object::new("Query").field(field("a", "Int"))
}

fn subscription(name: &str) -> Subscription {
    Subscription::new(name).field(SubscriptionField::new("a", ty("Int"), |_| {
        SubscriptionFieldFuture::new(async {
            Ok(futures_util::stream::empty::<graphql_turbo::Result<Value>>())
        })
    }))
}

fn builder(types: impl IntoIterator<Item = Type>) -> SchemaBuilder {
    types.into_iter().fold(
        Schema::build("Query", None, None).register(query()),
        |builder, ty| builder.register(ty),
    )
}

fn error(types: impl IntoIterator<Item = Type>) -> SchemaError {
    builder(types).finish().map(|_| ()).unwrap_err()
}

macro_rules! types {
    ($($ty:expr),* $(,)?) => { [$(Type::from($ty)),*] };
}

macro_rules! invalid {
    ($types:expr, $variant:ident { $($field:ident: $value:expr),* $(,)? }) => {
        assert_eq!(error($types), SchemaError::$variant { $($field: $value.into()),* })
    };
}

#[test]
fn names() {
    invalid!(
        types![query()],
        DuplicateType {
            name: "Query",
            rust_types: None::<[&str; 2]>
        }
    );
    invalid!(types![Scalar::new("__Date")], ReservedName { at: "__Date" });
    invalid!(types![Scalar::new("Da-te")], InvalidName { at: "Da-te" });
    invalid!(types![Scalar::new("1st")], InvalidName { at: "1st" });
    invalid!(types![Scalar::new("")], InvalidName { at: "" });
    invalid!(
        types![Object::new("A").field(field("__a", "Int"))],
        ReservedName { at: "A.__a" }
    );
    invalid!(
        types![Object::new("A").field(field("a", "Int").argument(input("__b", "Int")))],
        ReservedName { at: "A.a(__b:)" }
    );
    invalid!(
        types![InputObject::new("A").field(input("é", "Int"))],
        InvalidName { at: "A.é" }
    );
    for name in ["true", "false", "null", "__A"] {
        invalid!(
            types![Enum::new("A").item(name)],
            ReservedName {
                at: format!("A.{name}")
            }
        );
    }
    let types = types![Object::new("_A1").field(field("_", "Int"))];
    assert!(builder(types).finish().is_ok());
}

#[test]
fn types_that_do_not_exist() {
    invalid!(
        types![Object::new("A").field(field("a", "[No!]"))],
        UnknownType {
            at: "A.a",
            name: "No"
        }
    );
    invalid!(
        types![Object::new("A").field(field("a", "Int").argument(input("b", "No")))],
        UnknownType {
            at: "A.a(b:)",
            name: "No"
        }
    );
    invalid!(
        types![Object::new("A").field(field("a", "Int")).implement("No")],
        UnknownType {
            at: "A",
            name: "No"
        }
    );
    invalid!(
        types![Union::new("A").possible_type("No")],
        UnknownType {
            at: "A",
            name: "No"
        }
    );
}

#[test]
fn roots() {
    let error = |builder: SchemaBuilder| builder.finish().map(|_| ()).unwrap_err();
    for (mutation, subscription) in [(Some("No"), None), (None, Some("No"))] {
        assert_eq!(
            error(Schema::build("Query", mutation, subscription).register(query())),
            SchemaError::UnknownType {
                at: "schema".into(),
                name: "No".into()
            }
        );
    }
    let of = |mutation, root| {
        Schema::build("Query", mutation, root)
            .register(query())
            .register(Scalar::new("Date"))
            .register(Object::new("Other").field(field("a", "Int")))
            .register(subscription("Events"))
    };
    let invalid = |root, name: &str| SchemaError::InvalidRoot {
        root,
        name: name.into(),
    };
    assert_eq!(
        error(of(Some("Date"), None)),
        invalid(OperationType::Mutation, "Date")
    );
    assert_eq!(
        error(of(Some("Events"), None)),
        invalid(OperationType::Mutation, "Events")
    );
    assert_eq!(
        error(of(None, Some("Other"))),
        invalid(OperationType::Subscription, "Other")
    );
    for (mutation, root) in [(Some("Query"), None), (None, Some("Query"))] {
        assert_eq!(
            error(of(mutation, root)),
            SchemaError::DuplicateRoot {
                name: "Query".into()
            }
        );
    }
    assert!(of(Some("Other"), Some("Events")).finish().is_ok());
}

/// A member of a union and an interface are named, and have no `!` and no list.
#[test]
fn members_and_interfaces_are_names() {
    let hit = |member: &str| Type::from(Union::new("Hit").possible_type(member));
    for member in ["Query!", "[Query]", "[Query!]!"] {
        invalid!(
            [hit(member)],
            UnknownType {
                at: "Hit",
                name: member
            }
        );
    }
    let schema = builder([hit("Query")]).finish().unwrap();
    let sdl = schema.sdl();
    assert!(sdl.contains("union Hit = Query\n"), "{sdl}");
    graphql_turbo::parser::parse_schema(&sdl).unwrap();

    let implements = |interface: &str| {
        types![
            Interface::new("Shape").field(InterfaceField::new("a", ty("Int"))),
            Object::new("Square")
                .field(field("a", "Int"))
                .implement(interface),
        ]
    };
    assert!(builder(implements("Shape")).finish().is_ok());
    for interface in ["Shape!", "[Shape]"] {
        invalid!(
            implements(interface),
            UnknownType {
                at: "Square",
                name: interface
            }
        );
    }
}

/// The scalars of the library are there when a directive takes one, as they are when a
/// field does.
#[test]
fn scalars_that_only_a_directive_takes() {
    let stamp = |of: &str| {
        DirectiveDefinition::new("stamp")
            .location(DirectiveLocation::OBJECT)
            .argument(input("when", of))
    };
    for (of, scalar) in [
        ("DateTime", "scalar DateTime"),
        ("[Long!]", "scalar Long"),
        ("JSON", "scalar JSON"),
    ] {
        let schema = builder([]).type_directive(stamp(of)).finish().unwrap();
        let sdl = schema.sdl();
        assert!(sdl.contains(scalar), "{sdl}");
    }
    let error = builder([]).type_directive(stamp("Date2")).finish();
    assert_eq!(
        error.map(|_| ()).unwrap_err(),
        SchemaError::UnknownType {
            at: "@stamp(when:)".into(),
            name: "Date2".into(),
        }
    );
    // One of your own stays.
    let own = Scalar::new("DateTime").description("Mine.");
    let schema = builder(types![own]).type_directive(stamp("DateTime"));
    let sdl = schema.finish().unwrap().sdl();
    assert!(sdl.contains("Mine."), "{sdl}");
}

/// What introspection adds to a schema is not what the application has there.
#[test]
fn names_of_introspection() {
    let build = |query: Object| Schema::build("Query", None, None).register(query);
    for name in ["__schema", "__type"] {
        let at = || SchemaError::ReservedName {
            at: format!("Query.{name}"),
        };
        let query = || build(query().field(field(name, "Int")));
        for builder in [
            query(),
            query().disable_introspection(),
            query().introspection_only(),
        ] {
            assert_eq!(builder.finish().map(|_| ()).unwrap_err(), at());
        }
    }
    for name in ["__Type", "__Schema"] {
        let own = || builder(types![Object::new(name).field(field("a", "Int"))]);
        for builder in [own(), own().disable_introspection()] {
            assert_eq!(
                builder.finish().map(|_| ()).unwrap_err(),
                SchemaError::ReservedName { at: name.into() }
            );
        }
    }
    assert!(builder([]).disable_introspection().finish().is_ok());

    struct Fields;

    #[StaticObject(name = "Query")]
    impl Fields {
        #[graphql(name = "__type")]
        async fn a(&self) -> i32 {
            1
        }
    }

    let build = || graphql_turbo::Schema::build(Fields, EmptyMutation, EmptySubscription);
    for builder in [build(), build().disable_introspection()] {
        assert_eq!(
            builder.finish().map(|_| ()).unwrap_err(),
            SchemaError::ReservedName {
                at: "Query.__type".into()
            }
        );
    }
}

#[test]
fn types_with_nothing_in_them() {
    let types: [Type; 5] = types![
        Object::new("A"),
        Interface::new("A"),
        Union::new("A"),
        Enum::new("A"),
        InputObject::new("A"),
    ];
    for ty in types {
        invalid!([ty], Empty { at: "A" });
    }
    assert_eq!(
        Schema::build("Query", None, None)
            .register(Object::new("Query"))
            .finish()
            .map(|_| ())
            .unwrap_err(),
        SchemaError::Empty { at: "Query".into() }
    );
}

#[test]
fn input_and_output_types() {
    let by = || InputObject::new("By").field(input("a", "Int"));
    invalid!(
        types![by(), Object::new("A").field(field("a", "[By]"))],
        NotOutputType {
            at: "A.a",
            ty: "[By]"
        }
    );
    invalid!(
        types![Object::new("A").field(field("a", "Int").argument(input("b", "Query!")))],
        NotInputType {
            at: "A.a(b:)",
            ty: "Query!"
        }
    );
    invalid!(
        types![InputObject::new("A").field(input("a", "Query"))],
        NotInputType {
            at: "A.a",
            ty: "Query"
        }
    );
    invalid!(
        types![by(), Union::new("A").possible_type("By")],
        NotObject { at: "A", ty: "By" }
    );
}

/// `Node { id: ID, all(first: Int): [Node] }`
fn node() -> Interface {
    Interface::new("Node")
        .field(InterfaceField::new("id", ty("ID")))
        .field(InterfaceField::new("all", ty("[Node]")).argument(input("first", "Int")))
}

fn all() -> Field {
    field("all", "[Node]").argument(input("first", "Int"))
}

#[test]
fn implementations() {
    let object = || Object::new("A").implement("Node");
    invalid!(
        types![node(), object().field(all())],
        MissingField {
            at: "A",
            of: "Node.id"
        }
    );
    invalid!(
        types![node(), object().field(all()).field(field("id", "Int"))],
        InvalidFieldType {
            at: "A.id",
            ty: "Int",
            of: "Node.id",
            expected: "ID"
        }
    );
    invalid!(
        types![node(), object().field(all()).field(field("id", "[ID]"))],
        InvalidFieldType {
            at: "A.id",
            ty: "[ID]",
            of: "Node.id",
            expected: "ID"
        }
    );
    let object = || object().field(field("id", "ID!"));
    invalid!(
        types![node(), object().field(field("all", "[Node]"))],
        MissingArgument {
            at: "A.all",
            of: "Node.all(first:)"
        }
    );
    // An argument has the same type: one that takes less, or more, is not it.
    invalid!(
        types![
            node(),
            object().field(field("all", "[Node]").argument(input("first", "Int!")))
        ],
        InvalidArgumentType {
            at: "A.all(first:)",
            ty: "Int!",
            of: "Node.all(first:)",
            expected: "Int",
        }
    );
    invalid!(
        types![node(), object().field(all().argument(input("by", "Int!")))],
        AddedArgument {
            at: "A.all(by:)",
            of: "Node.all"
        }
    );
    invalid!(
        types![
            node(),
            object().field(field("all", "[Query]").argument(input("first", "Int")))
        ],
        InvalidFieldType {
            at: "A.all",
            ty: "[Query]",
            of: "Node.all",
            expected: "[Node]",
        }
    );
    // What is more specific is fine: here a type that implements the interface,
    // and is not null. So are arguments that can be left out.
    let types = types![
        node(),
        object().field(
            field("all", "[A!]!")
                .argument(input("first", "Int"))
                .argument(input("by", "Int"))
                .argument(input("from", "Int!").default_value(1))
        ),
    ];
    assert!(builder(types).finish().is_ok());
}

#[test]
fn a_member_of_a_union_is_more_specific_than_it() {
    let interface = Interface::new("Has").field(InterfaceField::new("any", ty("Any")));
    let object = |name: &str, of: &str| Object::new(name).field(field("any", of)).implement("Has");
    let types = types![
        interface,
        Union::new("Any").possible_type("A"),
        object("A", "A"),
        object("B", "A!"),
    ];
    assert!(builder(types).finish().is_ok());
    let types = types![
        Interface::new("Has").field(InterfaceField::new("any", ty("Any"))),
        Union::new("Any").possible_type("A"),
        object("A", "Query"),
    ];
    invalid!(
        types,
        InvalidFieldType {
            at: "A.any",
            ty: "Query",
            of: "Has.any",
            expected: "Any"
        }
    );
}

#[test]
fn interfaces_that_implement_interfaces() {
    let id = || InterfaceField::new("id", ty("ID"));
    let named = || {
        Interface::new("Named")
            .field(id())
            .field(InterfaceField::new("name", ty("String")))
            .implement("Entity")
    };
    let entity = || Interface::new("Entity").field(id());
    let object = || {
        Object::new("A")
            .field(field("id", "ID"))
            .field(field("name", "String"))
            .implement("Named")
    };
    invalid!(
        types![entity(), named(), object()],
        MissingInterface {
            at: "A",
            interface: "Entity",
            of: "Named"
        }
    );
    invalid!(
        types![
            entity(),
            Interface::new("Named")
                .field(InterfaceField::new("a", ty("Int")))
                .implement("Entity")
        ],
        MissingField {
            at: "Named",
            of: "Entity.id"
        }
    );
    invalid!(
        types![Interface::new("A").field(id()).implement("A")],
        ImplementsItself { at: "A" }
    );
    // Two that implement each other: the first lacks itself.
    invalid!(
        types![
            Interface::new("A").field(id()).implement("B"),
            Interface::new("B").field(id()).implement("A")
        ],
        ImplementsItself { at: "A" }
    );
    invalid!(
        types![Object::new("A").field(field("a", "Int")).implement("Query")],
        NotInterface {
            at: "A",
            ty: "Query"
        }
    );
    let schema = builder(types![entity(), named(), object().implement("Entity")])
        .finish()
        .unwrap();
    assert!(
        schema
            .sdl()
            .contains("interface Named implements Entity {\n"),
        "{}",
        schema.sdl()
    );
}

#[test]
fn defaults() {
    let name = |name: &str| Value::Enum(Name::new(name));
    let with = |of: &str, default: Value| {
        types![
            Enum::new("Color").item("RED"),
            InputObject::new("By").field(input("a", "Int!")),
            Object::new("A")
                .field(field("a", "Int").argument(input("b", of).default_value(default))),
        ]
    };
    for (of, default, text) in [
        ("Int", value!("1"), "\"1\""),
        ("Int!", value!(null), "null"),
        ("[Int!]", value!([1, null]), "[1, null]"),
        ("Color", value!("RED"), "\"RED\""),
        ("Color", name("BLUE"), "BLUE"),
        ("By", value!({}), "{}"),
        ("By", value!({ "a": 1, "b": 1 }), "{a: 1, b: 1}"),
    ] {
        invalid!(
            with(of, default),
            InvalidDefault {
                at: "A.a(b:)",
                value: text
            }
        );
    }
    for (of, default) in [
        ("Int", value!(null)),
        ("Float", value!(1)),
        ("[[Int]]", value!(1)),
        ("Color", name("RED")),
        ("By", value!({ "a": 1 })),
    ] {
        assert_eq!(builder(with(of, default)).finish().map(|_| ()), Ok(()));
    }
}

#[test]
fn deprecated_and_required() {
    let field_with = |argument| Object::new("A").field(field("a", "Int").argument(argument));
    invalid!(
        types![field_with(input("b", "Int!").deprecation(None))],
        DeprecatedRequired { at: "A.a(b:)" }
    );
    invalid!(
        types![InputObject::new("A").field(input("b", "Int!").deprecation(Some("no")))],
        DeprecatedRequired { at: "A.b" }
    );
    let types = types![
        field_with(input("b", "Int!").default_value(1).deprecation(None)),
        InputObject::new("B").field(input("b", "Int").deprecation(None)),
    ];
    assert!(builder(types).finish().is_ok());
}

#[test]
fn input_objects_that_have_themselves_in_them() {
    let of = |name: &str, field: &str| InputObject::new(name).field(input("to", field));
    invalid!(types![of("A", "A!")], EndlessInputObject { at: "A.to" });
    invalid!(
        types![of("A", "B!"), of("B", "C!"), of("C", "A!")],
        EndlessInputObject { at: "C.to" }
    );
    // The cycle need not go through the one it is found from.
    invalid!(
        types![of("A", "B!"), of("B", "C!"), of("C", "B!")],
        EndlessInputObject { at: "C.to" }
    );
    for back in ["A", "[A!]!"] {
        let types = types![
            of("A", "B!").field(input("again", "B!")),
            of("B", "C!"),
            of("C", back)
        ];
        assert!(builder(types).finish().is_ok(), "{back}");
    }
}

/// All fields of a oneof input object are nullable, but one of them is given.
#[test]
fn oneof_input_objects_that_have_themselves_in_them() {
    let one = |name: &str| InputObject::new(name).oneof();
    let all = |name: &str| InputObject::new(name);
    invalid!(
        types![one("A").field(input("to", "A"))],
        EndlessInputObject { at: "A.to" }
    );
    // Neither field ends.
    invalid!(
        types![
            one("A").field(input("b", "B")).field(input("c", "C")),
            one("B").field(input("a", "A")),
            all("C").field(input("a", "A!")),
        ],
        EndlessInputObject { at: "B.a" }
    );
    invalid!(
        types![
            all("A").field(input("n", "Int")).field(input("b", "B!")),
            one("B").field(input("a", "A")),
        ],
        EndlessInputObject { at: "B.a" }
    );
    // One field that ends is enough: a scalar, a list, or an object with neither.
    let cases: [Vec<Type>; 4] = [
        types![one("A").field(input("to", "A")).field(input("n", "Int"))].into(),
        types![one("A").field(input("to", "[A!]"))].into(),
        types![
            one("A").field(input("b", "B")).field(input("c", "C")),
            one("B").field(input("a", "A")),
            all("C").field(input("a", "A")),
        ]
        .into(),
        types![
            all("A").field(input("b", "B!")),
            one("B").field(input("a", "A")).field(input("n", "Int")),
        ]
        .into(),
    ];
    for types in cases {
        assert_eq!(builder(types).finish().err(), None);
    }
}

#[test]
fn a_field_that_only_the_object_deprecates() {
    let types = |object: Field, interface: InterfaceField| {
        types![
            Interface::new("I").field(interface),
            Object::new("T").implement("I").field(object),
        ]
    };
    let of_interface = || InterfaceField::new("a", ty("Int"));
    invalid!(
        types(field("a", "Int").deprecation(Some("no")), of_interface()),
        DeprecatedImplementation {
            at: "T.a",
            of: "I.a"
        }
    );
    for types in [
        types(
            field("a", "Int").deprecation(None),
            of_interface().deprecation(Some("no")),
        ),
        types(field("a", "Int"), of_interface().deprecation(None)),
    ] {
        assert!(builder(types).finish().is_ok());
    }
    // An interface that implements another one has the same rule.
    invalid!(
        types![
            Interface::new("I").field(of_interface()),
            Interface::new("J")
                .implement("I")
                .field(of_interface().deprecation(None)),
        ],
        DeprecatedImplementation {
            at: "J.a",
            of: "I.a"
        }
    );
}

#[test]
fn defaults_that_need_themselves() {
    let of = |name: &str, to: &str, default: Value| {
        InputObject::new(name)
            .field(input("x", "Int"))
            .field(input("to", to).default_value(default))
    };
    invalid!(
        types![of("A", "A", value!({}))],
        EndlessDefault { at: "A.to" }
    );
    invalid!(
        types![of("A", "[[A!]]", value!([[{ "x": 1 }]]))],
        EndlessDefault { at: "A.to" }
    );
    invalid!(
        types![
            of("A", "B", value!({})),
            of("B", "C", value!({ "x": 2 })),
            of("C", "B", value!({}))
        ],
        EndlessDefault { at: "B.to" }
    );
    // The object in it is the one that leaves the field out.
    invalid!(
        types![of("A", "A", value!({ "to": {} }))],
        EndlessDefault { at: "A.to" }
    );
    for types in [
        vec![of("A", "A", value!({ "to": null }))],
        vec![of("A", "A", value!({ "to": { "to": null } }))],
        vec![of("A", "[A!]", value!([]))],
        vec![of("A", "B", value!({})), of("B", "A", value!(null))],
        vec![
            of("A", "B", value!({})),
            InputObject::new("B").field(input("to", "A")),
        ],
    ] {
        let types = types.into_iter().map(Type::from);
        assert_eq!(builder(types).finish().map(|_| ()), Ok(()));
    }

    // Each default leaves out two that both lead to the next.
    let last = 20_000;
    let types = (0..last)
        .map(|i| {
            let next = format!("I{}", i + 1);
            InputObject::new(format!("I{i}"))
                .field(input("a", &next).default_value(value!({})))
                .field(input("b", &next).default_value(value!({})))
        })
        .chain([InputObject::new(format!("I{last}")).field(input("a", "Int"))])
        .map(Type::from);
    assert!(builder(types).finish().is_ok());
}

#[test]
fn long_chains_of_input_objects() {
    // Each has two fields of the next: two to the power of their number of ways.
    let last = 20_000;
    let types = (0..last)
        .map(|i| {
            let next = format!("I{}!", i + 1);
            InputObject::new(format!("I{i}"))
                .field(input("a", &next))
                .field(input("b", &next))
        })
        .chain([InputObject::new(format!("I{last}")).field(input("a", "Int"))])
        .map(Type::from);
    assert!(builder(types).finish().is_ok());
}

struct Square {
    side: i32,
}

#[StaticObject]
impl Square {
    async fn side(&self) -> i32 {
        self.side
    }
}

#[derive(Shape)]
#[graphql(field(name = "side", ty = "i32"))]
enum Sided {
    Square(Square),
}

#[derive(StaticInputObject)]
struct Paging {
    #[graphql(default = 10)]
    first: i32,
    #[graphql(default)]
    after: Option<String>,
}

struct Valid;

#[StaticObject]
impl Valid {
    async fn shape(&self, by: Paging) -> Sided {
        let _ = by.after;
        Sided::Square(Square { side: by.first })
    }
}

#[derive(StaticInputObject)]
struct Endless {
    next: Box<Endless>,
}

struct Invalid;

#[StaticObject]
impl Invalid {
    async fn a(&self, endless: Endless) -> i32 {
        let _ = endless.next;
        1
    }
}

#[test]
fn schemas_of_rust_types() {
    assert!(graphql_turbo::Schema::new(Valid, EmptyMutation, EmptySubscription).is_ok());
    let error = graphql_turbo::Schema::new(Invalid, EmptyMutation, EmptySubscription)
        .map(|_| ())
        .unwrap_err();
    assert_eq!(
        error,
        SchemaError::EndlessInputObject {
            at: "Endless.next".into()
        }
    );
    let error = error.to_string();
    assert!(
        error.starts_with("\"Endless.next\" leads back to"),
        "{error}"
    );
}

#[test]
fn what_dynamic_types_have_twice() {
    let arg = || input("a", "Int");
    let twice = || field("f", "Int").argument(arg()).argument(arg());
    let object = || Object::new("T").field(field("f", "Int"));
    invalid!(
        types![object().field(field("f", "ID"))],
        Duplicate { at: "T.f" }
    );
    invalid!(
        types![Object::new("T").field(twice())],
        Duplicate { at: "T.f(a:)" }
    );
    invalid!(
        types![object().implement("I").implement("I")],
        DuplicateInterface {
            at: "T",
            interface: "I"
        }
    );

    let shape = || InterfaceField::new("f", ty("Int"));
    let interface = || Interface::new("T").field(shape());
    invalid!(types![interface().field(shape())], Duplicate { at: "T.f" });
    invalid!(
        types![Interface::new("T").field(shape().argument(arg()).argument(arg()))],
        Duplicate { at: "T.f(a:)" }
    );
    invalid!(
        types![interface().implement("I").implement("I")],
        DuplicateInterface {
            at: "T",
            interface: "I"
        }
    );

    let event = || {
        SubscriptionField::new("b", ty("Int"), |_| {
            SubscriptionFieldFuture::new(async {
                Ok(futures_util::stream::empty::<graphql_turbo::Result<Value>>())
            })
        })
    };
    invalid!(
        types![subscription("T").field(event()).field(event())],
        Duplicate { at: "T.b" }
    );
    invalid!(
        types![subscription("T").field(event().argument(arg()).argument(arg()))],
        Duplicate { at: "T.b(a:)" }
    );

    invalid!(
        types![InputObject::new("T").field(arg()).field(arg())],
        Duplicate { at: "T.a" }
    );
    invalid!(
        types![Enum::new("T").item("A").items(["B", "A"])],
        Duplicate { at: "T.A" }
    );
    invalid!(
        types![
            Union::new("T")
                .possible_type("Query")
                .possible_type("Query")
        ],
        DuplicateMember {
            at: "T",
            ty: "Query"
        }
    );
}

/// `@once`, `@often`, and uses of them on every kind of thing.
mod directives {
    use graphql_turbo::TypeDirective;

    use super::*;

    #[TypeDirective(
        location = "ArgumentDefinition",
        location = "Enum",
        location = "EnumValue",
        location = "FieldDefinition",
        location = "InputFieldDefinition",
        location = "InputObject",
        location = "Interface",
        location = "Object",
        location = "Scalar",
        location = "Union"
    )]
    fn once(note: Option<String>) {}

    #[TypeDirective(location = "FieldDefinition", location = "Object", repeatable)]
    fn often(note: Option<String>) {}

    fn refused(ty: impl Into<Type>) -> String {
        let schema = builder([ty.into()])
            .type_directive(once)
            .type_directive(often);
        match schema.finish().map(drop) {
            Err(SchemaError::RepeatedDirective { at, directive }) => format!("{directive} {at}"),
            other => panic!("not a directive that is there twice: {other:?}"),
        }
    }

    #[test]
    fn one_that_is_not_repeatable_is_used_once() {
        let a = || Directive::new("once");
        let b = || Directive::new("once").argument("note", value!("b"));
        let number = || field("a", "Int");
        for (ty, expected) in [
            (
                Object::new("A")
                    .directive(a())
                    .directive(b())
                    .field(number())
                    .into(),
                "@once A",
            ),
            (
                Object::new("A")
                    .field(number().directive(a()).directive(b()))
                    .into(),
                "@once A.a",
            ),
            (
                Object::new("A")
                    .field(number().argument(input("b", "Int").directive(a()).directive(b())))
                    .into(),
                "@once A.a(b:)",
            ),
            (
                Interface::new("A")
                    .directive(a())
                    .directive(b())
                    .field(InterfaceField::new("a", ty("Int")))
                    .into(),
                "@once A",
            ),
            (
                Scalar::new("A").directive(a()).directive(b()).into(),
                "@once A",
            ),
            (
                Enum::new("A")
                    .item("B")
                    .directive(a())
                    .directive(b())
                    .into(),
                "@once A",
            ),
            (
                Enum::new("A")
                    .item(EnumItem::new("B").directive(a()).directive(b()))
                    .into(),
                "@once A.B",
            ),
            (
                InputObject::new("A")
                    .directive(a())
                    .directive(b())
                    .field(input("a", "Int"))
                    .into(),
                "@once A",
            ),
            (
                InputObject::new("A")
                    .field(input("a", "Int").directive(a()).directive(b()))
                    .into(),
                "@once A.a",
            ),
            (
                Union::new("A")
                    .possible_type("Query")
                    .directive(a())
                    .directive(b())
                    .into(),
                "@once A",
            ),
        ] as [(Type, &str); 10]
        {
            assert_eq!(refused(ty), expected);
        }
    }

    #[test]
    fn another_one_can_be_used_twice() {
        let directive = || Directive::new("often");
        let of = Object::new("A")
            .directive(directive())
            .directive(directive())
            .field(
                field("a", "Int")
                    .directive(Directive::new("once"))
                    .directive(directive())
                    .directive(directive()),
            );
        let schema = builder([of.into()])
            .type_directive(once)
            .type_directive(often);
        let sdl = schema.finish().unwrap().sdl();
        assert!(sdl.contains("type A @often @often {"), "{sdl}");
    }

    #[test]
    fn a_use_is_checked_against_the_definition() {
        use DirectiveLocation as At;

        let error = |directive: Directive| {
            let unit = DirectiveDefinition::new("unit")
                .location(At::OBJECT)
                .argument(input("name", "String!"))
                .argument(input("power", "Int!").default_value(1))
                .argument(input("kind", "Kind"));
            builder(types![
                Object::new("A")
                    .field(field("a", "Int"))
                    .directive(directive),
                Enum::new("Kind").item("SI")
            ])
            .type_directive(unit)
            .type_directive(DirectiveDefinition::new("field").location(At::FIELD_DEFINITION))
            .finish()
            .map(drop)
        };
        let unit = || Directive::new("unit").argument("name", value!("m"));
        let at = || "A".to_owned();
        assert_eq!(error(unit()), Ok(()));
        assert_eq!(
            error(unit().argument("kind", Value::Enum(Name::new("SI")))),
            Ok(())
        );
        assert_eq!(error(unit().argument("kind", Value::Null)), Ok(()));
        for (name, value) in [
            ("name", Value::Null),
            ("name", value!(1)),
            ("power", value!("m")),
            ("power", Value::Null),
            ("kind", value!("SI")),
            ("kind", Value::Enum(Name::new("OTHER"))),
        ] {
            let expected = SchemaError::InvalidDirectiveValue {
                at: at(),
                argument: format!("@unit({name}:)"),
                value: value.to_string(),
            };
            assert_eq!(error(unit().argument(name, value)), Err(expected));
        }
        assert_eq!(
            error(unit().argument("size", value!(1))),
            Err(SchemaError::UnknownDirectiveArgument {
                at: at(),
                argument: "@unit(size:)".into()
            })
        );
        assert_eq!(
            error(Directive::new("unit")),
            Err(SchemaError::MissingDirectiveArgument {
                at: at(),
                argument: "@unit(name:)".into()
            })
        );
        assert_eq!(
            error(Directive::new("Unit")),
            Err(SchemaError::UnknownDirective {
                at: at(),
                directive: "@Unit".into()
            })
        );
        assert_eq!(
            error(Directive::new("field")),
            Err(SchemaError::MisplacedDirective {
                at: at(),
                directive: "@field".into(),
                location: At::OBJECT
            })
        );
    }

    #[test]
    fn on_a_union_in_rust() {
        #[derive(graphql_turbo::Union)]
        #[graphql(directive = once::apply(Some("a".into())))]
        enum Either {
            Square(Square),
        }

        struct Query;

        #[StaticObject]
        impl Query {
            async fn either(&self) -> Either {
                Either::Square(Square { side: 1 })
            }
        }

        let sdl = graphql_turbo::Schema::new(Query, EmptyMutation, EmptySubscription)
            .unwrap()
            .sdl();
        assert!(
            sdl.contains(r#"union Either @once(note: "a") = Square"#),
            "{sdl}"
        );
    }

    /// Those of the specification have their own methods, which do what they say.
    #[test]
    fn those_of_the_schema_itself_are_not_used() {
        for name in ["deprecated", "specifiedBy", "oneOf", "skip"] {
            let ty = Object::new("A")
                .field(field("a", "Int"))
                .directive(Directive::new(name));
            let error = builder([ty.into()]).finish().map(drop).unwrap_err();
            let (at, directive) = ("A".into(), format!("@{name}"));
            let expected = match name {
                "skip" => SchemaError::MisplacedDirective {
                    at,
                    directive,
                    location: DirectiveLocation::OBJECT,
                },
                _ => SchemaError::BuiltinDirective { at, directive },
            };
            assert_eq!(error, expected);
        }
    }

    /// The SDL for federation imports the definitions.
    #[test]
    fn those_of_federation_need_no_definition() {
        let build = || {
            builder(types![
                Object::new("A")
                    .field(field("a", "Int"))
                    .directive(Directive::new("shareable"))
            ])
        };
        assert!(build().enable_federation().finish().is_ok());
        assert_eq!(
            build().finish().map(drop),
            Err(SchemaError::UnknownDirective {
                at: "A".into(),
                directive: "@shareable".into()
            })
        );
    }

    #[test]
    fn a_definition_is_checked() {
        let error = |definition: DirectiveDefinition| {
            let schema = builder([]).type_directive(definition).finish();
            schema.map(drop)
        };
        let mine = || DirectiveDefinition::new("mine").location(DirectiveLocation::OBJECT);
        let twice = mine()
            .argument(input("a", "Int"))
            .argument(input("a", "Int"));
        assert_eq!(error(mine().argument(input("a", "Int"))), Ok(()));
        assert_eq!(
            error(twice),
            Err(SchemaError::Duplicate {
                at: "@mine(a:)".into()
            })
        );
        assert!(error(mine().argument(input("a", "Missing"))).is_err());
        assert!(error(DirectiveDefinition::new("mine")).is_err());
    }

    #[test]
    fn a_definition_in_the_sdl() {
        let mine = DirectiveDefinition::new("mine")
            .description("What it says.")
            .argument(input("a", "Int").default_value(1))
            .location(DirectiveLocation::OBJECT)
            .location(DirectiveLocation::UNION)
            .location(DirectiveLocation::OBJECT)
            .repeatable()
            .deprecation(Some("old"));
        let sdl = builder([]).type_directive(mine).finish().unwrap().sdl();
        let expected =
            "directive @mine(a: Int = 1) @deprecated(reason: \"old\") repeatable on OBJECT | UNION";
        assert!(sdl.contains(expected), "{sdl}");
    }

    #[test]
    fn in_rust_types() {
        struct Twice;

        #[StaticObject]
        impl Twice {
            #[graphql(directive = once::apply(None), directive = once::apply(None))]
            async fn field(&self) -> i32 {
                1
            }
        }

        let schema = graphql_turbo::Schema::new(Twice, EmptyMutation, EmptySubscription);
        let error = schema.map(drop).unwrap_err();
        assert_eq!(
            error,
            SchemaError::RepeatedDirective {
                at: "Twice.field".into(),
                directive: "@once".into()
            }
        );
        assert_eq!(
            error.to_string(),
            r#""Twice.field" has "@once" twice, which is not repeatable"#
        );
    }
}
