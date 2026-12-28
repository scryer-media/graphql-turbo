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
