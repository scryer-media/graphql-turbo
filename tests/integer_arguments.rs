// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! `Int` has 32 bits in an argument too, whatever type it is read as.

#![cfg(feature = "resolvers")]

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
async fn both(int_width: IntWidth, field: &str, ty: &str, value: i128) -> [Response; 2] {
    let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
        .int_width(int_width)
        .finish()
        .unwrap();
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
        for int_width in [IntWidth::Bits32, IntWidth::Bits64] {
            for response in both(int_width, field, ty, value).await {
                assert_eq!(response.errors, [], "{field}");
                assert_eq!(response.data, value!({ field: value.to_string() }));
            }
        }
    }
    for (field, ty, value) in [
        ("long", "Long", i128::from(i64::MAX) + 1),
        ("size", "Size", 0),
        ("size", "Size", -1),
    ] {
        for int_width in [IntWidth::Bits32, IntWidth::Bits64] {
            for response in both(int_width, field, ty, value).await {
                assert_eq!(response.errors.len(), 1, "{field}: {value}");
            }
        }
    }
}

#[tokio::test]
async fn an_int_takes_32_bits() {
    for (field, min) in [("int", MIN), ("count", 0)] {
        for value in [min, MAX] {
            for response in both(IntWidth::Bits32, field, "Int", value).await {
                assert_eq!(response.errors, [], "{field}");
                assert_eq!(response.data, value!({ field: value.to_string() }));
            }
        }
        for value in [min - 1, MAX + 1, 1 << 40] {
            for response in both(IntWidth::Bits32, field, "Int", value).await {
                assert_eq!(response.errors.len(), 1, "{field}: {value}");
            }
        }
    }
}

#[tokio::test]
async fn an_int_takes_all_of_its_type_where_that_is_set() {
    let (least, most) = (i128::from(i64::MIN), i128::from(i64::MAX));
    for (field, takes, refuses) in [
        (
            "int",
            [least, MIN - 1, MAX + 1, most],
            [least - 1, most + 1],
        ),
        (
            "count",
            [0, MAX + 1, most + 1, u64::MAX.into()],
            [-1, least],
        ),
    ] {
        for value in takes {
            for response in both(IntWidth::Bits64, field, "Int", value).await {
                assert_eq!(response.errors, [], "{field}");
                assert_eq!(response.data, value!({ field: value.to_string() }));
            }
        }
        for value in refuses {
            for response in both(IntWidth::Bits64, field, "Int", value).await {
                assert_eq!(response.errors.len(), 1, "{field}: {value}");
                assert_eq!(response.errors[0].code, Some(ErrorCode::BadUserInput));
            }
        }
    }
}

/// The key of an entity is not an argument, but it has the same type.
#[tokio::test]
async fn a_key_of_an_entity() {
    #[derive(SimpleObject)]
    struct Item {
        id: String,
    }

    struct Query;

    #[Object]
    impl Query {
        #[graphql(entity)]
        async fn item(&self, id: i64) -> Item {
            Item { id: id.to_string() }
        }
    }

    let query = |id: i128| {
        format!(
            "{{ _entities(representations: [{{ __typename: \"Item\", id: {id} }}]) {{ ... on Item {{ id }} }} }}"
        )
    };
    for (int_width, id, taken) in [
        (IntWidth::Bits32, MAX, true),
        (IntWidth::Bits32, MAX + 1, false),
        (IntWidth::Bits64, MAX + 1, true),
        (IntWidth::Bits64, i64::MAX.into(), true),
        (IntWidth::Bits64, i128::from(i64::MAX) + 1, false),
    ] {
        let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
            .int_width(int_width)
            .finish()
            .unwrap();
        let response = schema.execute(query(id)).await;
        if taken {
            assert_eq!(response.errors, []);
            let expected = value!({ "_entities": [{ "id": id.to_string() }] });
            assert_eq!(response.data, expected);
        } else {
            assert_eq!(response.errors.len(), 1, "{id}");
            assert_eq!(response.errors[0].code, Some(ErrorCode::BadUserInput));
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
        assert_eq!(T::check(&value).is_ok(), int, "{name}: {number}");
        assert_eq!(
            shown(T::parse(value.clone())),
            int.then(|| number.to_string()),
            "{name}: {number}"
        );
        assert_eq!(T::check_long(&value).is_ok(), own, "{name}: {number}");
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
        assert!(T::check(&value).is_err(), "{name}: {value}");
        assert!(T::check_long(&value).is_err(), "{name}: {value}");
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
