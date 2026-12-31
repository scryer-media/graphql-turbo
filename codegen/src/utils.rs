// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{borrow::Cow, collections::HashSet, fmt};

use proc_macro2::{Delimiter, Group, Literal, Span, TokenStream, TokenTree};
use quote::{ToTokens, quote, quote_spanned};
use syn::{
    Attribute, Error, Expr, FnArg, GenericArgument, Ident, ImplItemFn, Lifetime, Lit, LitStr, Meta,
    Pat, PatIdent, PathArguments, Token, Type, TypeGroup, TypeParamBound, TypeReference,
    ext::IdentExt, parse_quote,
};

use crate::{
    Mode,
    args::{
        self, Argument, Deprecation, RenameRule, RenameRuleExt, RenameTarget,
        TypeDirectiveLocation, Visible,
    },
    attrs::{self, FromMeta},
    code::code,
    item::{Doc, Docs},
    validators::Check,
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

impl fmt::Display for GeneratorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            GeneratorError::Item(err) => err.fmt(f),
            GeneratorError::Arguments(err) => err.fmt(f),
        }
    }
}

impl std::error::Error for GeneratorError {}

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

/// Where the name is, for one that the macros write. Lints about names, and about what is
/// not used, leave out what is not written by the user.
pub fn quiet(name: &Ident) -> Span {
    Span::call_site().located_at(name.span())
}

/// The same for a method that is no longer what the user wrote.
pub fn quiet_method(method: &mut ImplItemFn) {
    let at = quiet(&method.sig.ident);
    method.sig.ident.set_span(at);
    // The lints about what is not used look at this one.
    method.sig.fn_token.span = Span::call_site().located_at(method.sig.fn_token.span);
}

/// Lets a variable of the macros have the name that the user gave to an argument, which the
/// user may have allowed where that is. Nothing for any other name: a crate may forbid the
/// lint, and has no such names then.
pub fn odd_name(name: &Ident) -> Option<TokenStream> {
    let text = name.unraw().to_string();
    let text = text.trim_matches('_');
    (text.contains("__") || text.contains(char::is_uppercase))
        .then(|| quote!(#[allow(non_snake_case)]))
}

/// What a public type or method has to say about itself, if the user says nothing.
pub fn doc_or(attrs: &[Attribute], other: &str) -> TokenStream {
    let docs = attrs.iter().filter(|attr| attr.path().is_ident("doc"));
    let docs = quote!(#(#docs)*);
    if docs.is_empty() {
        quote!(#[doc = #other])
    } else {
        docs
    }
}

pub fn get_rustdoc(docs: &Docs) -> GeneratorResult<Option<TokenStream>> {
    let mut full_docs: Vec<TokenStream> = vec![];
    let mut combined_docs_literal = String::new();
    for doc in &docs.0 {
        match doc {
            Doc::Text(text) => {
                combined_docs_literal += "\n";
                combined_docs_literal += text.trim();
            }
            Doc::Code(code) => {
                if !combined_docs_literal.is_empty() {
                    combined_docs_literal += "\n";
                    full_docs.push(combined_docs_literal.to_token_stream());
                    combined_docs_literal.clear();
                }
                full_docs.push(code.clone());
            }
        }
    }
    if !combined_docs_literal.is_empty() {
        full_docs.push(combined_docs_literal.to_token_stream());
    }

    Ok(if full_docs.is_empty() {
        None
    } else {
        Some(code!([; full_docs] ::core::primitive::str::trim(
            ::std::concat!( #( #full_docs ),* )
        )))
    })
}

/// `Some` of a static text as the registry has it, or `None`.
pub fn some_text(value: Option<&dyn ToTokens>) -> TokenStream {
    match value {
        Some(value) => {
            code!([value] ::std::option::Option::Some(::std::borrow::Cow::Borrowed(#value)))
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
pub fn description(docs: &Docs) -> GeneratorResult<TokenStream> {
    let none = || quote!(::std::option::Option::None);
    Ok(description_if_any(docs)?.unwrap_or_else(none))
}

/// The same for where nothing is written if there are no docs.
pub fn description_if_any(docs: &Docs) -> GeneratorResult<Option<TokenStream>> {
    Ok(get_rustdoc(docs)?.map(|docs| some_text(Some(&docs))))
}

/// Silences what Clippy has against the signatures of resolvers, which the library
/// or the schema asks for. There is nothing else of the user in a build without resolvers.
pub fn allow_signatures(attrs: &mut Vec<Attribute>, mode: Mode) {
    attrs.push(match mode {
        Mode::SchemaOnly => parse_quote!(#[allow(clippy::all, clippy::pedantic)]),
        Mode::Full => parse_quote! {
            #[allow(clippy::trivially_copy_pass_by_ref, clippy::unnecessary_wraps, clippy::unused_self)]
        },
    });
}

/// The same for a method that has to be `async`.
pub fn allow_async(method: &mut ImplItemFn) {
    method
        .attrs
        .push(parse_quote!(#[allow(clippy::unused_async)]));
}

/// The expression for the name of the type at `at`: `name`, unless the type says it.
pub fn type_name_of(
    crate_name: &syn::Path,
    named: Named,
    name_type: bool,
    name: &str,
    at: &impl ToTokens,
) -> GeneratorResult<TokenStream> {
    if name_type {
        return Ok(quote!(<Self as #crate_name::TypeName>::type_name()));
    }
    named.check(name, at)?;
    Ok(quote!(::std::borrow::Cow::Borrowed(#name)))
}

/// What a name in the schema is of.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Named {
    Type,
    /// A type of the library, which those of introspection are.
    InternalType,
    Directive,
    Field,
    Argument,
    EnumItem,
}

impl Named {
    pub fn ty(internal: bool) -> Self {
        if internal {
            Self::InternalType
        } else {
            Self::Type
        }
    }

    fn what(self) -> &'static str {
        match self {
            Self::Type | Self::InternalType => "a type",
            Self::Directive => "a directive",
            Self::Field => "a field",
            Self::Argument => "an argument",
            Self::EnumItem => "an item",
        }
    }

    /// Refuses a name that no schema can have. The library does not look at those of
    /// fields, arguments and items again.
    pub fn check(self, name: &str, at: &impl ToTokens) -> GeneratorResult<()> {
        let what = self.what();
        let is_start = |byte: u8| byte == b'_' || byte.is_ascii_alphabetic();
        let mut bytes = name.bytes();
        let is_name = bytes.next().is_some_and(is_start)
            && bytes.all(|byte| is_start(byte) || byte.is_ascii_digit());
        let message = if !is_name {
            format!(
                "`{name}` cannot be the name of {what}: a name has the letters `a` to `z` and `A` to `Z`, `_`, and digits after the first of these"
            )
        } else if self != Self::InternalType && name.starts_with("__") {
            format!(
                "`{name}` cannot be the name of {what}: names with `__` in front are for introspection"
            )
        } else if self == Self::EnumItem && matches!(name, "true" | "false" | "null") {
            format!("`{name}` cannot be the name of {what}: it is a value of its own")
        } else {
            return Ok(());
        };
        Err(Error::new_spanned(at, message).into())
    }
}

/// A type without the group that it is in if it comes from another macro.
pub fn ungrouped(mut ty: &Type) -> &Type {
    while let Type::Group(group) = ty {
        ty = &group.elem;
    }
    ty
}

/// The name of a type that is no more than one, such as `i32`.
pub fn simple_name(ty: &Type) -> Option<String> {
    if let Some(text) = Text::of(ty) {
        return (!text.is_optional).then(|| "String".to_owned());
    }
    match ty {
        Type::Path(path) if path.qself.is_none() => path.path.get_ident().map(ToString::to_string),
        Type::Group(group) => simple_name(&group.elem),
        _ => None,
    }
}

/// A text argument that a resolver borrows from the request: `&str` or
/// `Cow<'_, str>`, or an `Option` of one. To the schema it is a `String`.
#[derive(Clone, Copy)]
pub struct Text {
    pub is_optional: bool,
    pub is_cow: bool,
}

impl Text {
    /// Finds out from how the type is written, since the macros know no more.
    pub fn of(ty: &Type) -> Option<Self> {
        Self::written(ty)
            .filter(|(_, lifetime)| lifetime.is_none_or(|it| it.ident != "static"))
            .map(|(text, _)| text)
    }

    fn written(ty: &Type) -> Option<(Self, Option<&Lifetime>)> {
        let is_str = |ty: &Type| match ty {
            Type::Path(path) => path
                .path
                .segments
                .last()
                .is_some_and(|it| it.ident == "str"),
            _ => false,
        };
        let path = match ty {
            Type::Group(group) => return Self::written(&group.elem),
            Type::Paren(paren) => return Self::written(&paren.elem),
            Type::Reference(reference) => {
                let text = Self {
                    is_optional: false,
                    is_cow: false,
                };
                return (reference.mutability.is_none() && is_str(&reference.elem))
                    .then_some((text, reference.lifetime.as_ref()));
            }
            Type::Path(path) => path,
            _ => return None,
        };
        let last = path.path.segments.last()?;
        let PathArguments::AngleBracketed(args) = &last.arguments else {
            return None;
        };
        let mut args = args.args.iter();
        match (args.next()?, args.next(), args.next()) {
            (GenericArgument::Type(ty), None, _) if last.ident == "Option" => Self::written(ty)
                .filter(|(text, _)| !text.is_optional)
                .map(|(text, lifetime)| {
                    let text = Self {
                        is_optional: true,
                        ..text
                    };
                    (text, lifetime)
                }),
            (GenericArgument::Lifetime(lifetime), Some(GenericArgument::Type(ty)), None)
                if last.ident == "Cow" && is_str(ty) =>
            {
                let text = Self {
                    is_optional: false,
                    is_cow: true,
                };
                Some((text, Some(lifetime)))
            }
            _ => None,
        }
    }

    /// Refuses one that would have to be there for ever.
    fn check(ty: &Type) -> GeneratorResult<()> {
        match (Self::written(ty), Self::of(ty)) {
            (Some(_), None) => Err(Error::new_spanned(
                ty,
                "A text argument is borrowed from the request, so it cannot be `'static`.",
            )
            .into()),
            _ => Ok(()),
        }
    }

    /// Refuses such an argument where there is nothing to borrow it from.
    pub fn refuse(ty: &Type, place: &str) -> GeneratorResult<()> {
        match Self::written(ty) {
            Some(_) => Err(Error::new_spanned(
                ty,
                format!("An argument of {place} cannot be borrowed, use `String`."),
            )
            .into()),
            None => Ok(()),
        }
    }

    /// The default for a resolver.
    pub fn default(self, arg: &Argument) -> GeneratorResult<Option<TokenStream>> {
        match &arg.default {
            Some(args::DefaultValue::Value(Lit::Str(text))) if self.is_cow => {
                Ok(Some(quote!(::std::borrow::Cow::Borrowed(#text))))
            }
            Some(args::DefaultValue::Value(Lit::Str(text))) => Ok(Some(quote!(#text))),
            Some(args::DefaultValue::Value(lit)) => Ok(Some(generate_default_value(
                lit,
                &parse_quote!(::std::string::String),
            )?)),
            Some(args::DefaultValue::Default) => {
                Ok(Some(quote!(::std::default::Default::default())))
            }
            None => arg
                .default_with
                .as_ref()
                .map(generate_default_with)
                .transpose(),
        }
    }
}

/// The type that an argument has in the schema.
pub fn schema_type(ty: &Type) -> Cow<'_, Type> {
    match Text::of(ty) {
        Some(Text {
            is_optional: true, ..
        }) => Cow::Owned(parse_quote!(::std::option::Option<::std::string::String>)),
        Some(_) => Cow::Owned(parse_quote!(::std::string::String)),
        None => Cow::Borrowed(ty),
    }
}

fn generate_default_value(lit: &Lit, ty: &Type) -> GeneratorResult<TokenStream> {
    match lit {
        Lit::Str(value) =>{
            let text = value.value();
            Ok(quote_spanned!(at(value.span())=> { ::std::borrow::ToOwned::to_owned(#text) }))
        }
        Lit::Int(value) => {
            let number = value.base10_parse::<i128>()?;
            // It has the type that the place asks for, and the compiler refuses one
            // that does not fit.
            let mut literal = Literal::i128_unsuffixed(number);
            literal.set_span(value.span());
            match simple_name(ty).as_deref() {
                Some(
                    "i8" | "i16" | "i32" | "i64" | "isize" | "u8" | "u16" | "u32" | "u64" | "usize",
                ) => Ok(literal.into_token_stream()),
                Some("f32" | "f64") => {
                    Ok(Literal::f64_unsuffixed(number as f64).into_token_stream())
                }
                // What the type is made from tells. It is `i32` if there is a choice.
                _ => Ok(converted(value.span(), &literal)),
            }
        }
        Lit::Float(value) => {
            let number = value.base10_parse::<f64>()?;
            Ok(converted(value.span(), &number))
        }
        Lit::Bool(value) => {
            let answer = value.value;
            Ok(quote_spanned!(at(value.span())=> { #answer }))
        }
        _ => Err(Error::new_spanned(
            lit,
            "The default value type only be string, integer, float and boolean, other types should use default_with",
        ).into()),
    }
}

/// A number as a type that only the compiler knows. The schema has none for which this
/// fails: see [`converted_number`].
fn converted(span: Span, number: &impl ToTokens) -> TokenStream {
    quote_spanned!(at(span)=> {
        ::std::convert::TryInto::try_into(#number).unwrap_or_default()
    })
}

/// The number of a default that [`generate_default`] converts, for the schema to do the
/// same and to refuse one that the type cannot have.
pub fn converted_number(default: &Option<args::DefaultValue>, ty: &Type) -> Option<TokenStream> {
    let Some(args::DefaultValue::Value(lit)) = default else {
        return None;
    };
    let known = simple_name(ty);
    match lit {
        Lit::Int(value) => match known.as_deref() {
            Some(
                "i8" | "i16" | "i32" | "i64" | "isize" | "u8" | "u16" | "u32" | "u64" | "usize"
                | "f32" | "f64",
            ) => None,
            _ => {
                let mut literal = Literal::i128_unsuffixed(value.base10_parse().ok()?);
                literal.set_span(value.span());
                Some(literal.into_token_stream())
            }
        },
        Lit::Float(value) if known.as_deref() != Some("f64") => {
            let number = value.base10_parse::<f64>().ok()?;
            Some(quote_spanned!(at(value.span())=> #number))
        }
        _ => None,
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
        (None, Some(lit)) => {
            let value = generate_default_with(lit)?;
            let Some(text) = Text::of(ty) else {
                return Ok(Some(value));
            };
            // What is written says little of a type when it is `None`.
            let ty = without_lifetimes(ty);
            let owned = if text.is_optional {
                quote!(::std::option::Option::map(value, |value| {
                    ::std::string::ToString::to_string(&value)
                }))
            } else {
                quote!(::std::string::ToString::to_string(&value))
            };
            Ok(Some(quote!({
                let value: #ty = #value;
                #owned
            })))
        }
        (None, None) => Ok(None),
    }
}

/// The default if it is a number or a `bool`, as it is in Rust and in the schema.
pub fn plain_default(default: &Option<args::DefaultValue>, ty: &Type) -> Option<TokenStream> {
    let text = default_text(default, ty)?;
    if text.starts_with('"') {
        return None;
    }
    text.parse().ok()
}

/// The default as the schema has it, if it is known without the library. It is
/// for the types whose values the library writes as they are here.
pub fn default_text(default: &Option<args::DefaultValue>, ty: &Type) -> Option<String> {
    let lit = match default.as_ref()? {
        args::DefaultValue::Value(lit) => lit,
        args::DefaultValue::Default => {
            return match simple_name(ty)?.as_str() {
                "String" => Some("\"\"".to_owned()),
                "bool" => Some("false".to_owned()),
                "i8" | "i16" | "i32" | "i64" | "isize" | "u8" | "u16" | "u32" | "u64" | "usize" => {
                    Some("0".to_owned())
                }
                _ => None,
            };
        }
    };
    match (lit, simple_name(ty)?.as_str()) {
        (Lit::Str(text), "String") => {
            let text = text.value();
            let plain = |byte: u8| matches!(byte, b' '..=b'~') && byte != b'"' && byte != b'\\';
            text.bytes().all(plain).then(|| format!("\"{text}\""))
        }
        (Lit::Bool(value), "bool") => Some(value.value.to_string()),
        (
            Lit::Int(value),
            "i8" | "i16" | "i32" | "i64" | "isize" | "u8" | "u16" | "u32" | "u64" | "usize",
        ) => value
            .base10_parse::<i32>()
            .ok()
            .map(|value| value.to_string()),
        _ => None,
    }
}

/// The names that the parts of a type have. The last of two with the same name
/// would take the place of the first, without a word.
pub struct Names {
    of: Named,
    seen: HashSet<String>,
}

impl Names {
    pub fn of(of: Named) -> Self {
        Self {
            of,
            seen: HashSet::new(),
        }
    }

    /// Adds the name of what is at `at`.
    pub fn add(&mut self, name: &str, at: &impl ToTokens) -> GeneratorResult<()> {
        self.of.check(name, at)?;
        if self.seen.insert(name.to_string()) {
            return Ok(());
        }
        let what = self.of.what();
        Err(Error::new_spanned(
            at,
            format!(
                "There is {what} `{name}` already. Give one of them another name with `#[graphql(name = \"...\")]`"
            ),
        )
        .into())
    }
}

/// A place in the code of the user for names that the macro makes up.
pub fn at(place: Span) -> Span {
    Span::call_site().located_at(place)
}

pub fn get_cfg_attrs(attrs: &[Attribute]) -> Vec<Attribute> {
    attrs
        .iter()
        .filter(|attr| !attr.path().segments.is_empty() && attr.path().segments[0].ident == "cfg")
        .cloned()
        .collect()
}

fn is_graphql(attr: &Attribute) -> bool {
    attr.path().is_ident("graphql")
}

/// Reads all `#[graphql(...)]` of an item as one.
pub fn parse_graphql_attrs<T: FromMeta + Default>(
    attrs: &[Attribute],
) -> GeneratorResult<Option<T>> {
    let mut attrs = attrs.iter().filter(|attr| is_graphql(attr));
    let Some(first) = attrs.next() else {
        return Ok(None);
    };
    let mut meta = first.meta.clone();
    for attr in attrs {
        let more = &attr.meta.require_list()?.tokens;
        if let Meta::List(list) = &mut meta
            && !more.is_empty()
        {
            let items = &list.tokens;
            let is_ended = items.is_empty()
                || matches!(
                    items.clone().into_iter().last(),
                    Some(TokenTree::Punct(end)) if end.as_char() == ','
                );
            let comma = (!is_ended).then(<Token![,]>::default);
            list.tokens = quote!(#items #comma #more);
        }
    }
    Ok(Some(T::from_meta(&meta)?))
}

pub fn remove_graphql_attrs(attrs: &mut Vec<Attribute>) {
    attrs.retain(|attr| !is_graphql(attr));
}

pub fn get_type_path_and_name(ty: &Type) -> GeneratorResult<(&Type, String)> {
    let path = match ty {
        Type::Path(path) => Some(&path.path),
        Type::Group(TypeGroup { elem, .. }) => return get_type_path_and_name(elem),
        Type::TraitObject(object) => object.bounds.iter().find_map(|bound| match bound {
            TypeParamBound::Trait(bound) => Some(&bound.path),
            _ => None,
        }),
        _ => None,
    };
    match path.and_then(|path| path.segments.last()) {
        Some(last) => Ok((ty, last.ident.to_string())),
        None => Err(Error::new_spanned(ty, "Invalid type").into()),
    }
}

/// The type without the parameters it is written with, as `Name` for `Name<T>`.
pub fn without_parameters(ty: &Type) -> Type {
    let mut ty = ty.clone();
    let path = match &mut ty {
        Type::Path(path) => Some(&mut path.path),
        Type::TraitObject(object) => object
            .bounds
            .iter_mut()
            .rev()
            .find_map(|bound| match bound {
                TypeParamBound::Trait(bound) => Some(&mut bound.path),
                _ => None,
            }),
        _ => None,
    };
    if let Some(last) = path.and_then(|path| path.segments.last_mut()) {
        last.arguments = PathArguments::None;
    }
    ty
}

pub fn visible_fn(visible: &Option<Visible>) -> TokenStream {
    match visible {
        None | Some(Visible::None) => quote! { ::std::option::Option::None },
        Some(Visible::HiddenAlways) => code! {[] ::std::option::Option::Some(|_| false) },
        Some(Visible::FnName(name)) => {
            quote! { ::std::option::Option::Some(#name) }
        }
    }
}

/// What a field is called after a `.`.
pub fn member(ident: &Option<Ident>, number: usize) -> TokenStream {
    match ident {
        Some(ident) => ident.to_token_stream(),
        None => Literal::usize_unsuffixed(number).to_token_stream(),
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

/// Refuses the guard of a whole type if it uses an argument of a field: it is asked before
/// these are read. What may well be something else by the same name is left to the compiler,
/// as is all of a guard that has names of its own.
pub fn refuse_arguments(
    guard: Option<&Expr>,
    method: &Ident,
    args: &[InputArg],
) -> Result<(), Error> {
    // A name alone is a function.
    let Some(guard) = guard.filter(|guard| !matches!(guard, Expr::Path(_))) else {
        return Ok(());
    };
    let tokens = guard.to_token_stream();
    for (ident, ..) in args {
        if let Some(used) = used_as_value(tokens.clone(), &ident.ident) {
            let message = format!(
                "The guard of a whole type cannot use the argument `{used}`, as it is asked \
                 before the arguments are read. Put this guard on the field `{method}`: \
                 `#[graphql(guard = \"...\")]`."
            );
            return Err(Error::new_spanned(used, message));
        }
    }
    Ok(())
}

/// Where tokens use a variable. A name is none after a `.` or a `::`, or before a `:`, a `!`
/// or what a function is given, and there is no telling next to a closure or a `let`.
fn used_as_value(tokens: TokenStream, name: &Ident) -> Option<Ident> {
    let tokens: Vec<_> = tokens.into_iter().collect();
    let is = |token: Option<&TokenTree>, all: &[char]| matches!(token, Some(TokenTree::Punct(it)) if all.contains(&it.as_char()));
    let binds = tokens.iter().any(|token| {
        is(Some(token), &['|']) || matches!(token, TokenTree::Ident(ident) if ident == "let")
    });
    if binds {
        return None;
    }
    tokens.iter().enumerate().find_map(|(at, token)| match token {
        TokenTree::Ident(ident) if ident == name => {
            let before = |count| at.checked_sub(count).and_then(|at| tokens.get(at));
            let after = tokens.get(at + 1);
            let is_called = matches!(after, Some(TokenTree::Group(group)) if group.delimiter() == Delimiter::Parenthesis);
            let in_path = is(before(1), &[':']) && is(before(2), &[':']);
            let is_other = is(before(1), &['.']) || in_path || is(after, &[':', '!']) || is_called;
            (!is_other).then(|| ident.clone())
        }
        TokenTree::Group(group) => used_as_value(group.stream(), name),
        _ => None,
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
        if arg.flatten {
            let others = args.iter().filter(|(_, _, arg)| !arg.flatten);
            let others: Vec<_> = others
                .map(|(ident, _, arg)| crate::resolver::arg_name(ident, arg, rename_args))
                .collect();
            let odd = odd_name(ident);
            read_args.push(code! {[odd, ident, ty; others]
                #odd
                let #ident: #ty = __ctx.flat_value(__variables_definition, __field, &[ #(#others),* ])?;
            });
            continue;
        }
        let default = generate_default(&arg.default, &arg.default_with, ty)?;
        let ty = schema_type(ty);
        let default = match default {
            Some(default) => {
                code!([ty, default] ::std::option::Option::Some(|| -> #ty { #default }))
            }
            None => quote!(::std::option::Option::None),
        };
        let name = arg.name.clone().unwrap_or_else(|| {
            rename_args.rename(ident.unraw().to_string(), RenameTarget::Argument)
        });
        let odd = odd_name(ident);
        read_args.push(code! {[odd, ident, ty, name, default]
            #odd
            let #ident: #ty = __ctx.param_value(__variables_definition, __field, #name, #default)?;
        });
    }
    Ok(Some(code! {[complexity; read_args]
        ::std::option::Option::Some(|__ctx, __variables_definition, __field, child_complexity| {
            #(#read_args)*
            ::std::result::Result::Ok(#complexity)
        })
    }))
}

pub fn gen_deprecation(deprecation: &Deprecation, crate_name: &syn::Path) -> TokenStream {
    match deprecation {
        Deprecation::NoDeprecated => {
            quote! { #crate_name::__private::Deprecation::NoDeprecated }
        }
        Deprecation::Deprecated {
            reason: Some(reason),
        } => {
            code! {[crate_name, reason] #crate_name::__private::Deprecation::Deprecated { reason: ::std::option::Option::Some(::std::borrow::Cow::Borrowed(#reason)) } }
        }
        Deprecation::Deprecated { reason: None } => {
            code! {[crate_name] #crate_name::__private::Deprecation::Deprecated { reason: ::std::option::Option::None } }
        }
    }
}

/// Whether a reference is one to a `Context`.
pub fn is_context(reference: &TypeReference) -> bool {
    match ungrouped(&reference.elem) {
        Type::Path(path) => path
            .path
            .segments
            .last()
            .is_some_and(|it| it.ident == "Context"),
        _ => false,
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
            &method.sig.ident,
            "A resolver takes the object that it is for: write `&self` as the first parameter.",
        )
        .into());
    }

    for (idx, arg) in method.sig.inputs.iter_mut().enumerate() {
        if let FnArg::Receiver(receiver) = arg {
            if idx != 0 {
                return Err(
                    Error::new_spanned(receiver, "`&self` must be the first parameter.").into(),
                );
            }
        } else if let FnArg::Typed(pat) = arg {
            if idx == 0 {
                return Err(Error::new_spanned(
                    pat,
                    "A resolver takes the object that it is for: write `&self` before this.",
                )
                .into());
            }

            let ty = ungrouped(&pat.ty);
            Text::check(ty)?;
            match (&*pat.pat, ty) {
                (_, Type::Reference(reference)) if is_context(reference) => {
                    if idx != 1 {
                        return Err(Error::new_spanned(
                            ty,
                            "The `&Context` must come right after `&self`.",
                        )
                        .into());
                    }
                    create_ctx = false;
                }
                (_, Type::Reference(_)) if Text::of(ty).is_none() => {
                    return Err(Error::new_spanned(
                        ty,
                        "Only text can be borrowed from the request: take a `&str`, or the value itself. \
                         An alias for `str` or `&str` is not recognised.",
                    )
                    .into());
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
        let arg: FnArg = parse_quote!(_: &#crate_name::Context<'_>);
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
) -> GeneratorResult<Vec<TokenStream>> {
    directive_calls
        .iter()
        .map(|directive| {
            let directive_path = extract_directive_call_path(directive).ok_or_else(|| {
                Error::new_spanned(
                    directive,
                    "A directive is applied as `[path::]directive_name::apply(arguments)`.",
                )
            })?;
            let identifier = location.location_trait_identifier();
            Ok(code!([directive_path, crate_name, identifier, directive] {
                <#directive_path as #crate_name::__private::location_traits::#identifier>::check();
                <#directive_path as #crate_name::TypeDirective>::register(&#directive_path, registry);
                registry.directive_call(#directive)
            }))
        })
        .collect()
}

pub fn extract_directive_call_path(directive: &Expr) -> Option<syn::Path> {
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
pub fn refuse(check: Check, field: Option<&str>) -> TokenStream {
    let Check { result, complete } = check;
    let field = field.map(|name| quote!(.at_field(#name)));
    code! {[result, complete, field]
        if let ::std::result::Result::Err(error) = #result {
            __fields.refuse(error #complete #field);
            return ::std::option::Option::None;
        }
    }
}

/// The variable that an argument is read into, and what gives it its own name. Code of
/// the user that looks at it may call a function of that name.
pub fn while_checked<'a>(
    ident: &'a Ident,
    ty: &dyn ToTokens,
    has_code: bool,
) -> (std::borrow::Cow<'a, Ident>, Option<TokenStream>) {
    if !has_code {
        return (std::borrow::Cow::Borrowed(ident), None);
    }
    let read = Ident::new("__gql_value", proc_macro2::Span::call_site());
    let odd = odd_name(ident);
    let named = quote!(#odd let #ident: #ty = #read;);
    (std::borrow::Cow::Owned(read), Some(named))
}
