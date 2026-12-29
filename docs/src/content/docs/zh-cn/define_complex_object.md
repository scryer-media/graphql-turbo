---
title: 对象 (Object)
---

需要计算字段或从外部加载数据时，在 `impl` 块上使用 `#[Object]`。提供字段值的方法称为 **Resolver**。

- 它是 `async` 的；如果没有需要等待的内容，也可以是普通的 `fn`。
- 第一个参数是 `&self`。其后可以是 `&Context`，然后是字段的参数。
- 返回类型就是字段的类型。返回 [`Result`](error_handling.md) 时，字段可以失败。

所有 Resolver 共享的内容（例如连接池）用 `SchemaBuilder::data` 设置，属于一个请求的内容用 `Request::data` 设置。Resolver 用 `Context::data` 取得两者，如这里的 `value_from_db`。详见[上下文](context.md)。

```rust
# extern crate graphql_turbo;
# struct Data { pub name: String }
# struct DbConn {}
# impl DbConn {
#   fn query_something(&self, id: i64) -> std::result::Result<Data, String> { Ok(Data {name:"".into()})}
# }
# struct DbPool {}
# impl DbPool {
#   fn take(&self) -> DbConn { DbConn {} }    
# }
use graphql_turbo::*;

struct MyObject {
    value: i32,
}

#[Object]
impl MyObject {
    async fn value(&self) -> String {
        self.value.to_string()
    }

    async fn value_from_db(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "Id of object")] id: i64
    ) -> Result<String> {
        let conn = ctx.data::<DbPool>()?.take();
        Ok(conn.query_something(id)?.name)
    }
}
```

## 一次为多个对象解析一个字段

默认情况下，在书籍列表中选择 `author` 会为每本书调用一次 Resolver。使用 `#[graphql(batch)]` 后，一次调用就能收到整组书籍。即使多本书的作者相同，也要按原顺序为每本书返回一个结果。

下面的 `load_authors` 可以按任意顺序返回数据。遍历 `books` 来构建结果可以保持位置对应，缺失的作者用 `None` 表示。

```rust
# extern crate graphql_turbo;
# use std::collections::HashMap;
# use graphql_turbo::*;
# #[derive(SimpleObject, Clone)]
# struct Author { name: String }
# async fn load_authors(ids: Vec<i32>) -> Result<HashMap<i32, Author>> { Ok(HashMap::new()) }
#[derive(SimpleObject)]
#[graphql(complex)]
struct Book {
    title: String,
    author_id: i32,
}

#[ComplexObject]
impl Book {
    #[graphql(batch)]
    async fn author(books: &[&Self]) -> Result<Vec<Option<Author>>> {
        let authors = load_authors(books.iter().map(|book| book.author_id).collect()).await?;
        Ok(books
            .iter()
            .map(|book| authors.get(&book.author_id).cloned())
            .collect())
    }
}
```

模式与使用 `async fn author(&self) -> Result<Option<Author>>` 时相同，响应也相同。

- 第一个参数是这些对象，而不是 `&self`。`&Context` 和其他参数照常跟在后面，守卫的作用也相同。
- 如果守卫的表达式提到 `self`，就会对每个对象检查一次。Resolver 只会得到通过检查的对象，其余每个对象各有自己的错误。其他守卫只对全部对象检查一次，使用第一个对象的路径，除非它前面有提到 `self` 的守卫。
- 它必须是 `async` 的，并返回 `Vec` 或包含 `Vec` 的 `Result`，值的数量必须与对象的数量完全一致。
- `Vec<Result<T>>` 可以让单个对象得到错误。如果 Resolver 本身失败，每个对象的该字段都会失败。
- 使用 [`DataLoader`](dataloader.md) 时，`load_each` 按键的顺序返回值，这正是该 Resolver 需要返回的。
- 多个值共享的 `Arc` 只传入一次。它的其他字段会在它出现的每个位置分别解析，因为每个位置都有自己的路径和错误。
- 在列表之外请求该字段时、对于接口或联合的各项，以及当某个扩展有 `resolve` 钩子时，每次调用只传入一个对象。
- 这些对象来自同一个列表。列表中的各个内层列表分别调用一次，并且同时进行。

## 不复制地获取文本参数

只读取文本参数的 Resolver 可以用 `&str` 接收它。它就是查询或变量里的文本，在 Resolver 完成之前一直有效。`String` 则是它的一份副本，适合需要保存它的 Resolver。

```rust
# extern crate graphql_turbo;
# use std::borrow::Cow;
# use graphql_turbo::*;
# struct Query { names: Vec<String> }
#[Object]
impl Query {
    async fn find(&self, #[graphql(validator(min_length = 1))] name: &str) -> Option<&str> {
        self.names.iter().map(String::as_str).find(|it| *it == name)
    }

    async fn list(&self, prefix: Option<&str>) -> Vec<&str> {
        let prefix = prefix.unwrap_or_default();
        self.names.iter().map(String::as_str).filter(|it| it.starts_with(prefix)).collect()
    }

    async fn same<'a>(&self, text: &'a str) -> &'a str {
        text
    }
}
```

- 模式、错误、默认值和校验器都与 `String` 相同，`complexity` 的表达式得到的是 `String`。
- `&str`、`Cow<'_, str>` 以及它们的 `Option` 是借用的。宏只看类型的写法，因此不能使用它们的类型别名。
- `process_with` 的函数得到 `&mut &str`。使用 `Cow` 时，它可以换成别的文本。
- `custom` 校验器得到一个专门为它创建的 `String`。
- `ID` 和 `Bytes` 始终是独立的值，因为 `ID` 可能来自数字，而 `Bytes` 需要解码。指令和实体 Resolver 的参数以及输入对象的字段也是如此。
- 返回 `&str` 或借用的 `Cow` 的 Resolver 同样不会复制。

## 等待中的字段所用的内存

一个对象的字段是同时解析的，请求会保存每个尚未完成的 `async` Resolver 的 future。如果一个对象有两个或更多字段在等待，它们的 future 共用一块内存，最后一个完成时才释放。

- 对一个对象来说，它不超过 4 KiB 加几个字。它的大小跟随同一选择集中先前各对象的 future 所需的大小，因此可能有这个对象用不到的空间。
- 超过 256 字节的 future，或者放不下的 future，使用自己的内存，大小与它相同。
- 请求为每个有字段在等待的对象保存这样一块内存，因此共用内存的上限是这些对象的数量乘以 4 KiB。[复杂度和深度](depth_and_complexity.md)的限制以及 Resolver 返回的列表的长度决定了这个数量。
