//! Has a type around one value serialize and deserialize as that value.

/// What `#[serde(transparent)]` does, without the macro of serde for it.
macro_rules! transparent_serde {
    ($ty:ty, $inner:ty $(, [$($generics:tt)+])?) => {
        impl$(<$($generics)+>)? ::serde_core::Serialize for $ty
        where
            $inner: ::serde_core::Serialize,
        {
            fn serialize<S: ::serde_core::Serializer>(
                &self,
                serializer: S,
            ) -> ::std::result::Result<S::Ok, S::Error> {
                ::serde_core::Serialize::serialize(&self.0, serializer)
            }
        }

        impl<'de, $($($generics)+)?> ::serde_core::Deserialize<'de> for $ty
        where
            $inner: ::serde_core::Deserialize<'de>,
        {
            fn deserialize<D: ::serde_core::Deserializer<'de>>(
                deserializer: D,
            ) -> ::std::result::Result<Self, D::Error> {
                ::serde_core::Deserialize::deserialize(deserializer).map(Self)
            }
        }
    };
}
