// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use proc_macro2::TokenStream;
use quote::quote;

use crate::{
    args,
    utils::{GeneratorResult, get_crate_path, get_rustdoc},
};

pub fn generate(desc_args: &args::Description) -> GeneratorResult<TokenStream> {
    let crate_name = get_crate_path(&desc_args.crate_path, desc_args.internal);
    let ident = &desc_args.ident;
    let (impl_generics, ty_generics, where_clause) = desc_args.generics.split_for_impl();
    let doc = get_rustdoc(&desc_args.attrs)?.unwrap_or_else(|| quote!(""));
    let expanded = quote! {
        impl #impl_generics #crate_name::Description for #ident #ty_generics #where_clause {
            fn description() -> &'static ::std::primitive::str {
                #doc
            }
        }
    };
    Ok(expanded)
}
