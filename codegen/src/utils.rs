use proc_macro2::{Group, Literal, Span, TokenStream, TokenTree};
use quote::{ToTokens, quote};
use syn::{
    Attribute, Error, Expr, ExprLit, FnArg, Ident, ImplItemFn, Lit, LitStr, Meta, Pat, PatIdent,
    Type, TypeGroup, TypeParamBound, TypeReference, ext::IdentExt, parse_quote,
};

use crate::{
    args::{
        self, Argument, Deprecation, RenameRule, RenameRuleExt, RenameTarget,
        TypeDirectiveLocation, Visible,
    },
    attrs::{self, FromMeta},
};

#[derive(Debug)]
pub enum GeneratorError {
    /// What a macro is put on is wrong.
    Item(syn::Error),
    /// The arguments of a macro are wrong.
    Arguments(attrs::Error),
}

impl From<syn::Error> for GeneratorError {
    fn from(err: syn::Error) -> Self {
        GeneratorError::Item(err)
    }
}

impl From<attrs::Error> for GeneratorError {
    fn from(err: attrs::Error) -> Self {
        GeneratorError::Arguments(err)
    }
}

impl GeneratorError {
    pub fn write_errors(self) -> TokenStream {
        match self {
            GeneratorError::Item(err) => err.to_compile_error(),
            GeneratorError::Arguments(err) => err.write_errors(),
        }
    }
}

pub type GeneratorResult<T> = std::result::Result<T, GeneratorError>;

pub fn get_crate_path(crate_path: &Option<syn::Path>, internal: bool) -> syn::Path {
    if internal {
        parse_quote! { crate }
    } else if let Some(path) = crate_path {
        path.clone()
    } else {
        parse_quote! { ::graphql_turbo }
    }
}

pub fn is_option_type(ty: &Type) -> bool {
    if let Type::Path(path) = ty {
        if let Some(segment) = path.path.segments.last() {
            return segment.ident == "Option";
        }
    }
    false
}

pub fn get_rustdoc(attrs: &[Attribute]) -> GeneratorResult<Option<TokenStream>> {
    let mut full_docs: Vec<TokenStream> = vec![];
    let mut combined_docs_literal = String::new();
    for attr in attrs {
        if let Meta::NameValue(nv) = &attr.meta
            && nv.path.is_ident("doc")
        {
            match &nv.value {
                Expr::Lit(ExprLit {
                    lit: Lit::Str(doc), ..
                }) => {
                    let doc = doc.value();
                    let doc_str = doc.trim();
                    combined_docs_literal += "\n";
                    combined_docs_literal += doc_str;
                }
                Expr::Macro(include_macro) => {
                    if !combined_docs_literal.is_empty() {
                        combined_docs_literal += "\n";
                        let lit = LitStr::new(&combined_docs_literal, Span::call_site());
                        full_docs.push(quote!( #lit ));
                        combined_docs_literal.clear();
                    }
                    full_docs.push(quote!( #include_macro ));
                }
                _ => (),
            }
        }
    }

    if !combined_docs_literal.is_empty() {
        let lit = LitStr::new(&combined_docs_literal, Span::call_site());
        full_docs.push(quote!( #lit ));
        combined_docs_literal.clear();
    }

    Ok(if full_docs.is_empty() {
        None
    } else {
        Some(quote!(::core::primitive::str::trim(
            ::std::concat!( #( #full_docs ),* )
        )))
    })
}

/// `Some` of a static text as the registry has it, or `None`.
pub fn some_text(value: Option<&dyn ToTokens>) -> TokenStream {
    match value {
        Some(value) => {
            quote!(::std::option::Option::Some(::std::borrow::Cow::Borrowed(#value)))
        }
        None => quote!(::std::option::Option::None),
    }
}

/// Static texts as the registry has them.
pub fn texts(values: &[String]) -> Vec<TokenStream> {
    values
        .iter()
        .map(|value| quote!(::std::borrow::Cow::Borrowed(#value)))
        .collect()
}

/// The description of an item: its docs.
pub fn description(attrs: &[Attribute]) -> GeneratorResult<TokenStream> {
    let docs = get_rustdoc(attrs)?;
    Ok(some_text(docs.as_ref().map(|docs| docs as &dyn ToTokens)))
}

/// The expression for the name of a type: `name`, unless the type says it.
pub fn type_name_of(crate_name: &syn::Path, name_type: bool, name: &str) -> TokenStream {
    if name_type {
        quote!(<Self as #crate_name::TypeName>::type_name())
    } else {
        quote!(::std::borrow::Cow::Borrowed(#name))
    }
}

/// The name of a type that is no more than one, such as `i32`.
pub fn simple_name(ty: &Type) -> Option<String> {
    match ty {
        Type::Path(path) if path.qself.is_none() => path.path.get_ident().map(ToString::to_string),
        Type::Group(group) => simple_name(&group.elem),
        _ => None,
    }
}

/// Whether an integer type has a number. Not if it is of any other type.
fn holds(ty: &Type, value: i32) -> bool {
    let value = i64::from(value);
    match simple_name(ty).as_deref() {
        Some("i32" | "i64" | "isize") => true,
        Some("u32" | "u64" | "usize") => value >= 0,
        Some("i8") => i8::try_from(value).is_ok(),
        Some("u8") => u8::try_from(value).is_ok(),
        Some("i16") => i16::try_from(value).is_ok(),
        Some("u16") => u16::try_from(value).is_ok(),
        _ => false,
    }
}

fn generate_default_value(lit: &Lit, ty: &Type) -> GeneratorResult<TokenStream> {
    match lit {
        Lit::Str(value) =>{
            let value = value.value();
            Ok(quote!({ ::std::borrow::ToOwned::to_owned(#value) }))
        }
        Lit::Int(value) => {
            let value = value.base10_parse::<i32>()?;
            if holds(ty, value) {
                // The compiler has nothing to work out for a plain number.
                return Ok(Literal::i32_unsuffixed(value).into_token_stream());
            }
            Ok(quote!({ ::std::convert::TryInto::try_into(#value).unwrap_or_default() }))
        }
        Lit::Float(value) => {
            let value = value.base10_parse::<f64>()?;
            Ok(quote!({ ::std::convert::TryInto::try_into(#value).unwrap_or_default() }))
        }
        Lit::Bool(value) => {
            let value = value.value;
            Ok(quote!({ #value }))
        }
        _ => Err(Error::new_spanned(
            lit,
            "The default value type only be string, integer, float and boolean, other types should use default_with",
        ).into()),
    }
}

fn generate_default_with(lit: &LitStr) -> GeneratorResult<TokenStream> {
    let str = lit.value();
    let tokens: TokenStream = str
        .parse()
        .map_err(|err| GeneratorError::Item(syn::Error::from(err)))?;
    Ok(quote! { (#tokens) })
}

pub fn generate_default(
    default: &Option<args::DefaultValue>,
    default_with: &Option<LitStr>,
    ty: &Type,
) -> GeneratorResult<Option<TokenStream>> {
    match (default, default_with) {
        (Some(args::DefaultValue::Default), _) => {
            Ok(Some(quote! { ::std::default::Default::default() }))
        }
        (Some(args::DefaultValue::Value(lit)), _) => Ok(Some(generate_default_value(lit, ty)?)),
        (None, Some(lit)) => Ok(Some(generate_default_with(lit)?)),
        (None, None) => Ok(None),
    }
}

pub fn get_cfg_attrs(attrs: &[Attribute]) -> Vec<Attribute> {
    attrs
        .iter()
        .filter(|attr| !attr.path().segments.is_empty() && attr.path().segments[0].ident == "cfg")
        .cloned()
        .collect()
}

pub fn parse_graphql_attrs<T: FromMeta + Default>(
    attrs: &[Attribute],
) -> GeneratorResult<Option<T>> {
    for attr in attrs {
        if attr.path().is_ident("graphql") {
            return Ok(Some(T::from_meta(&attr.meta)?));
        }
    }
    Ok(None)
}

pub fn remove_graphql_attrs(attrs: &mut Vec<Attribute>) {
    if let Some((idx, _)) = attrs
        .iter()
        .enumerate()
        .find(|(_, a)| a.path().is_ident("graphql"))
    {
        attrs.remove(idx);
    }
}

pub fn get_type_path_and_name(ty: &Type) -> GeneratorResult<(&Type, String)> {
    match ty {
        Type::Path(path) => Ok((
            ty,
            path.path
                .segments
                .last()
                .map(|s| s.ident.to_string())
                .unwrap(),
        )),
        Type::Group(TypeGroup { elem, .. }) => get_type_path_and_name(elem),
        Type::TraitObject(trait_object) => Ok((
            ty,
            trait_object
                .bounds
                .iter()
                .find_map(|bound| match bound {
                    TypeParamBound::Trait(t) => {
                        Some(t.path.segments.last().map(|s| s.ident.to_string()).unwrap())
                    }
                    _ => None,
                })
                .unwrap(),
        )),
        _ => Err(Error::new_spanned(ty, "Invalid type").into()),
    }
}

pub fn visible_fn(visible: &Option<Visible>) -> TokenStream {
    match visible {
        None | Some(Visible::None) => quote! { ::std::option::Option::None },
        Some(Visible::HiddenAlways) => quote! { ::std::option::Option::Some(|_| false) },
        Some(Visible::FnName(name)) => {
            quote! { ::std::option::Option::Some(#name) }
        }
    }
}

/// Whether tokens mention a name.
pub fn mentions(tokens: TokenStream, name: &Ident) -> bool {
    tokens.into_iter().any(|token| match token {
        TokenTree::Ident(ident) => ident == *name,
        TokenTree::Group(group) => mentions(group.stream(), name),
        _ => false,
    })
}

/// An argument of a resolver: its variable, its type and what it is marked
/// with.
pub type InputArg = (PatIdent, Type, Argument);

/// The function that says how complex a field is, if there is an expression
/// for it. It reads the arguments that the expression mentions.
pub fn gen_complexity(
    complexity: Option<&Expr>,
    args: &[InputArg],
    rename_args: Option<RenameRule>,
) -> GeneratorResult<Option<TokenStream>> {
    let Some(complexity) = complexity else {
        return Ok(None);
    };
    let mut read_args = Vec::new();
    for (ident, ty, arg) in args {
        let ident = &ident.ident;
        if !mentions(complexity.to_token_stream(), ident) {
            continue;
        }
        let default = match generate_default(&arg.default, &arg.default_with, ty)? {
            Some(default) => quote!(::std::option::Option::Some(|| -> #ty { #default })),
            None => quote!(::std::option::Option::None),
        };
        let name = arg.name.clone().unwrap_or_else(|| {
            rename_args.rename(ident.unraw().to_string(), RenameTarget::Argument)
        });
        read_args.push(quote! {
            let #ident: #ty = __ctx.param_value(__variables_definition, __field, #name, #default)?;
        });
    }
    Ok(Some(quote! {
        ::std::option::Option::Some(|__ctx, __variables_definition, __field, child_complexity| {
            #(#read_args)*
            ::std::result::Result::Ok(#complexity)
        })
    }))
}

pub fn gen_deprecation(deprecation: &Deprecation, crate_name: &syn::Path) -> TokenStream {
    match deprecation {
        Deprecation::NoDeprecated => {
            quote! { #crate_name::registry::Deprecation::NoDeprecated }
        }
        Deprecation::Deprecated {
            reason: Some(reason),
        } => {
            quote! { #crate_name::registry::Deprecation::Deprecated { reason: ::std::option::Option::Some(::std::borrow::Cow::Borrowed(#reason)) } }
        }
        Deprecation::Deprecated { reason: None } => {
            quote! { #crate_name::registry::Deprecation::Deprecated { reason: ::std::option::Option::None } }
        }
    }
}

pub fn extract_input_args(
    crate_name: &syn::Path,
    method: &mut ImplItemFn,
) -> GeneratorResult<Vec<InputArg>> {
    let mut args = Vec::new();
    let mut create_ctx = true;

    if method.sig.inputs.is_empty() {
        return Err(Error::new_spanned(
            &method.sig,
            "The self receiver must be the first parameter.",
        )
        .into());
    }

    for (idx, arg) in method.sig.inputs.iter_mut().enumerate() {
        if let FnArg::Receiver(receiver) = arg {
            if idx != 0 {
                return Err(Error::new_spanned(
                    receiver,
                    "The self receiver must be the first parameter.",
                )
                .into());
            }
        } else if let FnArg::Typed(pat) = arg {
            if idx == 0 {
                return Err(Error::new_spanned(
                    pat,
                    "The self receiver must be the first parameter.",
                )
                .into());
            }

            let ty = match &*pat.ty {
                Type::Group(group) => &*group.elem,
                ty => ty,
            };
            match (&*pat.pat, ty) {
                (Pat::Ident(arg_ident), Type::Reference(TypeReference { elem, .. })) => {
                    if let Type::Path(path) = elem.as_ref() {
                        if idx != 1 || path.path.segments.last().unwrap().ident != "Context" {
                            args.push((
                                arg_ident.clone(),
                                pat.ty.as_ref().clone(),
                                parse_graphql_attrs(&pat.attrs)?.unwrap_or_default(),
                            ));
                        } else {
                            create_ctx = false;
                        }
                    }
                }
                (Pat::Ident(arg_ident), ty) => {
                    args.push((
                        arg_ident.clone(),
                        ty.clone(),
                        parse_graphql_attrs(&pat.attrs)?.unwrap_or_default(),
                    ));
                    remove_graphql_attrs(&mut pat.attrs);
                }
                _ => {
                    return Err(Error::new_spanned(arg, "Invalid argument type.").into());
                }
            }
        }
    }

    if create_ctx {
        let arg = syn::parse2::<FnArg>(quote! { _: &#crate_name::Context<'_> }).unwrap();
        method.sig.inputs.insert(1, arg);
    }

    Ok(args)
}

/// The tokens of a type with other lifetimes: `'_`, or whatever `lifetime` is.
pub fn with_lifetimes(ty: TokenStream, lifetime: &str) -> TokenStream {
    let mut after_quote = false;
    ty.into_iter()
        .map(|token| {
            let is_lifetime = std::mem::take(&mut after_quote);
            match token {
                TokenTree::Ident(ident) if is_lifetime => Ident::new(lifetime, ident.span()).into(),
                TokenTree::Group(group) => {
                    let inner = with_lifetimes(group.stream(), lifetime);
                    let mut new = Group::new(group.delimiter(), inner);
                    new.set_span(group.span());
                    new.into()
                }
                token => {
                    after_quote =
                        matches!(&token, TokenTree::Punct(punct) if punct.as_char() == '\'');
                    token
                }
            }
        })
        .collect()
}

/// A type whose lifetimes are left to the compiler.
pub fn without_lifetimes(ty: &impl ToTokens) -> TokenStream {
    with_lifetimes(ty.to_token_stream(), "_")
}

pub fn gen_directive_calls(
    crate_name: &syn::Path,
    directive_calls: &[Expr],
    location: TypeDirectiveLocation,
) -> Vec<TokenStream> {
    directive_calls
        .iter()
        .map(|directive| {
            let directive_path = extract_directive_call_path(directive).expect(
                "Directive invocation expression format must be [<directive_path>::]<directive_name>::apply(<args>)",
            );
            let identifier = location.location_trait_identifier();
            quote!({
                <#directive_path as #crate_name::registry::location_traits::#identifier>::check();
                <#directive_path as #crate_name::TypeDirective>::register(&#directive_path, registry);
                #directive
            })
        })
        .collect::<Vec<_>>()
}

fn extract_directive_call_path(directive: &Expr) -> Option<syn::Path> {
    if let Expr::Call(expr) = directive
        && let Expr::Path(ref expr) = *expr.func
    {
        let mut path = expr.path.clone();
        if path.segments.pop()?.ident != "apply" {
            return None;
        }

        path.segments.pop_punct()?;

        return Some(path);
    }

    None
}

/// Whether `ty` is a trait object such as `dyn Trait`, looking through
/// parentheses and invisible groups.
pub fn is_trait_object(ty: &Type) -> bool {
    match ty {
        Type::TraitObject(_) => true,
        Type::Paren(paren) => is_trait_object(&paren.elem),
        Type::Group(group) => is_trait_object(&group.elem),
        _ => false,
    }
}

/// Returns a validator's error from an input object's `parse`.
pub fn refuse(crate_name: &syn::Path, check: TokenStream) -> TokenStream {
    quote! {
        if let ::std::result::Result::Err(error) = #check {
            return ::std::result::Result::Err(#crate_name::InputValueError::propagate(error));
        }
    }
}
