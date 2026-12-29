// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use proc_macro2::TokenStream;
use quote::quote;
use syn::ItemFn;

use crate::{
    Mode, args,
    checked::Variable,
    code::code,
    definition::{Definition, DirectiveArg, Settings},
    utils::{GeneratorResult, get_crate_path},
};

pub fn generate(
    directive_args: &args::Directive,
    item_fn: &mut ItemFn,
    mode: Mode,
) -> GeneratorResult<TokenStream> {
    let crate_name = get_crate_path(&directive_args.crate_path, directive_args.internal);
    let Definition {
        item,
        ident,
        name: _,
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
            composable: None,
            locations: directive_args
                .locations
                .iter()
                .map(ToString::to_string)
                .collect(),
        },
        item_fn,
    )?;

    let create = match mode {
        Mode::Full => {
            let reads: Vec<_> = args.iter().map(|arg| read(&crate_name, arg)).collect();
            let names = args.iter().map(|arg| &arg.ident.ident).collect::<Vec<_>>();
            let function = &item_fn.sig.ident;
            code! {[item_fn, function; reads, names]
                #item_fn

                #(#reads)*
                ::std::result::Result::Ok(::std::boxed::Box::new(#function(#(#names),*)))
            }
        }
        Mode::SchemaOnly => code! {[crate_name]
            ::std::result::Result::Err(#crate_name::__private::schema_only_error())
        },
    };
    let expanded = code! {[item, ident, crate_name, methods, create]
        #item

        impl #crate_name::CustomDirectiveFactory for #ident {
            #methods

            fn create(
                &self,
                __ctx: &#crate_name::ContextDirective<'_>,
                directive: &#crate_name::parser::types::Directive,
            ) -> #crate_name::ServerResult<::std::boxed::Box<dyn #crate_name::CustomDirective>> {
                #create
            }
        }
    };

    Ok(expanded)
}

/// Reads an argument from the request into a variable of its name.
fn read(crate_name: &syn::Path, arg: &DirectiveArg) -> TokenStream {
    let name = &arg.name;
    let ty = &arg.ty;
    let default = match &arg.default {
        Some(default) => {
            code! {[ty, default] ::std::option::Option::Some(|| -> #ty { #default }) }
        }
        None => quote!(::std::option::Option::None),
    };
    let hide = arg.marks.secret.then(|| {
        code! {[]
            .map_err(|mut __err| {
                __err.hide_value();
                __err
            })
        }
    });
    arg.checked().read(
        crate_name,
        &|Variable { mutable, ident, ty }| {
            code! {[mutable, ident, ty, name, default, hide]
                let (__pos, #mutable #ident) =
                    __ctx.param_value::<#ty>(#name, #default)#hide?;
            }
        },
        Some(quote!(__ctx.is_given(#name))),
        &|err| code!([err] return ::std::result::Result::Err(#err.into_server_error(__pos));),
    )
}
