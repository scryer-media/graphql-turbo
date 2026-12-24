#![allow(clippy::uninlined_format_args)]
#![forbid(unsafe_code)]

extern crate proc_macro;

use graphql_turbo_generator::{Expansion, MacroKind};
use proc_macro::TokenStream;
use proc_macro_crate::{FoundCrate, crate_name};
use proc_macro2::Span;
use syn::{Ident, parse_quote};

fn expand(kind: MacroKind, args: TokenStream, item: TokenStream) -> TokenStream {
    graphql_turbo_generator::expand(kind, args.into(), item.into(), crate_path)
        .map_or_else(|errors| errors, Expansion::into_tokens)
        .into()
}

/// The path to graphql-turbo in the crate being compiled.
fn crate_path() -> syn::Path {
    let name = match crate_name("graphql-turbo") {
        Ok(FoundCrate::Name(name)) => name,
        Ok(FoundCrate::Itself) | Err(_) => "graphql_turbo".to_string(),
    };
    let ident = Ident::new(&name, Span::call_site());
    parse_quote! { ::#ident }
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
