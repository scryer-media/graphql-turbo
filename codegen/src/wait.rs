//! Resolvers that are `async fn`s but have nothing to wait for.
//!
//! Most resolvers only return a field. As a future such a one has to be boxed
//! and polled, and a crate has to compile what does that, so its body goes into
//! a plain function that the library calls instead. The method the user wrote
//! stays, for other code that calls it, and calls that function too. It returns a
//! future that is ready, since an `async fn` would be a state machine that the
//! compiler builds only to call a function.

use proc_macro2::{Delimiter, TokenStream, TokenTree};
use quote::{ToTokens, format_ident};
use syn::{
    Attribute, FnArg, Ident, ImplItemFn, Meta, Pat, PatIdent, ReturnType, Visibility,
    ext::IdentExt, parse_quote,
};

use crate::utils::{mentions, quiet};

/// Macros that do not wait unless there is an `await` in what they are given.
const KNOWN: &[&str] = &[
    "assert",
    "assert_eq",
    "assert_ne",
    "concat",
    "dbg",
    "debug_assert",
    "debug_assert_eq",
    "debug_assert_ne",
    "env",
    "eprintln",
    "file",
    "format",
    "format_args",
    "include_bytes",
    "include_str",
    "line",
    "matches",
    "option_env",
    "panic",
    "println",
    "stringify",
    "todo",
    "unimplemented",
    "unreachable",
    "vec",
    "write",
    "writeln",
];

/// Attributes that do not change what a function does.
const KEPT: &[&str] = &["allow", "cfg", "expect", "inline"];
const MOVED: &[&str] = &["deprecated", "doc", "must_use"];

/// Makes a plain function of a method that is async for nothing, and returns the
/// method that goes in its place.
pub fn split(method: &mut ImplItemFn) -> Option<ImplItemFn> {
    method.sig.asyncness?;
    let known = |attr: &Attribute, names: &[&str]| names.iter().any(|it| attr.path().is_ident(it));
    if !method
        .attrs
        .iter()
        .all(|attr| known(attr, KEPT) || known(attr, MOVED) || known(attr, &["graphql"]))
        || opaque(&method.sig.output)
        || may_wait(method.block.to_token_stream())
    {
        return None;
    }

    // The one that is in scope in what the user wrote.
    let this = method.sig.receiver()?.self_token;
    let mut outer = method.clone();
    let mut args: Vec<Ident> = Vec::new();
    for (number, input) in outer.sig.inputs.iter_mut().enumerate() {
        let FnArg::Typed(input) = input else {
            continue;
        };
        let ident = match &*input.pat {
            Pat::Ident(PatIdent {
                ident,
                by_ref: None,
                subpat: None,
                ..
            }) => ident.clone(),
            Pat::Wild(_) => format_ident!("__arg{number}"),
            _ => return None,
        };
        input.attrs.clear();
        let mut ident = ident;
        ident.set_span(quiet(&ident));
        input.pat = parse_quote!(#ident);
        args.push(ident);
    }
    let name = &method.sig.ident;
    let inner = Ident::new(&format!("__gql_now_{}", name.unraw()), quiet(name));
    let returns = match &outer.sig.output {
        ReturnType::Default => parse_quote!(()),
        ReturnType::Type(_, ty) => ty.clone(),
    };
    outer.sig.asyncness = None;
    outer.sig.output = parse_quote!(-> ::std::future::Ready<#returns>);
    outer.block = parse_quote!({ ::std::future::ready(#this.#inner(#(#args),*)) });
    // The arguments are the same, so what the user allows there goes for both. What is
    // expected may be in the body alone.
    outer
        .attrs
        .retain(|attr| known(attr, MOVED) || known(attr, &["allow", "cfg", "expect"]));
    for attr in &mut outer.attrs {
        if known(attr, &["expect"])
            && let Meta::List(list) = &mut attr.meta
        {
            list.path = parse_quote!(allow);
        }
    }
    // Hardly any is called.
    outer.attrs.push(parse_quote!(#[inline]));

    method.sig.ident = inner;
    method.sig.asyncness = None;
    method.vis = Visibility::Inherited;
    method.attrs.retain(|attr| !known(attr, MOVED));
    Some(outer)
}

/// Whether a type is one that only the function knows.
fn opaque(output: &ReturnType) -> bool {
    let name = Ident::new("impl", proc_macro2::Span::call_site());
    mentions(output.to_token_stream(), &name)
}

/// Whether code waits for something, or may do so in a macro.
fn may_wait(code: TokenStream) -> bool {
    let mut last = None;
    let mut called = None;
    code.into_iter().any(|token| {
        let (before, name) = (last.take(), called.take());
        match token {
            TokenTree::Ident(ident) => {
                let waits = ident == "await";
                last = Some(ident);
                waits
            }
            TokenTree::Punct(punct) if punct.as_char() == '!' => {
                // As in `if !(a)`.
                called = before
                    .filter(|name: &Ident| syn::parse2::<Ident>(name.to_token_stream()).is_ok());
                false
            }
            TokenTree::Group(group) => {
                let unknown = group.delimiter() != Delimiter::None
                    && name.is_some_and(|name| !KNOWN.iter().any(|known| name == known));
                unknown || may_wait(group.stream())
            }
            _ => false,
        }
    })
}

#[cfg(test)]
mod tests {
    use quote::quote;

    use super::*;

    #[test]
    fn what_is_allowed_goes_for_both() {
        let mut method: ImplItemFn = parse_quote! {
            /// Docs.
            #[allow(clippy::too_many_arguments)]
            #[expect(unused_variables, reason = "later")]
            async fn odd(&self, a: i32) -> i32 { 1 }
        };
        let outer = split(&mut method).unwrap();
        let attrs = |method: &ImplItemFn| {
            let attrs = &method.attrs;
            quote!(#(#attrs)*).to_string()
        };
        let allowed = quote!(#[allow(clippy::too_many_arguments)]);
        let expected = quote!(#[expect(unused_variables, reason = "later")]);
        assert_eq!(attrs(&method), quote!(#allowed #expected).to_string());
        assert_eq!(
            attrs(&outer),
            quote! {
                /// Docs.
                #allowed
                #[allow(unused_variables, reason = "later")]
                #[inline]
            }
            .to_string()
        );
    }

    #[test]
    fn code_that_waits() {
        assert!(!may_wait(quote!({ Ok(self.name.as_str())? })));
        assert!(!may_wait(quote!({
            if !(a) && b != (c) {
                format!("{a}")
            }
        })));
        assert!(may_wait(quote!({ self.load().await })));
        assert!(may_wait(quote!({
            if a {
                [x.await]
            }
        })));
        assert!(may_wait(quote!({ vec![x.await] })));
        assert!(may_wait(quote!({ tokio::join!(a, b) })));
    }
}
