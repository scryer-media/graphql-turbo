# Object

Different from `SimpleObject`, `Object` must have a resolver defined for each field in its `impl`.

**A resolver function has to be asynchronous. The first argument has to be `&self`, the second is an optional `Context` and it is followed by field arguments.**

The resolver is used to get the value of the field. For example, you can query a database and return the result. **The return type of the function is the type of the field.** You can also return a `async_graphql::Result` to return an error if it occurs. The error message will then be sent as query result.

You may need access to global data in your query, for example a database connection pool.
When creating your `Schema`, you can use `SchemaBuilder::data` to configure the global data, and `Context::data` to configure `Context` data.
The following `value_from_db` function shows how to retrieve a database connection from `Context`.

```rust
# extern crate async_graphql;
# struct Data { pub name: String }
# struct DbConn {}
# impl DbConn {
#   fn query_something(&self, id: i64) -> std::result::Result<Data, String> { Ok(Data {name:"".into()})}
# }
# struct DbPool {}
# impl DbPool {
#   fn take(&self) -> DbConn { DbConn {} }    
# }
use async_graphql::*;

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
# extern crate async_graphql;
# use std::collections::HashMap;
# use async_graphql::*;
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
