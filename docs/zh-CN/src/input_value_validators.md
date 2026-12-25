# 输入值校验器

`graphql-turbo`内置了一些常用的校验器，你可以在对象字段的参数或者`InputObject`的字段上使用它们。

- **maximum=N** 指定数字不能大于`N`
- **minimum=N** 指定数字不能小于`N`
- **multiple_of=N** 指定数字必须是`N`的倍数，0 也算
- **max_items=N** 指定列表的长度不能大于`N`
- **min_items=N** 指定列表的长度不能小于`N`
- **max_length=N** 字符串的长度（UTF-8 字节数）不能大于`N`
- **min_length=N** 字符串的长度（UTF-8 字节数）不能小于`N`
- **chars_max_length=N** 字符串中 unicode 字符的数量不能大于`N`
- **chars_min_length=N** 字符串中 unicode 字符的数量不能小于`N`
- **regex=RE** 字符串中必须有一部分匹配 `RE`。要匹配整个字符串，请让表达式以 `^` 开头并以 `$` 结尾。需要启用 `regex` 特性，默认不启用
- **custom=EXPR** 由 `EXPR` 创建的[自定义校验器](#自定义校验器)

前三个也能校验 `Long`、`BigInt` 和 `BigDecimal`。后两种不做任何舍入：`0.3` 是 `0.1` 的倍数，而作为 `Float` 则不是。

对于电子邮件地址、URL、IP 地址或 UUID，请使用只能容纳有效值的类型：`graphql-turbo-extras` 的 `EmailAddress`、`url::Url`、`std::net::IpAddr` 或 `uuid::Uuid`。

```rust
# extern crate graphql_turbo;
use graphql_turbo::*;

struct Query;

#[Object]
impl Query {
    /// name 参数的长度必须大于等于 5，小于等于 10
    async fn input(&self, #[graphql(validator(min_length = 5, max_length = 10))] name: String) -> Result<i32> {
#        todo!()    
    }
}
```

## 校验列表成员

你可以打开`list`属性表示校验器作用于一个列表内的所有成员：

```rust
# extern crate graphql_turbo;
use graphql_turbo::*;

struct Query;

#[Object]
impl Query {
    async fn input(&self, #[graphql(validator(list, max_length = 10))] names: Vec<String>) -> Result<i32> {
#        todo!()
    }
}
```

## 客户端得到什么

校验器的错误带有错误码，并在扩展中给出相关的数据：

| 校验器 | `code` | 扩展 |
| --- | --- | --- |
| `maximum` | `VALUE_TOO_LARGE` | `limit`、`actual` |
| `minimum` | `VALUE_TOO_SMALL` | `limit`、`actual` |
| `multiple_of` | `VALUE_NOT_MULTIPLE` | `limit`、`actual` |
| `max_length`、`chars_max_length` | `VALUE_TOO_LONG` | `limit`、`actual`、`unit` |
| `min_length`、`chars_min_length` | `VALUE_TOO_SHORT` | `limit`、`actual`、`unit` |
| `max_items` | `TOO_MANY_ITEMS` | `limit`、`actual` |
| `min_items` | `TOO_FEW_ITEMS` | `limit`、`actual` |
| `regex` | `VALUE_PATTERN_MISMATCH` | `pattern` |
| `custom` | `BAD_USER_INPUT` | 你设置的内容 |

`unit` 是 `BYTES` 或 `CHARACTERS`。

如果出错的值在参数的内部，扩展中会有指向它的 `path`，例如 `["rows", 2, "name"]`。`list` 校验器的错误还有该成员的 `index`，除非类型是集合。与 `message` 并列的 `path` 则按照规范是字段的路径。

标记为 `secret` 的参数或输入字段，其值不会出现在错误中：消息里以 `<secret>` 代替，并且没有 `actual`。这也适用于它内部的所有值。`SecretString` 和 `SecretBox` 无需标记就是保密的。`custom` 校验器说什么由你决定。

## 校验器中的错误

什么都不拒绝或拒绝一切的校验器是宏的编译错误：`min_length = 5, max_length = 3`、`multiple_of = 0`，或没有成员校验器的 `list`。用在无法校验的类型上，或用在不同时是 `InputObject` 的 `SimpleObject` 的字段上，也是编译错误。要在自己的标量上使用 `minimum`、`maximum` 和 `multiple_of`，请实现 `validators::Number`；长度校验器和 `regex` 则需要实现 `AsRef<str>`。

不是正则表达式的模式会在构建 schema 时成为 `SchemaError::InvalidPattern`，其中指出参数以及模式中出错的位置。

## 自定义校验器

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
struct MyValidator {
    expect: i32,
}

impl MyValidator {
    pub fn new(n: i32) -> Self {
        MyValidator { expect: n }
    }
}

impl CustomValidator<i32> for MyValidator {
    fn check(&self, value: &i32) -> Result<(), InputValueError<i32>> {
        if *value == self.expect {
            Ok(())
        } else {
            Err(InputValueError::custom(format!("expect 100, actual {}", value)))
        }
    }
}

struct Query;

#[Object]
impl Query {
    /// n 的值必须等于 100
    async fn value(
        &self,
        #[graphql(validator(custom = "MyValidator::new(100)"))] n: i32,
    ) -> i32 {
        n
    }
}
```
