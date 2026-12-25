// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

#![allow(clippy::diverging_sub_expression)]
#![allow(dead_code)]

use std::marker::PhantomData;

use graphql_turbo::*;

#[derive(SimpleObject)]
#[graphql(getters)]
struct ObjA<'a> {
    value: &'a i32,
}

struct ObjB<'a>(PhantomData<&'a i32>);

#[Object]
#[allow(unreachable_code)]
impl<'a> ObjB<'a> {
    async fn value(&self) -> &'a i32 {
        todo!()
    }
}

#[derive(Union)]
enum MyUnion1<'a> {
    ObjA(ObjA<'a>),
}

#[derive(Interface)]
#[graphql(field(name = "value", ty = "&&'a i32"))]
enum MyInterface<'a> {
    ObjA(ObjA<'a>),
}
