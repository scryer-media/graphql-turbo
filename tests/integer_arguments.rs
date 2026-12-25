//! `Int` has 32 bits in an argument too, whatever type it is read as.

use std::{fmt::Display, num::*};

use graphql_turbo::*;
use serde::{Deserialize, Serialize};

const MIN: i128 = i32::MIN as i128;
const MAX: i128 = i32::MAX as i128;

/// An `Int` of another type.
#[derive(NewType)]
struct Count(u64);

/// A whole number of 64 bits.
#[derive(NewType)]
#[graphql(name = "Long")]
struct Long(i64);

/// One that is made of another.
#[derive(NewType)]
#[graphql(name)]
struct Longer(Long);

#[derive(NewType)]
#[graphql(name)]
struct Size(NonZeroU64);

#[derive(Serialize, Deserialize)]
struct Tick(i64);

scalar!(Tick);

struct Query;

#[Object]
impl Query {
    async fn int(&self, value: i64) -> String {
        value.to_string()
    }

    async fn count(&self, value: Count) -> String {
        value.0.to_string()
    }

    async fn long(&self, value: Long) -> String {
        value.0.to_string()
    }

    async fn longer(&self, value: Longer) -> String {
        value.0.0.to_string()
    }

    async fn size(&self, value: Size) -> String {
        value.0.to_string()
    }

    async fn tick(&self, value: Tick) -> String {
        value.0.to_string()
    }
}

/// The answer with the value in the query, and with it as a variable.
async fn both(field: &str, ty: &str, value: i128) -> [Response; 2] {
    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let literal = format!("{{ {field}(value: {value}) }}");
    let variable = Request::new(format!("query($value: {ty}!) {{ {field}(value: $value) }}"))
        .variables(json::from_str(&format!("{{\"value\": {value}}}")).unwrap());
    [
        schema.execute(literal).await,
        schema.execute(variable).await,
    ]
}

#[tokio::test]
async fn a_scalar_of_another_name_takes_64_bits() {
    let more = 1 << 40;
    for (field, ty, value) in [
        ("long", "Long", more),
        ("long", "Long", i64::MIN.into()),
        ("longer", "Longer", more),
        ("size", "Size", u64::MAX.into()),
        ("tick", "Tick", more),
    ] {
        for response in both(field, ty, value).await {
            assert_eq!(response.errors, [], "{field}");
            assert_eq!(response.data, value!({ field: value.to_string() }));
        }
    }
    for (field, ty, value) in [
        ("long", "Long", i128::from(i64::MAX) + 1),
        ("size", "Size", 0),
        ("size", "Size", -1),
    ] {
        for response in both(field, ty, value).await {
            assert_eq!(response.errors.len(), 1, "{field}: {value}");
        }
    }
}

#[tokio::test]
async fn an_int_takes_32_bits() {
    for (field, min) in [("int", MIN), ("count", 0)] {
        for value in [min, MAX] {
            for response in both(field, "Int", value).await {
                assert_eq!(response.errors, [], "{field}");
                assert_eq!(response.data, value!({ field: value.to_string() }));
            }
        }
        for value in [min - 1, MAX + 1, 1 << 40] {
            for response in both(field, "Int", value).await {
                assert_eq!(response.errors.len(), 1, "{field}: {value}");
            }
        }
    }
}

/// Validation and `parse` agree on every number and on what is not one.
fn check<T: ScalarType + Display>(min: i128, max: i128, zero: bool) {
    let name = std::any::type_name::<T>();
    let ends = [min, max, MIN, MAX, 0, u32::MAX.into(), i64::MAX.into()];
    let near = ends.iter().flat_map(|end| [end - 1, *end, end + 1]);
    for number in near {
        let Ok(value) = json::from_str::<Value>(&number.to_string()) else {
            continue;
        };
        let own = min <= number && number <= max && (zero || number != 0);
        let int = own && MIN <= number && number <= MAX;
        let shown = |value: InputValueResult<T>| value.ok().map(|value| value.to_string());
        assert_eq!(T::is_valid(&value), int, "{name}: {number}");
        assert_eq!(
            shown(T::parse(value.clone())),
            int.then(|| number.to_string()),
            "{name}: {number}"
        );
        assert_eq!(T::is_valid_long(&value), own, "{name}: {number}");
        assert_eq!(
            shown(T::parse_long(value)),
            own.then(|| number.to_string()),
            "{name}: {number}"
        );
    }
    for value in [
        value!(1.5),
        value!("1"),
        value!(true),
        value!([1]),
        value!(null),
    ] {
        assert!(!T::is_valid(&value), "{name}: {value}");
        assert!(!T::is_valid_long(&value), "{name}: {value}");
        assert!(T::parse(value.clone()).is_err(), "{name}: {value}");
        assert!(T::parse_long(value).is_err(), "{name}");
    }
}

#[test]
fn validation_agrees_with_parsing() {
    macro_rules! check {
        ($($ty:ident $non_zero:ident)*) => {$(
            let (min, max) = ($ty::MIN as i128, $ty::MAX as i128);
            check::<$ty>(min, max, true);
            check::<$non_zero>(min, max, false);
        )*};
    }
    check! {
        i8 NonZeroI8 i16 NonZeroI16 i32 NonZeroI32 i64 NonZeroI64 isize NonZeroIsize
        u8 NonZeroU8 u16 NonZeroU16 u32 NonZeroU32 u64 NonZeroU64 usize NonZeroUsize
    }
}
