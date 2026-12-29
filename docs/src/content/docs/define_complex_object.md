---
title: Object
---

Use `#[Object]` on an `impl` block when you need to compute a field or load it from another source. The method that supplies a field's value is its **resolver**.

- It is `async`, or an ordinary `fn` if there is nothing to wait for.
- The first parameter is `&self`. A `&Context` may come after it, and then the arguments of the field.
- The return type is the type of the field. With a [`Result`](error_handling.md), the field can fail.

What all resolvers share, such as a pool of connections, is set with `SchemaBuilder::data`, and what belongs to one request with `Request::data`. The resolver finds both with `Context::data`, as `value_from_db` does here. [Context](context.md) has more about it.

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

## Resolve a field for many objects at once

By default, selecting `author` on a list of books calls a resolver for each book. With `#[graphql(batch)]`, one call receives the books together. Return one result per book in the original order, even if several books have the same author.

In this example `load_authors` can return rows in any order. Iterating over `books` to build the result keeps the positions aligned. A missing author becomes `None`.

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

The schema is the same as with `async fn author(&self) -> Result<Option<Author>>`, and so are the answers.

- The first parameter is the objects instead of `&self`. A `&Context` and arguments come after it as usual, and guards work the same.
- A guard whose expression mentions `self` is asked for each object. The resolver gets only the objects that it lets through, and each of the others has its own error. Any other guard is asked once for all of them, with the path of the first, unless a guard that mentions `self` comes before it.
- It has to be `async` and return a `Vec`, or a `Result` of one, with exactly as many values as there are objects.
- A `Vec<Result<T>>` gives single objects an error. If the resolver itself fails, the field fails for each of them.
- With a [`DataLoader`](dataloader.md), `load_each` returns the values in the order of the keys, which is what the resolver has to return.
- An `Arc` that several values share is given to it once. Its other fields are resolved for each place it is in, as each has a path and errors of its own.
- It is called with one object where the field is asked for outside a list, on the items of an interface or a union, and when an extension has a `resolve` hook.
- The objects are those of one list. Lists inside a list each get a call of their own, side by side.

## Take text without a copy

A resolver that only reads a text argument takes it as a `&str`. It is the text of the query or of the variables, and is there until the resolver is done. A `String` is a copy of it, for a resolver that keeps it.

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

- The schema, the errors, the defaults and the validators are those of a `String`, and the expression of a `complexity` gets a `String`.
- `&str`, `Cow<'_, str>` and an `Option` of one are borrowed. The macros go by how the type is written, so a type alias for one does not work.
- The function of a `process_with` gets a `&mut &str`. With a `Cow` it can put other text in its place.
- A `custom` validator is given a `String`, which is made for it.
- An `ID` or `Bytes` is always a value of its own, since an `ID` may come from a number and `Bytes` are decoded. So are the arguments of directives and of entity resolvers, and the fields of input objects.
- A resolver that returns a `&str` or a `Cow` that borrows makes no copy either.

## Memory of the fields that wait

The fields of an object are resolved side by side, and a request keeps the future of each `async` resolver that is not done. If two or more fields of an object wait, their futures share one piece of memory, which is freed when the last of them is done.

- For one object it is never more than 4 KiB and a few words. Its size follows what the futures of earlier objects of the same selection needed, so it may have room that this object does not use.
- A future of more than 256 bytes, or one that does not fit, has memory of its own, as large as it is.
- A request holds this for each object that has a field that waits, so the shared memory is bounded by the number of these objects times 4 KiB. The limits of [complexity and depth](depth_and_complexity.md) and the length of the lists that resolvers return bound that number.
