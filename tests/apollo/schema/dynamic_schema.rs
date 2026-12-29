// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The same schema, built at run time. An object is its number.

use futures_util::{StreamExt, stream};
use graphql_turbo::{
    AnyExecutor, Executor, Result, SchemaError, Value,
    dynamic::{
        Field, FieldFuture, FieldValue, InputValue, Interface, InterfaceField, Object,
        ResolverContext, Schema, Subscription, SubscriptionField, SubscriptionFieldFuture, TypeRef,
        Union,
    },
    persisted_queries::PersistedQueries,
};

use super::{Gates, LIMIT, long, numbers, repeated};

fn id_of(ctx: &ResolverContext<'_>) -> Result<i32> {
    ctx.parent_value.try_downcast_ref::<i32>().copied()
}

fn number(ctx: &ResolverContext<'_>, name: &str) -> Result<i32> {
    Ok(i32::try_from(ctx.args.try_get(name)?.i64()?)?)
}

fn text(ctx: &ResolverContext<'_>, name: &str) -> Result<String> {
    Ok(ctx.args.try_get(name)?.string()?.to_owned())
}

fn argument(name: &str, ty: &str) -> InputValue {
    InputValue::new(name, TypeRef::named_nn(ty))
}

/// A field with a scalar that is there at once.
fn scalar(
    name: &str,
    ty: TypeRef,
    get: impl Fn(&ResolverContext<'_>) -> Result<Value> + Copy + Send + Sync + 'static,
) -> Field {
    Field::new(name, ty, move |ctx| {
        FieldFuture::new(async move { get(&ctx).map(Some) })
    })
}

/// A field with an object, or a list of them.
fn objects(
    name: &str,
    ty: TypeRef,
    get: impl Fn(&ResolverContext<'_>) -> Result<FieldValue<'static>> + Copy + Send + Sync + 'static,
) -> Field {
    Field::new(name, ty, move |ctx| {
        FieldFuture::new(async move { get(&ctx).map(Some) })
    })
}

/// A field that is there once the gate `{gate}-{id}` is open.
fn gated(name: &str, get: fn(i32) -> Result<String>) -> Field {
    Field::new(name, TypeRef::named_nn(TypeRef::STRING), move |ctx| {
        FieldFuture::new(async move {
            let (id, gate) = (id_of(&ctx)?, text(&ctx, "gate")?);
            ctx.data::<Gates>()?.wait(&gate, id).await?;
            get(id).map(|text| Some(Value::from(text)))
        })
    })
    .argument(argument("gate", TypeRef::STRING))
}

fn slow() -> Field {
    gated("slow", |id| Ok(format!("slow {id}")))
}

fn id() -> Field {
    scalar("id", TypeRef::named_nn(TypeRef::ID), |ctx| {
        Ok(id_of(ctx)?.to_string().into())
    })
}

fn node() -> Object {
    let string = || TypeRef::named_nn(TypeRef::STRING);
    Object::new("Node")
        .implement("Thing")
        .field(id())
        .field(scalar("name", string(), |ctx| {
            Ok(format!("node {}", id_of(ctx)?).into())
        }))
        .field(slow())
        .field(objects("child", TypeRef::named_nn("Node"), |ctx| {
            Ok(FieldValue::owned_any(id_of(ctx)? * 10))
        }))
        .field(
            objects("children", TypeRef::named_nn_list_nn("Node"), |ctx| {
                let id = id_of(ctx)?;
                let children = numbers(number(ctx, "count")?).map(move |n| id * 10 + n);
                Ok(FieldValue::list(children.map(FieldValue::owned_any)))
            })
            .argument(argument("count", TypeRef::INT)),
        )
        .field(objects("maybe", TypeRef::named("Node"), |ctx| {
            Ok(FieldValue::owned_any(id_of(ctx)? * 100))
        }))
        .field(scalar("fails", TypeRef::named(TypeRef::STRING), |_| {
            Err("this can be null".into())
        }))
        .field(scalar("required", string(), |_| {
            Err("this cannot be null".into())
        }))
        .field(gated("odd", |id| match id % 2 {
            0 => Err("this is even".into()),
            _ => Ok(format!("odd {id}")),
        }))
        .field(gated("long", |_| Ok(long())))
        .field(
            scalar("say", string(), |ctx| {
                Ok(repeated(&text(ctx, "text")?, number(ctx, "times")?).into())
            })
            .argument(argument("text", TypeRef::STRING))
            .argument(argument("times", TypeRef::INT)),
        )
}

fn book() -> Object {
    let string = TypeRef::named_nn(TypeRef::STRING);
    Object::new("Book")
        .implement("Thing")
        .field(id())
        .field(scalar("name", string, |ctx| {
            Ok(format!("book {}", id_of(ctx)?).into())
        }))
        .field(slow())
}

/// The even ones are books.
fn node_or_book(n: i32) -> FieldValue<'static> {
    let ty = if n % 2 == 0 { "Book" } else { "Node" };
    FieldValue::owned_any(n).with_type(ty)
}

fn query() -> Object {
    let list = |name: &str, ty, item: fn(i32) -> FieldValue<'static>| {
        objects(name, ty, move |ctx| {
            Ok(FieldValue::list(numbers(number(ctx, "count")?).map(item)))
        })
        .argument(argument("count", TypeRef::INT))
    };
    Object::new("Query")
        .field(by_id("node"))
        .field(list("nodes", TypeRef::named_nn_list_nn("Node"), |n| {
            FieldValue::owned_any(n)
        }))
        .field(list("maybes", TypeRef::named_list_nn("Node"), |n| {
            FieldValue::owned_any(n)
        }))
        .field(list(
            "things",
            TypeRef::named_nn_list_nn("Thing"),
            node_or_book,
        ))
        .field(list(
            "items",
            TypeRef::named_nn_list_nn("Item"),
            node_or_book,
        ))
}

fn by_id(name: &str) -> Field {
    objects(name, TypeRef::named_nn("Node"), |ctx| {
        Ok(FieldValue::owned_any(number(ctx, "id")?))
    })
    .argument(argument("id", TypeRef::INT))
}

fn events() -> Subscription {
    let ty = TypeRef::named_nn(TypeRef::INT);
    Subscription::new("Events").field(SubscriptionField::new("numbers", ty, |_| {
        SubscriptionFieldFuture::new(async {
            Ok(stream::iter(1..=2).map(|n| Ok(FieldValue::value(n))))
        })
    }))
}

/// The usual one, and the one with a limit for the length of a response.
pub fn schemas(gates: &Gates) -> Result<(AnyExecutor, AnyExecutor), SchemaError> {
    let schema = || {
        let thing = Interface::new("Thing")
            .field(InterfaceField::new("id", TypeRef::named_nn(TypeRef::ID)))
            .field(InterfaceField::new(
                "name",
                TypeRef::named_nn(TypeRef::STRING),
            ));
        let item = Union::new("Item")
            .possible_type("Node")
            .possible_type("Book");
        Schema::build("Query", Some("Mutation"), Some("Events"))
            .register(thing)
            .register(item)
            .register(node())
            .register(book())
            .register(query())
            .register(Object::new("Mutation").field(by_id("change")))
            .register(events())
            .data(gates.clone())
    };
    let usual = schema()
        .persisted_queries(PersistedQueries::Automatic { store: None })
        .finish()?;
    let limited = schema().limit_response_bytes(LIMIT).finish()?;
    Ok((usual.into_any(), limited.into_any()))
}
