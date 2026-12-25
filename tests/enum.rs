#![cfg(feature = "resolvers")]

use graphql_turbo::*;

#[tokio::test]
pub async fn test_enum_type() {
    #[derive(Enum, Copy, Clone, Eq, PartialEq)]
    enum MyEnum {
        A,
        B,
    }

    #[derive(InputObject)]
    struct MyInput {
        value: MyEnum,
    }

    struct Root {
        value: MyEnum,
    }

    #[Object]
    impl Root {
        async fn value(&self) -> MyEnum {
            self.value
        }

        async fn test_arg(&self, input: MyEnum) -> MyEnum {
            input
        }

        async fn test_input<'a>(&self, input: MyInput) -> MyEnum {
            input.value
        }
    }

    let schema = Schema::new(Root { value: MyEnum::A }, EmptyMutation, EmptySubscription).unwrap();
    let query = r#"{
            value
            testArg(input: A)
            testInput(input: {value: B})
        }"#
    .to_owned();
    assert_eq!(
        schema.execute(&query).await.data,
        value!({
            "value": "A",
            "testArg": "A",
            "testInput": "B",
        })
    );
}

#[tokio::test]
pub async fn test_enum_derive_and_item_attributes() {
    use serde::Deserialize;

    #[derive(Deserialize, Debug, Enum, Copy, Clone, Eq, PartialEq)]
    enum Test {
        #[serde(alias = "Other")]
        Real,
    }

    #[derive(Deserialize, PartialEq, Debug)]
    #[allow(dead_code)]
    struct TestStruct {
        value: Test,
    }

    assert_eq!(
        from_value::<TestStruct>(value!({"value": "Other"})).unwrap(),
        TestStruct { value: Test::Real }
    );
}

#[tokio::test]
pub async fn test_remote_enum() {
    #[derive(Enum, Copy, Clone, Eq, PartialEq)]
    #[graphql(remote = "remote::RemoteEnum")]
    enum LocalEnum {
        A,
        B,
        C,
    }

    mod remote {
        pub enum RemoteEnum {
            A,
            B,
            C,
        }
    }

    let _: remote::RemoteEnum = LocalEnum::A.into();
    let _: LocalEnum = remote::RemoteEnum::A.into();
}

#[tokio::test]
pub async fn test_display() {
    #[derive(Enum, Copy, Clone, Eq, PartialEq)]
    #[graphql(display)]
    enum MyEnum {
        A,
        #[graphql(name = "bbb")]
        B,
        C,
    }

    assert_eq!(MyEnum::A.to_string(), "A");
    assert_eq!(MyEnum::B.to_string(), "bbb");
    assert_eq!(MyEnum::C.to_string(), "C");
}

/// A variant is found by its place among the variants, unless it has a number.
#[tokio::test]
async fn names_of_numbered_variants() {
    #[derive(Enum, Copy, Clone, Eq, PartialEq, Debug)]
    enum Plain {
        First,
        Second,
        #[graphql(name = "LAST")]
        Third,
    }

    #[derive(Enum, Copy, Clone, Eq, PartialEq, Debug)]
    #[repr(i8)]
    enum Numbered {
        High = 100,
        Next,
        Low = -3,
    }

    fn check<T: resolver_utils::EnumType + InputType + std::fmt::Debug>(names: [&str; 3]) {
        assert_eq!(T::NAMES, names);
        for (value, name) in T::VALUES.iter().zip(names) {
            let named = Value::Enum(Name::new(name));
            assert_eq!(value.name(), name);
            assert_eq!(value.to_value().unwrap(), named);
            assert_eq!(T::parse(Some(named)).ok().unwrap(), *value);
        }
        assert!(T::parse(Some(Value::Enum(Name::new("OTHER")))).is_err());
        assert!(T::parse(Some(Value::from(1))).is_err());
        assert!(T::parse(None).is_err());
    }
    check::<Plain>(["FIRST", "SECOND", "LAST"]);
    check::<Numbered>(["HIGH", "NEXT", "LOW"]);
}

/// An enum written by hand, with tables that do not agree, has no more variants than
/// both.
#[test]
fn enum_by_hand() {
    #[derive(Copy, Clone, Eq, PartialEq, Debug)]
    struct Odd(u8);

    impl resolver_utils::EnumType for Odd {
        const NAMES: &'static [&'static str] = &["ONE", "THREE", "FIVE"];
        const VALUES: &'static [Self] = &[Self(1), Self(3)];
    }

    #[Scalar]
    impl ScalarType for Odd {
        fn parse(value: Value) -> InputValueResult<Self> {
            resolver_utils::parse_enum(value)
        }

        fn to_value(&self) -> Value {
            resolver_utils::enum_value(*self)
        }
    }

    let parse = |name| <Odd as InputType>::parse(Some(Value::Enum(Name::new(name))));
    assert_eq!(parse("THREE").ok(), Some(Odd(3)));
    assert!(parse("FIVE").is_err());
    assert_eq!(resolver_utils::EnumType::name(Odd(3)), "THREE");
    assert_eq!(resolver_utils::EnumType::name(Odd(5)), "");
}
