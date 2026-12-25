---
title: Object
---

Different from `SimpleObject`, `Object` must have a resolver defined for each field in its `impl`.

**A resolver function has to be asynchronous. The first argument has to be `&self`, the second is an optional `Context` and it is followed by field arguments.**

The resolver is used to get the value of the field. For example, you can query a database and return the result. **The return type of the function is the type of the field.** You can also return a `graphql_turbo::Result` to return an error if it occurs. The error message will then be sent as query result.

You may need access to global data in your query, for example a database connection pool.
When creating your `Schema`, you can use `SchemaBuilder::data` to configure the global data, and `Context::data` to configure `Context` data.
The following `value_from_db` function shows how to retrieve a database connection from `Context`.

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

A resolver runs once for each object. With `#[graphql(batch)]` it runs once for a whole list: it gets all the objects of the list the field is asked for on, and returns one value for each, in the same order.

This is for fields that every item of a long list has to wait for. The resolver can load everything they need with one call, there is no future per item to make and wake, and the items are written one field at a time.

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
- It has to be `async` and return a `Vec`, or a `Result` of one, with exactly as many values as there are objects.
- A `Vec<Result<T>>` gives single objects an error. If the resolver itself fails, the field fails for each of them.
- With a [`DataLoader`](dataloader.md), `load_each` returns the values in the order of the keys, which is what the resolver has to return.
- An `Arc` that several values share is resolved and written once. An error in it is reported for the first place it is in, though it is `null` in all of them.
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
