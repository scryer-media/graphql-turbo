// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Resolvers that are `async fn`s but have nothing to wait for.
//!
//! Most resolvers only return a field. As a future such a one has to be boxed
//! and polled, and a crate has to compile what does that, so its body goes into
//! a plain function that the library calls instead. The method the user wrote
//! stays, for other code that calls it, and calls that function too. It returns a
//! future that is ready, since an `async fn` would be a state machine that the
//! compiler builds only to call a function.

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
        || may_wait(&method.block.to_token_stream().to_string())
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
///
/// It looks at the text, which the compiler makes of all tokens at once. To ask for each
/// token takes the macros several times as long. What is in a literal may look like code
/// that waits. The method stays as it is then, which only takes longer to compile.
fn may_wait(code: &str) -> bool {
    // Outside of ASCII only names have a place next to these, whatever they are made of.
    let is_word = |it: char| it.is_ascii_alphanumeric() || it == '_' || !it.is_ascii();
    let waits = code.match_indices("await").any(|(at, word)| {
        let (before, after) = (&code[..at], &code[at + word.len()..]);
        !before.ends_with(is_word) && !after.starts_with(is_word)
    });
    waits
        || code.match_indices('!').any(|(at, _)| {
            let opens = code[at + 1..].trim_start().starts_with(['(', '[', '{']);
            let before = code[..at].trim_end();
            let name = before.trim_end_matches(is_word);
            let name = &before[name.len()..];
            // As in `if !(a)`.
            opens
                && !name.is_empty()
                && !KNOWN.contains(&name)
                && (before.ends_with(&format!("r#{name}")) || syn::parse_str::<Ident>(name).is_ok())
        })
}

#[cfg(test)]
mod tests {
    use proc_macro2::TokenStream;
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
        let check = |code: TokenStream, waits: bool| {
            assert_eq!(may_wait(&code.to_string()), waits, "{code}");
        };
        check(quote!({ Ok(self.name.as_str())? }), false);
        check(
            quote!({
                if !(a) && b != (c) {
                    return !(d);
                }
                format!("{a}")
            }),
            false,
        );
        check(quote!({ self.awaited(await_it, "né", 'é') }), false);
        check(quote!({ self.load().await }), true);
        check(
            quote!({
                if a {
                    [x.await]
                }
            }),
            true,
        );
        check(quote!({ vec![x.await] }), true);
        check(quote!({ vec![one!(x)] }), true);
        check(quote!({ tokio::join!(a, b) }), true);
        check(
            quote!({
                r#try! {a}
            }),
            true,
        );
        // Names that end in what is neither a letter nor a digit, or are made of such.
        check(quote!({ क्!(a) }), true);
        check(quote!({ self.awaitक् }), false);
        check(quote!({ self.né.await }), true);
        check(quote!({ self.né != (b) }), false);
        // Not worth to be told apart.
        check(quote!({ "to await it" }), true);
    }
}
