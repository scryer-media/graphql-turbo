---
title: 动态模式
---

如果应用在运行时才能确定类型，请启用 `dynamic-schema` 并用值构建模式。例如，启动时可以根据数据库元数据生成 GraphQL 字段。

`Query.books` 先检查页大小，再构造列表。每个 `FieldValue::owned_any` 都把一本 `Book` 传给 `title` Resolver。用 `ctx.parent_value.try_downcast_ref::<Book>()?` 取得它的引用。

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

## 类型

`Object`、`InputObject`、`Enum`、`Interface`、`Union`、`Scalar` 和 `Subscription` 是构建器，`register` 把它们逐个添加到模式。操作类型的名称传给 `Schema::build`。`finish` 检查整个模式，并返回说明错误所在的 `SchemaError`。

您注册的每个类型都在模式中，即使没有任何地方引用它：SDL 和内省都会包含它。[由 Rust 类型定义的模式](define_schema.md)自行收集类型，因此只包含从根类型可以到达的类型、带有 Federation 键的类型，以及您手动注册的类型。

`TypeRef` 指定类型，以及它是否可以为 `null`、是否为列表：

| | |
| --- | --- |
| `TypeRef::named("Book")` | `Book` |
| `TypeRef::named_nn("Book")` | `Book!` |
| `TypeRef::named_list("Book")` | `[Book]` |
| `TypeRef::named_nn_list("Book")` | `[Book!]` |
| `TypeRef::named_list_nn("Book")` | `[Book]!` |
| `TypeRef::named_nn_list_nn("Book")` | `[Book!]!` |

`TypeRef::INT`、`FLOAT`、`STRING`、`BOOLEAN` 和 `ID` 是 GraphQL 的标量。[本库的其他标量](scalars.md)，例如 `TypeRef::DATE_TIME`，也不需要注册标量。

## 值

Resolver 返回 `FieldValue`：

- 标量或枚举用 `FieldValue::value`。`Value` 会自动转换。
- 对象用 `FieldValue::owned_any` 或 `borrowed_any`，可以是任何 Rust 值。对象的字段在 `ctx.parent_value` 中取得它。
- 列表用 `FieldValue::list`。
- 如果字段的类型是接口或联合，在上述值上调用 `with_type("Book")`。
- `null` 用 `None`。

如果字段不能为 `null`，而其 resolver 返回 `null`，就是错误。要说明原因，请返回 `Err`。如果 resolver 用 `ctx.add_error` 报告错误并返回 `null`，并且该错误带有字段的路径，响应中就只有这一个错误。

`ctx.args` 包含参数，其中已经填入默认值。`ResolverContext` 也是 [`Context`](context.md)，所以可以使用 `ctx.data` 和 `ctx.look_ahead`。

## 守卫

`Field` 或 `SubscriptionField` 的[守卫](field_guard.md)用 `guard` 设置。`Object` 或 `Subscription` 的守卫适用于它的每个字段，并且在字段自己的守卫之前执行，两者都必须通过。`Field` 或 `SubscriptionField` 的 `skip_object_guard` 会跳过其类型的守卫。查询对象的守卫也适用于实体 Resolver。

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

## 校验器

`InputValue::validator` 和 `InputObject::validator` 在 Resolver 运行之前[校验值](input_value_validators.md)。它们接受 `graphql_turbo::validators` 中的函数或你自己的函数。`InputValue::item_validator` 作用于列表的每个成员，与属性中的 `list` 相同：

```rust
# extern crate graphql_turbo;
use graphql_turbo::{dynamic::*, validators::{max_items, maximum}};

let ids = InputValue::new("ids", TypeRef::named_nn_list_nn(TypeRef::INT))
    .validator(|ids: &Vec<i32>| max_items(ids, 10))
    .item_validator(|id: &i32| maximum(id, 100));
```

## 相同之处

[扩展](extensions.md)、[限制](limits.md)、[持久化查询](persisted_queries.md)、[上传](query_and_mutation.md#文件上传)和各个集成对动态模式的用法与其他模式相同。`Schema::execute` 接受请求，`Request::root_value` 为操作类型的字段提供父值。

各个构建器有用于 [Apollo Federation](apollo_federation.md) 的方法，名称与属性相同，例如 `key`、`shareable` 和 `requires_scopes`。`DirectiveDefinition::composable` 把指令保留在超图中。
