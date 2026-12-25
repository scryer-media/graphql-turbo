//! What takes the place of code that only the execution of a query needs.

use proc_macro2::TokenStream;
use quote::quote;
use syn::{
    Attribute, GenericArgument, ImplItemFn, PathArguments, ReturnType, Type, TypeParamBound,
    parse_quote, punctuated::Punctuated,
};

/// Attributes that say something about a method and do not look into it. Another one,
/// such as `#[instrument]`, may need the body or the type that are gone.
const KEPT_ATTRIBUTES: [&str; 9] = [
    "cfg",
    "graphql",
    "doc",
    "deprecated",
    "allow",
    "expect",
    "warn",
    "deny",
    "must_use",
];

/// Takes the body of a resolver. The method stays, for code of the user that calls
/// it, and what it returns can be awaited as before. It is no `async fn` any more,
/// for which the compiler would make a type.
///
/// A type that only the body knows has to come from somewhere, which is a stream
/// that never yields. For any other such type the body stays.
pub fn empty(crate_name: &syn::Path, method: &mut ImplItemFn) {
    let value = match &method.sig.output {
        ReturnType::Default => Some(refuse(crate_name)),
        ReturnType::Type(_, ty) => instead(crate_name, ty),
    };
    let Some(mut value) = value else {
        return;
    };
    if method.sig.asyncness.take().is_some() {
        let ty: Type = match &method.sig.output {
            ReturnType::Default => parse_quote!(()),
            ReturnType::Type(_, ty) => (**ty).clone(),
        };
        method.sig.output = parse_quote!(-> ::std::future::Ready<#ty>);
        value = quote!(::std::future::ready(#value));
    }
    method.block = parse_quote!({ #value });
    method.attrs.retain(|attr| {
        KEPT_ATTRIBUTES
            .iter()
            .any(|kept| attr.path().is_ident(kept))
    });
}

/// Keeps the compiler from saying that the resolvers do not use what they are given.
/// Once for all of them, since there may be many.
pub fn allow_unused(attrs: &mut Vec<Attribute>) {
    attrs.push(parse_quote!(#[allow(unused, clippy::all, clippy::pedantic)]));
}

/// The body of a function that cannot return an error.
pub fn refuse(crate_name: &syn::Path) -> TokenStream {
    quote!(#crate_name::resolver_utils::schema_only())
}

/// A value of the type a resolver returns.
fn instead(crate_name: &syn::Path, ty: &Type) -> Option<TokenStream> {
    match ty {
        Type::ImplTrait(ty) => {
            is_stream(&ty.bounds).then(|| quote!(#crate_name::futures_util::stream::pending()))
        }
        Type::Paren(ty) => instead(crate_name, &ty.elem),
        Type::Group(ty) => instead(crate_name, &ty.elem),
        Type::Path(path) => {
            let first = path
                .path
                .segments
                .last()
                .and_then(|last| match &last.arguments {
                    PathArguments::AngleBracketed(args) => args.args.first(),
                    _ => None,
                });
            match first {
                Some(GenericArgument::Type(Type::ImplTrait(value))) => is_stream(&value.bounds)
                    .then(|| {
                        quote!(::std::result::Result::Ok(#crate_name::futures_util::stream::pending()))
                    }),
                _ => Some(refuse(crate_name)),
            }
        }
        _ => Some(refuse(crate_name)),
    }
}

fn is_stream<P>(bounds: &Punctuated<TypeParamBound, P>) -> bool {
    bounds.iter().any(|bound| {
        matches!(bound, TypeParamBound::Trait(bound)
            if bound.path.segments.last().is_some_and(|last| last.ident == "Stream"))
    })
}
