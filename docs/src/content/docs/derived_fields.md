---
title: Derived fields
---

Use a derived field to expose the same calculation in a second format. The generated field calls the original resolver and converts its return value. If a query asks for both fields, plan for the resolver to run for each selection.

Here `date_rfc3339` is derived from `date_rfc2822`, and there is a `From` between the two types:

```rust
# extern crate jiff;
# use jiff::Timestamp;
# extern crate graphql_turbo;
# use graphql_turbo::*;
struct DateRFC3339(Timestamp);
struct DateRFC2822(Timestamp);

#[Scalar]
impl ScalarType for DateRFC3339 {
  fn parse(value: Value) -> InputValueResult<Self> { todo!() } 

  fn to_value(&self) -> Value {
    Value::String(self.0.to_string())
  }
}

#[Scalar]
impl ScalarType for DateRFC2822 {
  fn parse(value: Value) -> InputValueResult<Self> { todo!() } 

  fn to_value(&self) -> Value {
    Value::String(self.0.strftime("%a, %d %b %Y %T %z").to_string())
  }
}

impl From<DateRFC2822> for DateRFC3339 {
    fn from(value: DateRFC2822) -> Self {
      DateRFC3339(value.0)
    }
}

struct Query;

#[Object]
impl Query {
    #[graphql(derived(name = "date_rfc3339", into = "DateRFC3339"))]
    async fn date_rfc2822(&self, arg: String) -> DateRFC2822 {
        todo!()
    }
}
```

The schema has both, with the same arguments:

```graphql
type Query {
	dateRfc2822(arg: String!): DateRFC2822!
	dateRfc3339(arg: String!): DateRFC3339!
}
```

## Wrapper types

Rust does not let your crate write a `From` between two types of the standard library, such as `Vec<T>` and `Vec<U>`. For these, `with` names a function that converts the value:

```rust
# extern crate serde;
# use serde::{Serialize, Deserialize};
# extern crate graphql_turbo;
# use graphql_turbo::*;
#[derive(Serialize, Deserialize, Clone)]
struct ValueDerived(String);

#[derive(Serialize, Deserialize, Clone)]
struct ValueDerived2(String);

scalar!(ValueDerived);
scalar!(ValueDerived2);

impl From<ValueDerived> for ValueDerived2 {
    fn from(value: ValueDerived) -> Self {
        ValueDerived2(value.0)
    }
}

fn option_to_option<T, U: From<T>>(value: Option<T>) -> Option<U> {
    value.map(|x| x.into())
}

#[derive(SimpleObject)]
struct TestObj {
    #[graphql(derived(owned, name = "value2", into = "Option<ValueDerived2>", with = "option_to_option"))]
    pub value1: Option<ValueDerived>,
}
```
