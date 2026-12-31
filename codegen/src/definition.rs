// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The definition of a directive, which is the same for `#[Directive]` and
//! `#[TypeDirective]`: what the schema says of it and which arguments it has.

use proc_macro2::{Ident, TokenStream};
use quote::{ToTokens, quote};
use syn::{Error, FnArg, ItemFn, Pat, PatIdent, Type, Visibility, ext::IdentExt};

use crate::{
    args::{Argument, Deprecation, RenameRule, TypeDirectiveLocation, Visible},
    checked::Checked,
    code::code,
    entry::{InputMap, InputValue},
    item::Docs,
    resolver::arg_name,
    utils::{
        GeneratorResult, Named, Names, Text, description, doc_or, extract_directive_call_path,
        gen_deprecation, gen_directive_calls, parse_graphql_attrs, quiet, remove_graphql_attrs,
        visible_fn,
    },
};

/// What the macro was given.
pub struct Settings<'a> {
    pub crate_name: &'a syn::Path,
    pub name: Option<&'a str>,
    pub name_type: bool,
    pub visible: &'a Option<Visible>,
    pub repeatable: bool,
    pub deprecation: &'a Deprecation,
    pub rename_args: Option<RenameRule>,
    pub composable: Option<&'a str>,
    /// The names of the locations in a schema.
    pub locations: Vec<String>,
}

pub struct DirectiveArg {
    pub ident: PatIdent,
    pub ty: Type,
    pub name: String,
    pub default: Option<TokenStream>,
    pub marks: Argument,
}

impl DirectiveArg {
    pub fn checked(&self) -> Checked<'_> {
        Checked::new(&self.ident.ident, &self.ty, &self.marks)
    }
}

pub struct Definition {
    /// The struct that stands for the directive, which is what the user sees of the
    /// function.
    pub item: TokenStream,
    pub ident: Ident,
    pub name: TokenStream,
    pub args: Vec<DirectiveArg>,
    /// The methods of the trait of either kind that say what the directive is.
    pub methods: TokenStream,
}

impl Definition {
    /// Takes the docs, the visibility and the marks of the arguments from the function.
    pub fn new(settings: &Settings<'_>, item_fn: &mut ItemFn) -> GeneratorResult<Self> {
        let crate_name = settings.crate_name;
        let written = item_fn.sig.ident.clone();
        let mut ident = written.clone();
        ident.set_span(quiet(&ident));
        let vis = std::mem::replace(&mut item_fn.vis, Visibility::Inherited);
        let docs: Vec<_> = item_fn
            .attrs
            .extract_if(.., |attr| attr.path().is_ident("doc"))
            .collect();
        let name = if settings.name_type {
            quote!(<Self as #crate_name::TypeName>::type_name())
        } else {
            let name = match settings.name {
                Some(name) => name.to_owned(),
                None => written.unraw().to_string(),
            };
            Named::Directive.check(&name, &written)?;
            quote!(::std::borrow::Cow::Borrowed(#name))
        };

        let mut args = Vec::new();
        let mut schema_args = Vec::new();
        let mut names = Names::of(Named::Argument);
        for arg in &mut item_fn.sig.inputs {
            let (arg, schema) = argument(settings, &written, &mut names, arg)?;
            args.push(arg);
            schema_args.push(schema);
        }

        if settings.locations.is_empty() {
            return Err(Error::new(
                written.span(),
                "At least one location is required for the directive.",
            )
            .into());
        }
        let locations = settings.locations.iter().map(|location| {
            let location = quote::format_ident!("{location}");
            quote!(#crate_name::__private::__DirectiveLocation::#location)
        });
        let locations: Vec<_> = locations.collect();

        // Directives that are applied to each other's arguments must not go round.
        let uses_directives = args.iter().any(|arg| !arg.marks.directives.is_empty());
        let first = uses_directives.then(|| {
            code! {[name]
                if !registry.starts_directive(&#name) {
                    return;
                }
            }
        });
        let desc = description(&Docs::of(&docs))?;
        let visible = visible_fn(settings.visible);
        let repeatable = settings.repeatable;
        let deprecation = gen_deprecation(settings.deprecation, crate_name);
        let composable = match settings.composable {
            Some(url) => {
                code!([url] ::std::option::Option::Some(::std::borrow::Cow::Borrowed(#url)))
            }
            None => quote!(::std::option::Option::None),
        };
        let docs = doc_or(&docs, "A directive.");
        let methods = code! {[name, crate_name, first, desc, repeatable, deprecation, visible, composable; locations, schema_args]
            fn name(&self) -> ::std::borrow::Cow<'static, ::std::primitive::str> {
                #name
            }

            fn register(&self, registry: &mut #crate_name::__private::Registry) {
                #first
                let meta = #crate_name::__private::MetaDirective {
                    name: #name,
                    description: #desc,
                    locations: ::std::vec![#(#locations),*],
                    args: {
                        let mut args = #crate_name::__private::map();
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
        };
        Ok(Self {
            item: quote!(#docs #vis struct #ident;),
            ident,
            name,
            args,
            methods,
        })
    }
}

/// An argument, and the statement that puts it in the schema.
fn argument(
    settings: &Settings<'_>,
    directive: &Ident,
    names: &mut Names,
    arg: &mut FnArg,
) -> GeneratorResult<(DirectiveArg, TokenStream)> {
    let (ident, ty, attrs) = match arg {
        FnArg::Typed(pat) => {
            let Pat::Ident(ident) = &*pat.pat else {
                return Err(Error::new_spanned(pat, "Invalid argument type.").into());
            };
            let parts = (ident.clone(), (*pat.ty).clone(), pat.attrs.clone());
            remove_graphql_attrs(&mut pat.attrs);
            parts
        }
        _ => return Err(Error::new_spanned(arg, "Invalid argument type.").into()),
    };
    Text::refuse(&ty, "a directive")?;
    let marks: Argument = parse_graphql_attrs(&attrs)?.unwrap_or_default();
    if marks.key {
        let message = "Only an argument of an `entity` resolver can be a `key`.";
        return Err(Error::new_spanned(&ident, message).into());
    }
    if marks.flatten {
        let message = "An argument of a directive cannot be flattened.";
        return Err(Error::new_spanned(&ident, message).into());
    }
    if marks.from_context.is_some() {
        let message = "Only an argument of a field can have a value `from_context`.";
        return Err(Error::new_spanned(&ident, message).into());
    }
    let name = arg_name(&ident, &marks, settings.rename_args);
    names.add(&name, &ident)?;
    for used in &marks.directives {
        if extract_directive_call_path(used).is_some_and(|path| path.is_ident(directive)) {
            return Err(Error::new_spanned(
                used,
                "A directive must not be applied to its own arguments.",
            )
            .into());
        }
    }
    let directives = gen_directive_calls(
        settings.crate_name,
        &marks.directives,
        TypeDirectiveLocation::ArgumentDefinition,
    )?;
    let value = InputValue::argument(&name, &ty, &marks)?;
    let schema = value.register(
        settings.crate_name,
        InputMap::Directive,
        &ty,
        marks.desc.as_ref().map(|desc| desc as &dyn ToTokens),
        &directives,
    );
    let default = value.default;
    let arg = DirectiveArg {
        ident,
        ty,
        name,
        default,
        marks,
    };
    Ok((arg, schema))
}
