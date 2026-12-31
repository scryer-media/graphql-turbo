// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Reads the arguments of `#[graphql(...)]` and of the attribute macros.
//!
//! `args` declares what each macro accepts with [`attributes!`]. The work that
//! does not depend on the type that is read is done once, by [`Reader`].

use std::fmt;

use proc_macro2::{Delimiter, Group, Span, TokenStream, TokenTree};
use syn::{
    Expr, ExprLit, Ident, Lit, LitBool, LitStr, MacroDelimiter, Meta, MetaList, MetaNameValue,
    Path, PathSegment, Token, Type,
    ext::IdentExt,
    parse::{ParseStream, Parser, discouraged::Speculative},
    punctuated::Punctuated,
    spanned::Spanned,
    token::{Brace, Bracket, Paren},
};

use crate::{
    federation,
    item::{self, Arguments, Ty},
};

pub type Result<T> = std::result::Result<T, Error>;

/// What is wrong with an argument.
#[derive(Debug)]
enum Problem {
    Syntax(syn::Error),
    /// The arguments are given with `=`, not in parentheses.
    NameValue,
    Union,
    Duplicate(&'static str),
    Missing(&'static str),
    UnknownField(Unknown),
    UnknownValue(Unknown),
    /// A word, a list or a literal where it cannot be.
    Format(&'static str),
    Type(&'static str),
    TooFew(usize),
    TooMany(usize),
    /// A list has something in it that it cannot hold.
    List(&'static str),
    InvalidPath(String),
    InvalidGenericParam(String),
}

#[derive(Debug)]
struct Unknown {
    name: String,
    known: Vec<&'static str>,
}

impl fmt::Display for Unknown {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "`{}`", self.name)?;
        let mut known = self.known.clone();
        known.sort_unstable();
        let closest = known
            .iter()
            .map(|known| match same_letters(&self.name, known) {
                true => (1, known),
                false => (distance(&self.name, known), known),
            })
            .min_by_key(|(distance, _)| *distance);
        match closest {
            // The rest of the name may be missing, or a third of the letters be
            // wrong.
            Some((distance, closest))
                if distance * 3 <= self.name.len().max(3)
                    || (self.name.len() > 2 && closest.starts_with(&self.name)) =>
            {
                write!(f, ". Did you mean `{closest}`?")
            }
            Some(_) if known.len() < 10 => {
                write!(f, ". Available values: `{}`", known.join("`, `"))
            }
            _ => Ok(()),
        }
    }
}

/// What to do about an option that there is, but not where it was written.
fn elsewhere(name: &str) -> Option<&'static str> {
    Some(match name {
        "oneof" => {
            "For an input that has exactly one of its fields, derive `OneofObject` for an enum \
             with a variant for each"
        }
        "skip_input" | "skip_output" => {
            "It is for a field of a struct with both `SimpleObject` and `InputObject`: use \
             `skip` for one that is in neither"
        }
        "complex" => "It is for a struct with `SimpleObject` that has a `#[ComplexObject]` too",
        "concrete" => "It is for a struct with `SimpleObject` or `InputObject`",
        "validator" | "process_with" | "default" | "default_with" | "secret" => {
            "It is for an argument, or for a field of an input object"
        }
        "guard" => {
            "It is for a resolver, or for a field of a struct with `SimpleObject` or of an \
             input object"
        }
        "skip_object_guard" => {
            "It is for a field whose object has a guard: a resolver, or a field of a struct with \
             `SimpleObject`"
        }
        "shared" => {
            "It is for a field of a `#[Subscription]`, and `shared = false` for an object and its \
             fields"
        }
        "batch" => "It is for a method of an `#[Object]` or a `#[ComplexObject]`",
        _ => return None,
    })
}

/// Whether letters only changed places.
fn same_letters(a: &str, b: &str) -> bool {
    let sorted = |name: &str| {
        let mut letters: Vec<char> = name.chars().collect();
        letters.sort_unstable();
        letters
    };
    a.len() == b.len() && sorted(a) == sorted(b)
}

/// How many letters have to be added, removed or changed to get from `a` to `b`.
fn distance(a: &str, b: &str) -> usize {
    let mut row: Vec<usize> = (0..=b.chars().count()).collect();
    for (above, a) in a.chars().enumerate() {
        let mut diagonal = above;
        let mut left = above + 1;
        for (cell, b) in row.iter_mut().skip(1).zip(b.chars()) {
            let changed = diagonal + usize::from(a != b);
            diagonal = *cell;
            left = changed.min(diagonal + 1).min(left + 1);
            *cell = left;
        }
        if let Some(first) = row.first_mut() {
            *first = above + 1;
        }
    }
    row.last().copied().unwrap_or_default()
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Problem::Syntax(err) => err.fmt(f),
            Problem::NameValue => {
                f.write_str("Name-value arguments are not supported. Use #[graphql(...)]")
            }
            Problem::Union => f.write_str("Unions are not supported"),
            Problem::Duplicate(name) => write!(f, "Duplicate field `{name}`"),
            Problem::Missing(name) => write!(f, "Missing field `{name}`"),
            Problem::UnknownField(unknown) => {
                f.write_str("Unknown option: ")?;
                match elsewhere(&unknown.name) {
                    Some(hint) => write!(f, "`{}`. {hint}", unknown.name),
                    None => unknown.fmt(f),
                }
            }
            Problem::UnknownValue(unknown) => write!(f, "Unknown value: {unknown}"),
            Problem::Format(format) => write!(f, "Unexpected meta-item format `{format}`"),
            Problem::Type(ty) => write!(f, "Unexpected type `{ty}`"),
            Problem::TooFew(min) => write!(f, "Too few items: Expected at least {min}"),
            Problem::TooMany(max) => write!(f, "Too many items: Expected no more than {max}"),
            Problem::List(message) => f.write_str(message),
            Problem::InvalidPath(path) => write!(f, "Invalid path: {path}"),
            Problem::InvalidGenericParam(param) => write!(f, "Invalid GenericParam: {param}"),
        }
    }
}

/// Everything that is wrong with the arguments of an item. At least one thing.
#[derive(Debug)]
pub struct Error(Vec<(Problem, Option<Span>)>);

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (at, (problem, _)) in self.0.iter().enumerate() {
            if at > 0 {
                f.write_str("\n")?;
            }
            problem.fmt(f)?;
        }
        Ok(())
    }
}

impl std::error::Error for Error {}

impl Error {
    fn new(problem: Problem) -> Self {
        Error(vec![(problem, None)])
    }

    pub fn format(format: &'static str) -> Self {
        Error::new(Problem::Format(format))
    }

    pub fn unexpected_type(ty: &'static str) -> Self {
        Error::new(Problem::Type(ty))
    }

    pub fn list(message: &'static str) -> Self {
        Error::new(Problem::List(message))
    }

    pub fn invalid_path(path: String) -> Self {
        Error::new(Problem::InvalidPath(path))
    }

    pub fn invalid_generic_param(param: String) -> Self {
        Error::new(Problem::InvalidGenericParam(param))
    }

    pub fn missing(name: &'static str) -> Self {
        Error::new(Problem::Missing(name))
    }

    pub fn unknown_value(name: String, known: &'static [&'static [&'static str]]) -> Self {
        let known = known.concat();
        Error::new(Problem::UnknownValue(Unknown { name, known }))
    }

    pub fn unexpected_lit(lit: &Lit) -> Self {
        Error::unexpected_type(match lit {
            Lit::Str(_) => "string",
            Lit::ByteStr(_) => "byte string",
            Lit::Byte(_) => "byte",
            Lit::Char(_) => "char",
            Lit::Int(_) => "int",
            Lit::Float(_) => "float",
            Lit::Bool(_) => "bool",
            Lit::Verbatim(_) => "verbatim",
            _ => "unknown",
        })
        .with_span(lit)
    }

    fn unexpected_expr(expr: &Expr) -> Self {
        Error::unexpected_type(match expr {
            Expr::Array(_) => "array",
            Expr::Binary(_) => "binary",
            Expr::Block(_) => "block",
            Expr::Call(_) => "call",
            Expr::Cast(_) => "cast",
            Expr::Closure(_) => "closure",
            Expr::Field(_) => "field",
            Expr::Index(_) => "index",
            Expr::Lit(_) => "lit",
            Expr::Macro(_) => "macro",
            Expr::MethodCall(_) => "method_call",
            Expr::Paren(_) => "paren",
            Expr::Path(_) => "path",
            Expr::Range(_) => "range",
            Expr::Reference(_) => "reference",
            Expr::Struct(_) => "struct",
            Expr::Tuple(_) => "tuple",
            Expr::Unary(_) => "unary",
            _ => "expression",
        })
        .with_span(expr)
    }

    /// Says where the problems are that do not say it yet.
    pub fn with_span(mut self, node: &impl Spanned) -> Self {
        if self.0.iter().any(|(_, span)| span.is_none()) {
            let here = node.span();
            for (_, span) in &mut self.0 {
                span.get_or_insert(here);
            }
        }
        self
    }

    /// The `compile_error!` calls that report it.
    pub fn write_errors(self) -> TokenStream {
        self.0
            .into_iter()
            .map(|(problem, span)| match problem {
                Problem::Syntax(err) => err,
                problem => syn::Error::new(span.unwrap_or_else(Span::call_site), problem),
            })
            .map(syn::Error::into_compile_error)
            .collect()
    }
}

impl From<syn::Error> for Error {
    fn from(err: syn::Error) -> Self {
        let span = err.span();
        Error(vec![(Problem::Syntax(err), Some(span))])
    }
}

/// An argument in a list of them.
pub enum NestedMeta {
    Meta(Meta),
    Lit(Lit),
}

impl NestedMeta {
    pub fn parse_list(tokens: TokenStream) -> Result<Vec<Self>> {
        if let Some(items) = Self::plain_list(tokens.clone()) {
            return Ok(items);
        }
        let items = (|input: ParseStream<'_>| {
            Punctuated::<_, Token![,]>::parse_terminated_with(input, parse_nested_meta)
        })
        .parse2(tokens)?;
        Ok(items.into_iter().collect())
    }

    /// The same if there is nothing to it but names, literals and lists, as in most.
    fn plain_list(tokens: TokenStream) -> Option<Vec<Self>> {
        let is_bool = |ident: &Ident| ident == "true" || ident == "false";
        let mut items = Vec::new();
        let mut tokens = tokens.into_iter();
        while let Some(token) = tokens.next() {
            let TokenTree::Ident(name) = token else {
                return None;
            };
            if is_bool(&name) {
                return None;
            }
            let path = Path::from(name);
            let mut next = tokens.next();
            let item = match next {
                Some(TokenTree::Punct(ref punct)) if punct.as_char() == '=' => {
                    let eq_token = Token![=](punct.span());
                    let lit = match tokens.next()? {
                        TokenTree::Literal(lit) => Lit::new(lit),
                        TokenTree::Ident(ident) if is_bool(&ident) => {
                            Lit::Bool(LitBool::new(ident == "true", ident.span()))
                        }
                        _ => return None,
                    };
                    next = tokens.next();
                    let attrs = Vec::new();
                    Meta::NameValue(MetaNameValue {
                        path,
                        eq_token,
                        value: Expr::Lit(ExprLit { attrs, lit }),
                    })
                }
                Some(TokenTree::Group(ref group)) => {
                    let delimiter = delimiter_of(group)?;
                    let tokens_in = group.stream();
                    next = tokens.next();
                    Meta::List(MetaList {
                        path,
                        delimiter,
                        tokens: tokens_in,
                    })
                }
                _ => Meta::Path(path),
            };
            match next {
                Some(TokenTree::Punct(punct)) if punct.as_char() == ',' => {}
                None => {}
                Some(_) => return None,
            }
            items.push(NestedMeta::Meta(item));
        }
        Some(items)
    }
}

/// `None` if the group is an invisible one.
fn delimiter_of(group: &Group) -> Option<MacroDelimiter> {
    let span = group.delim_span();
    match group.delimiter() {
        Delimiter::Parenthesis => Some(MacroDelimiter::Paren(Paren(span))),
        Delimiter::Brace => Some(MacroDelimiter::Brace(Brace(span))),
        Delimiter::Bracket => Some(MacroDelimiter::Bracket(Bracket(span))),
        Delimiter::None => None,
    }
}

fn parse_nested_meta(input: ParseStream<'_>) -> syn::Result<NestedMeta> {
    // The name of an argument may be a keyword, `true` too.
    if input.peek(Lit) && !(input.peek(LitBool) && input.peek2(Token![=])) {
        input.parse().map(NestedMeta::Lit)
    } else if input.peek(Ident::peek_any) {
        parse_meta(input).map(NestedMeta::Meta)
    } else {
        Err(input.error("expected identifier or literal"))
    }
}

fn parse_meta(input: ParseStream<'_>) -> syn::Result<Meta> {
    let mut segments = Punctuated::new();
    segments.push_value(PathSegment::from(Ident::parse_any(input)?));
    while input.peek(Token![::]) {
        segments.push_punct(input.parse()?);
        segments.push_value(PathSegment::from(Ident::parse_any(input)?));
    }
    let path = Path {
        leading_colon: None,
        segments,
    };

    if input.peek(Paren) || input.peek(Bracket) || input.peek(Brace) {
        let (delimiter, tokens) = parse_group(input)?;
        Ok(Meta::List(MetaList {
            path,
            delimiter,
            tokens,
        }))
    } else if input.peek(Token![=]) {
        Ok(Meta::NameValue(MetaNameValue {
            path,
            eq_token: input.parse()?,
            value: parse_value(input)?,
        }))
    } else {
        Ok(Meta::Path(path))
    }
}

fn parse_group(input: ParseStream<'_>) -> syn::Result<(MacroDelimiter, TokenStream)> {
    input.step(|cursor| {
        if let Some((TokenTree::Group(group), rest)) = cursor.token_tree() {
            let Some(delimiter) = delimiter_of(&group) else {
                return Err(cursor.error("expected delimiter"));
            };
            return Ok(((delimiter, group.stream()), rest));
        }
        Err(cursor.error("expected delimiter"))
    })
}

fn parse_value(input: ParseStream<'_>) -> syn::Result<Expr> {
    if input.peek(Token![#]) && input.peek2(Bracket) {
        return Err(input.error("unexpected attribute inside of attribute"));
    }
    // `-1` is a literal here, and an expression everywhere else.
    let ahead = input.fork();
    if let Ok(lit) = ahead.parse::<Lit>()
        && (ahead.is_empty() || ahead.peek(Token![,]))
    {
        input.advance_to(&ahead);
        return Ok(Expr::Lit(ExprLit {
            attrs: Vec::new(),
            lit,
        }));
    }
    input.parse()
}

/// What an argument can be read as. A type implements the forms it can have.
pub trait FromMeta: Sized {
    fn from_meta(item: &Meta) -> Result<Self> {
        match item {
            Meta::Path(_) => Self::from_word(),
            Meta::List(list) => NestedMeta::parse_list(list.tokens.clone())
                .and_then(|items| Self::from_list(&items)),
            Meta::NameValue(pair) => Self::from_expr(&pair.value),
        }
        .map_err(|err| err.with_span(item))
    }

    /// `name`
    fn from_word() -> Result<Self> {
        Err(Error::format("word"))
    }

    /// `name(..)`
    fn from_list(_items: &[NestedMeta]) -> Result<Self> {
        Err(Error::format("list"))
    }

    /// `name = ..`
    fn from_expr(expr: &Expr) -> Result<Self> {
        match expr {
            Expr::Lit(lit) => Self::from_value(&lit.lit).map_err(|err| err.with_span(&lit.lit)),
            // What a `macro_rules!` macro puts around an expression.
            Expr::Group(group) => Self::from_expr(&group.expr),
            _ => Err(Error::unexpected_expr(expr)),
        }
    }

    /// `name = ".."`, or another literal.
    fn from_value(value: &Lit) -> Result<Self> {
        match value {
            Lit::Str(value) => Self::from_string(&value.value()),
            Lit::Bool(value) => Self::from_bool(value.value),
            _ => Err(Error::unexpected_lit(value)),
        }
    }

    fn from_string(_value: &str) -> Result<Self> {
        Err(Error::unexpected_type("string"))
    }

    fn from_bool(_value: bool) -> Result<Self> {
        Err(Error::unexpected_type("bool"))
    }
}

impl<T: FromMeta> FromMeta for Option<T> {
    fn from_meta(item: &Meta) -> Result<Self> {
        T::from_meta(item).map(Some)
    }
}

impl FromMeta for bool {
    fn from_word() -> Result<Self> {
        Ok(true)
    }

    fn from_string(value: &str) -> Result<Self> {
        match value {
            "true" => Ok(true),
            "false" => Ok(false),
            _ => Err(Error::unknown_value(value.to_owned(), &[])),
        }
    }

    fn from_bool(value: bool) -> Result<Self> {
        Ok(value)
    }
}

impl FromMeta for String {
    fn from_string(value: &str) -> Result<Self> {
        Ok(value.to_owned())
    }
}

impl FromMeta for usize {
    fn from_value(value: &Lit) -> Result<Self> {
        match value {
            Lit::Int(value) => Ok(value.base10_parse()?),
            Lit::Str(value) => value
                .value()
                .parse()
                .map_err(|_| Error::unknown_value(value.value(), &[])),
            _ => Err(Error::unexpected_lit(value)),
        }
    }
}

impl FromMeta for i32 {
    fn from_value(value: &Lit) -> Result<Self> {
        match value {
            Lit::Int(value) => Ok(value.base10_parse()?),
            _ => Err(Error::unexpected_lit(value)),
        }
    }
}

impl FromMeta for LitStr {
    fn from_value(value: &Lit) -> Result<Self> {
        match value {
            Lit::Str(value) => Ok(value.clone()),
            _ => Err(Error::unexpected_lit(value)),
        }
    }
}

/// Reads Rust code from a string.
fn parse_code<T: syn::parse::Parse>(value: &Lit) -> Result<T> {
    match value {
        Lit::Str(value) => value
            .parse()
            .map_err(|_| Error::unknown_value(value.value(), &[]).with_span(value)),
        _ => Err(Error::unexpected_lit(value)),
    }
}

impl FromMeta for Expr {
    fn from_expr(expr: &Expr) -> Result<Self> {
        match expr {
            Expr::Lit(ExprLit {
                lit: lit @ Lit::Str(_),
                ..
            }) => parse_code(lit),
            Expr::Group(group) => Self::from_expr(&group.expr),
            _ => Ok(expr.clone()),
        }
    }
}

impl FromMeta for Path {
    fn from_expr(expr: &Expr) -> Result<Self> {
        match expr {
            Expr::Lit(lit) => parse_code(&lit.lit),
            Expr::Path(path) => Ok(path.path.clone()),
            Expr::Group(group) => Self::from_expr(&group.expr),
            _ => Err(Error::unexpected_expr(expr)),
        }
    }
}

impl FromMeta for Ident {
    fn from_expr(expr: &Expr) -> Result<Self> {
        match expr {
            Expr::Lit(lit) => parse_code(&lit.lit),
            Expr::Path(path) => match path.path.get_ident() {
                Some(ident) => Ok(ident.clone()),
                None => Err(Error::unexpected_expr(expr)),
            },
            Expr::Group(group) => Self::from_expr(&group.expr),
            _ => Err(Error::unexpected_expr(expr)),
        }
    }
}

impl FromMeta for Type {
    fn from_value(value: &Lit) -> Result<Self> {
        parse_code(value)
    }
}

/// Where the value of an argument is put.
pub trait Slot {
    /// Whether the argument can be given more than once.
    fn repeats(&self) -> bool;

    fn put(&mut self, item: &Meta) -> Result<()>;
}

impl<T: FromMeta> Slot for T {
    fn repeats(&self) -> bool {
        false
    }

    fn put(&mut self, item: &Meta) -> Result<()> {
        *self = T::from_meta(item)?;
        Ok(())
    }
}

impl<T: FromMeta> Slot for Vec<T> {
    fn repeats(&self) -> bool {
        true
    }

    fn put(&mut self, item: &Meta) -> Result<()> {
        self.push(T::from_meta(item)?);
        Ok(())
    }
}

/// The arguments that there are, by name.
pub type Slots<'a> = [(&'static str, &'a mut dyn Slot)];

/// Reads lists of arguments and collects what is wrong with them.
#[derive(Default)]
pub struct Reader {
    seen: Vec<&'static str>,
    problems: Vec<(Problem, Option<Span>)>,
}

impl Reader {
    /// Puts every argument where it belongs.
    pub fn read_list(&mut self, items: &[NestedMeta], slots: &mut Slots<'_>) {
        for item in items {
            let item = match item {
                NestedMeta::Meta(item) => item,
                NestedMeta::Lit(lit) => {
                    self.push(Error::format("literal").with_span(lit));
                    continue;
                }
            };
            let name = path_name(item.path());
            let Some((key, slot)) = slots.iter_mut().find(|(known, _)| *known == name) else {
                let known = slots.iter().map(|(known, _)| *known).collect();
                let unknown = Problem::UnknownField(Unknown { name, known });
                self.push(Error::new(unknown).with_span(item));
                continue;
            };
            if !slot.repeats() {
                if self.saw(key) {
                    self.push(Error::new(Problem::Duplicate(key)).with_span(item));
                    continue;
                }
                self.seen.push(key);
            }
            if let Err(err) = slot.put(item) {
                self.push(err.with_span(item));
            }
        }
    }

    /// Reads all `#[graphql(...)]` of an item.
    pub fn read_attrs(&mut self, attrs: &[Arguments], slots: &mut Slots<'_>) {
        for attr in attrs {
            match attr {
                Arguments::List(list) => match NestedMeta::parse_list(list.clone()) {
                    Ok(items) => self.read_list(&items, slots),
                    Err(err) => self.push(err),
                },
                Arguments::NameValue(pair) => {
                    self.push(Error::new(Problem::NameValue).with_span(pair));
                }
            }
        }
    }

    /// The same if the others are for another macro, which says what is wrong with them.
    pub fn read_known(&mut self, attrs: &[Arguments], slots: &mut Slots<'_>) {
        for attr in attrs {
            if let Arguments::List(list) = attr
                && let Ok(mut items) = NestedMeta::parse_list(list.clone())
            {
                items.retain(|item| match item {
                    NestedMeta::Meta(item) => {
                        let name = path_name(item.path());
                        slots.iter().any(|(known, _)| *known == name)
                    }
                    NestedMeta::Lit(_) => false,
                });
                self.read_list(&items, slots);
            }
        }
    }

    /// Refuses the arguments of these names where no macro reads any. The others are let
    /// through, as they have always been.
    pub fn refuse(&mut self, attrs: &[Arguments], names: &[&str]) {
        for attr in attrs {
            let Arguments::List(list) = attr else {
                continue;
            };
            for item in NestedMeta::parse_list(list.clone()).unwrap_or_default() {
                let NestedMeta::Meta(item) = item else {
                    continue;
                };
                let name = path_name(item.path());
                if names.contains(&name.as_str()) {
                    let known = Vec::new();
                    let unknown = Problem::UnknownField(Unknown { name, known });
                    self.push(Error::new(unknown).with_span(&item));
                }
            }
        }
    }

    pub fn push(&mut self, err: Error) {
        self.problems.extend(err.0);
    }

    pub fn keep<T>(&mut self, read: Result<T>) -> Option<T> {
        read.map_err(|err| self.push(err)).ok()
    }

    /// Whether an argument was given, even if it could not be read.
    pub fn saw(&self, key: &str) -> bool {
        self.seen.contains(&key)
    }

    pub fn finish(self) -> Result<()> {
        if self.problems.is_empty() {
            Ok(())
        } else {
            Err(Error(self.problems))
        }
    }
}

fn path_name(path: &Path) -> String {
    let mut name = String::new();
    for segment in &path.segments {
        if !name.is_empty() {
            name.push_str("::");
        }
        name.push_str(&segment.ident.to_string());
    }
    name
}

/// Which of `names` an argument of the form `argument(name)` has.
pub fn read_choice(
    items: &[NestedMeta],
    names: &'static [&'static [&'static str]],
) -> Result<String> {
    match items {
        [] => Err(Error::new(Problem::TooFew(1))),
        [NestedMeta::Meta(item)] => {
            let name = path_name(item.path());
            let known = names.concat();
            if !known.contains(&name.as_str()) {
                let unknown = Problem::UnknownField(Unknown { name, known });
                return Err(Error::new(unknown).with_span(item));
            }
            match item {
                Meta::Path(_) => Ok(name),
                _ => Err(Error::format("non-path")),
            }
        }
        [NestedMeta::Lit(_)] => Err(Error::format("literal")),
        _ => Err(Error::new(Problem::TooMany(1))),
    }
}

/// Reads part of an item that a derive macro is on.
pub trait FromItem<S>: Sized {
    fn from_item(item: S) -> Result<Self>;
}

/// A part of an item that the macro does not use.
pub struct Ignored;

impl<S> FromItem<S> for Ignored {
    fn from_item(_: S) -> Result<Self> {
        Ok(Ignored)
    }
}

impl FromItem<item::Field> for Ty {
    fn from_item(field: item::Field) -> Result<Self> {
        let mut reader = Reader::default();
        reader.refuse(&field.attrs.graphql, federation::NAMES);
        reader.finish()?;
        Ok(field.ty)
    }
}

/// The variants of an enum or the fields of a struct.
pub enum Data<V, F> {
    Enum(Vec<V>),
    Struct(Fields<F>),
}

impl<V: FromItem<item::Variant>, F: FromItem<item::Field>> FromItem<item::Body> for Data<V, F> {
    fn from_item(body: item::Body) -> Result<Self> {
        match body {
            item::Body::Enum(variants) => read_all(variants).map(Data::Enum),
            item::Body::Struct(fields) => Fields::from_item(fields).map(Data::Struct),
            item::Body::Union => Err(Error::new(Problem::Union)),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    Tuple,
    Struct,
    Unit,
}

pub struct Fields<T> {
    pub style: Style,
    pub fields: Vec<T>,
}

impl<T> Fields<T> {
    pub fn is_empty(&self) -> bool {
        self.fields.is_empty()
    }
}

impl<T: FromItem<item::Field>> FromItem<item::Parts> for Fields<T> {
    fn from_item(parts: item::Parts) -> Result<Self> {
        Ok(Fields {
            style: parts.style,
            fields: read_all(parts.fields)?,
        })
    }
}

fn read_all<S, T: FromItem<S>>(items: Vec<S>) -> Result<Vec<T>> {
    let mut read = Vec::new();
    let mut reader = Reader::default();
    for item in items {
        read.extend(reader.keep(T::from_item(item)));
    }
    reader.finish()?;
    Ok(read)
}

/// The name of an argument: that of its field if it has no other.
macro_rules! key {
    ($field:ident) => {
        stringify!($field)
    };
    ($field:ident $key:literal) => {
        $key
    };
}

/// Declares a struct and how it is read.
///
/// - `from list` reads the arguments of an attribute, `from <name>: <syntax>`
///   an item. The fields in the braces after it are made from that item.
/// - `needs` are arguments that have to be there, `one` are given at most once
///   and are otherwise the `Default` of their type, and `many` can be repeated.
///   A name in parentheses is that of the argument.
/// - `refuses` are the names of arguments that are an error. All others are let through.
/// - `any` is `one` for a macro that lets the type have arguments it does not know.
/// - `body` is what is inside the item. It is read last.
macro_rules! attributes {
    (
        $(#[$meta:meta])*
        pub struct $name:ident from list
        $(needs { $($need:ident $(($need_key:literal))?: $need_ty:ty,)* })?
        one { $($(#[$one_meta:meta])* $one:ident $(($one_key:literal))?: $one_ty:ty,)* }
        $(many { $($(#[$many_meta:meta])* $many:ident $(($many_key:literal))?: $many_ty:ty,)* })?
    ) => {
        $(#[$meta])*
        pub struct $name {
            $($(pub $need: $need_ty,)*)?
            $($(#[$one_meta])* pub $one: $one_ty,)*
            $($($(#[$many_meta])* pub $many: Vec<$many_ty>,)*)?
        }

        impl $crate::attrs::FromMeta for $name {
            fn from_list(items: &[$crate::attrs::NestedMeta]) -> $crate::attrs::Result<Self> {
                $($(let mut $need: Option<$need_ty> = None;)*)?
                $(let mut $one = <$one_ty>::default();)*
                $($(let mut $many: Vec<$many_ty> = Vec::new();)*)?
                let mut reader = $crate::attrs::Reader::default();
                reader.read_list(items, &mut [
                    $($(($crate::attrs::key!($need $($need_key)?), &mut $need),)*)?
                    $(($crate::attrs::key!($one $($one_key)?), &mut $one),)*
                    $($(($crate::attrs::key!($many $($many_key)?), &mut $many),)*)?
                ]);
                $($(
                    if !reader.saw($crate::attrs::key!($need $($need_key)?)) {
                        reader.push($crate::attrs::Error::missing($crate::attrs::key!($need $($need_key)?)));
                    }
                )*)?
                reader.finish()?;
                $($(
                    let Some($need) = $need else {
                        return Err($crate::attrs::Error::missing($crate::attrs::key!($need $($need_key)?)));
                    };
                )*)?
                Ok(Self { $($($need,)*)? $($one,)* $($($many,)*)? })
            }
        }
    };
    (
        $(#[$meta:meta])*
        pub struct $name:ident from $input:ident: $syntax:ty {
            $($part:ident: $part_ty:ty = $value:expr,)*
        }
        $(body { $body:ident: $body_ty:ty = $body_value:expr })?
        $(
            one { $($(#[$one_meta:meta])* $one:ident $(($one_key:literal))?: $one_ty:ty,)* }
            many { $($(#[$many_meta:meta])* $many:ident $(($many_key:literal))?: $many_ty:ty,)* }
        )?
        $(refuses $refused:expr;)?
        $(any { $($any:ident $(($any_key:literal))?: $any_ty:ty,)* })?
    ) => {
        $(#[$meta])*
        pub struct $name {
            $(pub $part: $part_ty,)*
            $(pub $body: $body_ty,)?
            $(
                $($(#[$one_meta])* pub $one: $one_ty,)*
                $($(#[$many_meta])* pub $many: Vec<$many_ty>,)*
            )?
            $($(pub $any: $any_ty,)*)?
        }

        impl $crate::attrs::FromItem<$syntax> for $name {
            fn from_item($input: $syntax) -> $crate::attrs::Result<Self> {
                #[allow(unused_mut)]
                let mut reader = $crate::attrs::Reader::default();
                $(
                    $(let mut $one = <$one_ty>::default();)*
                    $(let mut $many: Vec<$many_ty> = Vec::new();)*
                    reader.read_attrs(&$input.attrs.graphql, &mut [
                        $(($crate::attrs::key!($one $($one_key)?), &mut $one),)*
                        $(($crate::attrs::key!($many $($many_key)?), &mut $many),)*
                    ]);
                )?
                $(reader.refuse(&$input.attrs.graphql, $refused);)?
                $(
                    $(let mut $any = <$any_ty>::default();)*
                    reader.read_known(&$input.attrs.graphql, &mut [
                        $(($crate::attrs::key!($any $($any_key)?), &mut $any),)*
                    ]);
                )?
                $(let $body: Option<$body_ty> =
                    reader.keep($crate::attrs::FromItem::from_item($body_value));)?
                reader.finish()?;
                $(let Some($body) = $body else {
                    return Err($crate::attrs::Error::missing(stringify!($body)));
                };)?
                Ok(Self {
                    $($part: $value,)*
                    $($body,)?
                    $($($one,)* $($many,)*)?
                    $($($any,)*)?
                })
            }
        }
    };
}

pub(crate) use {attributes, key};
