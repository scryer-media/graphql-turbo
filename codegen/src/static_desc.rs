//! Helpers for the static type tables (`registry::TypeDesc`) the derives emit
//! for non-generic types. A type the tables cannot describe (generic, with
//! directives, flattened fields, docs from `include_str!` and the like) keeps
//! its generated `create_type_info`.

use proc_macro2::{Group, Span, TokenStream, TokenTree};
use quote::{ToTokens, quote};
use syn::{Attribute, Expr, ExprLit, Ident, Lit, Meta, Type};

use crate::{
    args::{self, CacheControl},
    entry::{Field, InputObject, InputValue, Object, has_visible},
    utils::{GeneratorResult, with_lifetimes},
};

/// The doc comment as one literal, trimmed exactly as `get_rustdoc` trims it
/// at run time. `Err` when a doc comes from a macro such as `include_str!`.
pub fn doc_literal(attrs: &[Attribute]) -> Result<Option<String>, ()> {
    let mut combined = String::new();
    let mut any = false;
    for attr in attrs {
        if let Meta::NameValue(nv) = &attr.meta
            && nv.path.is_ident("doc")
        {
            match &nv.value {
                Expr::Lit(ExprLit {
                    lit: Lit::Str(doc), ..
                }) => {
                    any = true;
                    combined += "\n";
                    combined += doc.value().trim();
                }
                Expr::Macro(_) => return Err(()),
                _ => (),
            }
        }
    }
    Ok(any.then(|| combined.trim().to_string()))
}

/// The tokens of a field's type for use in a static: every named lifetime
/// becomes `'static` and `Self` becomes the type itself. `None` when the type
/// cannot be named there (`impl Trait`, `_`, a macro, `Self::Assoc`).
pub fn static_type(ty: &Type, self_ty: Option<&Type>) -> Option<TokenStream> {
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

    let ty = with_lifetimes(ty.to_token_stream(), "static");
    rewrite(ty, &self_ty.map(ToTokens::to_token_stream))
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

/// Whether a part is what the `DEFAULT` of its type has.
fn is_default(value: &TokenStream) -> bool {
    matches!(
        &*value.to_string(),
        ":: std :: option :: Option :: None" | "false" | "& []"
    )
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
            quote!(::std::option::Option::Some(::std::option::Option::None))
        }
        args::Deprecation::Deprecated {
            reason: Some(reason),
        } => quote!(::std::option::Option::Some(::std::option::Option::Some(#reason))),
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
        .then(|| quote!(#crate_name::CacheControl { public: #public, max_age: #max_age }))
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

/// What a table says of a type.
pub struct Desc {
    /// The variant of `TypeDescKind`.
    kind: &'static str,
    rust_name: TokenStream,
    qualified: String,
    description: Option<String>,
    /// What the fields or the values are, if it has any.
    fields: Option<TokenStream>,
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
        fields: Option<&TokenStream>,
        parts: &[(&str, TokenStream)],
    ) -> Self {
        let all_default = parts.iter().all(|(_, value)| is_default(value));
        let of = Ident::new(&format!("{kind}Desc"), Span::call_site());
        let entry = entry(quote!(#crate_name::registry::#of), parts);
        Self {
            kind,
            rust_name: quote!(::std::concat!(::std::module_path!(), "::", #rust_name)),
            qualified: format!("{name}!"),
            description: description.map(str::to_owned),
            fields: fields.cloned(),
            more: (fields.is_none() || !all_default).then_some(entry),
        }
    }

    /// The first arguments of what makes a table, `None` if it is not for this.
    pub fn args(&self) -> Option<TokenStream> {
        let Self {
            rust_name,
            qualified,
            more,
            ..
        } = self;
        let description = self.description.as_deref();
        let more = match more {
            Some(more) => quote!(::std::option::Option::Some(const { &#more })),
            None => opt_str(None),
        };
        let is_there = description != Some("");
        let description = description.unwrap_or_default();
        is_there.then(|| quote!(#rust_name, #qualified, #description, #more))
    }

    /// The constant pointing at a type's table: a static declared inside the
    /// constant, so it needs no name of its own in the module.
    pub fn type_ref(&self, crate_name: &syn::Path) -> TokenStream {
        let Self {
            kind,
            rust_name,
            qualified,
            description,
            fields,
            more,
        } = self;
        let short = match *kind {
            "Object" => "object",
            "InputObject" => "input_object",
            _ => "enum_type",
        };
        let short = Ident::new(short, Span::call_site());
        let kind = Ident::new(kind, Span::call_site());
        let desc = match (fields, more, description.as_deref()) {
            (Some(fields), None, description) if description != Some("") => {
                let description = description.unwrap_or_default();
                quote! {
                    #crate_name::registry::TypeDesc::#short(#rust_name, #qualified, #description, #fields)
                }
            }
            (fields, more, description) => {
                let description = opt_str(description);
                let of = Ident::new(&format!("{kind}Desc"), Span::call_site());
                let kind = match (fields, more) {
                    (Some(fields), Some(more)) => quote!(#kind(#fields, &#more)),
                    (Some(fields), None) => {
                        quote!(#kind(#fields, &#crate_name::registry::#of::DEFAULT))
                    }
                    (None, more) => quote!(#kind(#more)),
                };
                quote! {
                    #crate_name::registry::TypeRefKind::Desc(#crate_name::registry::TypeDesc {
                        rust_typename: #rust_name,
                        qualified: #qualified,
                        description: #description,
                        kind: #crate_name::registry::TypeDescKind::#kind,
                    })
                }
            }
        };
        quote! {
            #[doc(hidden)]
            const TYPE_REF: #crate_name::registry::TypeRef = {
                static DESC: #crate_name::registry::TypeRefKind = #desc;
                #crate_name::registry::TypeRef::new(&DESC)
            };
        }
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
    value: &InputValue<'_>,
    ty: &TokenStream,
) -> Option<InputParts> {
    let InputValue {
        name: _,
        default,
        default_text,
        deprecation: dep,
        visible: vis,
        inaccessible,
        tags,
        secret,
        pattern,
    } = value;
    let default_value = match default {
        Some(value) => {
            if mentions_self(value) {
                return None;
            }
            Some(if let Some(text) = default_text {
                quote!(::std::option::Option::Some(#crate_name::registry::DefaultValue::Text(#text)))
            } else {
                quote! {
                    ::std::option::Option::Some(#crate_name::registry::DefaultValue::Code(
                        || #crate_name::registry::default_text::<#ty>(&#value)
                    ))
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
        || pattern.is_some();
    let extra = if has_extra {
        let dep = deprecation(dep);
        let vis = visible(vis)?;
        let tags = str_slice(tags);
        Some(entry(
            quote!(#crate_name::registry::InputValueExtra),
            &[
                ("deprecation", dep),
                ("visible", vis),
                ("inaccessible", quote!(#inaccessible)),
                ("tags", tags),
                ("is_secret", quote!(#secret)),
                ("pattern", opt_str(*pattern)),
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

/// An `InputValueDesc`, or `None` when it cannot be static. `ty` is the type
/// its `TYPE_REF` is taken from, already rewritten by [`static_type`].
pub fn input_value(
    crate_name: &syn::Path,
    value: &InputValue<'_>,
    ty: &TokenStream,
    description: Option<&str>,
) -> Option<TokenStream> {
    let name = value.name;
    let ty_ref = type_ref(crate_name, ty, true);
    let InputParts {
        default_value,
        extra,
    } = input_parts(crate_name, value, ty)?;
    if extra.is_none() && default_value.is_none() && description != Some("") {
        return Some(plain_entry(
            quote!(#crate_name::registry::input_value),
            name,
            description,
            Some(ty_ref),
        ));
    }
    let description = opt_str(description);
    Some(entry(
        quote!(#crate_name::registry::InputValueDesc),
        &[
            ("name", quote!(#name)),
            ("description", description),
            ("ty", ty_ref),
            (
                "default_value",
                default_value.unwrap_or_else(|| opt_str(None)),
            ),
            ("extra", opt_ref(extra)),
        ],
    ))
}

/// An entry that has a name, a description and maybe a type and nothing else, made
/// by a function: one call costs the compiler less than a struct that takes what
/// it leaves out from another. Every other entry is written by [`entry`].
pub fn plain_entry(
    function: TokenStream,
    name: &str,
    description: Option<&str>,
    ty: Option<TokenStream>,
) -> TokenStream {
    let description = description.unwrap_or_default();
    match ty {
        Some(ty) => quote!(#function(#name, #description, #ty)),
        None => quote!(#function(#name, #description)),
    }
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
        || !requires_scopes.is_empty();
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
    Some(Some(entry(
        quote!(#crate_name::registry::FieldExtra),
        &[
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
        ],
    )))
}

/// A `FieldDesc`, or `None` when it cannot be static. `ty` is already
/// rewritten by [`static_type`].
pub fn field(
    crate_name: &syn::Path,
    field: &Field<'_>,
    ty: &TokenStream,
    description: Option<&str>,
    args: &[TokenStream],
) -> Option<TokenStream> {
    let name = field.name;
    let ty_ref = type_ref(crate_name, ty, false);
    let extra = field_extra(crate_name, field)?;
    if extra.is_none() && args.is_empty() && description != Some("") {
        return Some(plain_entry(
            quote!(#crate_name::registry::field),
            name,
            description,
            Some(ty_ref),
        ));
    }
    let description = opt_str(description);
    Some(entry(
        quote!(#crate_name::registry::FieldDesc),
        &[
            ("name", quote!(#name)),
            ("description", description),
            ("ty", ty_ref),
            ("args", quote!(&[ #(#args),* ])),
            ("extra", opt_ref(extra)),
        ],
    ))
}

/// The `TYPE_REF` of an object, or `None` when it cannot be static.
pub fn object(
    crate_name: &syn::Path,
    names: [&str; 2],
    description: Option<&str>,
    object: &Object<'_>,
    fields: &TokenStream,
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
    fields: &TokenStream,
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
    } = object;
    let complex = match complex {
        Some(complex) => quote!(::std::option::Option::Some(#complex)),
        None => quote!(::std::option::Option::None),
    };
    let cc = cache_control(crate_name, cc).unwrap_or_else(|| opt_str(None));
    let not_resolvable = !resolvable;
    let keys = opt_str(keys.as_deref());
    let vis = visible(vis)?;
    let tags = str_slice(tags);
    let requires_scopes = str_slice(requires_scopes);
    Some(Desc::new(
        crate_name,
        names,
        description,
        "Object",
        Some(fields),
        &[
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
        ],
    ))
}

/// The fields of an object that are those of others, `None` if one of these cannot be
/// named in a table.
pub fn merged(
    crate_name: &syn::Path,
    self_ty: &Type,
    members: &[&Type],
    of: &TokenStream,
) -> Option<TokenStream> {
    let members = members
        .iter()
        .map(|ty| {
            let ty = static_type(ty, Some(self_ty))?;
            Some(quote!(<#ty as #crate_name::#of>::TYPE_REF))
        })
        .collect::<Option<Vec<_>>>()?;
    Some(quote!(#crate_name::registry::ObjectFields::Merged(&[ #(#members),* ])))
}

/// The `TYPE_REF` of an input object, or `None` when it cannot be static.
pub fn input_object(
    crate_name: &syn::Path,
    names: [&str; 2],
    object: &InputObject<'_>,
    fields: &TokenStream,
) -> Option<TokenStream> {
    let desc = input_object_desc(crate_name, names, object, fields)?;
    Some(desc.type_ref(crate_name))
}

/// What its table has.
pub fn input_object_desc(
    crate_name: &syn::Path,
    names: [&str; 2],
    object: &InputObject<'_>,
    fields: &TokenStream,
) -> Option<Desc> {
    let description = doc_literal(object.attrs).ok()?;
    let (oneof, inaccessible) = (object.oneof, object.inaccessible);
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

/// The `TYPE_REF` of an object that registers itself in code.
pub fn object_ref(crate_name: &syn::Path) -> TokenStream {
    code_ref(crate_name, &quote!(Object), None)
}

/// The `TYPE_REF` of an interface or a union that registers itself in code.
/// `members` are the references of what is in it.
pub fn one_of_ref(crate_name: &syn::Path, members: &[TokenStream]) -> TokenStream {
    code_ref(crate_name, &quote!(OneOf), Some(quote!(&[ #(#members),* ])))
}

fn code_ref(
    crate_name: &syn::Path,
    kind: &TokenStream,
    members: Option<TokenStream>,
) -> TokenStream {
    let create = quote!(<Self as #crate_name::OutputType>::create_type_info);
    let members = members.map(|members| quote!(, #members));
    quote! {
        #[doc(hidden)]
        const TYPE_REF: #crate_name::registry::TypeRef = #crate_name::registry::TypeRef::new(
            &#crate_name::registry::TypeRefKind::#kind(#create #members),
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
        quote! {
            fn type_name() -> ::std::borrow::Cow<'static, ::std::primitive::str> {
                #name
            }

            #create
        }
    })
}
