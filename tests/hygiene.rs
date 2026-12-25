// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

#![allow(dead_code, non_camel_case_types, unused_macros)]
#![no_implicit_prelude]

// TODO: remove this: https://github.com/dtolnay/async-trait/issues/132
use ::graphql_turbo::{self, InputValueResult, ScalarType, Value};
use ::serde::{Deserialize, Serialize};
// TODO: remove this: https://github.com/nvzqz/static-assertions-rs/issues/37

struct MyObject;
#[graphql_turbo::Object]
impl MyObject {
    #[graphql(deprecation = "abc")]
    async fn value(&self) -> ::std::primitive::i32 {
        5
    }
    async fn other_value(&self) -> &::std::primitive::i16 {
        &5
    }
    /// Add one to the number.
    async fn add_one(
        &self,
        #[graphql(default = 0)] v: ::std::primitive::i32,
    ) -> ::std::primitive::i32 {
        v + 1
    }
}

#[derive(graphql_turbo::SimpleObject)]
#[graphql(getters)]
struct MySimpleObject {
    /// Value.
    #[graphql(owned)]
    value: ::std::primitive::i32,
    other_value: ::std::primitive::i16,
    #[graphql(deprecation = "bar")]
    bar: ::std::string::String,
    #[graphql(skip)]
    skipped: ::std::any::TypeId,
}

struct MySubscription;
#[graphql_turbo::Subscription]
impl MySubscription {
    #[graphql(deprecation = "abc")]
    async fn values(&self) -> impl ::futures_util::stream::Stream<Item = ::core::primitive::i32> {
        ::futures_util::stream::iter(5..7)
    }
    /// Count up from the value.
    async fn count_up_from(
        &self,
        #[graphql(default = 0)] v: ::std::primitive::i32,
    ) -> impl ::futures_util::stream::Stream<Item = ::core::primitive::i32> {
        ::futures_util::stream::iter(v..v + 20)
    }
}

struct MyScalar;
#[graphql_turbo::Scalar]
impl ScalarType for MyScalar {
    fn parse(_value: Value) -> InputValueResult<Self> {
        ::std::result::Result::Ok(Self)
    }
    fn to_value(&self) -> Value {
        Value::String(::std::borrow::ToOwned::to_owned("Hello world!"))
    }
}

#[derive(Serialize, Deserialize)]
struct MyScalar2(::std::primitive::i32);
::graphql_turbo::scalar!(MyScalar2);

#[derive(Clone, Copy, PartialEq, Eq, graphql_turbo::Enum)]
enum MyEnum {
    /// Foo.
    Foo,
    Bar,
}

#[derive(graphql_turbo::InputObject)]
struct MyInputObject {
    /// Foo.
    foo: ::std::primitive::i32,
    #[graphql(default)]
    bar: ::std::string::String,
}

#[derive(graphql_turbo::Interface)]
#[graphql(
    field(name = "value", ty = "::std::primitive::i32"),
    field(name = "other_value", ty = "&::std::primitive::i16")
)]
enum MyInterface {
    First(MyObject),
    Second(MySimpleObject),
}

#[derive(graphql_turbo::Union)]
enum MyUnion {
    First(MyObject),
    Second(MySimpleObject),
}

#[derive(graphql_turbo::MergedObject)]
struct MyMergedObject(MyObject, MySimpleObject);

#[derive(graphql_turbo::MergedSubscription)]
struct MyMergedSubscription(MySubscription);
