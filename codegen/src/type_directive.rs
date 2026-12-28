// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use proc_macro2::TokenStream;
use quote::{ToTokens, quote};
use syn::{FnArg, ItemFn, Pat, Visibility, ext::IdentExt};

use crate::{
    args::{self, Argument, TypeDirectiveLocation},
    code::code,
    entry::{InputMap, InputValue},
    item::Docs,
    resolver::arg_name,
    utils::{
        GeneratorResult, Named, Text, description, doc_or, extract_directive_call_path,
        gen_deprecation, gen_directive_calls, get_crate_path, parse_graphql_attrs, quiet,
        remove_graphql_attrs, visible_fn,
    },
};

pub fn generate(
    directive_args: &args::TypeDirective,
    item_fn: &mut ItemFn,
) -> GeneratorResult<TokenStream> {
    let crate_name = get_crate_path(&directive_args.crate_path, directive_args.internal);
    let mut ident = item_fn.sig.ident.clone();
    ident.set_span(quiet(&ident));
    let ident = &ident;
    // The struct is what the user sees of the function.
    let vis = std::mem::replace(&mut item_fn.vis, Visibility::Inherited);
    let docs: Vec<_> = item_fn
        .attrs
        .extract_if(.., |attr| attr.path().is_ident("doc"))
        .collect();
    let directive_name = if !directive_args.name_type {
        let name = directive_args
            .name
            .clone()
            .unwrap_or_else(|| ident.unraw().to_string());
        Named::Directive.check(&name, ident)?;
        quote!(::std::borrow::Cow::Borrowed(#name))
    } else {
        quote!(<Self as #crate_name::TypeName>::type_name())
    };
    let desc = description(&Docs::of(&docs))?;
    let docs = doc_or(&docs, "A directive.");
    let visible = visible_fn(&directive_args.visible);
    let repeatable = directive_args.repeatable;
    let deprecation = gen_deprecation(&directive_args.deprecation, &crate_name);

    let composable = match directive_args.composable.as_ref() {
        Some(url) => code!([url] ::std::option::Option::Some(::std::borrow::Cow::Borrowed(#url))),
        None => quote!(::std::option::Option::None),
    };

    let mut schema_args = Vec::new();
    let mut input_args = Vec::new();
    let mut directive_input_args = Vec::new();
    let mut uses_directives = false;

    for arg in item_fn.sig.inputs.iter_mut() {
        let mut arg_info = None;

        if let FnArg::Typed(pat) = arg
            && let Pat::Ident(ident) = &*pat.pat
        {
            arg_info = Some((ident.clone(), pat.ty.clone(), pat.attrs.clone()));
            remove_graphql_attrs(&mut pat.attrs);
        }

        let (arg_ident, arg_ty, arg_attrs) = match arg_info {
            Some(info) => info,
            None => {
                return Err(syn::Error::new_spanned(arg, "Invalid argument type.").into());
            }
        };

        Text::refuse(&arg_ty, "a directive")?;
        let marks: Argument = parse_graphql_attrs(&arg_attrs)?.unwrap_or_default();
        let name = arg_name(&arg_ident, &marks, directive_args.rename_args);
        Named::Argument.check(&name, &arg_ident)?;
        let value = InputValue::argument(&name, &arg_ty, &marks)?;
        for directive in &marks.directives {
            if extract_directive_call_path(directive).is_some_and(|path| path.is_ident(ident)) {
                return Err(syn::Error::new_spanned(
                    directive,
                    "A directive must not be applied to its own arguments.",
                )
                .into());
            }
        }
        uses_directives |= !marks.directives.is_empty();
        let directives = gen_directive_calls(
            &crate_name,
            &marks.directives,
            TypeDirectiveLocation::ArgumentDefinition,
        )?;
        schema_args.push(value.register(
            &crate_name,
            InputMap::Directive,
            &arg_ty,
            marks.desc.as_ref().map(|desc| desc as &dyn ToTokens),
            &directives,
        ));

        input_args.push(quote! { #arg });

        directive_input_args.push(code! {[crate_name, arg_ident, name]
            if let ::std::option::Option::Some(val) = #crate_name::InputType::as_raw_value(&#arg_ident) {
                #crate_name::registry::add_directive_argument(&mut __directive, #name, val)?;
            }
        });
    }

    let locations = directive_args
        .locations
        .iter()
        .map(|loc| {
            let loc = quote::format_ident!("{}", loc.to_string());
            quote!(#crate_name::registry::__DirectiveLocation::#loc)
        })
        .collect::<Vec<_>>();

    if locations.is_empty() {
        return Err(syn::Error::new(
            ident.span(),
            "At least one location is required for the directive.",
        )
        .into());
    }

    let location_traits = directive_args
        .locations
        .iter()
        .map(|loc| loc.location_trait_identifier())
        .collect::<Vec<_>>();

    // Directives that are applied to each other's arguments must not go round.
    let first = uses_directives.then(|| {
        code! {[directive_name]
            if !registry.starts_directive(&#directive_name) {
                return;
            }
        }
    });

    let expanded = code! {[docs, vis, ident, crate_name, directive_name, first, desc, repeatable, deprecation, visible, composable; locations, schema_args, location_traits, input_args, directive_input_args]
        #docs
        #vis struct #ident;

        impl #crate_name::TypeDirective for #ident {
            fn name(&self) -> ::std::borrow::Cow<'static, ::std::primitive::str> {
                #directive_name
            }

            fn register(&self, registry: &mut #crate_name::registry::Registry) {
                #first
                let meta = #crate_name::registry::MetaDirective {
                    name: #directive_name,
                    description: #desc,
                    locations: ::std::vec![#(#locations),*],
                    args: {
                        let mut args = #crate_name::hash::map();
                        #(#schema_args)*
                        args
                    },
                    is_repeatable: #repeatable,
                    deprecation: #deprecation,
                    visible: #visible,
                    composable: #composable,
                };
                registry.add_directive(meta);
            }

        }

       #(impl #crate_name::registry::location_traits::#location_traits for #ident {})*

        impl #ident {
            #[doc = "A use of the directive."]
            pub fn apply(#(#input_args),*) -> ::std::result::Result<#crate_name::registry::MetaDirectiveInvocation, #crate_name::SchemaError> {
                let mut __directive = #crate_name::registry::MetaDirectiveInvocation {
                    name: #directive_name,
                    args: #crate_name::hash::map(),
                };
                #(#directive_input_args)*
                ::std::result::Result::Ok(__directive)
            }
        }
    };

    Ok(expanded)
}
