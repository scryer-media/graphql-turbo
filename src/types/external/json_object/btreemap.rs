// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{borrow::Cow, collections::BTreeMap, fmt::Display, str::FromStr};

use graphql_turbo_value::from_value;
use serde_core::{Serialize, de::DeserializeOwned};

use super::{AnyObject, json_object};
use crate::{
    InputType, InputValueError, InputValueResult, Output, OutputType, Value,
    echo::echo_path,
    error::InputErrorParts,
    registry::{MetaTypeId, Registry},
    resolver_utils::View,
};

impl<K, V> InputType for BTreeMap<K, V>
where
    K: ToString + FromStr + Ord + Send + Sync,
    K::Err: Display,
    V: Serialize + DeserializeOwned + Send + Sync,
{
    type RawValueType = Self;

    fn type_name() -> Cow<'static, str> {
        Cow::Borrowed("JSONObject")
    }

    fn create_type_info(registry: &mut Registry) -> crate::registry::Text {
        registry.create_input_type::<AnyObject, _>(MetaTypeId::Scalar, |_| json_object())
    }

    fn parse(value: Option<Value>) -> InputValueResult<Self> {
        let value = value.unwrap_or_default();
        match value {
            Value::Object(map) => map
                .into_iter()
                .map(|(name, value)| {
                    Ok((
                        K::from_str(&name).map_err(|err| {
                            let name = <Self as InputType>::type_name;
                            // What it says is up to the type of the key.
                            InputValueError::<Self>::from_parts(InputErrorParts::about(
                                &name,
                                &"object key: ",
                                &echo_path(&err),
                                &"",
                            ))
                        })?,
                        from_value(value).map_err(|err| {
                            let name = <Self as InputType>::type_name;
                            InputValueError::<Self>::from_parts(InputErrorParts::unreadable(
                                name,
                                "object value: ",
                                &err,
                            ))
                        })?,
                    ))
                })
                .collect::<Result<_, _>>()
                .map_err(InputValueError::propagate),
            _ => Err(InputValueError::expected_type(value)),
        }
    }

    fn to_value(&self) -> crate::Result<Value> {
        super::value(self.iter())
    }

    fn as_raw_value(&self) -> Option<&Self::RawValueType> {
        Some(self)
    }
}

impl<K, V> OutputType for BTreeMap<K, V>
where
    K: ToString + Ord + Send + Sync,
    V: Serialize + Send + Sync,
{
    fn type_name() -> Cow<'static, str> {
        Cow::Borrowed("JSONObject")
    }

    fn create_type_info(registry: &mut Registry) -> crate::registry::Text {
        registry.create_output_type::<AnyObject, _>(MetaTypeId::Scalar, |_| json_object())
    }
}

impl<K, V> Output for BTreeMap<K, V>
where
    K: ToString + Ord + Send + Sync,
    V: Serialize + Send + Sync,
{
    fn view(&self) -> View<'_> {
        super::view(self.iter())
    }
}
