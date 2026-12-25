# Input value validators

`graphql-turbo` has some common validators built-in, you can use them on the parameters of object fields or on the fields of `InputObject`.

- **maximum=N** the number cannot be greater than `N`.
- **minimum=N** the number cannot be less than `N`.
- **multiple_of=N** the number must be a multiple of `N`, as 0 is.
- **max_items=N** the length of the list cannot be greater than `N`.
- **min_items=N** the length of the list cannot be less than `N`.
- **max_length=N** the length of the string, in bytes of UTF-8, cannot be greater than `N`.
- **min_length=N** the length of the string, in bytes of UTF-8, cannot be less than `N`.
- **chars_max_length=N** the count of the unicode chars cannot be greater than `N`.
- **chars_min_length=N** the count of the unicode chars cannot be less than `N`.
- **regex=RE** a part of the string must match `RE`. For a rule about all of it, write `^…$`, [as below](#regular-expressions). It needs the `regex` feature, which is off by default.
- **custom=EXPR** the validator of your own that `EXPR` makes, [as below](#custom-validator).

The first three also check a `Long`, a `BigInt` and a `BigDecimal`. Nothing is rounded for the last two: `0.3` is a multiple of `0.1`, which it is not as a `Float`.

For an email address, a URL, an IP address or a UUID, use a type that only holds valid ones: `EmailAddress` of `graphql-turbo-extras`, `url::Url`, `std::net::IpAddr` or `uuid::Uuid`.

```rust
# extern crate graphql_turbo;
use graphql_turbo::*;

struct Query;

#[Object]
impl Query {
    /// The length of the name must be greater than or equal to 5 and less than or equal to 10.
    async fn input(&self, #[graphql(validator(min_length = 5, max_length = 10))] name: String) -> Result<i32> {
#         todo!()
    }
}
```

The validators run in the order of the list above, whatever order you write them in, and the first that refuses the value ends the check. So a text that `max_length` refuses never gets to the `regex` or the `custom` validator beside it.

## Check every member of the list

You can enable the `list` attribute, and the validator will check all members in list:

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

## What a client gets

The error of a validator has a code, and the facts it is about in its extensions:

| Validator | `code` | Extensions |
| --- | --- | --- |
| `maximum` | `VALUE_TOO_LARGE` | `limit`, `actual` |
| `minimum` | `VALUE_TOO_SMALL` | `limit`, `actual` |
| `multiple_of` | `VALUE_NOT_MULTIPLE` | `limit`, `actual` |
| `max_length`, `chars_max_length` | `VALUE_TOO_LONG` | `limit`, `actual`, `unit` |
| `min_length`, `chars_min_length` | `VALUE_TOO_SHORT` | `limit`, `actual`, `unit` |
| `max_items` | `TOO_MANY_ITEMS` | `limit`, `actual` |
| `min_items` | `TOO_FEW_ITEMS` | `limit`, `actual` |
| `regex` | `VALUE_PATTERN_MISMATCH` | `pattern` |
| `custom` | `BAD_USER_INPUT` | those you set |

The `unit` is `BYTES` or `CHARACTERS`.

If the value is inside of the argument, the extensions have the `path` to it, such as `["rows", 2, "name"]`. The error of a `list` validator also has the `index` of the item, unless the type is a set. The `path` beside the `message` is that of the field, as the specification says.

The value of an argument or input field that is marked `secret` is not in the error: `<secret>` stands for it in the message, and there is no `actual`. This holds for all that is inside of it. A `SecretString` or `SecretBox` is secret without the mark. What a `custom` validator says is up to you. It gets a `SecretString` as it is: `{:?}` of it has no text, and what you make of `expose_secret()` should not be in the error. For a `SecretBox<T>` it gets the `T`.

## Mistakes in a validator

A validator that can refuse nothing, or everything, is an error of the macro: `min_length = 5, max_length = 3`, `multiple_of = 0`, or `list` with no validator for the items. So is one for a type it cannot check, or on a field of a `SimpleObject` that is not an `InputObject` as well. For `minimum`, `maximum` and `multiple_of` on a scalar of your own, implement `validators::Number`; for the lengths and `regex`, implement `AsRef<str>`.

A pattern that is not a regular expression is a `SchemaError::InvalidPattern` when the schema is built. It names the argument and the place in the pattern.

## Regular expressions

The pattern is searched for anywhere in the value. `[a-z]+` accepts `123abc!`, as it finds `abc`. For a rule about the whole value, write `^[a-z]+$`:

```rust
# extern crate graphql_turbo;
use graphql_turbo::*;

struct Query;

#[Object]
impl Query {
    async fn user(
        &self,
        #[graphql(validator(chars_max_length = 64, regex = r"^[\p{L}\p{N}_-]+$"))] name: String,
    ) -> Result<i32> {
#        todo!()
    }
}
```

The syntax is that of the crate `regex`, which is not that of JavaScript.

The `regex` feature is off by default because the crate is large: it adds about 2 seconds to a build from nothing and 1.3 MB to the program, unless something else in the program uses it already.

A pattern is compiled once, by the check of the schema, and no request compiles it again. Most patterns take 10 to 100 microseconds and 10 to 60 KB for that, and 5 to 45 KB more at the first value. A few habits keep a pattern small:

- Limit the length with `chars_max_length` and not in the pattern, above all beside a class of Unicode such as `\p{L}` or `\w`. This is what the two ways of writing one rule take:

  | | `^[\p{L}\p{N}_-]{1,64}$` | `^[\p{L}\p{N}_-]+$` with `chars_max_length = 64` |
  | --- | --- | --- |
  | To compile | 7.9 ms | 0.13 ms |
  | Memory that is kept | 3.5 MB | 61 KB |
  | Memory while it compiles | 12 MB | 0.4 MB |
  | Instructions for a value of 16 bytes | 5,040 | 374 |
  | Instructions for a value of 64 bytes | 17,495 | 770 |

- Write `[0-9]` for the ten digits: `\d` accepts those of every script, as `\w` does letters.

## Custom validator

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
    /// n must be equal to 100
    async fn value(
        &self,
        #[graphql(validator(custom = "MyValidator::new(100)"))] n: i32,
    ) -> i32 {
        n
    }
}
```
