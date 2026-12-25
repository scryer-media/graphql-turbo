---
title: Input value validators
---

A validator checks a field argument or an `InputObject` field before the resolver body runs. A failed check produces a field error. To restrict who may call a field, use a [guard](field_guard.md).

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

The first validator that refuses the value ends the check, and the order does not depend on how you write them: the number of items, the numbers, the lengths, `regex`, and `custom` at last. So a text that `max_length` refuses never gets to the `regex` or the `custom` validator beside it.

## Check each item of a list

With `list`, the validators beside it are for the items. Only `max_items` and `min_items` are for the list itself:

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

The error of a validator has a code, and the facts it is about in its extensions. The [reference of scalars and error codes](scalars.md#a-value-that-is-refused) has all of them. That of a `custom` validator is `BAD_USER_INPUT`, unless you set another.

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

The `regex` feature is off by default because the crate is large.

A pattern is compiled once, by the check of the schema, and no request compiles it again. Two habits keep a pattern small and fast:

- Limit the length with `chars_max_length` and not in the pattern, above all beside a class of Unicode such as `\p{L}` or `\w`. For `^[\p{L}\p{N}_-]{1,64}$`, the program keeps 64 copies of a large class.
- Write `[0-9]` for the ten digits: `\d` accepts those of every script, as `\w` does letters.

## Custom validator

Implement `CustomValidator` for the type of the argument. An `InputValueError` can have extensions of its own, with `with_extension`.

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
            Err(InputValueError::custom(format!("expect {}, actual {}", self.expect, value)))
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
