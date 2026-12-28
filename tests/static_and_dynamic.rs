// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! A schema made at run time answers as the same one of Rust types does, byte for byte.

#![cfg(feature = "dynamic-schema")]

use futures_util::StreamExt;
use graphql_turbo::{
    ErrorCode, Response, ScalarType, Value,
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

/// The first error of a response that got too large, which has no data then. How many of
/// the other errors are kept is up to what was counted until it got too large, and the
/// count of a dynamic schema is a little less.
fn too_large(response: &str) -> Option<&str> {
    let first = response.split_inclusive('}').next()?;
    let code = ErrorCode::ResponseTooLarge.as_str();
    (first.contains(code) && !response.contains("\"data\":{")).then_some(first)
}

#[tokio::test]
async fn the_responses_are_the_same() {
    for document in hostile::documents() {
        let [(of_types, _), (of_names, _)] = both(&document).await;
        let place = format!("{} {}", document.shape, document.size);
        assert_eq!(of_types.len(), of_names.len(), "{place}");
        for (one, other) in of_types.iter().zip(&of_names) {
            match (too_large(one), too_large(other)) {
                (Some(one), Some(other)) => assert_eq!(one, other, "{place}"),
                _ => assert_eq!(one, other, "{place}: {}", document.query),
            }
        }
    }
}
