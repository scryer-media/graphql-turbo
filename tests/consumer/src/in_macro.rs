// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

macro_rules! make {
    ($vis:vis mod $module:ident, $object:ident { $($field:ident: $ty:ty = $default:literal),* }, $input:ident, $kind:ident [$($item:ident),*], $method:ident($arg:ident: $arg_ty:ty) -> $out:ty, $name:literal, $limit:expr) => {
        /// Is made by a macro.
        $vis mod $module {
            use futures_core::Stream;
            use gql::{ComplexObject, Enum, InputObject, Interface, Object, OneofObject, SimpleObject, Subscription, Union};

            /// 1
            #[derive(Clone, Debug, SimpleObject)]
            #[graphql(complex, getters, name = $name)]
            pub struct $object {
                $(
                    /// 1
                    pub $field: $ty,
                )*
            }

            /// 2
            #[derive(Clone, Debug, InputObject)]
            pub struct $input {
                $(
                    /// 1
                    #[graphql(default = $default)]
                    pub $field: $ty,
                )*
                /// 2
                #[graphql(validator(max_length = $limit))]
                pub text: String,
            }

            /// 3
            #[derive(Clone, Copy, Debug, PartialEq, Eq, Enum)]
            pub enum $kind {
                $(
                    /// 1
                    $item,
                )*
            }

            #[ComplexObject]
            impl $object {
                /// 2
                async fn $method(&self, $arg: $arg_ty, #[graphql(validator(max_length = $limit))] text: &str) -> $out {
                    let _ = text;
                    $arg.into()
                }
            }

            /// 4
            #[derive(Clone, Debug, Union)]
            pub enum Either {
                /// 1
                $object($object),
            }

            /// 5
            #[derive(Clone, Debug, Interface)]
            #[graphql(field(name = "count", ty = "&i32", desc = "1"))]
            pub enum Node {
                /// 1
                $object($object),
            }

            /// 6
            #[derive(Clone, Debug, OneofObject)]
            pub enum Choice {
                /// 1
                Input($input),
                /// 2
                Kind($kind),
            }

            /// 7
            #[derive(Clone, Copy, Debug)]
            pub struct Query;

            /// 7
            #[Object]
            impl Query {
                /// 1
                async fn $method(&self, $arg: $arg_ty, choice: Choice) -> $out {
                    let _ = choice;
                    $arg.into()
                }

                /// 2
                async fn either(&self, kind: $kind) -> Option<Either> {
                    let _ = kind;
                    None
                }

                /// 3
                async fn node(&self) -> Option<Node> {
                    None
                }
            }

            /// 8
            #[derive(Clone, Copy, Debug)]
            pub struct Events;

            /// 8
            #[Subscription]
            impl Events {
                /// 1
                async fn $method(&self, $arg: $arg_ty) -> impl Stream<Item = $out> {
                    gql::futures_util::stream::iter([$arg.into()])
                }
            }
        }
    };
}

make!(pub mod made, Made { count: i32 = 1, is_new: bool = true }, MadeInput, MadeKind [One, Two], double(number: i32) -> i64, "MadeByMacro", 4);
