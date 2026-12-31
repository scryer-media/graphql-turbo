// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Reads structs from the members of an object, and newtypes from what they hold.
//!
//! The derive macros of serde would do this too. They bring `syn`, which all of a
//! build has to wait for, and they are made for every format, where this is for JSON.

#[cfg(any(
    feature = "resolvers",
    all(test, any(feature = "serde_json", feature = "sonic-rs"))
))]
use std::fmt::{self, Formatter};

#[cfg(any(
    feature = "resolvers",
    all(test, any(feature = "serde_json", feature = "sonic-rs"))
))]
use serde_core::de::{Deserializer, Error, Visitor};

/// A name that is one of these. `None` for another one.
#[cfg(any(
    feature = "resolvers",
    all(test, any(feature = "serde_json", feature = "sonic-rs"))
))]
pub(crate) struct OneOf(pub(crate) &'static [&'static str]);

#[cfg(any(
    feature = "resolvers",
    all(test, any(feature = "serde_json", feature = "sonic-rs"))
))]
impl<'de> serde_core::de::DeserializeSeed<'de> for OneOf {
    type Value = Option<&'static str>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_identifier(self)
    }
}

#[cfg(any(
    feature = "resolvers",
    all(test, any(feature = "serde_json", feature = "sonic-rs"))
))]
impl Visitor<'_> for OneOf {
    type Value = Option<&'static str>;

    fn expecting(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str("a name")
    }

    fn visit_str<E: Error>(self, name: &str) -> Result<Self::Value, E> {
        Ok(self.0.iter().copied().find(|known| *known == name))
    }
}

/// A name of a closed list, by what finds it there. `None` for another one.
#[cfg(feature = "resolvers")]
pub(crate) struct Named<T>(pub(crate) fn(&str) -> Option<T>);

#[cfg(feature = "resolvers")]
impl<'de, T> serde_core::de::DeserializeSeed<'de> for Named<T> {
    type Value = Option<T>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_identifier(self)
    }
}

#[cfg(feature = "resolvers")]
impl<T> Visitor<'_> for Named<T> {
    type Value = Option<T>;

    fn expecting(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str("a name")
    }

    fn visit_str<E: Error>(self, name: &str) -> Result<Self::Value, E> {
        Ok((self.0)(name))
    }
}

/// Reads the members of an object into a struct of options, which are `None` for what
/// is not there. Members with other names are left out, and one that is there twice is
/// an error.
#[cfg(any(
    feature = "resolvers",
    all(test, any(feature = "serde_json", feature = "sonic-rs"))
))]
macro_rules! read_members {
    ($deserializer:expr, $what:literal, { $($member:ident = $name:literal: $ty:ty),* $(,)? }) => {{
        struct Members {
            $($member: Option<$ty>,)*
        }

        struct MembersVisitor;

        const NAMES: &[&str] = &[$($name),*];

        impl<'de> ::serde_core::de::Visitor<'de> for MembersVisitor {
            type Value = Members;

            fn expecting(&self, f: &mut ::std::fmt::Formatter<'_>) -> ::std::fmt::Result {
                f.write_str($what)
            }

            fn visit_map<A: ::serde_core::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> ::std::result::Result<Members, A::Error> {
                let mut members = Members { $($member: None,)* };
                while let Some(name) = map.next_key_seed($crate::members::OneOf(NAMES))? {
                    match name {
                        $(Some($name) => {
                            if members.$member.is_some() {
                                return Err(::serde_core::de::Error::duplicate_field($name));
                            }
                            members.$member = Some(map.next_value()?);
                        })*
                        _ => {
                            map.next_value::<::serde_core::de::IgnoredAny>()?;
                        }
                    }
                }
                Ok(members)
            }
        }

        ::serde_core::Deserializer::deserialize_struct($deserializer, $what, NAMES, MembersVisitor)
    }};
}
#[cfg(feature = "resolvers")]
pub(crate) use read_members;

/// The traits of serde for a struct of one field, which is written as that field is.
macro_rules! transparent {
    ($name:ident $(<$param:ident $(: $bound:path)*>)?) => {
        impl $(<$param: ::serde_core::Serialize $(+ $bound)*>)? ::serde_core::Serialize
            for $name $(<$param>)?
        {
            fn serialize<S: ::serde_core::Serializer>(
                &self,
                serializer: S,
            ) -> ::std::result::Result<S::Ok, S::Error> {
                self.0.serialize(serializer)
            }
        }

        impl<'de $(, $param: ::serde_core::Deserialize<'de> $(+ $bound)*)?>
            ::serde_core::Deserialize<'de> for $name $(<$param>)?
        {
            fn deserialize<D: ::serde_core::Deserializer<'de>>(
                deserializer: D,
            ) -> ::std::result::Result<Self, D::Error> {
                ::serde_core::Deserialize::deserialize(deserializer).map(Self)
            }
        }
    };
}
pub(crate) use transparent;

// They read JSON, so they need an engine for it.
#[cfg(all(test, any(feature = "serde_json", feature = "sonic-rs")))]
mod tests {
    use graphql_turbo_value::json;
    use serde_core::{Deserialize, Deserializer};

    #[derive(Debug, PartialEq)]
    struct Pair(Option<i32>, Option<Option<String>>);

    impl<'de> Deserialize<'de> for Pair {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            let members = read_members!(deserializer, "a pair", {
                one = "one": i32,
                other = "theOther": Option<String>,
            })?;
            Ok(Self(members.one, members.other))
        }
    }

    #[test]
    fn members_are_read_by_their_names() {
        for (text, expected) in [
            ("{}", Pair(None, None)),
            (r#"{"one":1}"#, Pair(Some(1), None)),
            (r#"{"theOther":null,"one":-1}"#, Pair(Some(-1), Some(None))),
            (
                r#"{"other":[{"one":2}],"theOther":"a","One":{},"\u006fne":3}"#,
                Pair(Some(3), Some(Some("a".to_string()))),
            ),
        ] {
            assert_eq!(json::from_slice::<Pair>(text.as_bytes()).unwrap(), expected);
        }
        for text in [
            "null",
            "1",
            r#""one""#,
            r#"[1,"a"]"#,
            r#"{"one":null}"#,
            r#"{"one":"1"}"#,
            r#"{"one":1,"one":1}"#,
            r#"{"theOther":null,"theOther":null}"#,
            r#"{"one":1"#,
        ] {
            assert!(json::from_slice::<Pair>(text.as_bytes()).is_err(), "{text}");
        }
    }
}
