// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Helpers for the static type tables (`registry::TypeTable`) the derives emit
//! for non-generic types. A type the tables cannot describe (generic, with
//! directives, flattened fields, docs from `include_str!` and the like) keeps
//! its generated `create_type_info`.

use proc_macro2::{Group, Literal, Span, TokenStream, TokenTree};
use quote::{ToTokens, quote};
use syn::{Ident, Type};

use crate::{
    args::{self, CacheControl, Mark},
    code::code,
    entry::{Field, InputObject, InputValue, Object, has_visible},
    item::{Doc, Docs},
    utils::{GeneratorResult, with_lifetimes},
};

/// The doc comment as one literal, trimmed exactly as `get_rustdoc` trims it
/// at run time. `Err` when a doc comes from a macro such as `include_str!`.
pub fn doc_literal(docs: &Docs) -> Result<Option<String>, ()> {
    let mut combined = String::new();
    for doc in &docs.0 {
        match doc {
            Doc::Text(text) => {
                combined += "\n";
                combined += text.trim();
            }
            Doc::Code(_) => return Err(()),
        }
    }
    Ok((!docs.0.is_empty()).then(|| combined.trim().to_owned()))
}

/// The tokens of a field's type for use in a static: every named lifetime
/// becomes `'static` and `Self` becomes the type itself. `None` when the type
/// cannot be named there (`impl Trait`, `_`, a macro, `Self::Assoc`).
pub fn static_type(ty: &dyn ToTokens, self_ty: Option<&dyn ToTokens>) -> Option<TokenStream> {
    fn rewrite(tokens: TokenStream, self_ty: &Option<TokenStream>) -> Option<TokenStream> {
        let mut new = TokenStream::new();
        let mut tokens = tokens.into_iter().peekable();
        while let Some(token) = tokens.next() {
            match &token {
                TokenTree::Group(group) => {
                    let mut inner =
                        Group::new(group.delimiter(), rewrite(group.stream(), self_ty)?);
                    inner.set_span(group.span());
                    new.extend([TokenTree::Group(inner)]);
                    continue;
                }
                TokenTree::Ident(ident) if ident == "Self" => {
                    let is_path =
                        matches!(tokens.peek(), Some(TokenTree::Punct(it)) if it.as_char() == ':');
                    if is_path {
                        return None;
                    }
                    new.extend(self_ty.clone()?);
                    continue;
                }
                TokenTree::Ident(ident) if ident == "impl" || ident == "_" => return None,
                TokenTree::Punct(punct) if punct.as_char() == '!' => return None,
                _ => {}
            }
            new.extend([token]);
        }
        Some(new)
    }

    let ty = ty.to_token_stream();
    if ty.clone().into_iter().all(|token| is_simple(&token)) {
        return Some(ty);
    }
    let ty = with_lifetimes(ty, "static");
    rewrite(ty, &self_ty.map(ToTokens::to_token_stream))
}

/// Whether there is nothing to rewrite in a part of a type, as in most.
fn is_simple(token: &TokenTree) -> bool {
    match token {
        TokenTree::Ident(ident) => ident != "Self" && ident != "impl" && ident != "_",
        TokenTree::Punct(punct) => matches!(punct.as_char(), ':' | '<' | '>' | ','),
        _ => false,
    }
}

/// Whether tokens mention `Self`, which a static cannot name.
pub fn mentions_self(tokens: &TokenStream) -> bool {
    tokens.clone().into_iter().any(|tree| match tree {
        TokenTree::Ident(ident) => ident == "Self",
        TokenTree::Group(group) => mentions_self(&group.stream()),
        _ => false,
    })
}

/// A table entry with only the parts that are not at their default, which the
/// type's `DEFAULT` has.
pub fn entry(ty: TokenStream, parts: &[(&str, TokenStream)]) -> TokenStream {
    let mut left_out = false;
    let set = parts.iter().filter_map(|(name, value)| {
        if is_default(value) {
            left_out = true;
            return None;
        }
        let name = Ident::new(name, Span::call_site());
        Some(quote!(#name: #value))
    });
    let set: Vec<_> = set.collect();
    let rest = left_out.then(|| quote!(..#ty::DEFAULT));
    quote!(#ty { #(#set,)* #rest })
}

/// The same, or `None` if every part is at its default.
pub fn unless_default(ty: TokenStream, parts: &[(&str, TokenStream)]) -> Option<TokenStream> {
    let all_default = parts.iter().all(|(_, value)| is_default(value));
    (!all_default).then(|| entry(ty, parts))
}

/// Whether a part is what the `DEFAULT` of its type has.
fn is_default(value: &TokenStream) -> bool {
    let mut trees = value.clone().into_iter();
    match (trees.next(), trees.next()) {
        (Some(TokenTree::Ident(ident)), None) => ident == "false",
        (Some(TokenTree::Punct(and)), Some(TokenTree::Group(list))) => {
            and.as_char() == '&' && list.stream().is_empty() && trees.next().is_none()
        }
        // Nothing but `Option::None` that is a part ends with that.
        (Some(_), Some(_)) => {
            matches!(trees.last(), Some(TokenTree::Ident(ident)) if ident == "None")
        }
        _ => false,
    }
}

pub fn opt_str(value: Option<&str>) -> TokenStream {
    match value {
        Some(value) => quote!(::std::option::Option::Some(#value)),
        None => quote!(::std::option::Option::None),
    }
}

pub fn str_slice(values: &[String]) -> TokenStream {
    quote!(&[ #(#values),* ])
}

pub fn deprecation(deprecation: &args::Deprecation) -> TokenStream {
    match deprecation {
        args::Deprecation::NoDeprecated => quote!(::std::option::Option::None),
        args::Deprecation::Deprecated { reason: None } => {
            code!([] ::std::option::Option::Some(::std::option::Option::None))
        }
        args::Deprecation::Deprecated {
            reason: Some(reason),
        } => code!([reason] ::std::option::Option::Some(::std::option::Option::Some(#reason))),
    }
}

/// How long something may be cached. `None` if the attribute is not there.
pub fn cache_control(crate_name: &syn::Path, cache_control: &CacheControl) -> Option<TokenStream> {
    let public = cache_control.is_public();
    // The library has 0 for a max age that is not given, and constants for no
    // cache and no store. The latter is what a max age of 0 asks for.
    let max_age = match cache_control.max_age {
        _ if cache_control.no_cache => -1,
        Some(0) => -2,
        Some(seconds) => i32::try_from(seconds).unwrap_or(i32::MAX),
        None => 0,
    };
    (!public || max_age != 0)
        .then(|| code!([crate_name, public, max_age] #crate_name::CacheControl { public: #public, max_age: #max_age }))
}

/// A `visible` function for a static: `None` when its path mentions `Self`.
pub fn visible(visible: &Option<args::Visible>) -> Option<TokenStream> {
    let tokens = crate::utils::visible_fn(visible);
    (!mentions_self(&tokens)).then_some(tokens)
}

/// `TypeRef` of a type as an output or input type.
pub fn type_ref(crate_name: &syn::Path, ty: &TokenStream, input: bool) -> TokenStream {
    if input {
        quote!(<#ty as #crate_name::InputType>::TYPE_REF)
    } else {
        quote!(<#ty as #crate_name::OutputType>::TYPE_REF)
    }
}

/// The name of a type with that of its module.
fn path_of(crate_name: &syn::Path, rust_name: &str) -> TokenStream {
    quote!(#crate_name::__rust_name!(#rust_name))
}

/// What a table says of a type.
pub struct Desc {
    /// The variant of `TypeKind`.
    kind: &'static str,
    rust_name: String,
    pub listed: String,
    pub description: String,
    /// What the fields are, if it has any.
    fields: Option<FieldTable>,
    /// What else there is. Most types have nothing but fields.
    more: Option<TokenStream>,
}

impl Desc {
    /// `parts` are those of the struct for this kind of type.
    pub fn new(
        crate_name: &syn::Path,
        [rust_name, name]: [&str; 2],
        description: Option<&str>,
        kind: &'static str,
        fields: Option<&FieldTable>,
        parts: &[(&str, TokenStream)],
    ) -> Self {
        let all_default = parts.iter().all(|(_, value)| is_default(value));
        let more = (fields.is_none() || !all_default).then(|| {
            let of = Ident::new(&format!("{kind}Desc"), Span::call_site());
            entry(quote!(#crate_name::__private::#of), parts)
        });
        Self {
            kind,
            rust_name: rust_name.to_owned(),
            listed: format!("[{name}!]!"),
            description: type_description(description),
            fields: fields.cloned(),
            more,
        }
    }

    /// What else there is: nothing if there is nothing, unless something is `needed`.
    pub fn more_or(&self, crate_name: &syn::Path, needed: bool) -> Option<TokenStream> {
        let more = self.more.clone();
        more.or_else(|| needed.then(|| self.default(crate_name)))
    }

    /// What it has if there is nothing else than fields.
    fn default(&self, crate_name: &syn::Path) -> TokenStream {
        let desc = Ident::new(&format!("{}Desc", self.kind), Span::call_site());
        quote!(#crate_name::__private::#desc::DEFAULT)
    }

    /// The `TypeKind` for these fields, `None` if there is nothing but what each has.
    fn kind(&self, crate_name: &syn::Path, columns: &Columns) -> Option<TokenStream> {
        if self.more.is_none() && columns.more.is_empty() {
            return None;
        }
        let kind = Ident::new(self.kind, Span::call_site());
        let entries = &columns.more;
        let more = self.more.clone();
        let more = more.unwrap_or_else(|| self.default(crate_name));
        Some(
            code!([crate_name, kind, more; entries] &#crate_name::__private::TypeKind::#kind(&[ #(#entries),* ], &#more)),
        )
    }

    /// All that a type needs, from a macro of the library. `None` if that is not for a
    /// type with these fields. `members` is what goes between the types and the rest.
    pub fn by_library(
        &self,
        crate_name: &syn::Path,
        make: &str,
        ident: &Ident,
        members: Option<TokenStream>,
    ) -> Option<TokenStream> {
        let Some(FieldTable::Columns(columns)) = &self.fields else {
            return None;
        };
        let (types, texts) = (columns.tuple()?, &columns.texts);
        let extra = self.kind(crate_name, columns);
        let make = Ident::new(make, Span::call_site());
        let (listed, description) = (&self.listed, &self.description);
        Some(
            code! {[crate_name, make, ident, listed, description, texts, types, members, extra]
                #crate_name::#make! { #ident #listed #description #texts #types #members #extra }
            },
        )
    }

    /// The constant pointing at a type's table: a static declared inside the
    /// constant, so it needs no name of its own in the module.
    pub fn type_ref(&self, crate_name: &syn::Path) -> TokenStream {
        let Self {
            kind,
            rust_name,
            listed,
            description,
            fields,
            more,
        } = self;
        let rust_name = path_of(crate_name, rust_name);
        let table = match fields {
            Some(FieldTable::Columns(columns)) if columns.tuple().is_some() => {
                let extra = self.kind(crate_name, columns);
                let make = match (columns.input, extra.is_none()) {
                    (false, true) => "object",
                    (false, false) => "object_with",
                    (true, true) => "input_object",
                    (true, false) => "input_object_with",
                };
                let make = Ident::new(make, Span::call_site());
                let (types, texts) = (columns.tuple(), &columns.texts);
                let extra = extra.map(|extra| quote!(, #extra));
                code!([make, types, rust_name, listed, description, texts, extra] #make::<#types>(#rust_name, #listed, #description, #texts #extra))
            }
            fields => {
                let variant = match fields {
                    Some(_) => format!("{kind}Of"),
                    None => (*kind).to_owned(),
                };
                let variant = Ident::new(&variant, Span::call_site());
                let more = more.clone().unwrap_or_else(|| self.default(crate_name));
                let parts = match fields {
                    Some(fields) => quote!(#fields, &#more),
                    None => more,
                };
                code! {[rust_name, listed, description, crate_name, variant, parts]
                    of(
                        #rust_name,
                        #listed,
                        #description,
                        &#crate_name::__private::TypeKind::#variant(#parts)
                    )
                }
            }
        };
        code! {[crate_name, table]
            #[doc(hidden)]
            const TYPE_REF: #crate_name::__private::TypeRef = {
                static TABLE: #crate_name::__private::TypeTable =
                    #crate_name::__private::TypeTable::#table;
                #crate_name::__private::TypeRef::new(&TABLE)
            };
        }
    }
}

/// The description of a type in its table: none is empty, and one that is there and
/// is empty is a `\0`.
pub fn type_description(description: Option<&str>) -> String {
    match description {
        Some("") => "\0".to_owned(),
        description => description.unwrap_or_default().to_owned(),
    }
}

/// What an `InputValueDesc` has beside a name, a description and a type.
pub struct InputParts {
    /// An `Option<DefaultValue>`, if there is a default.
    pub default_value: Option<TokenStream>,
    /// An `InputValueExtra`, if it is not at its default.
    pub extra: Option<TokenStream>,
}

/// The parts of an `InputValueDesc`, or `None` when they cannot be static. `ty` is
/// its type.
pub fn input_parts(
    crate_name: &syn::Path,
    this: &InputValue<'_>,
    ty: &TokenStream,
) -> Option<InputParts> {
    let InputValue {
        name: _,
        default,
        default_text,
        number: _,
        deprecation: dep,
        visible: vis,
        inaccessible,
        tags,
        secret,
        pattern,
        guard,
        federation,
    } = this;
    let default_value = match default {
        Some(value) => {
            if mentions_self(value) {
                return None;
            }
            Some(if let Some(text) = default_text {
                code!([crate_name, text] ::std::option::Option::Some(#crate_name::__private::DefaultValue::Text(#text)))
            } else {
                let text = this.computed_text(crate_name, ty)?;
                code! {[crate_name, text]
                    ::std::option::Option::Some(#crate_name::__private::DefaultValue::Code(|| #text))
                }
            })
        }
        None => None,
    };
    let has_extra = !matches!(dep, args::Deprecation::NoDeprecated)
        || has_visible(vis)
        || *inaccessible
        || !tags.is_empty()
        || *secret
        || pattern.is_some()
        || guard.is_some()
        || federation.is_set();
    let extra = if has_extra {
        let dep = deprecation(dep);
        let vis = visible(vis)?;
        let tags = str_slice(tags);
        // The table is outside of the type.
        if guard.is_some_and(|guard| mentions_self(&quote!(#guard))) {
            return None;
        }
        let ask = this.ask(crate_name);
        let ask = ask.map(|ask| code!([ask] ::std::option::Option::Some(#ask)));
        Some(entry(
            quote!(#crate_name::__private::InputValueExtra),
            &[
                ("deprecation", dep),
                ("visible", vis),
                ("inaccessible", quote!(#inaccessible)),
                ("tags", tags),
                ("is_secret", quote!(#secret)),
                ("pattern", opt_str(*pattern)),
                ("guard", ask.unwrap_or_else(|| opt_ref(None))),
                ("federation", federation.slice(crate_name)),
            ],
        ))
    } else {
        None
    };
    Some(InputParts {
        default_value,
        extra,
    })
}

/// `Some` of a reference to the tokens, or `None`.
fn opt_ref(value: Option<TokenStream>) -> TokenStream {
    match value {
        Some(value) => quote!(::std::option::Option::Some(&#value)),
        None => quote!(::std::option::Option::None),
    }
}

/// Adds a text to those of a table. How many bytes it has is before it, as the character
/// that is so many after a space, so that nobody looks for the end of a text. The library
/// reads them with `Texts`.
pub fn push_text(texts: &mut String, text: &str) {
    /// All characters from the space on, without the surrogates.
    const MOST: usize = 0x10_f7df;
    let mut left = text.len();
    loop {
        let after = left.min(MOST) + 0x20;
        let after = after + if after < 0xd800 { 0 } else { 0x800 };
        let length = u32::try_from(after).ok().and_then(char::from_u32);
        texts.push(length.unwrap_or(char::MAX));
        // The last character stands for that many and for what the next one says.
        match left.checked_sub(MOST) {
            Some(more) => left = more,
            None => break,
        }
    }
    texts.push_str(text);
}

/// A field or an argument in a table.
pub struct Column {
    /// The name and the description, and the default value of an argument, see
    /// [`push_text`].
    texts: String,
    ty: TokenStream,
    /// What else there is, if there is something.
    more: Option<TokenStream>,
}

impl Column {
    /// `None` if the table cannot say it: there is no difference between an empty
    /// description and none.
    fn new(
        [name, description]: [Option<&str>; 2],
        ty: TokenStream,
        more: Option<TokenStream>,
    ) -> Option<Self> {
        if description == Some("") {
            return None;
        }
        let mut texts = String::new();
        push_text(&mut texts, name?);
        push_text(&mut texts, description.unwrap_or_default());
        Some(Self { texts, ty, more })
    }
}

/// How many types the tuples may have that the library has a list of types for.
pub const MOST_IN_TUPLE: usize = 16;

/// `(A, B,)`, if the library has something for that many. For more than there are in a
/// tuple it is `(Joined<3, (A,), (B, C,)>)`, which is always in parentheses: the macros of
/// the library take all that is in them.
fn tuple(crate_name: &syn::Path, items: &[impl ToTokens]) -> Option<TokenStream> {
    let mut groups = items.rchunks(MOST_IN_TUPLE);
    let last = groups.next()?;
    let mut count = last.len();
    let last = quote!(( #(#last,)* ));
    if items.len() <= MOST_IN_TUPLE {
        return Some(last);
    }
    let all = groups.fold(last, |rest, items| {
        count += items.len();
        let count = Literal::usize_unsuffixed(count);
        quote!(#crate_name::__private::Joined<#count, ( #(#items,)* ), #rest>)
    });
    Some(quote!((#all)))
}

/// The `Columns` of fields or arguments.
#[derive(Clone)]
pub struct Columns {
    crate_name: syn::Path,
    input: bool,
    texts: String,
    types: Vec<TokenStream>,
    more: Vec<TokenStream>,
}

impl Columns {
    /// All types in one, which costs the compiler less than a constant of each.
    fn tuple(&self) -> Option<TokenStream> {
        tuple(&self.crate_name, &self.types)
    }
}

impl ToTokens for Columns {
    fn to_tokens(&self, tokens: &mut TokenStream) {
        let Self {
            crate_name,
            input,
            texts,
            types,
            more,
        } = self;
        let types = match self.tuple() {
            Some(types) if *input => quote!(<#types as #crate_name::__private::InputTypes>::LIST),
            Some(types) => quote!(<#types as #crate_name::__private::OutputTypes>::LIST),
            None => {
                let types = types.iter().map(|ty| type_ref(crate_name, ty, *input));
                quote!(&[ #(#types),* ])
            }
        };
        tokens.extend(code! {[crate_name, texts, types; more]
            #crate_name::__private::Columns(#texts, #types, &[ #(#more),* ])
        });
    }
}

/// `input` is whether they are arguments, or fields of an input object.
fn columns(crate_name: &syn::Path, columns: &[Column], input: bool) -> Columns {
    let mut texts = String::new();
    let mut more = Vec::new();
    for (index, column) in columns.iter().enumerate() {
        texts.push_str(&column.texts);
        if let Some(entry) = &column.more {
            more.push(quote!((#index, #entry)));
        }
    }
    Columns {
        crate_name: crate_name.clone(),
        input,
        texts,
        types: columns.iter().map(|column| column.ty.clone()).collect(),
        more,
    }
}

/// The fields of a type in a table, or the values of an enum.
#[derive(Clone)]
pub enum FieldTable {
    Columns(Columns),
    Other(TokenStream),
}

impl ToTokens for FieldTable {
    fn to_tokens(&self, tokens: &mut TokenStream) {
        match self {
            Self::Columns(columns) => {
                let crate_name = &columns.crate_name;
                tokens.extend(if columns.input {
                    quote!(#crate_name::__private::InputFields::Described(#columns))
                } else {
                    quote!(#crate_name::__private::ObjectFields::Described(#columns))
                });
            }
            Self::Other(fields) => fields.to_tokens(tokens),
        }
    }
}

/// The table of the fields of an object.
pub fn described(crate_name: &syn::Path, fields: &[Column]) -> FieldTable {
    FieldTable::Columns(columns(crate_name, fields, false))
}

/// The same for an input object.
pub fn described_inputs(crate_name: &syn::Path, fields: &[Column]) -> FieldTable {
    FieldTable::Columns(columns(crate_name, fields, true))
}

/// The same for the fields of a `ComplexObject`, which are not a type of their own.
pub fn complex(crate_name: &syn::Path, fields: &[Column]) -> TokenStream {
    columns(crate_name, fields, false).to_token_stream()
}

/// An argument or a field of an input object, or `None` when it cannot be static.
/// `ty` is the type its `TYPE_REF` is taken from, already rewritten by
/// [`static_type`].
pub fn input_value(
    crate_name: &syn::Path,
    value: &InputValue<'_>,
    ty: &TokenStream,
    description: Option<&str>,
) -> Option<Column> {
    let InputParts {
        default_value,
        extra,
    } = input_parts(crate_name, value, ty)?;
    // Nearly every default is a literal, which goes in the texts. None is empty.
    let default = value.default.as_ref().and(value.default_text.as_ref());
    let default_value = default_value.filter(|_| default.is_none());
    let more = (extra.is_some() || default_value.is_some()).then(|| {
        let default_value = default_value.unwrap_or_else(|| opt_str(None));
        entry(
            quote!(#crate_name::__private::InputMore),
            &[("default_value", default_value), ("extra", opt_ref(extra))],
        )
    });
    let mut column = Column::new([Some(value.name), description], ty.clone(), more)?;
    push_text(&mut column.texts, default.map_or("", String::as_str));
    Some(column)
}

/// The `FieldExtra` of a field, and `None` in it if it is at its default. `None` when
/// it cannot be static.
pub fn field_extra(crate_name: &syn::Path, field: &Field<'_>) -> Option<Option<TokenStream>> {
    let Field {
        name: _,
        deprecation: dep,
        cache_control: cc,
        external,
        requires,
        provides,
        visible: vis,
        shareable,
        inaccessible,
        tags,
        override_from,
        requires_scopes,
        shared,
        unshared,
        federation,
    } = field;
    let cc = cache_control(crate_name, cc);
    let has_extra = !matches!(dep, args::Deprecation::NoDeprecated)
        || cc.is_some()
        || *external
        || requires.is_some()
        || provides.is_some()
        || has_visible(vis)
        || *shareable
        || *inaccessible
        || !tags.is_empty()
        || override_from.is_some()
        || !requires_scopes.is_empty()
        || *shared
        || unshared.is_some()
        || federation.is_set();
    if !has_extra {
        return Some(None);
    }
    let dep = deprecation(dep);
    let cc = cc.unwrap_or_else(|| opt_str(None));
    let requires = opt_str(*requires);
    let provides = opt_str(*provides);
    let vis = visible(vis)?;
    let tags = str_slice(tags);
    let override_from = opt_str(*override_from);
    let requires_scopes = str_slice(requires_scopes);
    let mut parts = vec![
        ("deprecation", dep),
        ("cache_control", cc),
        ("external", quote!(#external)),
        ("requires", requires),
        ("provides", provides),
        ("visible", vis),
        ("shareable", quote!(#shareable)),
        ("inaccessible", quote!(#inaccessible)),
        ("tags", tags),
        ("override_from", override_from),
        ("compute_complexity", opt_str(None)),
        ("requires_scopes", requires_scopes),
        ("federation", federation.slice(crate_name)),
    ];
    // A library from before these is not asked for them.
    if *shared {
        parts.push(("shared", quote!(true)));
    }
    if let Some(mark) = unshared {
        let part = match mark {
            Mark::Unshared => "unshared",
            Mark::Guarded => "guarded",
        };
        parts.push((part, quote!(true)));
    }
    let extra = quote!(#crate_name::__private::FieldExtra);
    Some(Some(entry(extra, &parts)))
}

/// A field, or `None` when it cannot be static. `ty` is already rewritten by
/// [`static_type`].
pub fn field(
    crate_name: &syn::Path,
    field: &Field<'_>,
    ty: &TokenStream,
    description: Option<&str>,
    args: &[Column],
) -> Option<Column> {
    let extra = field_extra(crate_name, field)?;
    let more = match (args, extra) {
        ([], None) => None,
        ([], Some(extra)) => Some(quote!(Extra(&#extra))),
        (args, extra) => {
            let args = columns(crate_name, args, true);
            Some(match extra {
                None => quote!(Args(#args)),
                Some(extra) => quote!(Both(#args, &#extra)),
            })
        }
    };
    let more = more.map(|more| quote!(#crate_name::__private::FieldMore::#more));
    Column::new([Some(field.name), description], ty.clone(), more)
}

/// The `TYPE_REF` of an object, or `None` when it cannot be static.
pub fn object(
    crate_name: &syn::Path,
    names: [&str; 2],
    description: Option<&str>,
    object: &Object<'_>,
    fields: &FieldTable,
    complex: Option<TokenStream>,
) -> Option<TokenStream> {
    let desc = object_desc(crate_name, names, description, object, fields, complex)?;
    Some(desc.type_ref(crate_name))
}

/// What its table has.
pub fn object_desc(
    crate_name: &syn::Path,
    names: [&str; 2],
    description: Option<&str>,
    object: &Object<'_>,
    fields: &FieldTable,
    complex: Option<TokenStream>,
) -> Option<Desc> {
    let Object {
        cache_control: cc,
        extends,
        shareable,
        resolvable,
        keys,
        visible: vis,
        inaccessible,
        interface_object,
        subscription,
        tags,
        requires_scopes,
        complex_unshared,
        federation,
    } = object;
    let more = complex.is_some()
        || *extends
        || *shareable
        || !resolvable
        || keys.is_some()
        || has_visible(vis)
        || *inaccessible
        || *interface_object
        || *subscription
        || !tags.is_empty()
        || !requires_scopes.is_empty()
        || federation.is_set();
    let cc = cache_control(crate_name, cc);
    if !more && cc.is_none() {
        return Some(Desc::new(
            crate_name,
            names,
            description,
            "Object",
            Some(fields),
            &[],
        ));
    }
    let complex = match complex {
        Some(complex) => quote!(::std::option::Option::Some(#complex)),
        None => quote!(::std::option::Option::None),
    };
    let cc = cc.unwrap_or_else(|| opt_str(None));
    let not_resolvable = !resolvable;
    let keys = opt_str(keys.as_deref());
    let vis = visible(vis)?;
    let tags = str_slice(tags);
    let requires_scopes = str_slice(requires_scopes);
    let mut parts = vec![
        ("complex", complex),
        ("cache_control", cc),
        ("extends", quote!(#extends)),
        ("shareable", quote!(#shareable)),
        ("not_resolvable", quote!(#not_resolvable)),
        ("keys", keys),
        ("visible", vis),
        ("inaccessible", quote!(#inaccessible)),
        ("interface_object", quote!(#interface_object)),
        ("subscription", quote!(#subscription)),
        ("tags", tags),
        ("requires_scopes", requires_scopes),
        ("federation", federation.slice(crate_name)),
    ];
    // Only a `ComplexObject` needs this.
    if let Some(mark) = complex_unshared {
        let part = match mark {
            Mark::Unshared => "complex_unshared",
            Mark::Guarded => "complex_guarded",
        };
        parts.push((part, quote!(true)));
    }
    Some(Desc::new(
        crate_name,
        names,
        description,
        "Object",
        Some(fields),
        &parts,
    ))
}

/// The references of these types, each of which has to be an `of`, as a slice.
fn type_refs(crate_name: &syn::Path, types: &[TokenStream], of: &str) -> TokenStream {
    if let Some(types) = tuple(crate_name, types).filter(|_| of == "OutputType") {
        return quote!(<#types as #crate_name::__private::OutputTypes>::LIST);
    }
    let of = Ident::new(of, Span::call_site());
    code!([crate_name, of; types] &[ #(<#types as #crate_name::#of>::TYPE_REF),* ])
}

/// The fields of an object that are those of others, `None` if one of these cannot be
/// named in a table.
pub fn merged(
    crate_name: &syn::Path,
    self_ty: &dyn ToTokens,
    members: &[impl ToTokens],
    of: &str,
) -> Option<FieldTable> {
    let members = members
        .iter()
        .map(|ty| static_type(ty, Some(self_ty)))
        .collect::<Option<Vec<_>>>()?;
    let members = type_refs(crate_name, &members, of);
    Some(FieldTable::Other(
        quote!(#crate_name::__private::ObjectFields::Merged(#members)),
    ))
}

/// The `TYPE_REF` of an input object, or `None` when it cannot be static.
pub fn input_object(
    crate_name: &syn::Path,
    names: [&str; 2],
    object: &InputObject<'_>,
    fields: &FieldTable,
) -> Option<TokenStream> {
    let desc = input_object_desc(crate_name, names, object, fields)?;
    Some(desc.type_ref(crate_name))
}

/// What its table has.
pub fn input_object_desc(
    crate_name: &syn::Path,
    names: [&str; 2],
    object: &InputObject<'_>,
    fields: &FieldTable,
) -> Option<Desc> {
    let description = doc_literal(object.attrs).ok()?;
    let (oneof, inaccessible) = (object.oneof, object.inaccessible);
    let plain = !(oneof || inaccessible || has_visible(object.visible)) && object.tags.is_empty();
    if plain {
        let description = description.as_deref();
        return Some(Desc::new(
            crate_name,
            names,
            description,
            "InputObject",
            Some(fields),
            &[],
        ));
    }
    Some(Desc::new(
        crate_name,
        names,
        description.as_deref(),
        "InputObject",
        Some(fields),
        &[
            ("oneof", quote!(#oneof)),
            ("visible", visible(object.visible)?),
            ("inaccessible", quote!(#inaccessible)),
            ("tags", str_slice(object.tags)),
        ],
    ))
}

/// What `expand` makes with a table for the type or, if a table cannot describe
/// it, with code. Hardly any type needs the code, and writing both for each and
/// dropping one is most of what a macro does.
pub fn table_or_code(
    expand: impl Fn(bool) -> GeneratorResult<Option<TokenStream>>,
) -> GeneratorResult<TokenStream> {
    match expand(true)? {
        Some(expanded) => Ok(expanded),
        None => Ok(expand(false)?.unwrap_or_default()),
    }
}

/// For a method that few crates call, such as the one that turns an input object
/// back into a value. A function that can be inlined is compiled where it is
/// called, and not at all if it is not.
pub fn lazily() -> TokenStream {
    quote!(#[inline])
}

/// What a type with parameters is called in Rust, for the error that says that two
/// types have the same name in the schema.
pub fn rust_name(ty: &TokenStream) -> String {
    ty.to_string().replace(' ', "")
}

/// The same for a type without them: the path to it, if it is in another module. `name` is
/// the last part of that.
pub fn path_name(ty: &Type, name: &str) -> String {
    match ty {
        Type::Path(ty) if ty.path.segments.len() > 1 => {
            let parts: Vec<_> = ty
                .path
                .segments
                .iter()
                .map(|it| it.ident.to_string())
                .collect();
            parts.join("::")
        }
        _ => name.to_owned(),
    }
}

/// The `TYPE_REF` of an object that registers itself in code.
pub fn object_ref(crate_name: &syn::Path) -> TokenStream {
    let create = quote!(<Self as #crate_name::OutputType>::create_type_info);
    code_ref(crate_name, &quote!(code_object(#create)))
}

/// The `TYPE_REF` of an interface or a union that registers itself in code.
/// `members` are the types that are in it.
pub fn one_of_ref(crate_name: &syn::Path, members: &[TokenStream]) -> TokenStream {
    let create = quote!(<Self as #crate_name::OutputType>::create_type_info);
    let members = type_refs(crate_name, members, "OutputType");
    let kind = quote!(&#crate_name::__private::TypeKind::OneOf(#members));
    code_ref(crate_name, &quote!(coded(#create, #kind)))
}

fn code_ref(crate_name: &syn::Path, table: &TokenStream) -> TokenStream {
    code! {[crate_name, table]
        #[doc(hidden)]
        const TYPE_REF: #crate_name::__private::TypeRef = #crate_name::__private::TypeRef::new(
            const { &#crate_name::__private::TypeTable::#table },
        );
    }
}

/// What `InputType` or `OutputType` says of the type itself: the table if there is
/// one, in which the library finds all of it, or its name and `code`, which is
/// `create_type_info`.
pub fn type_info(
    name: &TokenStream,
    table: Option<TokenStream>,
    code: impl FnOnce() -> TokenStream,
) -> TokenStream {
    table.unwrap_or_else(|| {
        let create = code();
        code! {[name, create]
            fn type_name() -> ::std::borrow::Cow<'static, ::std::primitive::str> {
                #name
            }

            #create
        }
    })
}

#[cfg(test)]
mod tests {
    use super::push_text;

    #[test]
    fn the_length_of_a_text_is_before_it() {
        let with_length = |length: usize| {
            let mut texts = String::new();
            push_text(&mut texts, &"x".repeat(length));
            texts.trim_end_matches('x').to_owned()
        };
        for (length, expected) in [
            (0, " "),
            (1, "!"),
            (94, "~"),
            (95, "\u{7f}"),
            (0xd7df, "\u{d7ff}"),
            (0xd7e0, "\u{e000}"),
            (0x10_f7de, "\u{10fffe}"),
            (0x10_f7df, "\u{10ffff} "),
            (0x10_f7e1, "\u{10ffff}\""),
        ] {
            assert_eq!(with_length(length), expected, "{length}");
        }
        let mut texts = String::new();
        for text in ["é", "", "a\0b"] {
            push_text(&mut texts, text);
        }
        assert_eq!(texts, "\"é #a\0b");
    }
}
