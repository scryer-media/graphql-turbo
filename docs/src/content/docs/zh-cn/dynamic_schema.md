---
title: 动态模式
---

宏由 Rust 类型生成模式。如果类型在程序运行时才能知道，例如来自数据库的表，请用值来创建模式。这需要特性 `dynamic-schema`。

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

let response = schema.execute("{ books(first: 2) { title } }").await;
assert_eq!(
    response.data,
    value!({ "books": [{ "title": "Volume 1" }, { "title": "Volume 2" }] })
);
# }
```

## 类型

`Object`、`InputObject`、`Enum`、`Interface`、`Union`、`Scalar` 和 `Subscription` 是构建器，`register` 把它们逐个添加到模式。操作类型的名称传给 `Schema::build`。`finish` 检查整个模式，并返回说明错误所在的 `SchemaError`。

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

`ctx.args` 包含参数，其中已经填入默认值。`ResolverContext` 也是 [`Context`](context.md)，所以可以使用 `ctx.data` 和 `ctx.look_ahead`。

## 相同之处

[扩展](extensions.md)、[限制](limits.md)、[持久化查询](persisted_queries.md)、[上传](query_and_mutation.md#文件上传)和各个集成对动态模式的用法与其他模式相同。`Schema::execute` 接受请求，`Request::root_value` 为操作类型的字段提供父值。
