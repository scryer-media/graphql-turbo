// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! A schema made at run time answers as the same one of Rust types does, byte for byte.

#![cfg(feature = "dynamic-schema")]

use futures_util::StreamExt;
use graphql_turbo::{
    Response, ScalarType, Value,
    dynamic::{
        Enum, Field, FieldFuture, FieldValue, InputObject, InputValue, Interface, InterfaceField,
        ListAccessor, Object, ObjectAccessor, ResolverContext, Scalar, Schema, Subscription,
        SubscriptionField, SubscriptionFieldFuture, TypeRef, Union, ValueAccessor,
    },
};

#[allow(dead_code)]
#[path = "support/hostile.rs"]
mod hostile;
#[allow(dead_code)]
#[path = "support/hostile_schema.rs"]
mod hostile_schema;

use hostile::Document;
use hostile_schema::{Item, Other, Work, check_short};

fn int(value: Option<ValueAccessor<'_>>) -> i32 {
    let value = value.and_then(|value| value.i64().ok());
    value.and_then(|value| value.try_into().ok()).unwrap()
}

/// How many values there are below so many levels of lists.
fn count_in(list: &ListAccessor<'_>, levels: usize) -> usize {
    if levels == 0 {
        return list.len();
    }
    list.iter()
        .map(|item| count_in(&item.list().unwrap(), levels - 1))
        .sum()
}

/// As `Filter::count` does.
fn count_filter(filter: &ObjectAccessor<'_>) -> usize {
    let list = |name| match filter.get(name) {
        Some(value) if !value.is_null() => Some(value.list().unwrap()),
        _ => None,
    };
    let is_there = |name| filter.get(name).is_some_and(|value| !value.is_null());
    let ids = list("ids").map_or(0, |ids| count_in(&ids, 1));
    let and = list("and").map_or(0, |and| {
        and.iter()
            .map(|filter| count_filter(&filter.object().unwrap()))
            .sum()
    });
    let others = usize::from(is_there("kind")) + usize::from(is_there("short"));
    1 + ids + and + others + list("tags").unwrap().len()
}

fn item(id: i32) -> FieldValue<'static> {
    FieldValue::owned_any(Item::new(id))
}

fn items<'a>(ctx: &ResolverContext<'a>) -> FieldFuture<'a> {
    Work::called(ctx, 1);
    let items = Item::list(int(ctx.args.get("count")));
    let items = items.into_iter().map(FieldValue::owned_any);
    FieldFuture::Value(Some(FieldValue::list(items)))
}

/// What is given for an argument, unless that is null.
fn given(ctx: &ResolverContext<'_>, name: &str) -> Option<Value> {
    let value = ctx.args.get(name)?.as_value().clone();
    (value != Value::Null).then_some(value)
}

fn id_of(ctx: &ResolverContext<'_>) -> i32 {
    ctx.parent_value.try_downcast_ref::<Item>().unwrap().id
}

fn count_argument(default: i32) -> InputValue {
    InputValue::new("count", TypeRef::named_nn(TypeRef::INT)).default_value(default)
}

/// A list of lists, and so on, of what is not null.
fn lists_of(name: &str, levels: usize) -> TypeRef {
    let named = TypeRef::named_nn(name);
    (0..levels).fold(named, |inner, _| {
        TypeRef::NonNull(Box::new(TypeRef::List(Box::new(inner))))
    })
}

fn nullable(ty: TypeRef) -> TypeRef {
    match ty {
        TypeRef::NonNull(inner) => *inner,
        ty => ty,
    }
}

fn item_type() -> Object {
    let int_nn = || TypeRef::named_nn(TypeRef::INT);
    Object::new("Item")
        .implement("Named")
        .field(Field::new("id", int_nn(), |ctx| {
            FieldFuture::from_value(Some(id_of(&ctx).into()))
        }))
        .field(Field::new(
            "name",
            TypeRef::named_nn(TypeRef::STRING),
            |ctx| {
                let item = ctx.parent_value.try_downcast_ref::<Item>().unwrap();
                FieldFuture::from_value(Some(item.name.clone().into()))
            },
        ))
        .field(Field::new("item", TypeRef::named("Item"), |ctx| {
            Work::called(&ctx, 0);
            FieldFuture::Value(Some(item(id_of(&ctx).wrapping_add(1))))
        }))
        .field(
            Field::new("items", TypeRef::named_nn_list_nn("Item"), |ctx| {
                items(&ctx)
            })
            .argument(count_argument(2)),
        )
        .field(
            Field::new("sum", int_nn(), |ctx| {
                let numbers = ctx.args.get("numbers").unwrap().list().unwrap();
                Work::called(&ctx, numbers.len());
                let numbers = numbers.iter().map(|number| int(Some(number)));
                FieldFuture::from_value(Some(numbers.fold(0, i32::wrapping_add).into()))
            })
            .argument(InputValue::new("numbers", lists_of(TypeRef::INT, 1))),
        )
        .field(Field::new("broken", TypeRef::named(TypeRef::INT), |ctx| {
            Work::called(&ctx, 0);
            FieldFuture::new(async { Err::<Option<Value>, _>("no".into()) })
        }))
        .field(Field::new("later", int_nn(), |ctx| {
            FieldFuture::new(async move {
                Work::called(&ctx, 0);
                tokio::task::yield_now().await;
                Ok(Some(Value::from(id_of(&ctx))))
            })
        }))
        .field(
            Field::new("together", int_nn(), |ctx| {
                Work::called(&ctx, 1);
                let sum = id_of(&ctx).wrapping_add(int(ctx.args.get("by")));
                FieldFuture::from_value(Some(sum.into()))
            })
            .argument(InputValue::new("by", int_nn()).default_value(1)),
        )
        .field(
            Field::new("text", TypeRef::named("Short"), |ctx| {
                let of = given(&ctx, "of");
                Work::called(&ctx, usize::from(of.is_some()));
                FieldFuture::from_value(of)
            })
            .argument(InputValue::new("of", TypeRef::named("Short"))),
        )
        .field(Field::new("thing", TypeRef::named_nn("Thing"), |ctx| {
            Work::called(&ctx, 0);
            FieldFuture::Value(Some(FieldValue::owned_any(Other::new()).with_type("Other")))
        }))
}

fn other_type() -> Object {
    Object::new("Other")
        .implement("Named")
        .field(Field::new(
            "name",
            TypeRef::named_nn(TypeRef::STRING),
            |ctx| {
                let other = ctx.parent_value.try_downcast_ref::<Other>().unwrap();
                FieldFuture::from_value(Some(other.name.clone().into()))
            },
        ))
        .field(Field::new(
            "size",
            TypeRef::named_nn(TypeRef::FLOAT),
            |ctx| {
                let other = ctx.parent_value.try_downcast_ref::<Other>().unwrap();
                FieldFuture::from_value(Some(other.size.to_value()))
            },
        ))
}

fn query_type() -> Object {
    let int_nn = || TypeRef::named_nn(TypeRef::INT);
    Object::new("Query")
        .field(Field::new("item", TypeRef::named("Item"), |ctx| {
            Work::called(&ctx, 0);
            FieldFuture::Value(Some(item(1)))
        }))
        .field(
            Field::new("items", TypeRef::named_nn_list_nn("Item"), |ctx| {
                items(&ctx)
            })
            .argument(count_argument(2)),
        )
        .field(Field::new(
            "things",
            TypeRef::named_nn_list_nn("Thing"),
            |ctx| {
                Work::called(&ctx, 0);
                let other = FieldValue::owned_any(Other::new()).with_type("Other");
                FieldFuture::Value(Some(FieldValue::list([item(1).with_type("Item"), other])))
            },
        ))
        .field(Field::new(
            "named",
            TypeRef::named_nn_list_nn("Named"),
            |ctx| {
                Work::called(&ctx, 0);
                let other = FieldValue::owned_any(Other::new()).with_type("Other");
                FieldFuture::Value(Some(FieldValue::list([other, item(2).with_type("Item")])))
            },
        ))
        .field(Field::new("ahead", TypeRef::named_nn("Item"), |ctx| {
            Work::called(&ctx, 0);
            let below = ctx.look_ahead().field("a0").field("item");
            let below = below.selection_fields().len() + ctx.look_ahead().selection_fields().len();
            FieldFuture::Value(Some(item(below.min(1) as i32)))
        }))
        .field(
            Field::new("count", int_nn(), |ctx| {
                let filter = ctx.args.get("filter").unwrap().object().unwrap();
                let count = count_filter(&filter);
                Work::called(&ctx, count);
                let sum = int(filter.get("limit")).wrapping_add(count as i32);
                FieldFuture::from_value(Some(sum.into()))
            })
            .argument(InputValue::new("filter", TypeRef::named_nn("Filter"))),
        )
        .field(
            Field::new("nested", int_nn(), |ctx| {
                let count = count_in(&ctx.args.get("lists").unwrap().list().unwrap(), 3);
                Work::called(&ctx, count);
                FieldFuture::from_value(Some((count as i32).into()))
            })
            .argument(InputValue::new("lists", lists_of(TypeRef::INT, 4))),
        )
        .field(
            Field::new("number", TypeRef::named(TypeRef::FLOAT), |ctx| {
                Work::called(&ctx, 2);
                let number = given(&ctx, "float").or(given(&ctx, "int"));
                let number = number.and_then(|number| f64::parse(number).ok());
                FieldFuture::from_value(number.map(|number| number.to_value()))
            })
            .argument(InputValue::new("int", TypeRef::named(TypeRef::INT)))
            .argument(InputValue::new("float", TypeRef::named(TypeRef::FLOAT))),
        )
        .field(
            Field::new("short", TypeRef::named_nn("Short"), |ctx| {
                Work::called(&ctx, 1);
                FieldFuture::from_value(given(&ctx, "of"))
            })
            .argument(InputValue::new("of", TypeRef::named_nn("Short"))),
        )
        .field(
            Field::new("kind", TypeRef::named_nn("Kind"), |ctx| {
                Work::called(&ctx, 1);
                FieldFuture::from_value(given(&ctx, "of"))
            })
            .argument(InputValue::new("of", TypeRef::named_nn("Kind"))),
        )
}

fn schema() -> Schema {
    let filter = InputObject::new("Filter")
        .field(InputValue::new("ids", nullable(lists_of(TypeRef::INT, 2))))
        .field(InputValue::new("and", TypeRef::named_nn_list("Filter")))
        .field(InputValue::new("limit", TypeRef::named_nn(TypeRef::INT)).default_value(3))
        .field(InputValue::new("tags", lists_of(TypeRef::STRING, 1)).default_value(vec!["a"]))
        .field(InputValue::new("kind", TypeRef::named("Kind")))
        .field(InputValue::new("short", TypeRef::named("Short")));
    let ticks = SubscriptionField::new("ticks", TypeRef::named_nn("Item"), |ctx| {
        Work::called(&ctx, 1);
        let items = Item::list(int(ctx.args.get("count")));
        let items = items
            .into_iter()
            .map(|item| Ok(FieldValue::owned_any(item)));
        SubscriptionFieldFuture::new(async move { Ok(futures_util::stream::iter(items)) })
    })
    .argument(count_argument(3));
    let named = InterfaceField::new("name", TypeRef::named_nn(TypeRef::STRING));
    let thing = Union::new("Thing")
        .possible_type("Item")
        .possible_type("Other");
    let builder = Schema::build("Query", None, Some("Subscription"))
        .register(query_type())
        .register(item_type())
        .register(other_type())
        .register(Subscription::new("Subscription").field(ticks))
        .register(Interface::new("Named").field(named))
        .register(thing)
        .register(filter)
        .register(Enum::new("Kind").item("SMALL").item("LARGE"))
        .register(Scalar::new("Short").validator(check_short));
    with_limits!(builder).finish().unwrap()
}

fn written(responses: &[Response]) -> Vec<String> {
    let written = responses.iter().map(serde_json::to_string);
    written.map(Result::unwrap).collect()
}

async fn both(document: &Document) -> [(Vec<String>, Work); 2] {
    let (of_types, of_names) = (hostile_schema::schema(), schema());
    let works = [Work::default(), Work::default()];
    let requests = works
        .clone()
        .map(|work| document.request().data::<Work>(work));
    let [one, other] = requests;
    let (one, other) = if document.is_subscription() {
        (
            of_types.execute_stream(one).collect().await,
            of_names.execute_stream(other).collect().await,
        )
    } else {
        (
            vec![of_types.execute(one).await],
            vec![of_names.execute(other).await],
        )
    };
    let [work, other_work] = works;
    [(written(&one), work), (written(&other), other_work)]
}

#[test]
fn the_schemas_are_the_same() {
    assert_eq!(hostile_schema::schema().sdl(), schema().sdl());
}

#[tokio::test]
async fn the_responses_are_the_same() {
    for document in hostile::documents() {
        let [(of_types, _), (of_names, _)] = both(&document).await;
        let place = format!("{} {}", document.shape, document.size);
        assert_eq!(of_types.len(), of_names.len(), "{place}");
        for (one, other) in of_types.iter().zip(&of_names) {
            assert_eq!(one, other, "{place}: {}", document.query);
        }
    }
}

/// Each kind of field, on both kinds of schema, with what the response is to be.
mod kinds_of_fields {
    use std::sync::{Arc, Mutex};

    use graphql_turbo::{
        ComplexObject, Context, EmptySubscription, Executor, Guard, Interface, Object, Request,
        Result, Schema, SimpleObject, Union, ValidationMode, Value,
        dynamic::{self, Field, FieldFuture, FieldValue, InterfaceField, TypeRef},
    };
    use tokio::task::yield_now;

    /// The resolvers that ran, in their order.
    #[derive(Clone, Default)]
    struct Ran(Arc<Mutex<Vec<&'static str>>>);

    impl Ran {
        fn add(ctx: &Context<'_>, name: &'static str) {
            ctx.data_unchecked::<Self>().0.lock().unwrap().push(name);
        }
    }

    fn refuse(_: &Context<'_>) -> Result<()> {
        Err("no".into())
    }

    fn nobody(_: &Context<'_>) -> bool {
        false
    }

    struct Refuse;

    impl Guard for Refuse {
        async fn check(&self, ctx: &Context<'_>) -> Result<()> {
            refuse(ctx)
        }
    }

    struct Leaf {
        name: String,
    }

    #[Object]
    impl Leaf {
        async fn name(&self) -> &String {
            &self.name
        }
    }

    impl Leaf {
        fn new() -> Self {
            let name = "a \"leaf\"\n".into();
            Self { name }
        }
    }

    #[derive(Interface)]
    #[graphql(field(name = "name", ty = "&String"))]
    enum Named {
        Leaf(Leaf),
    }

    #[derive(Union)]
    enum Thing {
        Leaf(Leaf),
    }

    #[derive(SimpleObject)]
    #[graphql(complex)]
    struct Kinds {
        held: i32,
        #[graphql(guard = "Refuse")]
        held_refused: Option<i32>,
    }

    #[ComplexObject]
    impl Kinds {
        fn called(&self) -> i32 {
            2
        }

        #[graphql(guard = "Refuse")]
        fn called_refused(&self, ctx: &Context<'_>) -> Option<i32> {
            Ran::add(ctx, "called");
            Some(2)
        }

        async fn waits(&self) -> i32 {
            yield_now().await;
            3
        }

        #[graphql(guard = "Refuse")]
        async fn waits_refused(&self, ctx: &Context<'_>) -> Option<i32> {
            Ran::add(ctx, "waits");
            Some(3)
        }

        async fn leaf(&self) -> Leaf {
            Leaf::new()
        }

        #[graphql(guard = "Refuse")]
        async fn leaf_refused(&self, ctx: &Context<'_>) -> Option<Leaf> {
            Ran::add(ctx, "leaf");
            Some(Leaf::new())
        }

        async fn leaves(&self) -> Vec<Option<Leaf>> {
            vec![Some(Leaf::new()), None]
        }

        #[graphql(guard = "Refuse")]
        async fn leaves_refused(&self, ctx: &Context<'_>) -> Option<Vec<Leaf>> {
            Ran::add(ctx, "leaves");
            Some(Vec::new())
        }

        async fn lists(&self) -> Vec<Vec<i32>> {
            vec![vec![1, 2], Vec::new()]
        }

        async fn named(&self) -> Named {
            Named::Leaf(Leaf::new())
        }

        #[graphql(guard = "Refuse")]
        async fn named_refused(&self, ctx: &Context<'_>) -> Option<Named> {
            Ran::add(ctx, "named");
            Some(Named::Leaf(Leaf::new()))
        }

        async fn thing(&self) -> Thing {
            Thing::Leaf(Leaf::new())
        }

        #[graphql(guard = "Refuse")]
        async fn thing_refused(&self, ctx: &Context<'_>) -> Option<Thing> {
            Ran::add(ctx, "thing");
            Some(Thing::Leaf(Leaf::new()))
        }

        #[graphql(guard = "Refuse")]
        async fn sure_refused(&self, ctx: &Context<'_>) -> i32 {
            Ran::add(ctx, "sure");
            4
        }

        #[graphql(visible = "nobody")]
        async fn hidden(&self) -> i32 {
            5
        }
    }

    struct Query;

    #[Object]
    impl Query {
        async fn kinds(&self) -> Option<Kinds> {
            Some(Kinds {
                held: 1,
                held_refused: Some(1),
            })
        }
    }

    struct Mutation;

    #[Object]
    impl Mutation {
        async fn first(&self, ctx: &Context<'_>) -> i32 {
            Ran::add(ctx, "first");
            yield_now().await;
            Ran::add(ctx, "first is done");
            1
        }

        async fn second(&self, ctx: &Context<'_>) -> i32 {
            Ran::add(ctx, "second");
            2
        }

        #[graphql(guard = "Refuse")]
        async fn refused(&self, ctx: &Context<'_>) -> Option<i32> {
            Ran::add(ctx, "refused");
            Some(3)
        }
    }

    type Made = fn() -> FieldValue<'static>;

    fn leaf() -> FieldValue<'static> {
        FieldValue::owned_any(Leaf::new())
    }

    fn typed_leaf() -> FieldValue<'static> {
        leaf().with_type("Leaf")
    }

    fn at_once(name: &str, ty: TypeRef, make: Made) -> Field {
        Field::new(name, ty, move |_| FieldFuture::Value(Some(make())))
    }

    fn refused(name: &str, ty: TypeRef, ran: &'static str) -> Field {
        let field = Field::new(name, ty, move |ctx| {
            Ran::add(&ctx, ran);
            FieldFuture::Value(None)
        });
        field.guard(refuse)
    }

    fn in_turn(name: &'static str, ran: [&'static str; 2], number: i32) -> Field {
        Field::new(name, TypeRef::named_nn(TypeRef::INT), move |ctx| {
            FieldFuture::new(async move {
                Ran::add(&ctx, ran[0]);
                yield_now().await;
                if !ran[1].is_empty() {
                    Ran::add(&ctx, ran[1]);
                }
                Ok(Some(Value::from(number)))
            })
        })
    }

    fn of_names() -> dynamic::Schema {
        build().finish().unwrap()
    }

    fn build() -> dynamic::SchemaBuilder {
        let int = || TypeRef::named_nn(TypeRef::INT);
        let ints = TypeRef::named_nn_list_nn(TypeRef::INT);
        let lists = TypeRef::NonNull(Box::new(TypeRef::List(Box::new(ints))));
        let string = || TypeRef::named_nn(TypeRef::STRING);
        let kinds = dynamic::Object::new("Kinds")
            .field(at_once("held", int(), || FieldValue::value(1)))
            .field(refused("heldRefused", TypeRef::named(TypeRef::INT), "held"))
            .field(at_once("called", int(), || FieldValue::value(2)))
            .field(refused(
                "calledRefused",
                TypeRef::named(TypeRef::INT),
                "called",
            ))
            .field(Field::new("waits", int(), |_| {
                FieldFuture::new(async {
                    yield_now().await;
                    Ok(Some(Value::from(3)))
                })
            }))
            .field(refused(
                "waitsRefused",
                TypeRef::named(TypeRef::INT),
                "waits",
            ))
            .field(at_once("leaf", TypeRef::named_nn("Leaf"), leaf))
            .field(refused("leafRefused", TypeRef::named("Leaf"), "leaf"))
            .field(at_once("leaves", TypeRef::named_list_nn("Leaf"), || {
                FieldValue::list([leaf(), FieldValue::NULL])
            }))
            .field(refused(
                "leavesRefused",
                TypeRef::named_nn_list("Leaf"),
                "leaves",
            ))
            .field(at_once("lists", lists, || {
                let inner = [FieldValue::value(1), FieldValue::value(2)];
                FieldValue::list([
                    FieldValue::list(inner),
                    FieldValue::value(Value::List(Vec::new())),
                ])
            }))
            .field(at_once("named", TypeRef::named_nn("Named"), typed_leaf))
            .field(refused("namedRefused", TypeRef::named("Named"), "named"))
            .field(at_once("thing", TypeRef::named_nn("Thing"), typed_leaf))
            .field(refused("thingRefused", TypeRef::named("Thing"), "thing"))
            .field(refused("sureRefused", int(), "sure"))
            .field(at_once("hidden", int(), || FieldValue::value(5)).visible(nobody));
        let name = Field::new("name", string(), |ctx| {
            let leaf = ctx.parent_value.try_downcast_ref::<Leaf>().unwrap();
            FieldFuture::from_value(Some(leaf.name.clone().into()))
        });
        let query =
            dynamic::Object::new("Query").field(at_once("kinds", TypeRef::named("Kinds"), || {
                FieldValue::owned_any(())
            }));
        let mutation = dynamic::Object::new("Mutation")
            .field(in_turn("first", ["first", "first is done"], 1))
            .field(in_turn("second", ["second", ""], 2))
            .field(refused("refused", TypeRef::named(TypeRef::INT), "refused"));
        dynamic::Schema::build("Query", Some("Mutation"), None)
            .register(query)
            .register(mutation)
            .register(kinds)
            .register(dynamic::Object::new("Leaf").implement("Named").field(name))
            .register(dynamic::Interface::new("Named").field(InterfaceField::new("name", string())))
            .register(dynamic::Union::new("Thing").possible_type("Leaf"))
    }

    /// Runs a query on one of the schemas, and gives the response with what ran for it.
    async fn run(schema: &impl Executor, query: &str) -> (String, Vec<&'static str>) {
        let ran = Ran::default();
        let response = schema.execute(Request::new(query).data(ran.clone())).await;
        let written = serde_json::to_string(&response).unwrap();
        let ran = std::mem::take(&mut *ran.0.lock().unwrap());
        (written, ran)
    }

    async fn check(query: &str, expected: &str, ran: &[&str]) {
        let of_types = Schema::new(Query, Mutation, EmptySubscription).unwrap();
        for (kind, (response, those)) in [
            ("types", run(&of_types, query).await),
            ("names", run(&of_names(), query).await),
        ] {
            assert_eq!(response, expected, "{kind}: {query}");
            assert_eq!(those, ran, "{kind}: {query}");
        }
    }

    #[tokio::test]
    async fn each_has_its_value() {
        const LEAF: &str = r#"{"name":"a \"leaf\"\n"}"#;
        for (field, value) in [
            ("held", "1"),
            ("called", "2"),
            ("waits", "3"),
            ("leaf { name }", LEAF),
            ("leaves { name }", &format!("[{LEAF},null]")),
            ("lists", "[[1,2],[]]"),
            ("named { name }", LEAF),
            ("named { ... on Leaf { name } }", LEAF),
            ("named { ... on Named { name } }", LEAF),
            ("named { __typename }", r#"{"__typename":"Leaf"}"#),
            ("thing { ... on Leaf { name } }", LEAF),
            ("thing { ... on Named { name } }", LEAF),
            ("thing { __typename }", r#"{"__typename":"Leaf"}"#),
            ("__typename", r#""Kinds""#),
        ] {
            let name = field.split(' ').next().unwrap();
            let query = format!("{{ kinds {{ {field} }} }}");
            let expected = format!(r#"{{"data":{{"kinds":{{"{name}":{value}}}}}}}"#);
            check(&query, &expected, &[]).await;
        }
    }

    #[tokio::test]
    async fn a_guard_that_refuses_stops_the_resolver() {
        for field in [
            "heldRefused",
            "calledRefused",
            "waitsRefused",
            "leafRefused { name }",
            "leavesRefused { name }",
            "namedRefused { name }",
            "thingRefused { __typename }",
        ] {
            let name = field.split(' ').next().unwrap();
            let query = format!("{{ kinds {{ {field} held }} }}");
            let expected = format!(
                r#"{{"errors":[{{"message":"no","locations":[{{"line":1,"column":11}}],"path":["kinds","{name}"]}}],"data":{{"kinds":{{"{name}":null,"held":1}}}}}}"#
            );
            check(&query, &expected, &[]).await;
        }
        // The object it is in is null, as this field cannot be.
        check(
            "{ kinds { held sureRefused } }",
            r#"{"errors":[{"message":"no","locations":[{"line":1,"column":16}],"path":["kinds","sureRefused"]}],"data":{"kinds":null}}"#,
            &[],
        )
        .await;
    }

    #[tokio::test]
    async fn what_is_skipped_does_not_run() {
        for field in [
            "held",
            "sureRefused",
            "waitsRefused",
            "leafRefused { name }",
            "... on Kinds { sureRefused }",
        ] {
            for (field, directive) in [(field, "@skip(if: true)"), (field, "@include(if: false)")] {
                let field = match field.split_once(" {") {
                    Some((name, inner)) => format!("{name} {directive} {{{inner}"),
                    None => format!("{field} {directive}"),
                };
                let query = format!("{{ kinds {{ {field} called @skip(if: false) }} }}");
                check(&query, r#"{"data":{"kinds":{"called":2}}}"#, &[]).await;
            }
        }
    }

    #[tokio::test]
    async fn the_fields_of_a_mutation_run_in_turn() {
        check(
            "mutation { first second a: first }",
            r#"{"data":{"first":1,"second":2,"a":1}}"#,
            &["first", "first is done", "second", "first", "first is done"],
        )
        .await;
        check(
            "mutation { refused second }",
            r#"{"errors":[{"message":"no","locations":[{"line":1,"column":12}],"path":["refused"]}],"data":{"refused":null,"second":2}}"#,
            &["second"],
        )
        .await;
    }

    /// Nothing refuses it before it runs then.
    #[tokio::test]
    async fn an_unknown_field_is_null_if_the_checks_are_fast() {
        let query = "{ kinds { none held } }";
        let expected = r#"{"data":{"kinds":{"none":null,"held":1}}}"#;
        let fast = ValidationMode::Fast;
        let of_types = Schema::build(Query, Mutation, EmptySubscription);
        let of_types = of_types.validation_mode(fast).finish().unwrap();
        assert_eq!(run(&of_types, query).await.0, expected);
        let of_names = build().validation_mode(fast).finish().unwrap();
        assert_eq!(run(&of_names, query).await.0, expected);
    }

    /// It is not shown, and runs all the same.
    #[tokio::test]
    async fn a_field_may_be_hidden() {
        check(
            r#"{ __type(name: "Leaf") { fields { name } } kinds { hidden } }"#,
            r#"{"data":{"__type":{"fields":[{"name":"name"}]},"kinds":{"hidden":5}}}"#,
            &[],
        )
        .await;
        for shown in [
            run(
                &Schema::new(Query, Mutation, EmptySubscription).unwrap(),
                r#"{ __type(name: "Kinds") { fields { name } } }"#,
            )
            .await,
            run(
                &of_names(),
                r#"{ __type(name: "Kinds") { fields { name } } }"#,
            )
            .await,
        ] {
            assert!(shown.0.contains("heldRefused"), "{}", shown.0);
            assert!(!shown.0.contains("hidden"), "{}", shown.0);
        }
    }
}

/// Objects in lists, interfaces and unions, on both kinds of schema, with what the
/// response is to be.
mod shapes {
    use graphql_turbo::{
        Context, EmptyMutation, EmptySubscription, Executor, Guard, Interface, Object, Request,
        Result, Schema, Union,
        dynamic::{self, Field, FieldFuture, FieldValue, InputValue, InterfaceField, TypeRef},
    };
    use tokio::task::yield_now;

    fn refuse(_: &Context<'_>) -> Result<()> {
        Err("no".into())
    }

    struct Refuse;

    impl Guard for Refuse {
        async fn check(&self, ctx: &Context<'_>) -> Result<()> {
            refuse(ctx)
        }
    }

    struct Dog;

    #[Object]
    impl Dog {
        async fn name(&self) -> &'static str {
            "Rex"
        }

        async fn barks(&self) -> bool {
            true
        }

        #[graphql(guard = "Refuse")]
        async fn refused(&self) -> Option<i32> {
            unreachable!("its guard refuses")
        }
    }

    struct Cat;

    #[Object]
    impl Cat {
        async fn name(&self) -> &'static str {
            "Tom"
        }

        async fn lives(&self) -> i32 {
            9
        }
    }

    #[derive(Interface)]
    #[graphql(field(name = "name", ty = "&'static str"))]
    enum Animal {
        Dog(Dog),
        Cat(Cat),
    }

    #[derive(Union)]
    enum Pet {
        Dog(Dog),
        Cat(Cat),
    }

    /// The one with the number 1 has no number to show.
    struct Item(i32);

    impl Item {
        fn number(&self) -> Result<i32> {
            if self.0 == 1 {
                return Err("none".into());
            }
            Ok(self.0)
        }
    }

    #[Object]
    impl Item {
        #[graphql(name = "number")]
        async fn at_once(&self) -> Result<i32> {
            self.number()
        }

        async fn late(&self) -> Result<i32> {
            yield_now().await;
            self.number()
        }

        async fn maybe(&self) -> Result<Option<i32>> {
            self.number().map(Some)
        }
    }

    const ITEMS: [i32; 3] = [0, 1, 2];

    struct Lists;

    #[Object]
    impl Lists {
        async fn any(&self) -> Vec<Option<Item>> {
            ITEMS.into_iter().map(|at| Some(Item(at))).collect()
        }

        async fn sure(&self) -> Option<Vec<Item>> {
            Some(ITEMS.into_iter().map(Item).collect())
        }

        async fn all_sure(&self) -> Vec<Item> {
            ITEMS.into_iter().map(Item).collect()
        }

        async fn inner(&self) -> Vec<Option<Vec<Item>>> {
            ITEMS.into_iter().map(|at| Some(vec![Item(at)])).collect()
        }

        async fn inner_sure(&self) -> Option<Vec<Vec<Item>>> {
            Some(ITEMS.into_iter().map(|at| vec![Item(at)]).collect())
        }
    }

    struct Query;

    #[Object]
    impl Query {
        async fn animals(&self) -> Vec<Animal> {
            vec![Animal::Dog(Dog), Animal::Cat(Cat)]
        }

        async fn pets(&self) -> Vec<Pet> {
            vec![Pet::Dog(Dog), Pet::Cat(Cat)]
        }

        async fn lists(&self) -> Option<Lists> {
            Some(Lists)
        }

        #[graphql(complexity = "count as usize * child_complexity + 3")]
        async fn many(&self, #[graphql(default = 2)] count: i32) -> Vec<Item> {
            (0..count).map(|_| Item(0)).collect()
        }
    }

    fn at_once(name: &str, ty: TypeRef, make: fn() -> FieldValue<'static>) -> Field {
        Field::new(name, ty, move |_| FieldFuture::Value(Some(make())))
    }

    fn item(number: i32) -> FieldValue<'static> {
        FieldValue::owned_any(Item(number))
    }

    fn list_of(ty: TypeRef) -> TypeRef {
        TypeRef::List(Box::new(ty))
    }

    fn sure(ty: TypeRef) -> TypeRef {
        TypeRef::NonNull(Box::new(ty))
    }

    /// A field that has a number, or an error.
    fn number(name: &str, ty: TypeRef, waits: bool) -> Field {
        Field::new(name, ty, move |ctx| {
            FieldFuture::new(async move {
                if waits {
                    yield_now().await;
                }
                let item = ctx.parent_value.try_downcast_ref::<Item>()?;
                item.number().map(|number| Some(FieldValue::value(number)))
            })
        })
    }

    fn animals() -> FieldValue<'static> {
        FieldValue::list([
            FieldValue::NULL.with_type("Dog"),
            FieldValue::NULL.with_type("Cat"),
        ])
    }

    fn build() -> dynamic::SchemaBuilder {
        let int = || TypeRef::named_nn(TypeRef::INT);
        let name = || TypeRef::named_nn(TypeRef::STRING);
        let dog = dynamic::Object::new("Dog")
            .implement("Animal")
            .field(at_once("name", name(), || FieldValue::value("Rex")))
            .field(at_once(
                "barks",
                TypeRef::named_nn(TypeRef::BOOLEAN),
                || FieldValue::value(true),
            ))
            .field(
                at_once("refused", TypeRef::named(TypeRef::INT), || {
                    unreachable!("its guard refuses")
                })
                .guard(refuse),
            );
        let cat = dynamic::Object::new("Cat")
            .implement("Animal")
            .field(at_once("name", name(), || FieldValue::value("Tom")))
            .field(at_once("lives", int(), || FieldValue::value(9)));
        let items = dynamic::Object::new("Item")
            .field(number("number", int(), false))
            .field(number("late", int(), true))
            .field(number("maybe", TypeRef::named(TypeRef::INT), false));
        let one = || TypeRef::named_nn("Item");
        let lists = dynamic::Object::new("Lists")
            .field(at_once("any", TypeRef::named_list_nn("Item"), || {
                FieldValue::list(ITEMS.map(item))
            }))
            .field(at_once("sure", list_of(one()), || {
                FieldValue::list(ITEMS.map(item))
            }))
            .field(at_once("allSure", sure(list_of(one())), || {
                FieldValue::list(ITEMS.map(item))
            }))
            .field(at_once("inner", sure(list_of(list_of(one()))), || {
                FieldValue::list(ITEMS.map(|at| FieldValue::list([item(at)])))
            }))
            .field(at_once("innerSure", list_of(sure(list_of(one()))), || {
                FieldValue::list(ITEMS.map(|at| FieldValue::list([item(at)])))
            }));
        let many = Field::new("many", TypeRef::named_nn_list_nn("Item"), |ctx| {
            FieldFuture::new(async move {
                let count = ctx.args.try_get("count")?.i64()?;
                Ok(Some(FieldValue::list((0..count).map(|_| item(0)))))
            })
        })
        .argument(InputValue::new("count", int()).default_value(2))
        .complexity(|args, child| {
            let count = args.get("count").and_then(|count| count.u64().ok());
            usize::try_from(count.unwrap_or(0)).unwrap() * child + 3
        });
        let query = dynamic::Object::new("Query")
            .field(at_once(
                "animals",
                TypeRef::named_nn_list_nn("Animal"),
                animals,
            ))
            .field(at_once("pets", TypeRef::named_nn_list_nn("Pet"), animals))
            .field(at_once("lists", TypeRef::named("Lists"), || {
                FieldValue::owned_any(())
            }))
            .field(many);
        dynamic::Schema::build("Query", None, None)
            .register(query)
            .register(dog)
            .register(cat)
            .register(items)
            .register(lists)
            .register(dynamic::Interface::new("Animal").field(InterfaceField::new("name", name())))
            .register(
                dynamic::Union::new("Pet")
                    .possible_type("Dog")
                    .possible_type("Cat"),
            )
    }

    async fn run(schema: &impl Executor, query: &str) -> String {
        let response = schema.execute(Request::new(query)).await;
        serde_json::to_string(&response).unwrap()
    }

    async fn check(query: &str, expected: &str) {
        let of_types = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
        assert_eq!(run(&of_types, query).await, expected, "types: {query}");
        let of_names = build().finish().unwrap();
        assert_eq!(run(&of_names, query).await, expected, "names: {query}");
    }

    #[tokio::test]
    async fn a_fragment_is_for_the_objects_of_its_type() {
        for field in ["animals", "pets"] {
            for (selected, dog, cat) in [
                (
                    "... on Dog { name barks }",
                    r#""name":"Rex","barks":true"#,
                    "",
                ),
                ("... on Cat { lives }", "", r#""lives":9"#),
                (
                    "... on Dog { barks } __typename ... on Cat { lives name }",
                    r#""barks":true,"__typename":"Dog""#,
                    r#""__typename":"Cat","lives":9,"name":"Tom""#,
                ),
                (
                    "... on Animal { name }",
                    r#""name":"Rex""#,
                    r#""name":"Tom""#,
                ),
                ("...named", r#""name":"Rex""#, r#""name":"Tom""#),
                (
                    "...of_dogs ...named",
                    r#""barks":true,"name":"Rex""#,
                    r#""name":"Tom""#,
                ),
                (
                    "... on Animal { ... on Dog { barks } ... { ... on Cat { lives } } }",
                    r#""barks":true"#,
                    r#""lives":9"#,
                ),
                // The same field once, at the place that comes first.
                (
                    "... on Animal { name } ... on Dog { barks name } ...named",
                    r#""name":"Rex","barks":true"#,
                    r#""name":"Tom""#,
                ),
            ] {
                let mut query = format!("{{ {field} {{ {selected} }} }}");
                if selected.contains("...named") {
                    query.push_str(" fragment named on Animal { name }");
                }
                if selected.contains("...of_dogs") {
                    query.push_str(" fragment of_dogs on Dog { barks }");
                }
                let expected = format!(r#"{{"data":{{"{field}":[{{{dog}}},{{{cat}}}]}}}}"#);
                check(&query, &expected).await;
            }
        }
    }

    #[tokio::test]
    async fn a_guard_in_a_fragment_stops_the_resolver() {
        check(
            "{ pets { ... on Dog { refused barks } ... on Cat { lives } } }",
            r#"{"errors":[{"message":"no","locations":[{"line":1,"column":23}],"path":["pets",0,"refused"]}],"data":{"pets":[{"refused":null,"barks":true},{"lives":9}]}}"#,
        )
        .await;
    }

    #[tokio::test]
    async fn a_null_goes_up_to_what_may_be_null() {
        for (list, at, of_list) in [
            ("any", "1", Some("[{F:0},null,{F:2}]")),
            ("sure", "1", Some("null")),
            ("allSure", "1", None),
            ("inner", "1,0", Some("[[{F:0}],null,[{F:2}]]")),
            ("innerSure", "1,0", Some("null")),
        ] {
            for field in ["number", "late"] {
                let query = format!("{{ lists {{ {list} {{ {field} }} }} }}");
                let column = 14 + list.len();
                let lists = match of_list {
                    Some(value) => {
                        let value = value.replace('F', &format!("\"{field}\""));
                        format!("{{\"{list}\":{value}}}")
                    }
                    None => "null".into(),
                };
                let expected = format!(
                    r#"{{"errors":[{{"message":"none","locations":[{{"line":1,"column":{column}}}],"path":["lists","{list}",{at},"{field}"]}}],"data":{{"lists":{lists}}}}}"#
                );
                check(&query, &expected).await;
            }
        }
        check(
            "{ lists { allSure { maybe } } }",
            r#"{"errors":[{"message":"none","locations":[{"line":1,"column":21}],"path":["lists","allSure",1,"maybe"]}],"data":{"lists":{"allSure":[{"maybe":0},{"maybe":null},{"maybe":2}]}}}"#,
        )
        .await;
    }

    /// What a query costs is what it may cost at least.
    #[tokio::test]
    async fn complexity_and_depth_are_counted_alike() {
        const FRAGMENT: &str = "fragment F on Dog { name barks }";
        for (query, complexity, depth) in [
            ("{ lists { any { maybe } } }", 3, 3),
            ("{ animals { name } pets { __typename } }", 3, 2),
            // Two of the default, with one field each, and 3.
            ("{ many { maybe } }", 5, 2),
            ("{ many(count: 4) { number maybe } }", 11, 2),
            ("query($n: Int! = 5) { many(count: $n) { maybe } }", 8, 2),
            (&format!("{{ pets {{ ...F }} }} {FRAGMENT}"), 3, 2),
            (
                "{ pets { ... on Dog { name } ... on Cat { name lives } } }",
                4,
                2,
            ),
        ] {
            for (complexity_limit, depth_limit, refused) in [
                (complexity, depth, None),
                (complexity - 1, depth, Some("Query is too complex.")),
                (complexity, depth - 1, Some("Query is nested too deep.")),
            ] {
                let of_types = Schema::build(Query, EmptyMutation, EmptySubscription)
                    .limit_complexity(complexity_limit)
                    .limit_depth(depth_limit)
                    .finish()
                    .unwrap();
                let of_names = build()
                    .limit_complexity(complexity_limit)
                    .limit_depth(depth_limit)
                    .finish()
                    .unwrap();
                for (kind, response) in [
                    ("types", of_types.execute(query).await),
                    ("names", of_names.execute(query).await),
                ] {
                    let errors: Vec<_> = response.errors.iter().map(|err| &*err.message).collect();
                    let place = format!("{kind}, {complexity_limit}, {depth_limit}: {query}");
                    // One of the items of `lists` has an error of its own.
                    let errors: Vec<_> = errors.into_iter().filter(|err| *err != "none").collect();
                    assert_eq!(errors, Vec::from_iter(refused), "{place}");
                }
            }
        }
    }

    /// The compiler sees to this for a schema of Rust types.
    #[tokio::test]
    async fn a_value_has_to_be_of_one_of_the_types() {
        fn named(ty: &'static str) -> FieldValue<'static> {
            FieldValue::NULL.with_type(ty)
        }
        type Make = fn() -> FieldValue<'static>;
        let cases: [(&str, Make, &str); 8] = [
            (
                "Pet",
                || named("Item"),
                r#"internal: union \"Pet\" does not contain object \"Item\""#,
            ),
            (
                "Pet",
                || named("Rock"),
                r#"internal: union \"Pet\" does not contain object \"Rock\""#,
            ),
            (
                "Pet",
                || named("Pet"),
                r#"internal: union \"Pet\" does not contain object \"Pet\""#,
            ),
            (
                "Pet",
                || item(0),
                r#"internal: invalid value for union \"Pet\", expected \"FieldValue::WithType\""#,
            ),
            (
                "Animal",
                || named("Item"),
                r#"internal: object \"Item\" does not implement interface \"Animal\""#,
            ),
            (
                "Animal",
                || named("Rock"),
                r#"internal: object \"Rock\" does not implement interface \"Animal\""#,
            ),
            (
                "Animal",
                || named("Animal"),
                r#"internal: object \"Animal\" does not implement interface \"Animal\""#,
            ),
            (
                "Animal",
                || item(0),
                r#"internal: invalid value for interface \"Animal\", expected \"FieldValue::WithType\""#,
            ),
        ];
        for (ty, make, message) in cases {
            let query = dynamic::Object::new("Root")
                .field(at_once("one", TypeRef::named(ty), make))
                .field(Field::new("many", TypeRef::named_list(ty), move |_| {
                    FieldFuture::Value(Some(FieldValue::list([named("Dog"), make()])))
                }));
            let mut schema = dynamic::Schema::build("Root", None, None).register(query);
            for object in ["Dog", "Item"] {
                let name = at_once("name", TypeRef::named(TypeRef::STRING), || {
                    FieldValue::value("Rex")
                });
                let object = dynamic::Object::new(object).field(name);
                schema = schema.register(if ty == "Animal" && object.type_name() == "Dog" {
                    object.implement("Animal")
                } else {
                    object
                });
            }
            schema = if ty == "Animal" {
                let name = InterfaceField::new("name", TypeRef::named(TypeRef::STRING));
                schema.register(dynamic::Interface::new("Animal").field(name))
            } else {
                schema.register(dynamic::Union::new("Pet").possible_type("Dog"))
            };
            let schema = schema.finish().unwrap();
            let code = r#""extensions":{"code":"INTERNAL_SERVER_ERROR"}"#;
            assert_eq!(
                run(&schema, "{ one { ... on Dog { name } } }").await,
                format!(
                    r#"{{"errors":[{{"message":"{message}","locations":[{{"line":1,"column":3}}],"path":["one"],{code}}}],"data":{{"one":null}}}}"#
                ),
            );
            assert_eq!(
                run(&schema, "{ many { ... on Dog { name } } }").await,
                format!(
                    r#"{{"errors":[{{"message":"{message}","locations":[{{"line":1,"column":3}}],"path":["many",1],{code}}}],"data":{{"many":[{{"name":"Rex"}},null]}}}}"#
                ),
            );
        }
    }

    /// A null, and nothing at all, where the type says that there is a value.
    #[tokio::test]
    async fn a_null_where_none_may_be_is_an_error() {
        for (ty, at, value) in [
            (
                list_of(TypeRef::named_nn(TypeRef::INT)),
                "\"list\",1",
                "null",
            ),
            (list_of(TypeRef::named(TypeRef::INT)), "", "[1,null]"),
        ] {
            let query = dynamic::Object::new("Root").field(at_once("list", ty, || {
                FieldValue::list([FieldValue::value(1), FieldValue::NULL])
            }));
            let schema = dynamic::Schema::build("Root", None, None).register(query);
            let written = run(&schema.finish().unwrap(), "{ list }").await;
            let data = format!(r#""data":{{"list":{value}}}}}"#);
            let expected = if at.is_empty() {
                format!("{{{data}")
            } else {
                format!(
                    r#"{{"errors":[{{"message":"internal: non-null types require a return value","locations":[{{"line":1,"column":3}}],"path":[{at}],"extensions":{{"code":"INTERNAL_SERVER_ERROR"}}}}],{data}"#
                )
            };
            assert_eq!(written, expected);
        }
    }
}
