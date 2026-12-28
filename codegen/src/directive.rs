// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use proc_macro2::{Span, TokenStream};
use quote::{ToTokens, quote};
use syn::{Error, FnArg, ItemFn, Pat, Visibility, ext::IdentExt};

use crate::{
    Mode,
    args::{self, Argument, TypeDirectiveLocation},
    code::code,
    entry::{InputMap, InputValue},
    item::Docs,
    resolver::arg_name,
    utils::{
        GeneratorResult, Named, Text, description, doc_or, gen_deprecation, gen_directive_calls,
        get_crate_path, odd_name, parse_graphql_attrs, quiet, remove_graphql_attrs, visible_fn,
        while_checked,
    },
    validators::Check,
};

pub fn generate(
    directive_args: &args::Directive,
    item_fn: &mut ItemFn,
    mode: Mode,
) -> GeneratorResult<TokenStream> {
    let crate_name = get_crate_path(&directive_args.crate_path, directive_args.internal);
    let ident = &item_fn.sig.ident;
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
    let visible = visible_fn(&directive_args.visible);
    let repeatable = directive_args.repeatable;
    let deprecation = gen_deprecation(&directive_args.deprecation, &crate_name);

    let mut get_params = Vec::new();
    let mut use_params = Vec::new();
    let mut schema_args = Vec::new();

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
                return Err(Error::new_spanned(arg, "Invalid argument type.").into());
            }
        };

        Text::refuse(&arg_ty, "a directive")?;
        let marks: Argument = parse_graphql_attrs(&arg_attrs)?.unwrap_or_default();
        let name = arg_name(&arg_ident, &marks, directive_args.rename_args);
        Named::Argument.check(&name, &arg_ident)?;
        let value = InputValue::argument(&name, &arg_ty, &marks)?;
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

        let has_code = marks.process_with.is_some() || marks.validator.is_some();
        let (read, named) = while_checked(&arg_ident.ident, &arg_ty, has_code);
        let validators = marks
            .validator
            .clone()
            .unwrap_or_default()
            .create_validators(
                (&crate_name, Span::call_site()),
                quote!(&#read),
                marks.secret,
                &|Check { result, complete }| {
                    code!([result, complete] #result.map_err(|__err| __err #complete .into_server_error(__pos))?;)
                },
            );

        let default = match value.default {
            Some(default) => {
                code! {[arg_ty, default] ::std::option::Option::Some(|| -> #arg_ty { #default }) }
            }
            None => quote! { ::std::option::Option::None },
        };
        let hide = marks.secret.then(|| {
            code! {[]
                .map_err(|mut __err| {
                    __err.hide_value();
                    __err
                })
            }
        });
        let mutable = marks.process_with.is_some().then(|| quote!(mut));
        let process = marks
            .process_with
            .as_ref()
            .map(|process| quote!(#process(&mut #read);));
        let odd = odd_name(&read);
        get_params.push(
            code! {[odd, mutable, read, arg_ty, name, default, hide, process, validators, named]
                #odd
                let (__pos, #mutable #read) =
                    __ctx.param_value::<#arg_ty>(#name, #default)#hide?;
                #process
                #validators
                #named
            },
        );

        use_params.push(arg_ident.ident.to_token_stream());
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
        return Err(Error::new(
            ident.span(),
            "At least one location is required for the directive.",
        )
        .into());
    }

    let create = match mode {
        Mode::Full => code! {[item_fn, ident; get_params, use_params]
            #item_fn

            #(#get_params)*
            ::std::result::Result::Ok(::std::boxed::Box::new(#ident(#(#use_params),*)))
        },
        Mode::SchemaOnly => code! {[crate_name]
            ::std::result::Result::Err(#crate_name::resolver_utils::schema_only_error())
        },
    };
    let docs = doc_or(&docs, "A directive.");
    let mut ident = ident.clone();
    ident.set_span(quiet(&ident));
    let expanded = code! {[docs, vis, ident, crate_name, directive_name, desc, repeatable, deprecation, visible, create; locations, schema_args]
        #docs
        #vis struct #ident;

        impl #crate_name::CustomDirectiveFactory for #ident {
            fn name(&self) -> ::std::borrow::Cow<'static, ::std::primitive::str> {
                #directive_name
            }

            fn register(&self, registry: &mut #crate_name::registry::Registry) {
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
                    composable: ::std::option::Option::None,
                };
                registry.add_directive(meta);
            }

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
