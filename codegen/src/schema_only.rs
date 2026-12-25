//! What takes the place of code that only the execution of a query needs.

use proc_macro2::TokenStream;
use quote::quote;
use syn::{
    Attribute, FnArg, GenericArgument, ImplItemFn, PathArguments, ReturnType, Type, TypeParamBound,
    parse_quote, punctuated::Punctuated,
};

use crate::utils::quiet_method;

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
    let body = match &method.sig.output {
        ReturnType::Default => Some(Body::Refuse),
        ReturnType::Type(_, ty) => instead(crate_name, ty),
    };
    let Some(body) = body else {
        return;
    };
    let is_async = method.sig.asyncness.take().is_some();
    if is_async {
        let ty: Type = match &method.sig.output {
            ReturnType::Default => parse_quote!(()),
            ReturnType::Type(_, ty) => (**ty).clone(),
        };
        method.sig.output = parse_quote!(-> ::std::future::Ready<#ty>);
    }
    let value = match body {
        Body::Refuse => refuse(crate_name),
        Body::Value(value) if is_async => quote!(::std::future::ready(#value)),
        Body::Value(value) => value,
    };
    method.block = parse_quote!({ #value });
    // It does not use what it is given, and nothing may call it.
    quiet_method(method);
    for input in &mut method.sig.inputs {
        if let FnArg::Typed(input) = input {
            input.pat = parse_quote!(_);
        }
    }
    method.attrs.retain(|attr| {
        KEPT_ATTRIBUTES
            .iter()
            .any(|kept| attr.path().is_ident(kept))
    });
}

/// Keeps Clippy from saying something about what is left of the resolvers. Once for all
/// of them, since there may be many.
pub fn allow_unused(attrs: &mut Vec<Attribute>) {
    attrs.push(parse_quote!(#[allow(clippy::all, clippy::pedantic)]));
}

/// The body of a function that cannot return an error.
pub fn refuse(crate_name: &syn::Path) -> TokenStream {
    quote!(#crate_name::resolver_utils::schema_only())
}

/// What is left of a resolver.
enum Body {
    /// It does not return, whatever its type is.
    Refuse,
    /// A value, for a type that the compiler has to find from one.
    Value(TokenStream),
}

/// A body for the type a resolver returns.
fn instead(crate_name: &syn::Path, ty: &Type) -> Option<Body> {
    match ty {
        Type::ImplTrait(ty) => is_stream(&ty.bounds)
            .then(|| Body::Value(quote!(#crate_name::resolver_utils::pending()))),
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
                        Body::Value(quote!(::std::result::Result::Ok(#crate_name::resolver_utils::pending())))
                    }),
                _ => Some(Body::Refuse),
            }
        }
        _ => Some(Body::Refuse),
    }
}

fn is_stream<P>(bounds: &Punctuated<TypeParamBound, P>) -> bool {
    bounds.iter().any(|bound| {
        matches!(bound, TypeParamBound::Trait(bound)
            if bound.path.segments.last().is_some_and(|last| last.ident == "Stream"))
    })
}
