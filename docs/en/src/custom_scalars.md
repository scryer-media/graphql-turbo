# Custom scalars

In `Async-graphql` most common scalar types are built in, but you can also create your own scalar types.

Using `graphql-turbo::Scalar`, you can add support for a scalar when you implement it. You only need to implement parsing and output functions.

The following example defines a 64-bit integer scalar where its input and output are strings.

```rust
# extern crate graphql_turbo;
use graphql_turbo::*;

struct StringNumber(i64);

#[Scalar]
impl ScalarType for StringNumber {
    fn parse(value: Value) -> InputValueResult<Self> {
        if let Value::String(value) = &value {
            // Parse the integer value
            Ok(value.parse().map(StringNumber)?)
        } else {
            // If the type does not match
            Err(InputValueError::expected_type(value))
        }
    }

    fn to_value(&self) -> Value {
        Value::String(self.0.to_string())
    }
}
```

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

With the features `chrono`, `time` and `jiff`, `DateTime<Utc>`, `OffsetDateTime` and `Timestamp` are the same scalar, and a schema can have all of them. `TryFrom` converts between them and `DateTime`.

In a dynamic schema, use `TypeRef::DATE_TIME`. It needs no scalar to be registered.

## Integers that need more than 32 bits

`Int` is a signed integer of 32 bits, also where the Rust type is an `i64` or a `u64`. A `NewType` with a name is a scalar of
its own that takes all values of the type in it:

```rust
# extern crate graphql_turbo;
use graphql_turbo::*;

#[derive(NewType)]
#[graphql(name = "Long")]
struct Long(i64);
```

## Use `scalar!` macro to define scalar

If your type implemented `serde::Serialize` and `serde::Deserialize`, then you can use this macro to define a scalar more simply.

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

scalar!(MyValue);

// Rename to `MV`.
// scalar!(MyValue, "MV");

// Rename to `MV` and add description.
// scalar!(MyValue, "MV", "This is my value");
```
