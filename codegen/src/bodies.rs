// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Reads an `impl` without a look into the bodies of its methods.
//!
//! The macros only want what is around them, and most of an `impl` with resolvers is
//! bodies. Each stays the one group of tokens that the compiler gave to the macro. What is
//! wrong with the code in one is for the compiler to say, which has the better messages.

use proc_macro2::{Delimiter, Group, Spacing, TokenStream, TokenTree};
use syn::{Block, Expr, ImplItem, ItemImpl, Stmt, token::Brace};

pub fn parse_impl(item: TokenStream) -> syn::Result<ItemImpl> {
    let mut trees: Vec<TokenTree> = item.clone().into_iter().collect();
    let Some(TokenTree::Group(methods)) = trees.pop() else {
        return syn::parse2(item);
    };
    let (methods, bodies) = take_bodies(&methods);
    trees.push(methods.into());
    let mut read: ItemImpl = syn::parse2(trees.into_iter().collect())?;

    let functions = || read.items.iter().filter(|it| matches!(it, ImplItem::Fn(_)));
    if functions().count() != bodies.len() {
        // Some of it is not where it is looked for here.
        return syn::parse2(item);
    }
    let methods = read.items.iter_mut().filter_map(|item| match item {
        ImplItem::Fn(method) => Some(method),
        _ => None,
    });
    for (method, body) in methods.zip(bodies) {
        method.block = Block {
            brace_token: Brace {
                span: body.delim_span(),
            },
            stmts: vec![Stmt::Expr(Expr::Verbatim(body.stream()), None)],
        };
    }
    Ok(read)
}

/// Empties the bodies of the functions in a group of items, and returns what they were.
fn take_bodies(items: &Group) -> (Group, Vec<Group>) {
    let mut bodies = Vec::new();
    let mut trees = Vec::new();
    // How many `<` are open in the signature of a function, if this is one. There may be
    // braces between them, for a constant.
    let mut open: Option<usize> = None;
    let mut after_fn = false;
    let mut after_dash = false;
    for tree in items.stream() {
        let (named, arrow) = (after_fn, after_dash);
        (after_fn, after_dash) = (false, false);
        let tree = match tree {
            TokenTree::Ident(ident) => {
                if named {
                    open = Some(0);
                }
                after_fn = ident == "fn";
                ident.into()
            }
            TokenTree::Punct(punct) => {
                after_dash = punct.as_char() == '-' && punct.spacing() == Spacing::Joint;
                open = match punct.as_char() {
                    '<' => open.map(|open| open + 1),
                    '>' if !arrow => open.map(|open| open.saturating_sub(1)),
                    ';' => None,
                    _ => open,
                };
                punct.into()
            }
            TokenTree::Group(group) if open == Some(0) && group.delimiter() == Delimiter::Brace => {
                open = None;
                let mut empty = Group::new(Delimiter::Brace, TokenStream::new());
                empty.set_span(group.span());
                bodies.push(group);
                empty.into()
            }
            other => other,
        };
        trees.push(tree);
    }
    let mut rest = Group::new(items.delimiter(), trees.into_iter().collect());
    rest.set_span(items.span());
    (rest, bodies)
}

#[cfg(test)]
mod tests {
    use quote::{ToTokens, quote};

    use super::*;

    /// What stays of it is what was there, and only the bodies have not been read.
    fn check(item: TokenStream, bodies: usize) {
        let read = parse_impl(item.clone()).unwrap();
        // The space in `> >` says nothing.
        let text = |tokens: TokenStream| tokens.to_string().replace(' ', "");
        assert_eq!(text(read.to_token_stream()), text(item.clone()));
        let unread = |item: &&ImplItem| {
            let ImplItem::Fn(method) = item else {
                return false;
            };
            matches!(
                method.block.stmts[..],
                [Stmt::Expr(Expr::Verbatim(_), None)]
            )
        };
        assert_eq!(read.items.iter().filter(unread).count(), bodies, "{item}");
    }

    #[test]
    fn bodies_are_not_read() {
        check(
            quote! {
                #[some(attribute)]
                impl<'a, const N: usize> Type<'a, { N + 1 }> where Self: Sized {
                    const FUNCTION: fn(i32) -> i32 = { |it| it };
                    type Item = [u8; { 1 }];
                    #[doc = " It is."]
                    pub async fn one(&self) -> Result<Vec<i32>, Error> { not rust => at all }
                    fn two<const M: usize>(a: Array<{ 2 }>) -> Array<{ 3 }, i32>
                    where
                        Self: Sized,
                        fn(i32) -> i32: Copy,
                    {
                        fn inner() {}
                    }
                    fn three<T: Fn(i32) -> Option<Option<i32>>>(self) {}
                    some_macro! { fn four() {} }
                    pub(crate) const unsafe extern "C" fn r#fn() -> <Self as Trait>::Item { { { 1 } } }
                }
            },
            4,
        );
        check(quote!(impl Type {}), 0);
        check(quote!(impl Type { fn one(); fn two() { 2 } }), 1);
    }

    #[test]
    fn what_is_elsewhere_is_read() {
        let method = Group::new(
            Delimiter::None,
            quote!(
                fn one() {
                    1
                }
            ),
        );
        // Whether syn reads this or not, it is what decides.
        let item = quote!(impl Type { #method fn two() { 2 } });
        let (ours, syns) = (
            parse_impl(item.clone()),
            syn::parse2::<ItemImpl>(item.clone()),
        );
        assert_eq!(ours.is_ok(), syns.is_ok());
        for wrong in [
            quote!(),
            quote!(
                struct Type {}
            ),
            quote!(impl Type),
            quote!(impl Type { fn one() {} what }),
        ] {
            assert!(parse_impl(wrong.clone()).is_err(), "{wrong}");
        }
    }
}
