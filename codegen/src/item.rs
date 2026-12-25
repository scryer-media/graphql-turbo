// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What a derive macro is put on, read from its tokens.
//!
//! The compiler has parsed the item before a macro sees it, so what is needed is
//! only where its parts begin and end. The type of a field in particular stays the
//! tokens that it is, which is what most of the generated code puts somewhere else.

use std::{cell::OnceCell, iter::Peekable};

use proc_macro2::{
    Delimiter, Group, Ident, Literal, Spacing, Span, TokenStream, TokenTree, token_stream,
};
use quote::{ToTokens, TokenStreamExt};
use syn::{Attribute, Error, Expr, ExprLit, Generics, Lit, Meta, Path, Result, Type, TypePath};

use crate::attrs::Style;

/// A `struct` or an `enum`.
pub struct Item {
    pub attrs: Attrs,
    pub ident: Ident,
    pub generics: Generics,
    pub body: Body,
}

pub enum Body {
    Struct(Parts),
    Enum(Vec<Variant>),
    Union,
}

/// The fields of a `struct` or of a variant.
pub struct Parts {
    pub style: Style,
    pub fields: Vec<Field>,
}

pub struct Field {
    pub attrs: Attrs,
    pub vis: TokenStream,
    pub ident: Option<Ident>,
    pub ty: Ty,
}

pub struct Variant {
    pub attrs: Attrs,
    pub ident: Ident,
    pub fields: Parts,
    /// Whether it says what number it is.
    pub numbered: bool,
}

/// The attributes that a macro reads.
#[derive(Default)]
pub struct Attrs {
    pub docs: Docs,
    pub graphql: Vec<Arguments>,
}

/// What `#[graphql]` is given.
pub enum Arguments {
    /// `#[graphql(..)]`
    List(TokenStream),
    /// `#[graphql = ..]`, which is not supported. The tokens of all of it.
    NameValue(TokenStream),
}

/// The documentation of an item.
#[derive(Default)]
pub struct Docs(pub Vec<Doc>);

pub enum Doc {
    Text(String),
    /// A macro that makes it, such as `include_str!`.
    Code(TokenStream),
}

impl Docs {
    /// Those of an item that `syn` has read.
    pub fn of(attrs: &[Attribute]) -> Self {
        let docs = attrs.iter().filter_map(|attr| match &attr.meta {
            Meta::NameValue(pair) if pair.path.is_ident("doc") => match &pair.value {
                Expr::Lit(ExprLit {
                    lit: Lit::Str(text),
                    ..
                }) => Some(Doc::Text(text.value())),
                Expr::Macro(code) => Some(Doc::Code(code.to_token_stream())),
                _ => None,
            },
            _ => None,
        });
        Self(docs.collect())
    }
}

/// A type as it is written.
pub struct Ty {
    tokens: Vec<TokenTree>,
    parsed: OnceCell<Type>,
}

impl Ty {
    fn new(tokens: Vec<TokenTree>) -> Self {
        Self {
            tokens,
            parsed: OnceCell::new(),
        }
    }

    /// Where the last part of it is that has a name: it says most about the type.
    pub fn span(&self) -> Span {
        let named = |token: &&TokenTree| matches!(token, TokenTree::Ident(_));
        let token = self.tokens.iter().rfind(named).or(self.tokens.last());
        token.map_or_else(Span::call_site, TokenTree::span)
    }

    pub fn is_reference(&self) -> bool {
        matches!(self.tokens.first(), Some(TokenTree::Punct(punct)) if punct.as_char() == '&')
    }

    /// For what depends on how it is made up.
    pub fn parsed(&self) -> &Type {
        self.parsed.get_or_init(|| {
            if let [TokenTree::Ident(name)] = &*self.tokens
                && name != "_"
            {
                return Type::Path(TypePath {
                    attrs: Vec::new(),
                    qself: None,
                    path: Path::from(name.clone()),
                });
            }
            let tokens = self.to_token_stream();
            syn::parse2(tokens).unwrap_or_else(|_| Type::Verbatim(self.to_token_stream()))
        })
    }
}

impl ToTokens for Ty {
    fn to_tokens(&self, tokens: &mut TokenStream) {
        tokens.append_all(&self.tokens);
    }
}

impl Item {
    pub fn parse(tokens: TokenStream) -> Result<Self> {
        let mut tokens = Tokens::new(tokens);
        let attrs = tokens.attrs();
        tokens.vis();
        let keyword = tokens.ident()?;
        let ident = tokens.ident()?;
        let mut generics = tokens.generics()?;
        let before = tokens.group(Delimiter::Parenthesis);
        generics.where_clause = tokens.where_clause()?;
        let body = match keyword.to_string().as_str() {
            "struct" => Body::Struct(match before {
                Some(fields) => Parts::tuple(fields)?,
                None => tokens.parts()?,
            }),
            "enum" => match tokens.group(Delimiter::Brace) {
                Some(variants) => Body::Enum(Tokens::new(variants.stream()).variants()?),
                None => return Err(tokens.expected("curly braces")),
            },
            "union" => Body::Union,
            _ => {
                return Err(Error::new(
                    keyword.span(),
                    "expected one of: `struct`, `enum`, `union`",
                ));
            }
        };
        Ok(Self {
            attrs,
            ident,
            generics,
            body,
        })
    }
}

impl Parts {
    fn tuple(fields: Group) -> Result<Self> {
        Ok(Self {
            style: Style::Tuple,
            fields: Tokens::new(fields.stream()).fields(false)?,
        })
    }
}

struct Tokens(Peekable<token_stream::IntoIter>);

impl Tokens {
    fn new(tokens: TokenStream) -> Self {
        Self(tokens.into_iter().peekable())
    }

    /// Removes the invisible brackets that a `macro_rules!` macro has put around the
    /// first of them.
    fn open(&mut self) {
        while let Some(group) = self.group(Delimiter::None) {
            let mut all = group.stream();
            all.extend(self.0.by_ref());
            *self = Self::new(all);
        }
    }

    fn expected(&mut self, what: &str) -> Error {
        let span = self.0.peek().map_or_else(Span::call_site, TokenTree::span);
        Error::new(span, format!("expected {what}"))
    }

    fn ident(&mut self) -> Result<Ident> {
        match self.0.next_if(|token| matches!(token, TokenTree::Ident(_))) {
            Some(TokenTree::Ident(ident)) => Ok(ident),
            _ => Err(self.expected("identifier")),
        }
    }

    fn punct(&mut self, char: char) -> bool {
        self.0.next_if(|token| is_punct(token, char)).is_some()
    }

    fn group(&mut self, delimiter: Delimiter) -> Option<Group> {
        let is_one = |token: &TokenTree| matches!(token, TokenTree::Group(group) if group.delimiter() == delimiter);
        match self.0.next_if(is_one)? {
            TokenTree::Group(group) => Some(group),
            _ => None,
        }
    }

    fn attrs(&mut self) -> Attrs {
        let mut attrs = Attrs::default();
        while self.punct('#') {
            if let Some(attr) = self.group(Delimiter::Bracket) {
                attrs.add(attr.stream());
            }
        }
        attrs
    }

    fn vis(&mut self) -> TokenStream {
        // What a `macro_rules!` macro has for a `$vis:vis`.
        if let Some(TokenTree::Group(group)) = self.0.peek()
            && group.delimiter() == Delimiter::None
            && (group.stream().into_iter().next())
                .is_none_or(|first| matches!(first, TokenTree::Ident(first) if first == "pub"))
        {
            return self.0.next().into_iter().collect();
        }
        let is_pub = |token: &TokenTree| matches!(token, TokenTree::Ident(ident) if ident == "pub");
        let Some(token) = self.0.next_if(is_pub) else {
            return TokenStream::new();
        };
        let place = self.0.next_if(|token| {
            let TokenTree::Group(group) = token else {
                return false;
            };
            // The type of a field in parentheses looks nearly like it.
            let mut inner = group.stream().into_iter();
            group.delimiter() == Delimiter::Parenthesis
                && match (inner.next(), inner.next()) {
                    (Some(TokenTree::Ident(first)), None) => {
                        first == "crate" || first == "self" || first == "super"
                    }
                    (Some(TokenTree::Ident(first)), Some(_)) => first == "in",
                    _ => false,
                }
        });
        [token].into_iter().chain(place).collect()
    }

    fn generics(&mut self) -> Result<Generics> {
        if !self.0.peek().is_some_and(|token| is_punct(token, '<')) {
            return Ok(Generics::default());
        }
        let mut angles = Angles::default();
        let mut all = TokenStream::new();
        for token in self.0.by_ref() {
            angles.see(&token);
            all.append(token);
            if angles.depth == 0 {
                break;
            }
        }
        syn::parse2(all)
    }

    fn where_clause(&mut self) -> Result<Option<syn::WhereClause>> {
        if !matches!(self.0.peek(), Some(TokenTree::Ident(ident)) if ident == "where") {
            return Ok(None);
        }
        let mut angles = Angles::default();
        let mut all = TokenStream::new();
        while let Some(token) = self.0.next_if(|token| {
            angles.depth > 0
                || !(is_punct(token, ';')
                    || matches!(token, TokenTree::Group(group) if group.delimiter() == Delimiter::Brace))
        }) {
            angles.see(&token);
            all.append(token);
        }
        syn::parse2(all).map(Some)
    }

    /// The fields in braces or in parentheses, if there are some.
    fn parts(&mut self) -> Result<Parts> {
        if let Some(fields) = self.group(Delimiter::Parenthesis) {
            return Parts::tuple(fields);
        }
        Ok(match self.group(Delimiter::Brace) {
            Some(fields) => Parts {
                style: Style::Struct,
                fields: Tokens::new(fields.stream()).fields(true)?,
            },
            None => Parts {
                style: Style::Unit,
                fields: Vec::new(),
            },
        })
    }

    fn fields(mut self, named: bool) -> Result<Vec<Field>> {
        let mut fields = Vec::new();
        while self.0.peek().is_some() {
            let attrs = self.attrs();
            let vis = self.vis();
            let ident = if named {
                let ident = self.ident()?;
                if !self.punct(':') {
                    return Err(self.expected("`:`"));
                }
                Some(ident)
            } else {
                None
            };
            let ty = self.ty();
            if ty.is_empty() {
                return Err(self.expected("a type"));
            }
            self.value();
            self.punct(',');
            fields.push(Field {
                attrs,
                vis,
                ident,
                ty: Ty::new(ty),
            });
        }
        Ok(fields)
    }

    fn variants(mut self) -> Result<Vec<Variant>> {
        let mut variants = Vec::new();
        while self.0.peek().is_some() {
            let attrs = self.attrs();
            self.vis();
            let ident = self.ident()?;
            let fields = self.parts()?;
            let numbered = self.value();
            if self.0.peek().is_some() && !self.punct(',') {
                return Err(self.expected("`,`"));
            }
            variants.push(Variant {
                attrs,
                ident,
                fields,
                numbered,
            });
        }
        Ok(variants)
    }

    /// All to the comma after a type.
    fn ty(&mut self) -> Vec<TokenTree> {
        let mut angles = Angles::default();
        let mut ty = Vec::new();
        while let Some(token) = self
            .0
            .next_if(|token| angles.depth > 0 || !(is_punct(token, ',') || is_punct(token, '=')))
        {
            angles.see(&token);
            ty.push(token);
        }
        ty
    }

    /// Skips a `= ..`, and says whether there is one.
    fn value(&mut self) -> bool {
        if !self.punct('=') {
            return false;
        }
        // In an expression most of these are no brackets: one that opens is after
        // `::`, or where a value would begin.
        let mut angles = Angles::default();
        let mut opens = true;
        while let Some(token) = self
            .0
            .next_if(|token| angles.depth > 0 || !is_punct(token, ','))
        {
            let is_less = is_punct(&token, '<');
            if angles.depth > 0 || (is_less && opens) {
                angles.see(&token);
            }
            opens = !is_less && matches!(&token, TokenTree::Punct(_));
        }
        true
    }
}

/// How many angle brackets are open.
#[derive(Default)]
struct Angles {
    depth: usize,
    /// Whether the last token is the first half of a `->`.
    arrow: bool,
}

impl Angles {
    fn see(&mut self, token: &TokenTree) {
        let arrow = std::mem::take(&mut self.arrow);
        if let TokenTree::Punct(punct) = token {
            match punct.as_char() {
                '<' => self.depth += 1,
                '>' if !arrow => self.depth = self.depth.saturating_sub(1),
                '-' => self.arrow = punct.spacing() == Spacing::Joint,
                _ => {}
            }
        }
    }
}

fn is_punct(token: &TokenTree, char: char) -> bool {
    matches!(token, TokenTree::Punct(punct) if punct.as_char() == char)
}

impl Attrs {
    fn add(&mut self, attr: TokenStream) {
        let mut tokens = Tokens::new(attr);
        tokens.open();
        let Ok(name) = tokens.ident() else {
            return;
        };
        if name == "doc" {
            if tokens.punct('=') {
                tokens.open();
                self.docs.0.extend(Doc::read(tokens));
            }
        } else if name == "graphql" {
            match tokens.0.next() {
                Some(TokenTree::Group(list)) => {
                    self.graphql.push(Arguments::List(list.stream()));
                }
                Some(token) if is_punct(&token, '=') => {
                    let rest = [name.into(), token].into_iter().chain(tokens.0);
                    self.graphql.push(Arguments::NameValue(rest.collect()));
                }
                _ => {}
            }
        }
    }
}

impl Doc {
    fn read(mut value: Tokens) -> Option<Self> {
        let first = value.0.next()?;
        if let (TokenTree::Literal(text), None) = (&first, value.0.peek()) {
            return text_of(text).map(Self::Text);
        }
        let all: Vec<_> = [first].into_iter().chain(value.0).collect();
        let is_macro = all.iter().any(|token| is_punct(token, '!'));
        is_macro.then(|| Self::Code(all.into_iter().collect()))
    }
}

/// What is in a string.
fn text_of(literal: &Literal) -> Option<String> {
    let written = literal.to_string();
    // Nearly none has anything in it that is not there as it is.
    if !written.contains(['\\', '\r']) {
        let raw = written.strip_prefix('r').map(|raw| raw.trim_matches('#'));
        let text = raw.unwrap_or(&written);
        if let Some(text) = text
            .strip_prefix('"')
            .and_then(|text| text.strip_suffix('"'))
        {
            return Some(text.to_owned());
        }
    }
    match Lit::new(literal.clone()) {
        Lit::Str(text) => Some(text.value()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::str::FromStr;

    use quote::quote;

    use super::*;

    fn read(item: &str) -> Item {
        Item::parse(TokenStream::from_str(item).unwrap()).unwrap()
    }

    fn fields(parts: &Parts) -> Vec<(String, String, String)> {
        let text = |tokens: &dyn ToTokens| tokens.to_token_stream().to_string();
        let one = |field: &Field| {
            let ident = field.ident.as_ref().map(ToString::to_string);
            (text(&field.vis), ident.unwrap_or_default(), text(&field.ty))
        };
        parts.fields.iter().map(one).collect()
    }

    fn structure(item: &Item) -> &Parts {
        match &item.body {
            Body::Struct(parts) => parts,
            _ => panic!("no struct"),
        }
    }

    fn variants(item: &Item) -> &[Variant] {
        match &item.body {
            Body::Enum(variants) => variants,
            _ => panic!("no enum"),
        }
    }

    /// What is expected, printed as the tokens are.
    fn field(vis: &str, ident: &str, ty: &str) -> (String, String, String) {
        let printed = |text| TokenStream::from_str(text).unwrap().to_string();
        (printed(vis), ident.to_owned(), printed(ty))
    }

    /// A group without brackets, as `macro_rules!` makes them.
    fn hidden(tokens: TokenStream) -> TokenTree {
        Group::new(Delimiter::None, tokens).into()
    }

    #[test]
    fn a_struct_with_names() {
        let item = read(
            "#[derive(Clone)] pub(in a::b) struct Name<'a, T: Into<Vec<u8>> = X, const N: usize>
             where T: Fn(&'a [u8; N]) -> Vec<T>, Vec<T>: Clone {
                 pub(crate) map: HashMap<String, Vec<(i32, T)>>,
                 r#type: fn(i32, &'a str) -> Result<T, ()>,
                 pub shift: <T as Trait>::Of<{ N >> 1 }>,
                 last: [u8; N],
             }",
        );
        assert_eq!(item.ident, "Name");
        assert_eq!(item.generics.params.len(), 3);
        assert_eq!(item.generics.where_clause.unwrap().predicates.len(), 2);
        let Body::Struct(parts) = &item.body else {
            panic!("no struct");
        };
        assert!(matches!(parts.style, Style::Struct));
        assert_eq!(
            fields(parts),
            [
                field("pub(crate)", "map", "HashMap<String, Vec<(i32, T)>>"),
                field("", "r#type", "fn(i32, &'a str) -> Result<T, ()>"),
                field("pub", "shift", "<T as Trait>::Of<{ N >> 1 }>"),
                field("", "last", "[u8; N]"),
            ]
        );
    }

    #[test]
    fn a_struct_without_names() {
        let item = read(
            "struct Pair<T>(pub (crate::A, T), pub(super) Vec<T>, (i32,), pub (T)) where T: A;",
        );
        assert_eq!(
            item.generics
                .where_clause
                .as_ref()
                .unwrap()
                .predicates
                .len(),
            1
        );
        assert!(matches!(structure(&item).style, Style::Tuple));
        assert_eq!(
            fields(structure(&item)),
            [
                field("pub", "", "(crate::A, T)"),
                field("pub(super)", "", "Vec<T>"),
                field("", "", "(i32,)"),
                field("pub", "", "(T)"),
            ]
        );
        for item in ["struct Unit;", "pub struct Unit where u8: Copy;"] {
            assert!(matches!(structure(&read(item)).style, Style::Unit));
        }
        assert!(matches!(read("union A { a: u8 }").body, Body::Union));
    }

    #[test]
    fn an_enum() {
        let item = read(
            "enum E {
                 /// One.
                 A = 1 << 3, B(Vec<u8>, i32), C { it: Option<u8> } = size::<Map<u8, u8>>(1, 2) as _,
                 D = if 1 < 2 { 3 } else { 4 }, E = <u8 as Of<A, B>>::IT, F = (-1), #[graphql(skip)] G
             }",
        );
        let variants = variants(&item);
        let names: Vec<_> = variants.iter().map(|it| it.ident.to_string()).collect();
        assert_eq!(names, ["A", "B", "C", "D", "E", "F", "G"]);
        let numbered: Vec<_> = variants.iter().map(|it| it.numbered).collect();
        assert_eq!(numbered, [true, false, true, true, true, true, false]);
        assert_eq!(fields(&variants[1].fields).len(), 2);
        assert_eq!(fields(&variants[2].fields), [field("", "it", "Option<u8>")]);
        assert_eq!(variants[0].attrs.docs.0.len(), 1);
        assert_eq!(variants[6].attrs.graphql.len(), 1);
    }

    /// What a `macro_rules!` macro puts in is in brackets that nobody sees.
    #[test]
    fn parts_from_another_macro() {
        let (vis, none) = (hidden(quote!(pub(crate))), hidden(quote!()));
        let (ty, text) = (hidden(quote!(Vec<u8, A>)), hidden(quote!("Text.")));
        let (meta, doc) = (hidden(quote!(graphql(skip))), hidden(quote!(doc = "More.")));
        let item = Item::parse(quote! {
            #[doc = #text] #[#doc] #vis struct A {
                #[#meta] #vis a: #ty,
                #none b: Option<#ty>,
            }
        })
        .unwrap();
        let parts = structure(&item);
        let names: Vec<_> = fields(parts).into_iter().map(|(.., ty)| ty).collect();
        assert_eq!(names, ["Vec < u8 , A >", "Option < Vec < u8 , A > >"]);
        assert_eq!(parts.fields[0].attrs.graphql.len(), 1);
        assert_eq!(texts(&item.attrs), ["Text.", "More."]);
    }

    fn texts(attrs: &Attrs) -> Vec<String> {
        let one = |doc: &Doc| match doc {
            Doc::Text(text) => text.clone(),
            Doc::Code(code) => format!("code {code}"),
        };
        attrs.docs.0.iter().map(one).collect()
    }

    #[test]
    fn documentation() {
        let item = read(
            r####"/// It's "quoted" and \ not.
            #[doc = "a\nb\u{41}\
                     c"] #[doc = r##"raw "# \n"##] #[doc = r"plain"] #[doc = ""]
            #[doc = include_str!("a.md")] #[doc = concat!("a", "b")]
            #[doc(hidden)] #[doc(alias = "x")] #[doc = 1] #[other = "no"]
            struct A;"####,
        );
        assert_eq!(
            texts(&item.attrs),
            [
                " It's \"quoted\" and \\ not.",
                "a\nbAc",
                "raw \"# \\n",
                "plain",
                "",
                "code include_str ! (\"a.md\")",
                "code concat ! (\"a\" , \"b\")",
            ]
        );
    }

    #[test]
    fn arguments() {
        let item = read("#[graphql(a = 1)] #[graphql = 2] #[graphql] #[graphqls(b)] struct A;");
        let all: Vec<_> = (item.attrs.graphql.iter())
            .map(|it| match it {
                Arguments::List(tokens) => ("list", tokens.to_string()),
                Arguments::NameValue(tokens) => ("value", tokens.to_string()),
            })
            .collect();
        assert_eq!(
            all,
            [
                ("list", "a = 1".to_owned()),
                ("value", "graphql = 2".to_owned())
            ]
        );
    }

    #[test]
    fn what_is_wrong() {
        for (item, expected) in [
            ("struct A { a }", "expected `:`"),
            ("struct A { a: , b: u8 }", "expected a type"),
            ("struct A { : u8 }", "expected identifier"),
            ("enum A { B C }", "expected `,`"),
            ("enum A;", "expected curly braces"),
            ("fn a() {}", "expected one of: `struct`, `enum`, `union`"),
            ("struct", "expected identifier"),
            ("", "expected identifier"),
        ] {
            let Err(err) = Item::parse(TokenStream::from_str(item).unwrap()) else {
                panic!("{item} is read");
            };
            assert_eq!(err.to_string(), expected, "{item}");
        }
    }
}
