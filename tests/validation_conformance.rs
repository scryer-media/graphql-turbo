// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Section 5 of the specification, rule by rule, for the schema that its examples
//! use: at least one document that is valid, and one for each way not to be. The
//! texts and positions of the errors are in `validation_rules.rs`.

#![cfg(feature = "dynamic-schema")]

use std::fmt::Write;

use futures_util::{StreamExt, stream};
use graphql_turbo::{
    Request, Value,
    dynamic::*,
    parser::{parse_query, parse_schema, types as sdl},
};
use serde_json::Value as Json;

const PETS: &str = r#"
interface Node { id: ID! }
interface Resource implements Node { id: ID! url: String }
type File implements Resource & Node { id: ID! url: String }
interface Sentient { name: String! }
interface Pet { name: String! }
type Alien implements Sentient { name: String! homePlanet: String }
type Human implements Sentient { name: String! pets: [Pet!] }
enum DogCommand { SIT DOWN HEEL }
enum CatCommand { JUMP }
type Dog implements Pet {
  name: String!
  nickname: String
  barkVolume: Int
  doesKnowCommand(dogCommand: DogCommand!): Boolean!
  isHouseTrained(atOtherHomes: Boolean): Boolean!
  owner: Human
}
type Cat implements Pet {
  name: String!
  nickname: String
  meowVolume: Int
  weight: Float
  doesKnowCommand(catCommand: CatCommand!): Boolean!
  friends: [Cat]
  friend: Cat
}
union CatOrDog = Cat | Dog
union DogOrHuman = Dog | Human
union HumanOrAlien = Human | Alien
type Arguments {
  multipleRequirements(x: Int!, y: Int!): Int
  booleanArgField(booleanArg: Boolean): Boolean
  floatArgField(floatArg: Float): Float
  intArgField(intArg: Int): Int
  nonNullBooleanArgField(nonNullBooleanArg: Boolean!): Boolean
  booleanListArgField(booleanListArg: [Boolean]!): [Boolean]
  optionalNonNullBooleanArgField(optionalBooleanArg: Boolean! = false): Boolean
  matrix(of: [[Int!]!]): Int
}
input FindDogInput { name: String owner: String }
input CatInput { name: String! nickname: String meowVolume: Int }
input DogInput { name: String! nickname: String barkVolume: Int }
input PetInput @oneOf { cat: CatInput dog: DogInput }
type Query {
  dog: Dog
  findDog(searchBy: FindDogInput): Dog
  human: Human
  pet: Pet
  node: Node
  sentient: Sentient
  catOrDog: CatOrDog
  humanOrAlien: HumanOrAlien
  arguments: Arguments
  booleanList(booleanListArg: [Boolean!]): Boolean
}
type Mutation { addPet(pet: PetInput!): Pet addPets(pets: [PetInput!]!): [Pet] }
type Message { body: String sender: String }
type Subscription { newMessage: Message disallowedSecondRootField: Boolean }
"#;

fn ty(of: &sdl::Type) -> TypeRef {
    let base = match &of.base {
        sdl::BaseType::Named(name) => TypeRef::named(name.to_string()),
        sdl::BaseType::List(of) => TypeRef::List(Box::new(ty(of))),
    };
    match of.nullable {
        true => base,
        false => TypeRef::NonNull(Box::new(base)),
    }
}

fn input(of: &sdl::InputValueDefinition) -> InputValue {
    let value = InputValue::new(of.name.node.to_string(), ty(&of.ty.node));
    match &of.default_value {
        Some(default) => value.default_value(default.node.clone()),
        None => value,
    }
}

/// The schema of a document. Every field of it is null.
fn schema(document: &str) -> Schema {
    let document = parse_schema(document).unwrap();
    let mut builder = Schema::build("Query", Some("Mutation"), Some("Subscription"));
    for definition in document.definitions {
        let sdl::TypeSystemDefinition::Type(definition) = definition else {
            unreachable!()
        };
        let definition = definition.node;
        let name = definition.name.node.to_string();
        let ty: Type = match definition.kind {
            sdl::TypeKind::Object(of) if name == "Subscription" => {
                let subscription = Subscription::new(name);
                let mut fields = of.fields.iter();
                fields
                    .try_fold(subscription, |subscription, field| {
                        let name = field.node.name.node.to_string();
                        let field = SubscriptionField::new(name, ty(&field.node.ty.node), |_| {
                            SubscriptionFieldFuture::new(async {
                                Ok(stream::iter([Ok(FieldValue::NULL)]))
                            })
                        });
                        Some(subscription.field(field))
                    })
                    .unwrap()
                    .into()
            }
            sdl::TypeKind::Object(of) => {
                let mut object = Object::new(name);
                for interface in &of.implements {
                    object = object.implement(interface.node.to_string());
                }
                for field in &of.fields {
                    let name = field.node.name.node.to_string();
                    let arguments = field.node.arguments.iter();
                    let field = Field::new(name, ty(&field.node.ty.node), |_| {
                        FieldFuture::from_value(Some(Value::Null))
                    });
                    object = object
                        .field(arguments.fold(field, |field, of| field.argument(input(&of.node))));
                }
                object.into()
            }
            sdl::TypeKind::Interface(of) => {
                let mut interface = Interface::new(name);
                for implemented in &of.implements {
                    interface = interface.implement(implemented.node.to_string());
                }
                for field in &of.fields {
                    let name = field.node.name.node.to_string();
                    interface = interface.field(InterfaceField::new(name, ty(&field.node.ty.node)));
                }
                interface.into()
            }
            sdl::TypeKind::Union(of) => {
                let members = of.members.iter();
                members
                    .fold(Union::new(name), |union, member| {
                        union.possible_type(member.node.to_string())
                    })
                    .into()
            }
            sdl::TypeKind::Enum(of) => {
                let values = of.values.iter();
                Enum::new(name)
                    .items(values.map(|value| value.node.value.node.to_string()))
                    .into()
            }
            sdl::TypeKind::InputObject(of) => {
                let object = InputObject::new(name);
                let object = of
                    .fields
                    .iter()
                    .fold(object, |object, field| object.field(input(&field.node)));
                match definition.directives.is_empty() {
                    true => object.into(),
                    false => object.oneof().into(),
                }
            }
            sdl::TypeKind::Scalar => Scalar::new(name).into(),
        };
        builder = builder.register(ty);
    }
    builder.finish().unwrap()
}

/// Runs the first operation of each document, without variables. One that is valid
/// has an entry `data` in its response, and one that is not has none, but an error
/// with the text.
fn check(cases: &[(&str, Option<&str>)]) {
    let schema = schema(PETS);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let mut wrong = String::new();
    for (query, expected) in cases {
        let mut request = Request::new(*query);
        // Which one it is does not matter to a rule.
        if let Ok(document) = parse_query(query)
            && let Some(name) = document.operations.iter().find_map(|(name, _)| name)
        {
            request = request.operation_name(name.to_string());
        }
        let response = runtime.block_on(schema.execute_stream(request).next());
        let answer = serde_json::to_value(response.unwrap()).unwrap();
        let is_right = match expected {
            // Its variables are missing, which is not for validation to say.
            None => match answer["errors"][0]["extensions"]["variable"].is_string() {
                true => answer["errors"][0]["message"]
                    .as_str()
                    .unwrap()
                    .contains("was not provided"),
                false => answer.get("data").is_some(),
            },
            Some(text) => {
                let has_text = |error: &Json| error["message"].as_str().unwrap().contains(text);
                answer.get("data").is_none()
                    && answer["errors"].as_array().unwrap().iter().any(has_text)
            }
        };
        if !is_right {
            writeln!(wrong, "{query}\n  expected {expected:?}\n  found {answer}").unwrap();
        }
    }
    assert!(wrong.is_empty(), "\n{wrong}");
}

/// 5.2.1.1 to 5.2.3.1
#[test]
fn operations() {
    check(&[
        (
            "query A { dog { name } } query B { dog { owner { name } } }",
            None,
        ),
        (
            "query A { dog { name } } query A { dog { owner { name } } }",
            Some("operation A is defined twice"),
        ),
        (
            "query A { dog { name } } mutation A { addPets(pets: []) { name } }",
            Some("operation A is defined twice"),
        ),
        ("{ dog { name } }", None),
        (
            "{ dog { name } } query A { dog { owner { name } } }",
            Some("multiple operations"),
        ),
        (
            "{ dog { name } } { dog { name } }",
            Some("multiple operations"),
        ),
    ]);
}

/// 5.2.4.1
#[test]
fn single_root_field() {
    let one = Some("must select only one root field");
    let condition = Some("root");
    check(&[
        ("subscription sub { newMessage { body sender } }", None),
        (
            "subscription sub { ...F } fragment F on Subscription { newMessage { body } }",
            None,
        ),
        (
            "subscription sub { newMessage { body } disallowedSecondRootField }",
            one,
        ),
        (
            "subscription sub { ...F } \
             fragment F on Subscription { newMessage { body } disallowedSecondRootField }",
            one,
        ),
        (
            "subscription sub($b: Boolean!) \
             { newMessage @include(if: $b) { body } disallowedSecondRootField @skip(if: $b) }",
            condition,
        ),
        (
            "subscription sub { ... @include(if: true) { newMessage { body } } }",
            condition,
        ),
        (
            "subscription sub { ...F } \
             fragment F on Subscription { newMessage @skip(if: false) { body } }",
            condition,
        ),
        // Below the root they are allowed.
        (
            "subscription sub { newMessage { body @skip(if: true) sender } }",
            None,
        ),
        ("subscription sub { __typename }", Some("__typename")),
        (
            "subscription sub { ...F } fragment F on Subscription { __typename }",
            Some("__typename"),
        ),
        (
            "subscription sub { newMessage { body } __typename }",
            Some("__typename"),
        ),
        ("subscription sub { newMessage { __typename } }", None),
        // One that is not run is checked too.
        (
            "query A { dog { name } } \
             subscription sub { newMessage { body } disallowedSecondRootField }",
            one,
        ),
    ]);
}

/// 5.3.1
#[test]
fn field_selections() {
    check(&[
        ("{ dog { ... on Dog { barkVolume } } }", None),
        (
            "{ dog { ...F } } fragment F on Dog { meowVolume }",
            Some("Unknown field \"meowVolume\" on type \"Dog\""),
        ),
        (
            "{ dog { barkVolume: kawVolume } }",
            Some("Unknown field \"kawVolume\" on type \"Dog\""),
        ),
        ("{ pet { name } }", None),
        (
            "{ pet { nickname } }",
            Some("Unknown field \"nickname\" on type \"Pet\""),
        ),
        (
            "{ catOrDog { __typename ... on Pet { name } ... on Dog { barkVolume } } }",
            None,
        ),
        (
            "{ catOrDog { name barkVolume } }",
            Some("Unknown field \"name\" on type \"CatOrDog\""),
        ),
        // Sections 4.1 and 4.2: `__typename` is in every selection set, and the
        // others only at the root of a query.
        (
            "{ __schema { __typename } __type(name: \"Dog\") { name } }",
            None,
        ),
        (
            "{ __type { name } }",
            Some("argument \"name\" of type \"String!\" is required"),
        ),
        (
            "{ dog { __schema { __typename } } }",
            Some("Unknown field \"__schema\" on type \"Dog\""),
        ),
        (
            "mutation { __type(name: \"Dog\") { name } }",
            Some("Unknown field \"__type\" on type \"Mutation\""),
        ),
        (
            "subscription { __schema { __typename } }",
            Some("Unknown field \"__schema\" on type \"Subscription\""),
        ),
    ]);
}

/// 5.3.2
#[test]
fn field_selection_merging() {
    let conflict = Some("conflict");
    check(&[
        ("{ dog { name name } }", None),
        ("{ dog { otherName: name otherName: name } }", None),
        ("{ dog { name: nickname name } }", conflict),
        (
            "{ dog { doesKnowCommand(dogCommand: SIT) doesKnowCommand(dogCommand: SIT) } }",
            None,
        ),
        (
            "query A($c: DogCommand!) \
             { dog { doesKnowCommand(dogCommand: $c) doesKnowCommand(dogCommand: $c) } }",
            None,
        ),
        (
            "{ dog { doesKnowCommand(dogCommand: SIT) doesKnowCommand(dogCommand: HEEL) } }",
            conflict,
        ),
        (
            "query A($c: DogCommand!) \
             { dog { doesKnowCommand(dogCommand: SIT) doesKnowCommand(dogCommand: $c) } }",
            conflict,
        ),
        (
            "query A($c: DogCommand!, $d: DogCommand!) \
             { dog { doesKnowCommand(dogCommand: $c) doesKnowCommand(dogCommand: $d) } }",
            conflict,
        ),
        (
            "{ dog { isHouseTrained(atOtherHomes: true) isHouseTrained } }",
            conflict,
        ),
        // The order of the arguments does not matter.
        (
            "{ arguments { multipleRequirements(x: 1, y: 2) multipleRequirements(y: 2, x: 1) } }",
            None,
        ),
        // No object is both of them.
        (
            "{ pet { ... on Dog { volume: barkVolume } ... on Cat { volume: meowVolume } } }",
            None,
        ),
        (
            "{ pet { ... on Dog { doesKnowCommand(dogCommand: SIT) } \
             ... on Cat { doesKnowCommand(catCommand: JUMP) } } }",
            None,
        ),
        // The shapes have to be the same nevertheless.
        (
            "{ pet { ... on Dog { v: nickname } ... on Cat { v: meowVolume } } }",
            conflict,
        ),
        (
            "{ pet { ... on Dog { v: barkVolume } ... on Cat { v: weight } } }",
            conflict,
        ),
        (
            "{ pet { ... on Dog { v: name } ... on Cat { v: nickname } } }",
            conflict,
        ),
        (
            "{ pet { ... on Dog { v: owner { name } } ... on Cat { v: friends { name } } } }",
            conflict,
        ),
        (
            "{ pet { ... on Dog { v: owner { name } } ... on Cat { v: nickname } } }",
            conflict,
        ),
        (
            "{ pet { ... on Dog { v: owner { name } } ... on Cat { v: friend { name } } } }",
            None,
        ),
        (
            "{ pet { ... on Dog { v: owner { n: name } } ... on Cat { v: friend { n: meowVolume } } } }",
            conflict,
        ),
        // One that selects nothing has a shape too.
        (
            "{ pet { ... on Dog { v: owner {} } ... on Cat { v: friend { name } } } }",
            None,
        ),
        (
            "{ pet { ... on Dog { v: owner {} } ... on Cat { v: friends {} } } }",
            conflict,
        ),
        (
            "{ pet { ... on Dog { v: owner {} } ... on Cat { v: nickname } } }",
            conflict,
        ),
        ("{ dog { owner {} owner { name } } }", None),
        (
            "{ dog { owner {} owner { n: name } owner { n: __typename } } }",
            conflict,
        ),
        // What is in the fields that are merged is merged.
        (
            "{ dog { owner { n: name } } dog { owner { n: __typename pets { name } } } }",
            conflict,
        ),
    ]);
}

/// 5.3.3
#[test]
fn leaf_field_selections() {
    let missing = Some("must have a selection of subfields");
    check(&[
        ("{ dog { barkVolume } }", None),
        (
            "{ dog { barkVolume { sinceWhen } } }",
            Some("must not have a selection"),
        ),
        (
            "{ dog { barkVolume {} } }",
            Some("must not have a selection"),
        ),
        ("{ human }", missing),
        ("{ pet }", missing),
        ("{ catOrDog }", missing),
        ("{ human { name } }", None),
        ("{ human {} }", None),
        ("{ pet {} catOrDog {} }", None),
        ("{}", None),
        ("{ dog { ... on Dog {} ...F } } fragment F on Dog {}", None),
    ]);
}

/// 5.4.1 to 5.4.3
#[test]
fn arguments() {
    let required = Some("is required but not provided");
    check(&[
        (
            "{ dog { isHouseTrained(atOtherHomes: true) @include(if: true) } }",
            None,
        ),
        (
            "{ dog { doesKnowCommand(command: SIT) } }",
            Some("Unknown argument \"command\""),
        ),
        (
            "{ dog { isHouseTrained @include(unless: false) } }",
            Some("Unknown argument \"unless\""),
        ),
        ("{ arguments { multipleRequirements(y: 2, x: 1) } }", None),
        (
            "{ arguments { multipleRequirements(x: 1, y: 2, x: 1) } }",
            Some("only be one argument named \"x\""),
        ),
        ("{ arguments { booleanArgField } }", None),
        ("{ arguments { optionalNonNullBooleanArgField } }", None),
        (
            "{ arguments { nonNullBooleanArgField(nonNullBooleanArg: true) } }",
            None,
        ),
        ("{ arguments { nonNullBooleanArgField } }", required),
        (
            "{ arguments { nonNullBooleanArgField(nonNullBooleanArg: null) } }",
            Some("Invalid value"),
        ),
        (
            "{ arguments { optionalNonNullBooleanArgField(optionalBooleanArg: null) } }",
            Some("Invalid value"),
        ),
        ("{ dog { name @skip } }", required),
        ("{ dog { name @skip(if: null) } }", Some("Invalid value")),
    ]);
}

/// 5.5.1.1 to 5.5.2.2
#[test]
fn fragments() {
    let scalar = Some("cannot condition non composite type");
    let cycle = Some("Cannot spread fragment");
    check(&[
        (
            "{ dog { ...A ...B } } fragment A on Dog { name } fragment B on Dog { owner { name } }",
            None,
        ),
        (
            "{ dog { ...A } } fragment A on Dog { name } fragment A on Dog { owner { name } }",
            Some("fragment A is defined twice"),
        ),
        (
            "{ dog { ... on Dog { name } ... @include(if: true) { name } } }",
            None,
        ),
        (
            "{ dog { ...A } } fragment A on NotInSchema { name }",
            Some("Unknown type \"NotInSchema\""),
        ),
        (
            "{ dog { ... on NotInSchema { name } } }",
            Some("Unknown type \"NotInSchema\""),
        ),
        ("{ pet { ...A } } fragment A on Pet { name }", None),
        (
            "{ catOrDog { ...A } } fragment A on CatOrDog { ... on Dog { name } }",
            None,
        ),
        ("{ dog { ...A } } fragment A on Int { something }", scalar),
        (
            "{ dog { ...A } } fragment A on DogCommand { something }",
            scalar,
        ),
        ("{ dog { ... on Boolean { somethingElse } } }", scalar),
        ("{ dog { ... on FindDogInput { name } } }", scalar),
        (
            "{ dog { name } } fragment A on Dog { name }",
            Some("\"A\" is never used"),
        ),
        // One that only another one uses, which nothing uses.
        (
            "{ dog { name } } fragment A on Dog { ...B } fragment B on Dog { name }",
            Some("\"B\" is never used"),
        ),
        ("{ dog { ...undefinedFragment } }", Some("Unknown fragment")),
        (
            "{ dog { ...A } } fragment A on Dog { name ...B } fragment B on Dog { barkVolume ...A }",
            cycle,
        ),
        (
            "{ dog { ...A } } fragment A on Dog { name owner { ...B } } \
             fragment B on Human { name pets { ...A } }",
            cycle,
        ),
        ("{ dog { ...A } } fragment A on Dog { ... { ...A } }", cycle),
    ]);
}

/// 5.5.2.3
#[test]
fn fragment_spread_is_possible() {
    let never = Some("can never be of type");
    check(&[
        // An object in an object.
        ("{ dog { ... on Dog { barkVolume } } }", None),
        ("{ dog { ... on Cat { meowVolume } } }", never),
        // An abstract type in an object.
        ("{ dog { ... on Pet { name } } }", None),
        (
            "{ dog { ... on CatOrDog { ... on Cat { meowVolume } } } }",
            None,
        ),
        ("{ dog { ... on Sentient { name } } }", never),
        ("{ dog { ... on HumanOrAlien { __typename } } }", never),
        // An object in an abstract type.
        ("{ pet { name ... on Dog { barkVolume } } }", None),
        ("{ catOrDog { ... on Cat { meowVolume } } }", None),
        ("{ sentient { ... on Dog { barkVolume } } }", never),
        ("{ humanOrAlien { ... on Cat { meowVolume } } }", never),
        // An abstract type in an abstract type.
        (
            "{ pet { ... on DogOrHuman { ... on Dog { barkVolume } } } }",
            None,
        ),
        ("{ catOrDog { ... on DogOrHuman { __typename } } }", None),
        ("{ pet { ... on Sentient { name } } }", never),
        ("{ pet { ... on HumanOrAlien { __typename } } }", never),
        ("{ catOrDog { ... on HumanOrAlien { __typename } } }", never),
        // An interface in one that it implements, and the other way round.
        ("{ node { ... on Resource { url } } }", None),
        ("{ node { ... on Resource { ... on Node { id } } } }", None),
        // The same for a fragment with a name.
        (
            "{ sentient { ...F } } fragment F on Dog { barkVolume }",
            never,
        ),
    ]);
}

/// 5.6.1 to 5.6.4
#[test]
fn values() {
    let invalid = Some("Invalid value");
    check(&[
        ("{ arguments { booleanArgField(booleanArg: true) } }", None),
        ("{ arguments { floatArgField(floatArg: 123) } }", None),
        (
            "query A($s: FindDogInput = { name: \"Fido\" }) { findDog(searchBy: $s) { name } }",
            None,
        ),
        (
            "mutation A($pet: PetInput! = { cat: { name: \"Brontie\" } }) \
             { addPet(pet: $pet) { name } }",
            None,
        ),
        ("{ arguments { intArgField(intArg: \"123\") } }", invalid),
        ("{ findDog(searchBy: { name: 123 }) { name } }", invalid),
        ("mutation { addPet(pet: {}) { name } }", invalid),
        (
            "mutation A($dog: DogInput!) \
             { addPet(pet: { cat: { name: \"Brontie\" }, dog: $dog }) { name } }",
            invalid,
        ),
        (
            "mutation A($dog: DogInput) { addPets(pets: [{ dog: $dog }]) { name } }",
            Some("must be non-nullable"),
        ),
        (
            "query A($s: FindDogInput = { name: 123 }) { findDog(searchBy: $s) { name } }",
            Some("Invalid default value"),
        ),
        ("{ arguments { matrix(of: [[1], [2, 3]]) } }", None),
        ("{ arguments { matrix(of: [[1], [2, null]]) } }", invalid),
        ("{ arguments { matrix(of: [[1], null]) } }", invalid),
        ("{ findDog(searchBy: { name: \"Fido\" }) { name } }", None),
        (
            "{ findDog(searchBy: { favoriteCookieFlavor: \"Bacon\" }) { name } }",
            Some("unknown field \"favoriteCookieFlavor\""),
        ),
        (
            "{ findDog(searchBy: { name: \"a\", name: \"b\" }) { name } }",
            Some("given twice"),
        ),
        (
            "mutation { addPet(pet: { cat: { nickname: \"a\" } }) { name } }",
            Some("is required but not provided"),
        ),
        (
            "mutation { addPet(pet: { cat: { name: null } }) { name } }",
            invalid,
        ),
    ]);
}

/// 5.7.1 to 5.7.3
#[test]
fn directives() {
    check(&[
        (
            "{ dog @unknown { name } }",
            Some("Unknown directive \"unknown\""),
        ),
        (
            "query @skip(if: $foo) { dog { name } }",
            Some("may not be used on \"QUERY\""),
        ),
        (
            "query A($a: Boolean = true, $b: Boolean = false) \
             { dog { name @skip(if: $a) @skip(if: $b) } }",
            Some("Duplicate directive \"skip\""),
        ),
        (
            "query A($a: Boolean = true, $b: Boolean = false) \
             { dog @skip(if: $a) { name } dog @skip(if: $b) { nickname } }",
            None,
        ),
    ]);
}

/// 5.8.1 to 5.8.4
#[test]
fn variables() {
    let no_input = Some("cannot be of non-input type");
    let undefined = Some("is not defined");
    let unused = Some("is not used");
    const TRAINED: &str = "fragment F on Dog { isHouseTrained(atOtherHomes: $a) }";
    let with = |operations: &str| format!("{operations} {TRAINED}");
    let one = with("query A($a: Boolean) { dog { ...F } }");
    let missing = with("query A { dog { ...F } }");
    let nested = with("query A { dog { ...G } } fragment G on Dog { ...F }");
    let two = with("query A($a: Boolean) { dog { ...F } } query B($a: Boolean) { dog { ...F } }");
    let missing_in_one = with("query A($a: Boolean) { dog { ...F } } query B { dog { ...F } }");
    let unused_in_one = with(
        "query A($a: Boolean) { dog { ...F } } query B($a: Boolean, $b: Int) { dog { ...F } }",
    );
    check(&[
        (
            "query A($a: Boolean, $a: Boolean) { dog { isHouseTrained(atOtherHomes: $a) } }",
            Some("only be one variable named"),
        ),
        (
            "query A($a: [Boolean!]) { booleanList(booleanListArg: $a) }",
            None,
        ),
        (
            "query A($a: Cat) { dog { isHouseTrained(atOtherHomes: $a) } }",
            no_input,
        ),
        (
            "query A($a: Dog!) { dog { isHouseTrained(atOtherHomes: $a) } }",
            no_input,
        ),
        (
            "query A($a: [Pet]) { dog { isHouseTrained(atOtherHomes: $a) } }",
            no_input,
        ),
        (
            "query A($a: CatOrDog) { dog { isHouseTrained(atOtherHomes: $a) } }",
            no_input,
        ),
        (
            "query A { dog { isHouseTrained(atOtherHomes: $a) } }",
            undefined,
        ),
        (&one, None),
        (&missing, undefined),
        (&nested, undefined),
        (&two, None),
        (&missing_in_one, undefined),
        ("query A($a: Boolean) { dog { isHouseTrained } }", unused),
        (
            "query A($a: Boolean) { dog { ...F } } fragment F on Dog { isHouseTrained }",
            unused,
        ),
        (&unused_in_one, unused),
    ]);
}

/// 5.8.5
#[test]
fn variable_usages_are_allowed() {
    let position = Some("used in position expecting type");
    check(&[
        (
            "query A($a: Int) { arguments { booleanArgField(booleanArg: $a) } }",
            position,
        ),
        (
            "query A($a: [Boolean]) { arguments { booleanArgField(booleanArg: $a) } }",
            position,
        ),
        (
            "query A($a: Boolean) { arguments { nonNullBooleanArgField(nonNullBooleanArg: $a) } }",
            position,
        ),
        (
            "query A($a: [Boolean]!) { arguments { booleanListArgField(booleanListArg: $a) } }",
            None,
        ),
        (
            "query A($a: [Boolean]) { arguments { booleanListArgField(booleanListArg: $a) } }",
            position,
        ),
        (
            "query A($a: [Boolean]) { booleanList(booleanListArg: $a) }",
            position,
        ),
        // `IsNonNullPosition`: a field of a oneof input object is one.
        (
            "mutation A($a: CatInput!) { addPet(pet: { cat: $a }) { name } }",
            None,
        ),
        (
            "mutation A($a: CatInput! = { name: \"Brontie\" }) { addPet(pet: { cat: $a }) { name } }",
            None,
        ),
        (
            "mutation A($a: CatInput) { addPet(pet: { cat: $a }) { name } }",
            Some("must be non-nullable"),
        ),
        // `hasNonNullVariableDefaultValue` and `hasLocationDefaultValue`.
        (
            "query A($a: Boolean) \
             { arguments { optionalNonNullBooleanArgField(optionalBooleanArg: $a) } }",
            None,
        ),
        (
            "query A($a: Boolean = true) \
             { arguments { nonNullBooleanArgField(nonNullBooleanArg: $a) } }",
            None,
        ),
        (
            "query A($a: Boolean = null) \
             { arguments { nonNullBooleanArgField(nonNullBooleanArg: $a) } }",
            position,
        ),
        // In a fragment, for each operation that uses it.
        (
            "query A($a: Boolean) { arguments { ...F } } query B($a: Int) { arguments { ...F } } \
             fragment F on Arguments { booleanArgField(booleanArg: $a) }",
            position,
        ),
        // In a directive.
        (
            "query A($a: Boolean) { dog { name @skip(if: $a) } }",
            position,
        ),
    ]);
}

/// Section 4, for each kind of type: "must return null for any other kind", and
/// what is not null for its own.
#[test]
fn introspection_of_each_kind() {
    const QUERY: &str = "{ __schema { types { ...T } } }
        fragment T on __Type {
            kind name description specifiedByURL isOneOf ofType { name }
            fields(includeDeprecated: true) { name args { name } }
            interfaces { name kind } possibleTypes { name kind }
            enumValues(includeDeprecated: true) { name }
            inputFields(includeDeprecated: true) { name type { kind } }
        }";
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let ask = |query: &str| {
        let response = runtime.block_on(schema(PETS).execute(query));
        assert_eq!(response.errors, [], "{query}");
        serde_json::to_value(response.data).unwrap()
    };
    let answer = ask(QUERY);
    let types = answer["__schema"]["types"].as_array().unwrap();
    let mut kinds = Vec::new();
    for of in types {
        let kind = of["kind"].as_str().unwrap();
        kinds.push(kind);
        assert!(of["name"].is_string(), "{of}");
        let own: &[&str] = match kind {
            "SCALAR" => &[],
            "OBJECT" => &["fields", "interfaces"],
            "INTERFACE" => &["fields", "interfaces", "possibleTypes"],
            "UNION" => &["possibleTypes"],
            "ENUM" => &["enumValues"],
            "INPUT_OBJECT" => &["inputFields", "isOneOf"],
            _ => unreachable!("{of}"),
        };
        for name in [
            "fields",
            "interfaces",
            "possibleTypes",
            "enumValues",
            "inputFields",
            "isOneOf",
            "ofType",
            "specifiedByURL",
        ] {
            let may_be_there = name == "specifiedByURL" && kind == "SCALAR";
            assert!(
                of[name].is_null() != own.contains(&name) || may_be_there,
                "{name}: {of}"
            );
        }
        // "Any names starting with __ are reserved", and are not in the list.
        for field in of["fields"].as_array().into_iter().flatten() {
            assert!(!field["name"].as_str().unwrap().starts_with("__"), "{of}");
            assert!(field["args"].is_array(), "{of}");
        }
        for possible in of["possibleTypes"].as_array().into_iter().flatten() {
            assert_eq!(possible["kind"], "OBJECT", "{of}");
        }
    }
    kinds.sort_unstable();
    kinds.dedup();
    assert_eq!(
        kinds,
        [
            "ENUM",
            "INPUT_OBJECT",
            "INTERFACE",
            "OBJECT",
            "SCALAR",
            "UNION"
        ]
    );
    let named = |name: &str| types.iter().find(|of| of["name"] == name).unwrap();
    assert_eq!(named("PetInput")["isOneOf"], true);
    assert_eq!(named("CatInput")["isOneOf"], false);
    // Interfaces that an interface implements, and all that a type implements.
    assert_eq!(named("Resource")["interfaces"][0]["name"], "Node");
    assert_eq!(named("File")["interfaces"].as_array().unwrap().len(), 2);
    assert_eq!(named("Node")["possibleTypes"].as_array().unwrap().len(), 1);

    // The types that wrap another, which have no name.
    let answer = ask(r#"{ __type(name: "Mutation") { fields { args { type {
            ...W ofType { ...W ofType { ...W ofType { ...W } } }
        } } } } }
        fragment W on __Type {
            kind name description specifiedByURL isOneOf fields { name } interfaces { name }
            possibleTypes { name } enumValues { name } inputFields { name }
        }"#);
    let mut of = &answer["__type"]["fields"][1]["args"][0]["type"];
    for kind in ["NON_NULL", "LIST", "NON_NULL"] {
        for (name, value) in of.as_object().unwrap() {
            match &**name {
                "kind" => assert_eq!(value, kind),
                "ofType" => assert!(value.is_object(), "{of}"),
                _ => assert!(value.is_null(), "{name}: {of}"),
            }
        }
        of = &of["ofType"];
    }
    assert_eq!(of["name"], "PetInput");
}

/// The three fields that are there without being in a type.
#[test]
fn meta_fields() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    for (query, expected) in [
        (
            r#"{ __type(name: "Nothing") { name } }"#,
            r#"{"__type":null}"#,
        ),
        (
            r#"{ __typename __type(name: "Cat") { __typename kind } }"#,
            r#"{"__typename":"Query","__type":{"__typename":"__Type","kind":"OBJECT"}}"#,
        ),
        ("mutation { __typename }", r#"{"__typename":"Mutation"}"#),
        (
            "{ __schema { __typename queryType { name } mutationType { name } \
             subscriptionType { name } } }",
            r#"{"__schema":{"__typename":"__Schema","queryType":{"name":"Query"},"mutationType":{"name":"Mutation"},"subscriptionType":{"name":"Subscription"}}}"#,
        ),
    ] {
        let response = runtime.block_on(schema(PETS).execute(query));
        assert_eq!(response.errors, [], "{query}");
        assert_eq!(serde_json::to_string(&response.data).unwrap(), expected);
    }
    check(&[
        (
            "mutation { __schema { queryType { name } } }",
            Some("__schema"),
        ),
        (
            "{ dog { __schema { queryType { name } } } }",
            Some("__schema"),
        ),
        ("subscription { __typename }", Some("__typename")),
        (r#"{ __type { name } }"#, Some("name")),
    ]);
}
