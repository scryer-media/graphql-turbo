// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Large pieces of the generated code.
//!
//! `quote!` is a call per token, all of which are compiled wherever the macros are.
//! [`code!`] is the text of these tokens and one call, whatever its length. Both
//! make the same tokens.

use std::str::FromStr;

use proc_macro2::{Delimiter, Group, Ident, Literal, Punct, Spacing, Span, TokenStream};
use quote::{ToTokens, TokenStreamExt};
use syn::Error;

/// Several things that `#(#name),*` puts one after the other.
pub trait Many {
    fn count(&self) -> usize;
    fn put(&self, index: usize, out: &mut TokenStream);
}

impl<T: ToTokens> Many for [T] {
    fn count(&self) -> usize {
        self.len()
    }

    fn put(&self, index: usize, out: &mut TokenStream) {
        if let Some(item) = self.get(index) {
            item.to_tokens(out);
        }
    }
}

impl<T: ToTokens> Many for Vec<T> {
    fn count(&self) -> usize {
        self.len()
    }

    fn put(&self, index: usize, out: &mut TokenStream) {
        self.as_slice().put(index, out);
    }
}

impl<T: Many + ?Sized> Many for &T {
    fn count(&self) -> usize {
        T::count(self)
    }

    fn put(&self, index: usize, out: &mut TokenStream) {
        T::put(self, index, out);
    }
}

/// What the names after a `#` stand for.
pub struct Names<'a> {
    pub one: &'a [(&'static str, &'a dyn ToTokens)],
    pub many: &'a [(&'static str, &'a dyn Many)],
}

/// As `quote!`, after the names that are in it: `code!([one, two; many] ..)`. Those
/// after the `;` are repeated. A `#(..)*` cannot have another in it.
macro_rules! code {
    ([$($one:ident),* $(; $($many:ident),+)?] $($code:tt)*) => {
        $crate::code::fill(
            ::std::stringify!($($code)*),
            &$crate::code::Names {
                one: &[$((::std::stringify!($one), &$one)),*],
                many: &[$($((::std::stringify!($many), &$many)),+)?],
            },
        )
    };
}

pub(crate) use code;

/// The tokens of `code` with what the names in it stand for. It is what `stringify!`
/// makes of Rust code, so nothing has to be looked for in it that is not there.
pub fn fill(code: &str, names: &Names<'_>) -> TokenStream {
    let mut out = TokenStream::new();
    let mut code = Code { text: code, at: 0 };
    names.fill(&mut code, None, &mut out);
    out
}

/// Code that is read up to `at`.
struct Code<'a> {
    text: &'a str,
    at: usize,
}

impl<'a> Code<'a> {
    /// The byte that is `ahead` of where it is read. There is no zero in it.
    fn peek(&self, ahead: usize) -> u8 {
        let byte = self.text.as_bytes().get(self.at + ahead);
        byte.copied().unwrap_or_default()
    }

    fn skip_space(&mut self) {
        while self.peek(0).is_ascii_whitespace() {
            self.at += 1;
        }
    }

    /// Reads as long as `goes_on`.
    fn take(&mut self, goes_on: impl Fn(u8) -> bool) -> &'a str {
        let start = self.at;
        while goes_on(self.peek(0)) {
            self.at += 1;
        }
        self.text.get(start..self.at).unwrap_or_default()
    }

    fn word(&mut self) -> &'a str {
        self.take(is_word)
    }

    fn number(&mut self) -> &'a str {
        let start = self.at;
        self.word();
        if self.peek(0) == b'.' && self.peek(1).is_ascii_digit() {
            self.at += 1;
            self.word();
        }
        self.text.get(start..self.at).unwrap_or_default()
    }

    /// Reads a literal between two of `quote`, and says what it is.
    fn quoted(&mut self, quote: u8) -> &'a str {
        let start = self.at;
        let is_raw = self.peek(0) == b'r';
        self.at += 1 + usize::from(is_raw);
        while self.peek(0) != quote && self.at < self.text.len() {
            self.at += 1 + usize::from(self.peek(0) == b'\\' && !is_raw);
        }
        self.at += 1;
        self.text.get(start..self.at).unwrap_or_default()
    }

    /// Goes to the end of the brackets that were opened, and gives what is in them.
    fn rest_of_group(&mut self) -> &'a str {
        let start = self.at;
        let mut open = 1;
        while self.at < self.text.len() {
            match self.peek(0) {
                b'"' => {
                    self.quoted(b'"');
                    continue;
                }
                b'(' | b'[' | b'{' => open += 1,
                b')' | b']' | b'}' => open -= 1,
                _ => {}
            }
            self.at += 1;
            if open == 0 {
                break;
            }
        }
        self.text.get(start..self.at - 1).unwrap_or_default()
    }
}

fn is_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

impl Names<'_> {
    /// Up to the end or to the bracket that closes.
    fn fill(&self, code: &mut Code<'_>, index: Option<usize>, out: &mut TokenStream) {
        let here = Span::call_site();
        loop {
            code.skip_space();
            let (byte, next) = (code.peek(0), code.peek(1));
            match byte {
                0 => return,
                b')' | b']' | b'}' => {
                    code.at += 1;
                    return;
                }
                b'(' | b'[' | b'{' => {
                    code.at += 1;
                    let mut inner = TokenStream::new();
                    self.fill(code, index, &mut inner);
                    let delimiter = match byte {
                        b'(' => Delimiter::Parenthesis,
                        b'[' => Delimiter::Bracket,
                        _ => Delimiter::Brace,
                    };
                    out.append(Group::new(delimiter, inner));
                }
                b'"' => literal(code.quoted(b'"'), out),
                b'r' if next == b'"' => literal(code.quoted(b'"'), out),
                b'r' if next == b'#' => {
                    code.at += 2;
                    out.append(Ident::new_raw(code.word(), here));
                }
                b'0'..=b'9' => literal(code.number(), out),
                b'\'' if code.peek(2) == b'\'' || next == b'\\' => literal(code.quoted(byte), out),
                _ if is_word(byte) => out.append(Ident::new(code.word(), here)),
                b'#' => {
                    code.at += 1;
                    code.skip_space();
                    match code.peek(0) {
                        b'(' => self.repeat(code, out),
                        byte if is_word(byte) => self.put(code.word(), index, out),
                        _ => out.append(Punct::new('#', Spacing::Alone)),
                    }
                }
                _ => {
                    code.at += 1;
                    let goes_on = match next {
                        b'=' => b"=!<>+-*/%^&|.".contains(&byte),
                        b'>' => b"->=".contains(&byte),
                        _ => next == byte && b":&|.<".contains(&byte),
                    };
                    let spacing = match goes_on || byte == b'\'' {
                        true => Spacing::Joint,
                        false => Spacing::Alone,
                    };
                    out.append(Punct::new(byte.into(), spacing));
                }
            }
        }
    }

    /// `(..),*`, with anything or nothing for the comma.
    fn repeat(&self, code: &mut Code<'_>, out: &mut TokenStream) {
        code.at += 1;
        let text = code.rest_of_group();
        let separator = code.take(|byte| byte != b'*');
        code.at += 1;
        for index in 0..self.count(text) {
            if index > 0 {
                self.fill(
                    &mut Code {
                        text: separator,
                        at: 0,
                    },
                    None,
                    out,
                );
            }
            self.fill(&mut Code { text, at: 0 }, Some(index), out);
        }
    }

    fn put(&self, name: &str, index: Option<usize>, out: &mut TokenStream) {
        if let Some((_, one)) = self.one.iter().find(|(it, _)| *it == name) {
            one.to_tokens(out);
        } else if let (Some(many), Some(index)) = (self.many(name), index) {
            many.put(index, out);
        } else {
            let message = format!("nothing is called `{name}` here");
            out.extend(Error::new(Span::call_site(), message).into_compile_error());
        }
    }

    fn many(&self, name: &str) -> Option<&dyn Many> {
        let many = self.many.iter().find(|(it, _)| *it == name);
        many.map(|(_, many)| *many)
    }

    /// How often this is repeated.
    fn count(&self, text: &str) -> usize {
        let names = text.split('#').skip(1);
        let mut counts = names.filter_map(|text| {
            let name = Code {
                text: text.trim_start(),
                at: 0,
            }
            .word();
            self.many(name).map(Many::count)
        });
        counts.next().unwrap_or_default()
    }
}

fn literal(text: &str, out: &mut TokenStream) {
    match Literal::from_str(text) {
        Ok(literal) => out.append(literal),
        Err(err) => out.extend(Error::from(err).into_compile_error()),
    }
}

#[cfg(test)]
mod tests {
    use quote::{format_ident, quote};

    use super::*;

    #[test]
    fn the_same_tokens_as_quote() {
        let (name, ty) = (format_ident!("name"), quote!(&'a [T]));
        let of = quote!(Of);
        let items = vec![quote!(a), quote!(b + 1), quote!()];
        let none: Vec<TokenStream> = Vec::new();
        let made = code!([name, ty, of; items, none]
            #[doc = "#name"]
            /// Of it and \ it.
            fn #name<'a, 'b: 'a>(it: &#ty, r#in: &&'a mut str) -> Into<#of> {
                #(#items),*; [#(#none),*] #(x(#items, #name))*
                let _ = ('a', '\'', "\"#name", 1u8..=2, 0..3, 1.5, #name(..), a.0.b);
                a <<= 1; |b| c::<Vec<u8>>::d(b) || !*c && -1 != 2;
            }
        );
        let quoted = quote!(
            #[doc = "#name"]
            /// Of it and \ it.
            fn #name<'a, 'b: 'a>(it: &#ty, r#in: &&'a mut str) -> Into<#of> {
                #(#items),*; [#(#none),*] #(x(#items, #name))*
                let _ = ('a', '\'', "\"#name", 1u8..=2, 0..3, 1.5, #name(..), a.0.b);
                a <<= 1; |b| c::<Vec<u8>>::d(b) || !*c && -1 != 2;
            }
        );
        assert_eq!(made.to_string(), quoted.to_string());
    }

    #[test]
    fn an_unknown_name_is_an_error() {
        let made = code!([] fn #name() {}).to_string();
        assert!(made.contains("nothing is called `name` here"), "{made}");
    }

    /// A name that is not in the list is only missed where that code is made.
    #[test]
    fn every_name_is_in_its_list() {
        let mut found = 0;
        for file in std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/src")).unwrap() {
            let path = file.unwrap().path();
            let text = std::fs::read_to_string(&path).unwrap();
            // This file has some that are wrong on purpose.
            if path.ends_with("code.rs") {
                continue;
            }
            for (at, start) in text.match_indices("code!") {
                let after = text[at + start.len()..].trim_start();
                let Some(after) = after.strip_prefix(['(', '{']) else {
                    continue;
                };
                let (list, _) = after.trim_start()[1..].split_once(']').unwrap();
                let mut code = Code { text: after, at: 0 };
                let mut used: Vec<_> = code.rest_of_group().split('#').skip(1).collect();
                for name in &mut used {
                    *name = Code { text: name, at: 0 }.word();
                }
                used.retain(|name| !name.is_empty());
                let mut listed: Vec<_> = list.split([',', ';']).map(str::trim).collect();
                listed.retain(|name| !name.is_empty());
                for names in [&mut used, &mut listed] {
                    names.sort_unstable();
                    names.dedup();
                }
                let line = text[..at].lines().count();
                assert_eq!(used, listed, "{}:{line}", path.display());
                found += 1;
            }
        }
        assert!(found > 50);
    }
}
