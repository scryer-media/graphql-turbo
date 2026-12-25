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
