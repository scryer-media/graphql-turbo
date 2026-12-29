// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use proc_macro2::TokenStream;
use quote::quote;
use syn::ItemFn;

use crate::{
    args,
    checked::Variable,
    code::code,
    definition::{Definition, DirectiveArg, Settings},
    utils::{GeneratorResult, get_crate_path},
};

pub fn generate(
    directive_args: &args::TypeDirective,
    item_fn: &mut ItemFn,
) -> GeneratorResult<TokenStream> {
    let crate_name = get_crate_path(&directive_args.crate_path, directive_args.internal);
    let Definition {
        item,
        ident,
        name,
        args,
        methods,
    } = Definition::new(
        &Settings {
            crate_name: &crate_name,
            name: directive_args.name.as_deref(),
            name_type: directive_args.name_type,
            visible: &directive_args.visible,
            repeatable: directive_args.repeatable,
            deprecation: &directive_args.deprecation,
            rename_args: directive_args.rename_args,
            composable: directive_args.composable.as_deref(),
            locations: directive_args
                .locations
                .iter()
                .map(ToString::to_string)
                .collect(),
        },
        item_fn,
    )?;

    let location_traits = directive_args
        .locations
        .iter()
        .map(|loc| loc.location_trait_identifier())
        .collect::<Vec<_>>();
    let params = item_fn.sig.inputs.iter().collect::<Vec<_>>();
    let reads: Vec<_> = args.iter().map(|arg| read(&crate_name, arg)).collect();
    let values: Vec<_> = args
        .iter()
        .map(|DirectiveArg { ident, name, .. }| {
            let ident = &ident.ident;
            code! {[crate_name, ident, name]
                if let ::std::option::Option::Some(val) = #crate_name::InputType::as_raw_value(&#ident) {
                    #crate_name::__private::add_directive_argument(&mut __directive, #name, val)?;
                }
            }
        })
        .collect();

    let expanded = code! {[item, ident, crate_name, methods, name; location_traits, params, reads, values]
        #item

        impl #crate_name::TypeDirective for #ident {
            #methods
        }

       #(impl #crate_name::__private::location_traits::#location_traits for #ident {})*

        impl #ident {
            #[doc = "A use of the directive."]
            pub fn apply(#(#params),*) -> ::std::result::Result<#crate_name::__private::MetaDirectiveInvocation, #crate_name::SchemaError> {
                let mut __directive = #crate_name::__private::MetaDirectiveInvocation {
                    name: #name,
                    args: #crate_name::__private::map(),
                };
                #(#reads)*
                #(#values)*
                ::std::result::Result::Ok(__directive)
            }
        }
    };

    Ok(expanded)
}

/// Runs what the user has to say about an argument, which is a parameter already.
fn read(crate_name: &syn::Path, arg: &DirectiveArg) -> TokenStream {
    let checked = arg.checked();
    if !checked.has_code() {
        return TokenStream::new();
    }
    let (param, name) = (&arg.ident.ident, &arg.name);
    checked.read(
        crate_name,
        &|Variable { mutable, ident, ty }| {
            code!([mutable, ident, ty, param] let #mutable #ident: #ty = #param;)
        },
        // It is what the author of the schema gives it.
        None,
        &|err| {
            quote! {
                return ::std::result::Result::Err(
                    #crate_name::__private::refuse_directive_argument(&__directive, #name, #err)
                );
            }
        },
    )
}
