// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{
    borrow::Cow,
    fmt::{self, Display},
};

use crate::registry::Text;

/// A type reference
#[derive(Debug, Clone, Eq, PartialEq, Hash)]
pub enum TypeRef {
    /// Named type
    Named(Cow<'static, str>),
    /// Non-null type
    NonNull(Box<TypeRef>),
    /// List type
    List(Box<TypeRef>),
}

impl Display for TypeRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TypeRef::Named(name) => write!(f, "{}", name),
            TypeRef::NonNull(ty) => write!(f, "{}!", ty),
            TypeRef::List(ty) => write!(f, "[{}]", ty),
        }
    }
}

impl TypeRef {
    /// The same text, made at once.
    pub(crate) fn to_text(&self) -> Text {
        let mut count = 0;
        self.each_part(&mut |part| count += part.len());
        let mut text = String::with_capacity(count);
        self.each_part(&mut |part| text.push_str(part));
        Text::Owned(text)
    }

    fn each_part(&self, add: &mut dyn FnMut(&str)) {
        match self {
            Self::Named(name) => add(name),
            Self::NonNull(ty) => {
                ty.each_part(add);
                add("!");
            }
            Self::List(ty) => {
                add("[");
                ty.each_part(add);
                add("]");
            }
        }
    }

    /// A int scalar type
    pub const INT: &'static str = "Int";

    /// A float scalar type
    pub const FLOAT: &'static str = "Float";

    /// A string scalar type
    pub const STRING: &'static str = "String";

    /// A boolean scalar type
    pub const BOOLEAN: &'static str = "Boolean";

    /// A ID scalar type
    pub const ID: &'static str = "ID";

    /// A Upload type
    pub const UPLOAD: &'static str = "Upload";

    /// The scalar of [`DateTime`](crate::DateTime). A field, an argument or an
    /// input value of it needs no scalar to be registered.
    pub const DATE_TIME: &'static str = "DateTime";

    /// The scalar of [`Date`](crate::Date), which needs none to be registered
    /// either.
    pub const DATE: &'static str = "Date";

    /// The scalar of [`LocalTime`](crate::LocalTime), which needs none to be
    /// registered either.
    pub const LOCAL_TIME: &'static str = "LocalTime";

    /// The scalar of [`Duration`](crate::Duration), which needs none to be
    /// registered either.
    pub const DURATION: &'static str = "Duration";

    /// The scalar of [`Uuid`](crate::Uuid), which needs none to be registered
    /// either.
    pub const UUID: &'static str = "UUID";

    /// The scalar of [`Bytes`](crate::Bytes), which needs none to be registered
    /// either.
    pub const BYTES: &'static str = "Bytes";

    /// The scalar of [`Json`](crate::Json), which needs none to be registered
    /// either.
    pub const JSON: &'static str = "JSON";

    /// The scalar of [`Long`](crate::Long), which needs none to be registered
    /// either.
    pub const LONG: &'static str = "Long";

    /// The scalar of [`BigInt`](crate::BigInt), which needs none to be registered
    /// either.
    #[cfg(feature = "big-numbers")]
    pub const BIG_INT: &'static str = "BigInt";

    /// The scalar of [`BigDecimal`](crate::BigDecimal), which needs none to be
    /// registered either.
    #[cfg(feature = "big-numbers")]
    pub const BIG_DECIMAL: &'static str = "BigDecimal";

    /// Returns the nullable type reference
    ///
    /// GraphQL Type: `T`
    #[inline]
    pub fn named(type_name: impl Into<String>) -> TypeRef {
        TypeRef::Named(type_name.into().into())
    }

    /// Returns the non-null type reference
    ///
    /// GraphQL Type: `T!`
    #[inline]
    pub fn named_nn(type_name: impl Into<String>) -> TypeRef {
        TypeRef::NonNull(Box::new(TypeRef::Named(type_name.into().into())))
    }

    /// Returns a nullable list of nullable members type reference
    ///
    /// GraphQL Type: `[T]`
    #[inline]
    pub fn named_list(type_name: impl Into<String>) -> TypeRef {
        TypeRef::List(Box::new(TypeRef::Named(type_name.into().into())))
    }

    /// Returns a nullable list of non-null members type reference
    ///
    /// GraphQL Type: `[T!]`
    #[inline]
    pub fn named_nn_list(type_name: impl Into<String>) -> TypeRef {
        TypeRef::List(Box::new(TypeRef::NonNull(Box::new(TypeRef::Named(
            type_name.into().into(),
        )))))
    }

    /// Returns a non-null list of nullable members type reference
    ///
    /// GraphQL Type: `[T]!`
    #[inline]
    pub fn named_list_nn(type_name: impl Into<String>) -> TypeRef {
        TypeRef::NonNull(Box::new(TypeRef::List(Box::new(TypeRef::Named(
            type_name.into().into(),
        )))))
    }

    /// Returns a non-null list of non-null members type reference
    ///
    /// GraphQL Type: `[T!]!`
    #[inline]
    pub fn named_nn_list_nn(type_name: impl Into<String>) -> TypeRef {
        TypeRef::NonNull(Box::new(TypeRef::List(Box::new(TypeRef::NonNull(
            Box::new(TypeRef::Named(type_name.into().into())),
        )))))
    }

    /// Returns the type name
    ///
    /// `[Foo!]` -> `Foo`
    #[inline(always)]
    pub fn type_name(&self) -> &str {
        match self {
            TypeRef::Named(name) => name,
            TypeRef::NonNull(inner) => inner.type_name(),
            TypeRef::List(inner) => inner.type_name(),
        }
    }

    #[inline]
    pub(crate) fn is_nullable(&self) -> bool {
        match self {
            TypeRef::Named(_) => true,
            TypeRef::NonNull(_) => false,
            TypeRef::List(_) => true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create() {
        assert_eq!(TypeRef::named("MyObj").to_string(), "MyObj");
        assert_eq!(TypeRef::named_nn("MyObj").to_string(), "MyObj!");
        assert_eq!(TypeRef::named_list("MyObj").to_string(), "[MyObj]");
        assert_eq!(TypeRef::named_list_nn("MyObj").to_string(), "[MyObj]!");
        assert_eq!(TypeRef::named_nn_list("MyObj").to_string(), "[MyObj!]");
        assert_eq!(TypeRef::named_nn_list_nn("MyObj").to_string(), "[MyObj!]!");
    }

    #[test]
    fn texts() {
        for (ty, text) in [
            (TypeRef::named("A"), "A"),
            (TypeRef::named_nn("A"), "A!"),
            (TypeRef::named_nn_list_nn("Abc"), "[Abc!]!"),
            (TypeRef::List(Box::new(TypeRef::named_list("A"))), "[[A]]"),
        ] {
            assert_eq!((&*ty.to_text(), &*ty.to_string()), (text, text));
        }
    }
}
