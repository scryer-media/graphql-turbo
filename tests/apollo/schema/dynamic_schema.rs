// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The same schema, built at run time. An object is its number.

use futures_util::{StreamExt, stream};
use graphql_turbo::{
    Executor, Result, SchemaError, Upload, Value,
    dynamic::{
        Enum, Field, FieldFuture, FieldValue, InputObject, InputValue, Interface, InterfaceField,
        Object, ObjectAccessor, ResolverContext, Scalar, Schema, Subscription, SubscriptionField,
        SubscriptionFieldFuture, TypeRef, Union, ValueAccessor,
    },
    persisted_queries::PersistedQueries,
};

use super::{
    Gates, IN_PAGES, LIMIT, Received, STRICT_COMPLEXITY, STRICT_DEPTH, STRICT_INPUT_VALUES,
    Schemas, Store, Who, Withhold, is_time, long, node_of_name, numbers, repeated,
};

fn id_of(ctx: &ResolverContext<'_>) -> Result<i32> {
    ctx.parent_value.try_downcast_ref::<i32>().copied()
}

fn int(value: ValueAccessor<'_>) -> Result<i32> {
    Ok(i32::try_from(value.i64()?)?)
}

fn number(ctx: &ResolverContext<'_>, name: &str) -> Result<i32> {
    int(ctx.args.try_get(name)?)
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
        .key("id")
        .field(id())
        .field(scalar("name", string(), |ctx| {
            Ok(ctx.data::<Store>()?.name(id_of(ctx)?).into())
        }))
        .field(slow())
        .field(objects("child", TypeRef::named_nn("Node"), |ctx| {
            Ok(FieldValue::owned_any(id_of(ctx)?.wrapping_mul(10)))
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
        .field(find())
        .field(
            objects("page", TypeRef::named_nn("NodeConnection"), |ctx| {
                let after = ctx.args.get("after").filter(|after| !after.is_null());
                let after = after.map_or(Ok(0), |after| {
                    after
                        .string()?
                        .parse::<i32>()
                        .map_err(Into::<graphql_turbo::Error>::into)
                })?;
                let start = after.clamp(0, IN_PAGES);
                let end = start.saturating_add(number(ctx, "first")?.max(0));
                Ok(FieldValue::owned_any(Page(start, end.min(IN_PAGES))))
            })
            .argument(argument("first", TypeRef::INT))
            .argument(InputValue::new("after", TypeRef::named(TypeRef::STRING))),
        )
        .field(
            scalar("describe", TypeRef::named_nn(TypeRef::STRING), |ctx| {
                Ok(describe(&ctx.args.try_get("everything")?.object()?)?.into())
            })
            .argument(argument("everything", "Everything")),
        )
        .field(same("time", "Time", "time"))
        .field(scalar("who", TypeRef::named(TypeRef::STRING), |ctx| {
            Ok(ctx.data_opt::<Who>().map(|Who(name)| name.clone()).into())
        }))
        .field(same("echo", "JSON", "value"))
        .field(
            scalar("sum", TypeRef::named_nn(TypeRef::INT), |ctx| {
                let mut sum = 0_i32;
                for value in ctx.args.try_get("values")?.list()?.iter() {
                    sum = sum.wrapping_add(int(value)?);
                }
                Ok(sum.into())
            })
            .argument(InputValue::new(
                "values",
                TypeRef::named_nn_list_nn(TypeRef::INT),
            )),
        )
        .field(
            scalar("count", TypeRef::named_nn(TypeRef::INT), |ctx| {
                Ok(ctx.data::<Store>()?.count(text(ctx, "name")?).into())
            })
            .argument(argument("name", TypeRef::STRING)),
        )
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

fn find() -> Field {
    objects("find", TypeRef::named_nn("Node"), |ctx| {
        let by = ctx.args.try_get("by")?.object()?;
        let id = match by.get("id") {
            Some(id) => int(id)?,
            None => node_of_name(by.try_get("name")?.string()?)?,
        };
        Ok(FieldValue::owned_any(id))
    })
    .argument(argument("by", "NodeBy"))
}

/// A field that gives its argument back.
fn same(name: &str, ty: &str, of: &'static str) -> Field {
    scalar(name, TypeRef::named_nn(ty), move |ctx| {
        Ok(ctx.args.try_get(of)?.as_value().clone())
    })
    .argument(argument(of, ty))
}

fn everything() -> InputObject {
    let maybe = |name: &str, ty: &str| InputValue::new(name, TypeRef::named(ty));
    let lists = TypeRef::NonNull(Box::new(TypeRef::List(Box::new(TypeRef::named_list_nn(
        TypeRef::INT,
    )))));
    InputObject::new("Everything")
        .field(argument("int", TypeRef::INT))
        .field(argument("float", TypeRef::FLOAT))
        .field(argument("text", TypeRef::STRING))
        .field(argument("flag", TypeRef::BOOLEAN))
        .field(argument("id", TypeRef::ID))
        .field(argument("color", "Color"))
        .field(argument("time", "Time"))
        .field(maybe("maybe", TypeRef::INT))
        .field(argument("filled", TypeRef::INT).default_value(7))
        .field(InputValue::new(
            "list",
            TypeRef::named_nn_list_nn(TypeRef::INT),
        ))
        .field(InputValue::new("lists", lists))
        .field(maybe("inner", "Everything"))
}

fn describe(everything: &ObjectAccessor<'_>) -> Result<String> {
    let maybe = match everything.get("maybe") {
        None => "undefined".to_owned(),
        Some(value) if value.is_null() => "null".to_owned(),
        Some(value) => int(value)?.to_string(),
    };
    let inner = match everything.get("inner").filter(|inner| !inner.is_null()) {
        Some(inner) => format!("({})", describe(&inner.object()?)?),
        None => "none".to_owned(),
    };
    let list = everything.try_get("list")?.list()?;
    let list = list.iter().map(int).collect::<Result<Vec<_>>>()?;
    let mut lists = Vec::new();
    for list in everything.try_get("lists")?.list()?.iter() {
        let one = |value: ValueAccessor<'_>| match value.is_null() {
            true => Ok(None),
            false => int(value).map(Some),
        };
        lists.push(list.list()?.iter().map(one).collect::<Result<Vec<_>>>()?);
    }
    Ok(format!(
        "{} {} {:?} {} {} {} {} {maybe} {} {list:?} {lists:?} {inner}",
        everything.try_get("int")?.i64()?,
        everything.try_get("float")?.f64()?,
        everything.try_get("text")?.string()?,
        everything.try_get("flag")?.boolean()?,
        everything.try_get("id")?.string()?,
        everything.try_get("color")?.enum_name()?,
        everything.try_get("time")?.string()?,
        everything.try_get("filled")?.i64()?,
    ))
}

/// The nodes after the first number and up to the second one.
struct Page(i32, i32);

fn page_of<'a>(ctx: &ResolverContext<'a>) -> Result<&'a Page> {
    ctx.parent_value.try_downcast_ref()
}

fn page_types() -> [Object; 3] {
    let boolean = || TypeRef::named_nn(TypeRef::BOOLEAN);
    let cursor = |ctx: &ResolverContext<'_>| Ok(id_of(ctx)?.to_string().into());
    let connection = Object::new("NodeConnection")
        .field(objects(
            "edges",
            TypeRef::named_nn_list_nn("NodeEdge"),
            |ctx| {
                let Page(start, end) = page_of(ctx)?;
                Ok(FieldValue::list(
                    (start + 1..=*end).map(FieldValue::owned_any),
                ))
            },
        ))
        .field(objects("pageInfo", TypeRef::named_nn("PageInfo"), |ctx| {
            let Page(start, end) = page_of(ctx)?;
            Ok(FieldValue::owned_any(Page(*start, *end)))
        }));
    let edge = Object::new("NodeEdge")
        .field(scalar("cursor", TypeRef::named_nn(TypeRef::STRING), cursor))
        .field(objects("node", TypeRef::named_nn("Node"), |ctx| {
            Ok(FieldValue::owned_any(id_of(ctx)?))
        }));
    let info = Object::new("PageInfo")
        .field(scalar("hasPreviousPage", boolean(), |ctx| {
            Ok((page_of(ctx)?.0 > 0).into())
        }))
        .field(scalar("hasNextPage", boolean(), |ctx| {
            Ok((page_of(ctx)?.1 < IN_PAGES).into())
        }))
        .field(scalar(
            "startCursor",
            TypeRef::named(TypeRef::STRING),
            |ctx| {
                let Page(start, end) = page_of(ctx)?;
                Ok((start < end).then(|| (start + 1).to_string()).into())
            },
        ))
        .field(scalar(
            "endCursor",
            TypeRef::named(TypeRef::STRING),
            |ctx| {
                let Page(start, end) = page_of(ctx)?;
                Ok((start < end).then(|| end.to_string()).into())
            },
        ));
    [connection, edge, info]
}

/// The nodes that a router asks for by their keys.
fn entities(ctx: ResolverContext<'_>) -> FieldFuture<'_> {
    FieldFuture::new(async move {
        let mut nodes = Vec::new();
        for representation in ctx.args.try_get("representations")?.list()?.iter() {
            let representation = representation.object()?;
            if representation.try_get("__typename")?.string()? != "Node" {
                return Err("only nodes have a key".into());
            }
            let id: i32 = representation.try_get("id")?.string()?.parse()?;
            nodes.push(FieldValue::owned_any(id).with_type("Node"));
        }
        Ok(Some(FieldValue::list(nodes)))
    })
}

fn received<'a>(ctx: &ResolverContext<'a>) -> Result<&'a Received> {
    ctx.parent_value.try_downcast_ref()
}

fn received_type() -> Object {
    let string = || TypeRef::named_nn(TypeRef::STRING);
    let content = Field::new("content", string(), |ctx| {
        FieldFuture::new(async move { Ok(Some(Value::from(received(&ctx)?.content().await?))) })
    });
    let slow = Field::new("slow", string(), |ctx| {
        FieldFuture::new(async move {
            let (received, gate) = (received(&ctx)?, text(&ctx, "gate")?);
            let id = i32::try_from(received.file)?;
            ctx.data::<Gates>()?.wait(&gate, id).await?;
            Ok(Some(Value::from(received.content().await?)))
        })
    });
    Object::new("Received")
        .field(scalar("file", TypeRef::named_nn(TypeRef::INT), |ctx| {
            Ok(received(ctx)?.file.into())
        }))
        .field(scalar("name", string(), |ctx| {
            Ok(received(ctx)?.value.filename.clone().into())
        }))
        .field(scalar(
            "contentType",
            TypeRef::named(TypeRef::STRING),
            |ctx| Ok(received(ctx)?.value.content_type.clone().into()),
        ))
        .field(content)
        .field(slow.argument(argument("gate", TypeRef::STRING)))
}

fn file(upload: Upload, ctx: &ResolverContext<'_>) -> Result<FieldValue<'static>> {
    Ok(FieldValue::owned_any(Received::new(upload, ctx)?))
}

fn uploading() -> [Field; 3] {
    let files = || TypeRef::named_nn_list_nn("Received");
    let upload = objects("upload", TypeRef::named_nn("Received"), |ctx| {
        file(ctx.args.try_get("file")?.upload()?, ctx)
    });
    let uploads = objects("uploads", files(), |ctx| {
        let uploads = ctx.args.try_get("files")?.list()?;
        let uploads = uploads.iter().map(|upload| file(upload.upload()?, ctx));
        Ok(FieldValue::list(uploads.collect::<Result<Vec<_>>>()?))
    });
    let attach = objects("attach", files(), |ctx| {
        let attachment = ctx.args.try_get("attachment")?.object()?;
        if attachment.try_get("note")?.string()?.is_empty() {
            return Err("there is no note".into());
        }
        let mut files = vec![file(attachment.try_get("file")?.upload()?, ctx)?];
        for upload in attachment.try_get("more")?.list()?.iter() {
            files.push(file(upload.upload()?, ctx)?);
        }
        Ok(FieldValue::list(files))
    });
    let list = TypeRef::named_nn_list_nn(TypeRef::UPLOAD);
    [
        upload.argument(argument("file", TypeRef::UPLOAD)),
        uploads.argument(InputValue::new("files", list)),
        attach.argument(argument("attachment", "Attachment")),
    ]
}

fn attachment() -> InputObject {
    let list = TypeRef::named_nn_list_nn(TypeRef::UPLOAD);
    InputObject::new("Attachment")
        .field(argument("note", TypeRef::STRING))
        .field(argument("file", TypeRef::UPLOAD))
        .field(InputValue::new("more", list).default_value(Value::List(Vec::new())))
}

fn mutation() -> Object {
    let rename = Field::new("rename", TypeRef::named_nn("Node"), |ctx| {
        FieldFuture::new(async move {
            let id = number(&ctx, "id")?;
            let (name, gate) = (text(&ctx, "name")?, text(&ctx, "gate")?);
            ctx.data::<Gates>()?.wait(&gate, id).await?;
            ctx.data::<Store>()?.rename(id, name);
            Ok(Some(FieldValue::owned_any(id)))
        })
    });
    let mutation = Object::new("Mutation").field(by_id("change"));
    let mutation = uploading().into_iter().fold(mutation, Object::field);
    mutation.field(
        rename
            .argument(argument("id", TypeRef::INT))
            .argument(argument("name", TypeRef::STRING))
            .argument(argument("gate", TypeRef::STRING)),
    )
}

fn events() -> Subscription {
    let ty = || TypeRef::named_nn(TypeRef::INT);
    let numbers_field = SubscriptionField::new("numbers", ty(), |_| {
        SubscriptionFieldFuture::new(async {
            Ok(stream::iter(1..=2).map(|n| Ok(FieldValue::value(n))))
        })
    });
    let ticks = SubscriptionField::new("ticks", TypeRef::named_nn("Node"), |ctx| {
        SubscriptionFieldFuture::new(async move {
            let (gate, to) = (text(&ctx, "gate")?, number(&ctx, "to")?);
            let ticks = ctx.data::<Gates>()?.ticks(gate, to);
            Ok(ticks.map(|n| Ok(FieldValue::owned_any(n))))
        })
    });
    let uneven = SubscriptionField::new("uneven", ty(), |ctx| {
        SubscriptionFieldFuture::new(async move {
            let numbers = numbers(number(&ctx, "to")?);
            Ok(stream::iter(numbers.map(|n| match n % 2 {
                0 => Err("this is even".into()),
                _ => Ok(FieldValue::value(n)),
            })))
        })
    });
    let refused = SubscriptionField::new("refused", ty(), |_| {
        SubscriptionFieldFuture::new(async {
            Err::<stream::Empty<Result<FieldValue<'_>>>, _>("there are no events".into())
        })
    });
    let flood = SubscriptionField::new("flood", TypeRef::named_nn(TypeRef::STRING), |ctx| {
        SubscriptionFieldFuture::new(async move {
            let flood = ctx.data::<Gates>()?.flood(&text(&ctx, "gate")?);
            Ok(flood.map(|text| Ok(FieldValue::value(text))))
        })
    });
    let gate = || argument("gate", TypeRef::STRING);
    let to = || argument("to", TypeRef::INT);
    Subscription::new("Events")
        .field(numbers_field)
        .field(ticks.argument(gate()).argument(to()))
        .field(uneven.argument(to()))
        .field(refused)
        .field(flood.argument(gate()))
}

fn time() -> Scalar {
    Scalar::new("Time").validator(|value| match value {
        Value::String(text) if is_time(text) => Ok(()),
        _ => Err("not a time"),
    })
}

pub fn schemas(gates: &Gates) -> Result<Schemas, SchemaError> {
    let store = Store::default();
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
        let node_by = InputObject::new("NodeBy")
            .oneof()
            .field(InputValue::new("id", TypeRef::named(TypeRef::INT)))
            .field(InputValue::new("name", TypeRef::named(TypeRef::STRING)));
        let [connection, edge, info] = page_types();
        Schema::build("Query", Some("Mutation"), Some("Events"))
            .enable_uploading()
            .register(received_type())
            .register(attachment())
            .register(connection)
            .register(edge)
            .register(info)
            .register(node_by)
            .register(everything())
            .register(Enum::new("Color").items(["RED", "DARK_BLUE"]))
            .register(time())
            .register(Scalar::new("JSON"))
            .register(thing)
            .register(item)
            .register(node())
            .register(book())
            .register(query())
            .register(mutation())
            .register(events())
            .entity_resolver(entities)
            .data(gates.clone())
            .data(store.clone())
    };
    let usual = schema()
        .persisted_queries(PersistedQueries::Automatic { store: None })
        .finish()?;
    let limited = schema().limit_response_bytes(LIMIT).finish()?;
    let strict = schema()
        .limit_depth(STRICT_DEPTH)
        .limit_complexity(STRICT_COMPLEXITY)
        .limit_input_values(STRICT_INPUT_VALUES)
        .finish()?;
    let withheld = schema().extension(Withhold).finish()?;
    Ok(Schemas {
        usual: usual.into_any(),
        limited: limited.into_any(),
        strict: strict.into_any(),
        withheld: withheld.into_any(),
    })
}
