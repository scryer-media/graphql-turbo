// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

#![allow(clippy::uninlined_format_args)]
#![forbid(unsafe_code)]

extern crate proc_macro;

mod crate_name;

use graphql_turbo_codegen::{MacroKind, Mode};
use proc_macro::TokenStream;
use proc_macro2::{Ident, Span};
use syn::{PathSegment, punctuated::Punctuated};

const MODE: Mode = if cfg!(feature = "resolvers") {
    Mode::Full
} else {
    Mode::SchemaOnly
};

fn expand(kind: MacroKind, args: TokenStream, item: TokenStream) -> TokenStream {
    graphql_turbo_codegen::expand(kind, MODE, args.into(), item.into(), crate_path)
        .unwrap_or_else(|errors| errors)
        .into()
}

/// The path to graphql-turbo in the crate being compiled.
fn crate_path() -> syn::Path {
    let name = Ident::new(crate_name::crate_name(), Span::call_site());
    syn::Path {
        leading_colon: Some(Default::default()),
        segments: Punctuated::from_iter([PathSegment::from(name)]),
    }
}

#[proc_macro_derive(SimpleObject, attributes(graphql))]
pub fn derive_simple_object(input: TokenStream) -> TokenStream {
    expand(MacroKind::SimpleObject, TokenStream::new(), input)
}

#[proc_macro_derive(Enum, attributes(graphql))]
pub fn derive_enum(input: TokenStream) -> TokenStream {
    expand(MacroKind::Enum, TokenStream::new(), input)
}

#[proc_macro_derive(InputObject, attributes(graphql))]
pub fn derive_input_object(input: TokenStream) -> TokenStream {
    expand(MacroKind::InputObject, TokenStream::new(), input)
}

#[proc_macro_derive(Interface, attributes(graphql))]
pub fn derive_interface(input: TokenStream) -> TokenStream {
    expand(MacroKind::Interface, TokenStream::new(), input)
}

#[proc_macro_derive(Union, attributes(graphql))]
pub fn derive_union(input: TokenStream) -> TokenStream {
    expand(MacroKind::Union, TokenStream::new(), input)
}

#[proc_macro_derive(MergedObject, attributes(graphql))]
pub fn derive_merged_object(input: TokenStream) -> TokenStream {
    expand(MacroKind::MergedObject, TokenStream::new(), input)
}

#[proc_macro_derive(MergedSubscription, attributes(graphql))]
pub fn derive_merged_subscription(input: TokenStream) -> TokenStream {
    expand(MacroKind::MergedSubscription, TokenStream::new(), input)
}

#[proc_macro_derive(Description, attributes(graphql))]
pub fn derive_description(input: TokenStream) -> TokenStream {
    expand(MacroKind::Description, TokenStream::new(), input)
}

#[proc_macro_derive(NewType, attributes(graphql))]
pub fn derive_newtype(input: TokenStream) -> TokenStream {
    expand(MacroKind::NewType, TokenStream::new(), input)
}

#[proc_macro_derive(OneofObject, attributes(graphql))]
pub fn derive_oneof_object(input: TokenStream) -> TokenStream {
    expand(MacroKind::OneofObject, TokenStream::new(), input)
}

#[proc_macro_attribute]
#[allow(non_snake_case)]
pub fn Object(args: TokenStream, input: TokenStream) -> TokenStream {
    expand(MacroKind::Object, args, input)
}

#[proc_macro_attribute]
#[allow(non_snake_case)]
pub fn ComplexObject(args: TokenStream, input: TokenStream) -> TokenStream {
    expand(MacroKind::ComplexObject, args, input)
}

#[proc_macro_attribute]
#[allow(non_snake_case)]
pub fn Subscription(args: TokenStream, input: TokenStream) -> TokenStream {
    expand(MacroKind::Subscription, args, input)
}

#[proc_macro_attribute]
#[allow(non_snake_case)]
pub fn Scalar(args: TokenStream, input: TokenStream) -> TokenStream {
    expand(MacroKind::Scalar, args, input)
}

#[proc_macro_attribute]
#[allow(non_snake_case)]
pub fn Directive(args: TokenStream, input: TokenStream) -> TokenStream {
    expand(MacroKind::Directive, args, input)
}

#[proc_macro_attribute]
#[allow(non_snake_case)]
pub fn TypeDirective(args: TokenStream, input: TokenStream) -> TokenStream {
    expand(MacroKind::TypeDirective, args, input)
}
