# 对象 (Object)

和简单对象不同，对象必须为所有的字段定义 Resolver 函数，Resolver 函数定义在 impl 块中。

**一个 Resolver 函数必须是异步的，它的第一个参数必须是`&self`，第二个参数是可选的`Context`，接下来是字段的参数。**

Resolver 函数用于计算字段的值，你可以执行一个数据库查询，并返回查询结果。**函数的返回值是字段的类型**，你也可以返回一个`graphql_turbo::Result`类型，这样能够返回一个错误，这个错误信息将输出到查询结果中。

在查询数据库时，你可能需要一个数据库连接池对象，这个对象是个全局的，你可以在创建 Schema 的时候，用`SchemaBuilder::data`函数设置`Schema`数据，用`Context::data`函数设置`Context`数据。下面的`value_from_db`字段展示了如何从`Context`中获取一个数据库连接。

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
