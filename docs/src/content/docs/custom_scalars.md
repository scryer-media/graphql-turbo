---
title: Custom scalars
---

Check the [built-in scalars](scalars.md) first. To define a new representation, apply `#[Scalar]` to a `ScalarType` implementation. `parse` converts client input into a Rust value. `to_value` converts the Rust value back to GraphQL output.

`IntegerText` stores an `i64` in Rust but accepts and returns a string. For example, a client sends `"42"`. A JSON number such as `42` fails the type check.

```rust
# extern crate graphql_turbo;
use graphql_turbo::*;

struct IntegerText(i64);

#[Scalar]
impl ScalarType for IntegerText {
    fn parse(value: Value) -> InputValueResult<Self> {
        if let Value::String(value) = &value {
            Ok(value.parse().map(IntegerText)?)
        } else {
            Err(InputValueError::expected_type(value))
        }
    }

    fn to_value(&self) -> Value {
        Value::String(self.0.to_string())
    }
}
```

A value that `parse` refuses is an error of the request, and nothing of the request is executed. The error has the reason that `parse` gives. For this, `parse` is called when the request is checked, and once more for the resolver.

If that takes long, write `ScalarType::check` too. It gets the value without a copy of it, and says why it is not one of the scalar. What it does not find is found by `parse`, and is an error of the field.

The value of a variable stays with the request, and `parse` gets a copy of it. If looking at the value is enough, or if only a part of it is kept, write `ScalarType::parse_ref` too: it does the same as `parse` for a `&Value`, and nothing is copied for it. A `NewType` with a name of its own reads the scalar in it with `parse_long_ref`, so write that as well if there is one: it may call `parse_ref`.

A value in the query may be an object or a list with variables in it, as `{ from: $start }` for a scalar that takes any JSON. It is checked with the values that the variables have in this request, so the same query may be refused for one request and not for another. If one of the variables has no value, nothing is checked before the request runs. Its key is left out of the object, and an error in the rest is that of the field.

## Dates and times

`DateTime` is an instant with an offset from UTC, as text in the format of RFC 3339. No feature has to be turned on for it:

```rust
# extern crate graphql_turbo;
use graphql_turbo::*;
use std::time::SystemTime;

struct Query;

#[Object]
impl Query {
    async fn now(&self) -> Result<DateTime> {
        Ok(DateTime::try_from(SystemTime::now())?)
    }

    async fn in_utc(&self, at: DateTime) -> Result<DateTime> {
        Ok(at.with_offset(0)?)
    }
}

# #[tokio::main]
# async fn main() {
# let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
let response = schema.execute(r#"{ inUtc(at: "2024-02-29T12:30:00.5+01:00") }"#).await;
assert_eq!(response.data, value!({ "inUtc": "2024-02-29T11:30:00.500Z" }));
# }
```

An argument needs an offset, `Z` or one such as `+01:00`, and has at most nine digits after the point. In a response there are none, three, six or nine, and an offset of zero is `Z`. Two dates are equal if they are the same instant.

With the features `time` and `jiff`, `OffsetDateTime`, `UtcDateTime` and the `Timestamp` of both are the same scalar, as is the `DateTime` of `chrono` with its feature, and a schema can have all of them. `TryFrom` converts between them and `DateTime`.

`Date`, such as `"2024-02-29"`, and `LocalTime`, such as `"12:30:00.500"`, are the two parts on their own, without an offset. The `Date` of a `DateTime` is the one in UTC:

```rust
# extern crate graphql_turbo;
use graphql_turbo::*;

# fn main() -> Result<()> {
let at = DateTime::parse("2023-12-24T23:00:00-05:00")?;
assert_eq!(Date::try_from(at)?, Date::new(2023, 12, 25)?);
assert_eq!(LocalTime::parse("09:30:00")?.hour(), 9);
# Ok(())
# }
```

The `Date` of `time` and `jiff` is the scalar `Date`, and their `Time` is `LocalTime`. [Scalars](scalars.md#dates-and-times-of-other-crates) has all types of these crates, and those of `chrono`.

In a dynamic schema, use `TypeRef::DATE_TIME`, `TypeRef::DATE` and `TypeRef::LOCAL_TIME`. They need no scalar to be registered.

## Durations

`Duration` is a length of time as text of ISO 8601. `std::time::Duration` is the same scalar, so a resolver can use it as it is:

```rust
# extern crate graphql_turbo;
use graphql_turbo::*;
use std::time::Duration;

struct Query;

#[Object]
impl Query {
    async fn twice(&self, wait: Duration) -> Duration {
        wait.saturating_mul(2)
    }
}

# #[tokio::main]
# async fn main() {
# let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
let response = schema.execute(r#"{ twice(wait: "PT45M0.5S") }"#).await;
assert_eq!(response.data, value!({ "twice": "PT1H30M1S" }));
# }
```

An argument has days of 24 hours, hours, minutes and seconds, such as `P1DT2H30M`, or weeks alone, such as `P2W`. Only seconds have a fraction, of at most nine digits. Years and months are refused, as they are not all as long, and so is a negative duration.

The `Duration` of `time` and the `SignedDuration` of `jiff` are the same scalar, and so is the `Duration` of `chrono` with the feature `chrono-duration`. A negative one is an error at its field. The `Span` of `jiff` may have years and months and be negative, and is a scalar of its own, `Span`: `P1Y2M10DT2H30M`. In a dynamic schema, use `TypeRef::DURATION`.

## UUIDs

`Uuid`, the scalar `UUID`, has the 16 bytes of one, and needs no feature. The type of the `uuid` crate, with the feature `uuid`, is the same scalar, and `From` converts between the two:

```rust
# extern crate graphql_turbo;
use graphql_turbo::*;

struct Query;

#[Object]
impl Query {
    async fn same(&self, id: Uuid) -> Uuid {
        id
    }
}

# #[tokio::main]
# async fn main() {
# let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
let response = schema
    .execute(r#"{ same(id: "F81D4FAE-7DEC-11D0-A765-00A0C91E6BF6") }"#)
    .await;
assert_eq!(response.data, value!({ "same": "f81d4fae-7dec-11d0-a765-00a0c91e6bf6" }));
# }
```

An argument has 36 characters, with hyphens. In a dynamic schema, use `TypeRef::UUID`.

## Numbers of any size

`BigInt` and `BigDecimal`, with the feature `big-numbers`, are exact. They are text in a response, since most clients read a JSON number as a float:

```rust
# extern crate graphql_turbo;
use graphql_turbo::*;

struct Query;

#[Object]
impl Query {
    async fn price(&self) -> Result<BigDecimal> {
        Ok(BigDecimal::parse("19.90")?)
    }

    async fn is_big(&self, value: BigInt) -> bool {
        value > BigInt::from(i64::MAX)
    }
}

# #[tokio::main]
# async fn main() {
let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
    .limit_big_number_digits(100)
    .finish()
    .unwrap();
let response = schema.execute(r#"{ price isBig(value: "9223372036854775808") }"#).await;
assert_eq!(response.data, value!({ "price": "19.90", "isBig": true }));
# }
```

An argument is text too. An integer that fits in 64 bits may also be a number: `42`, but not `1.5` or `1e3`, which have to be `"1.5"` and `"1e3"`. A number with a point is a float before a scalar sees it, and is refused rather than rounded.

A zero in a variable is the exception. JSON libraries read the integer `-0` as a float, the same one as `0.0`, so an integer scalar, also `Int`, `Long` and `ID`, takes `-0`, `-0.0` and `0.0` in a variable as 0. In a query it takes `-0`, and no zero with a point.

`BigDecimal` keeps the zeros at the end: `1.50` stays `1.50`, and equals `1.5`. An exponent is written out, so `"1.50e3"` becomes `1500`.

An argument may have 4,096 digits, or as many as `limit_big_number_digits` says. An exponent counts for the digits it stands for.

Neither type calculates. They convert from and to the integers of Rust, and `as_str` has the text for a crate that does. In a dynamic schema, use `TypeRef::BIG_INT` and `TypeRef::BIG_DECIMAL`.

## Integers that need more than 32 bits

`Int` is a signed integer of 32 bits, also where the Rust type is an `i64` or a `u64`, unless the schema sets [`int_width`](define_schema.md#integers). `Long` has 64, and is a JSON number like `Int`. For the others, a `NewType` with a name is a scalar of its own that takes all values of the type in it:

```rust
# extern crate graphql_turbo;
use graphql_turbo::*;

#[derive(NewType)]
#[graphql(name = "UnsignedLong")]
struct UnsignedLong(u64);

struct Query;

#[Object]
impl Query {
    async fn free_space(&self) -> Long {
        Long(3_000_000_000)
    }

    async fn id(&self) -> UnsignedLong {
        UnsignedLong(u64::MAX)
    }
}
```

JavaScript holds integers exactly only up to 9,007,199,254,740,991. For larger ones that have to be exact there, use `BigInt`. In a dynamic schema, use `TypeRef::LONG`.

## Bytes

`Bytes` is any bytes as base64 text. The `Bytes` of the crate `bytes` is the same scalar:

```rust
# extern crate graphql_turbo;
use graphql_turbo::*;

struct Query;

#[Object]
impl Query {
    async fn reversed(&self, mut data: Bytes) -> Bytes {
        data.0.reverse();
        data
    }
}

# #[tokio::main]
# async fn main() {
let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
    .limit_decoded_bytes(1024)
    .finish()
    .unwrap();
let response = schema.execute(r#"{ reversed(data: "-_8") }"#).await;
assert_eq!(response.data, value!({ "reversed": "//s=" }));
# }
```

In a response, the text has the standard alphabet and padding. An argument may also have the URL-safe one, or no padding. It may stand for 16 MiB, or for as many bytes as `limit_decoded_bytes` says.

Base64 is a third longer than the bytes, and all of it is in memory. For files, use an `Upload`. In a dynamic schema, use `TypeRef::BYTES`.

## Any JSON

`Json<T>`, the scalar `JSON`, is a value that the schema says nothing about: a `T` that implements the traits of `serde`, or a `Value`, which can be anything. With the feature `serde_json`, a `serde_json::Value` is the same scalar.

```rust
# extern crate graphql_turbo;
use graphql_turbo::*;

struct Query;

#[Object]
impl Query {
    async fn settings(&self) -> Json<Value> {
        Json(value!({ "theme": "dark", "sizes": [1, 2] }))
    }
}
```

The type in the schema is `JSON!`, so a value that is `null` as a whole is an error at the field. Return an `Option<Json<T>>` where it can be that. A `null` in an object or a list is a value like any other.

A client cannot select fields of it, and a change to what is in it is not visible in the schema, so prefer an object where the fields are known. In a dynamic schema, use `TypeRef::JSON`.

## A scalar of a type with `serde`

`scalar!` makes a scalar of any type that implements `Serialize` and `Deserialize`. It takes a name and a description too:

```rust
# extern crate graphql_turbo;
# extern crate serde;
# use graphql_turbo::*;
# use serde::{Serialize, Deserialize};
# use std::collections::HashMap;
#[derive(Serialize, Deserialize)]
struct MyValue {
    a: i32,
    b: HashMap<String, i32>,
}

scalar!(MyValue, "MV", "This is my value");

// With the name of the type and no description:
// scalar!(MyValue);
```
