// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{
    any::type_name,
    borrow::Cow,
    ops::{Deref, DerefMut},
};

use serde_core::{Serialize, de::DeserializeOwned};

use crate::{
    InputType, InputValueError, InputValueResult, JsonWriter, Output, OutputType, Result, Value,
    from_value,
    members::transparent,
    registry::{MetaType, MetaTypeId, Registry, Text},
    resolver_utils::{Leaf, View, no_json},
    to_value,
};

pub(crate) const NAME: &str = "JSON";
pub(crate) const DESCRIPTION: &str = "A scalar that can represent any JSON value.";

/// The one scalar that all types of this module are.
fn json_type() -> MetaType {
    MetaType::Scalar {
        name: Text::Borrowed(NAME),
        description: Some(Text::Borrowed(DESCRIPTION)),
        check: None,
        visible: None,
        inaccessible: false,
        tags: Vec::new(),
        specified_by_url: None,
        directive_invocations: Vec::new(),
        requires_scopes: Vec::new(),
        rust_typename: Some(type_name::<Json<Value>>()),
    }
}

/// The scalar `JSON`: any JSON value.
///
/// The value is of the type `T`. For one that is not known, use
/// [`Value`](crate::Value), as in `Json<Value>`. All of them are the same scalar,
/// and with the feature `serde_json`, `serde_json::Value` is too.
///
/// If the inner type cannot be serialized as JSON (e.g. it has non-string keys)
/// that is an error at the field. So is a value that is `null`, as `JSON!` does not
/// allow it: use `Option<Json<T>>` where it may be that.
#[derive(Clone, Debug, Eq, PartialEq, Hash, Default)]
pub struct Json<T>(pub T);

transparent!(Json<T>);

impl<T> Deref for Json<T> {
    type Target = T;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl<T> DerefMut for Json<T> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl<T> From<T> for Json<T> {
    fn from(value: T) -> Self {
        Self(value)
    }
}

impl<T: DeserializeOwned + Serialize + Send + Sync> InputType for Json<T> {
    type RawValueType = T;

    fn type_name() -> Cow<'static, str> {
        Cow::Borrowed(NAME)
    }

    fn create_type_info(registry: &mut Registry) -> Text {
        registry.create_input_type::<Json<T>, _>(MetaTypeId::Scalar, |_| json_type())
    }

    fn parse(value: Option<Value>) -> InputValueResult<Self> {
        from_value(value.unwrap_or_default()).map_err(InputValueError::unreadable)
    }

    fn to_value(&self) -> Result<Value> {
        Leaf::value(self)
    }

    fn as_raw_value(&self) -> Option<&Self::RawValueType> {
        Some(&self.0)
    }
}

impl<T: Serialize + Send + Sync> OutputType for Json<T> {
    fn type_name() -> Cow<'static, str> {
        Cow::Borrowed(NAME)
    }

    fn create_type_info(registry: &mut Registry) -> Text {
        registry.create_output_type::<Json<T>, _>(MetaTypeId::Scalar, |_| json_type())
    }
}

impl<T: Serialize + Send + Sync> Output for Json<T> {
    fn view(&self) -> View<'_> {
        View::scalar(self)
    }
}

impl<T: Serialize + Send + Sync> Leaf for Json<T> {
    fn write(&self, out: &mut JsonWriter) -> bool {
        out.serialize(&self.0).is_ok()
    }

    fn value(&self) -> Result<Value> {
        to_value(&self.0).map_err(|err| no_json("JSON", err))
    }
}

#[cfg(feature = "serde_json")]
impl InputType for serde_json::Value {
    type RawValueType = serde_json::Value;

    fn type_name() -> Cow<'static, str> {
        Cow::Borrowed(NAME)
    }

    fn create_type_info(registry: &mut Registry) -> Text {
        registry.create_input_type::<Json<Value>, _>(MetaTypeId::Scalar, |_| json_type())
    }

    fn parse(value: Option<Value>) -> InputValueResult<Self> {
        from_value(value.unwrap_or_default()).map_err(InputValueError::unreadable)
    }

    fn to_value(&self) -> Result<Value> {
        to_value(self).map_err(|err| no_json("JSON", err))
    }

    fn as_raw_value(&self) -> Option<&Self::RawValueType> {
        Some(&self)
    }
}

#[cfg(feature = "serde_json")]
impl OutputType for serde_json::Value {
    fn type_name() -> Cow<'static, str> {
        Cow::Borrowed(NAME)
    }

    fn create_type_info(registry: &mut Registry) -> Text {
        registry.create_output_type::<Json<Value>, _>(MetaTypeId::Scalar, |_| json_type())
    }
}

#[cfg(feature = "serde_json")]
impl Output for serde_json::Value {
    fn view(&self) -> View<'_> {
        match to_value(self) {
            Ok(value) => View::value(value),
            Err(err) => View::error(no_json("JSON", err)),
        }
    }
}

#[cfg(all(test, feature = "resolvers"))]
mod test {
    use std::collections::HashMap;

    use serde::{Deserialize, Serialize};

    use crate::*;

    #[tokio::test]
    async fn test_json_type() {
        #[derive(Serialize, Deserialize)]
        struct MyStruct {
            a: i32,
            b: i32,
            c: HashMap<String, i32>,
        }

        struct Query;

        #[Object(internal)]
        impl Query {
            async fn obj(&self, input: Json<MyStruct>) -> Json<MyStruct> {
                input
            }
        }

        let query = r#"{ obj(input: { a: 1, b: 2, c: { a: 11, b: 22 } } ) }"#;
        let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
        assert_eq!(
            schema.execute(query).await.into_result().unwrap().data,
            value!({
             "obj": {
                 "a": 1,
                 "b": 2,
                 "c": { "a": 11, "b": 22 }
             }
            })
        );
    }

    #[tokio::test]
    async fn test_json_type_for_serialize_only() {
        #[derive(Serialize)]
        struct MyStruct {
            a: i32,
            b: i32,
            c: HashMap<String, i32>,
        }

        struct Query;

        #[Object(internal)]
        impl Query {
            async fn obj(&self) -> Json<MyStruct> {
                MyStruct {
                    a: 1,
                    b: 2,
                    c: {
                        let mut values = HashMap::default();
                        values.insert("a".to_string(), 11);
                        values.insert("b".to_string(), 22);
                        values
                    },
                }
                .into()
            }
        }

        let query = r#"{ obj }"#;
        let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
        assert_eq!(
            schema.execute(query).await.into_result().unwrap().data,
            value!({
             "obj": {
                 "a": 1,
                 "b": 2,
                 "c": { "a": 11, "b": 22 }
             }
            })
        );
    }
}
