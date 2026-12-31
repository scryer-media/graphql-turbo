---
title: Dynamic schemas
---

If your application discovers types at run time, enable `dynamic-schema` and build the schema from values. For example, you can turn database metadata into GraphQL fields at startup.

`Query.books` checks the page size before constructing the list. Each `FieldValue::owned_any` carries one `Book` to the `title` resolver. Recover it with `ctx.parent_value.try_downcast_ref::<Book>()?`.

```rust
# extern crate graphql_turbo;
use graphql_turbo::{Value, dynamic::*, value};

struct Book {
    title: String,
}

# #[tokio::main]
# async fn main() {
let book = Object::new("Book").field(Field::new(
    "title",
    TypeRef::named_nn(TypeRef::STRING),
    |ctx| {
        FieldFuture::new(async move {
            let book = ctx.parent_value.try_downcast_ref::<Book>()?;
            Ok(Some(Value::from(book.title.clone())))
        })
    },
));

let query = Object::new("Query").field(
    Field::new("books", TypeRef::named_nn_list_nn("Book"), |ctx| {
        FieldFuture::new(async move {
            let first = ctx.args.try_get("first")?.i64()?;
            if !(0..=100).contains(&first) {
                return Err(graphql_turbo::Error::new("Expected first between 0 and 100"));
            }
            let books = (1..=first).map(|n| Book { title: format!("Volume {n}") });
            Ok(Some(FieldValue::list(books.map(FieldValue::owned_any))))
        })
    })
    .argument(InputValue::new("first", TypeRef::named_nn(TypeRef::INT))),
);

let schema = Schema::build("Query", None, None)
    .register(book)
    .register(query)
    .finish()
    .unwrap();

# let invalid = schema.execute("{ books(first: 101) { title } }").await;
# assert_eq!(invalid.errors[0].message, "Expected first between 0 and 100");
let response = schema.execute("{ books(first: 2) { title } }").await;
assert_eq!(
    response.data,
    value!({ "books": [{ "title": "Volume 1" }, { "title": "Volume 2" }] })
);
# }
```

## Types

`Object`, `InputObject`, `Enum`, `Interface`, `Union`, `Scalar` and `Subscription` are builders, and `register` adds each to the schema. The names of the operation types go to `Schema::build`. `finish` checks the whole, and returns a `SchemaError` that says what is wrong.

Every type that you register is in the schema, also one that nothing leads to: the SDL and introspection have it. A [schema of Rust types](define_schema.md) finds its types itself, so it has only those that its roots lead to, those with a federation key, and those you register by hand.

`TypeRef` names a type, with or without `null` and lists:

| | |
| --- | --- |
| `TypeRef::named("Book")` | `Book` |
| `TypeRef::named_nn("Book")` | `Book!` |
| `TypeRef::named_list("Book")` | `[Book]` |
| `TypeRef::named_nn_list("Book")` | `[Book!]` |
| `TypeRef::named_list_nn("Book")` | `[Book]!` |
| `TypeRef::named_nn_list_nn("Book")` | `[Book!]!` |

`TypeRef::INT`, `FLOAT`, `STRING`, `BOOLEAN` and `ID` are the scalars of GraphQL. The [others of the library](scalars.md), such as `TypeRef::DATE_TIME`, need no scalar to be registered either.

## Values

A resolver returns a `FieldValue`:

- `FieldValue::value` for a scalar or an enum. A `Value` converts by itself.
- `FieldValue::owned_any` or `borrowed_any` for an object, with any Rust value. The fields of the object find it in `ctx.parent_value`.
- `FieldValue::list` for a list.
- `with_type("Book")` on one of these, where the field has an interface or a union.
- `None` for `null`.

A field that may not be `null` and has a resolver that returns `null` is an error. To say why, return an `Err`. A resolver that reports an error with `ctx.add_error` and returns `null` has only that error in the response, if it has the path of the field.

`ctx.args` has the arguments, with the defaults filled in. `ResolverContext` also is a [`Context`](context.md), so `ctx.data` and `ctx.look_ahead` are there.

## Guards

A [guard](field_guard.md) goes to `guard` of a `Field` or a `SubscriptionField`. That of an `Object` or a `Subscription` is for each of its fields, and is asked before the guard of the field itself. Both have to agree. `skip_object_guard` of a `Field` or a `SubscriptionField` leaves out the guard of its type. On the query object the guard is for the entity resolver as well.

```rust
# extern crate graphql_turbo;
use graphql_turbo::{Context, Request, Result, Value, dynamic::*, value};

struct Admin;

fn admins_only(ctx: &Context<'_>) -> Result<()> {
    match ctx.data_opt::<Admin>() {
        Some(_) => Ok(()),
        None => Err("Admins only.".into()),
    }
}

# #[tokio::main]
# async fn main() {
let query = Object::new("Query")
    .guard(admins_only)
    .field(Field::new("users", TypeRef::named(TypeRef::INT), |_| {
        FieldFuture::from_value(Some(Value::from(3)))
    }));
let schema = Schema::build("Query", None, None)
    .register(query)
    .finish()
    .unwrap();

let response = schema.execute("{ users }").await;
assert_eq!(response.errors[0].message, "Admins only.");

let response = schema.execute(Request::new("{ users }").data(Admin)).await;
assert_eq!(response.data, value!({ "users": 3 }));
# }
```

## Validators

`InputValue::validator` and `InputObject::validator` [check a value](input_value_validators.md) before the resolver runs. They take the functions of `graphql_turbo::validators`, or one of your own. `InputValue::item_validator` is for each item of a list, as `list` in the attribute is:

```rust
# extern crate graphql_turbo;
use graphql_turbo::{dynamic::*, validators::{max_items, maximum}};

let ids = InputValue::new("ids", TypeRef::named_nn_list_nn(TypeRef::INT))
    .validator(|ids: &Vec<i32>| max_items(ids, 10))
    .item_validator(|id: &i32| maximum(id, 100));
```

## What is the same

[Extensions](extensions.md), [limits](limits.md), [persisted queries](persisted_queries.md), [uploads](query_and_mutation.md#file-uploads) and the integrations take a dynamic schema like any other. `Schema::execute` takes a request, and `Request::root_value` gives the fields of the operation type a parent.

The builders have setters for [Apollo Federation](apollo_federation.md) with the names of the attributes, such as `key`, `shareable` and `requires_scopes`. `DirectiveDefinition::composable` keeps a directive in the supergraph.
