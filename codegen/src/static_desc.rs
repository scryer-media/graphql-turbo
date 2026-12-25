//! Helpers for the static type tables (`registry::TypeDesc`) the derives emit
//! for non-generic types. A type the tables cannot describe (generic, with
//! directives, flattened fields, docs from `include_str!` and the like) keeps
//! its generated `create_type_info`.

use proc_macro2::{Group, Span, TokenStream, TokenTree};
use quote::{ToTokens, quote};
use syn::{Attribute, Expr, ExprLit, Ident, Lit, Meta, Type};

use crate::{
    Mode,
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
        if matches!(
            &*value.to_string(),
            ":: std :: option :: Option :: None" | "false" | "& []"
        ) {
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

/// The constant pointing at a type's table: a static declared inside the
/// constant, so it needs no name of its own in the module.
pub fn type_ref_const(crate_name: &syn::Path, rust_name: &str, desc: TokenStream) -> TokenStream {
    quote! {
        #[doc(hidden)]
        const TYPE_REF: #crate_name::registry::TypeRef = {
            static DESC: #crate_name::registry::TypeRefKind = #crate_name::registry::TypeRefKind::Desc(
                #crate_name::registry::TypeDesc {
                    rust_typename: ::std::concat!(::std::module_path!(), "::", #rust_name),
                    #desc
                },
            );
            #crate_name::registry::TypeRef::new(&DESC)
        };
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
    let InputValue {
        name,
        default,
        default_text,
        deprecation: dep,
        visible: vis,
        inaccessible,
        tags,
        secret,
        pattern,
    } = value;
    let ty_ref = type_ref(crate_name, ty, true);
    let default_value = match default {
        Some(value) => {
            if mentions_self(value) {
                return None;
            }
            if let Some(text) = default_text {
                quote!(::std::option::Option::Some(#crate_name::registry::DefaultValue::Text(#text)))
            } else {
                quote! {
                    ::std::option::Option::Some(#crate_name::registry::DefaultValue::Code(
                        || #crate_name::registry::default_text::<#ty>(&#value)
                    ))
                }
            }
        }
        None => quote!(::std::option::Option::None),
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
        let extra = entry(
            quote!(#crate_name::registry::InputValueExtra),
            &[
                ("deprecation", dep),
                ("visible", vis),
                ("inaccessible", quote!(#inaccessible)),
                ("tags", tags),
                ("is_secret", quote!(#secret)),
                ("pattern", opt_str(*pattern)),
            ],
        );
        quote!(::std::option::Option::Some(&#extra))
    } else {
        quote!(::std::option::Option::None)
    };
    if !has_extra && default.is_none() && description != Some("") {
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
            ("default_value", default_value),
            ("extra", extra),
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

/// A `FieldDesc`, or `None` when it cannot be static. `ty` is already
/// rewritten by [`static_type`].
pub fn field(
    crate_name: &syn::Path,
    field: &Field<'_>,
    ty: &TokenStream,
    description: Option<&str>,
    args: &[TokenStream],
) -> Option<TokenStream> {
    let Field {
        name,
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
    let ty_ref = type_ref(crate_name, ty, false);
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
    let extra = if has_extra {
        let dep = deprecation(dep);
        let cc = cc.unwrap_or_else(|| opt_str(None));
        let requires = opt_str(*requires);
        let provides = opt_str(*provides);
        let vis = visible(vis)?;
        let tags = str_slice(tags);
        let override_from = opt_str(*override_from);
        let requires_scopes = str_slice(requires_scopes);
        let extra = entry(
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
        );
        quote!(::std::option::Option::Some(&#extra))
    } else {
        quote!(::std::option::Option::None)
    };
    if !has_extra && args.is_empty() && description != Some("") {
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
            ("extra", extra),
        ],
    ))
}

/// The fields of a `TypeDesc` for an object (all but `rust_typename`).
pub fn object(
    crate_name: &syn::Path,
    name: &str,
    description: Option<&str>,
    object: &Object<'_>,
    fields: &[TokenStream],
    complex: Option<TokenStream>,
) -> Option<TokenStream> {
    let Object {
        cache_control: cc,
        extends,
        shareable,
        resolvable,
        keys,
        visible: vis,
        inaccessible,
        interface_object,
        tags,
        requires_scopes,
    } = object;
    let description = opt_str(description);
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
    let desc = entry(
        quote!(#crate_name::registry::ObjectDesc),
        &[
            ("fields", quote!(&[ #(#fields),* ])),
            ("complex", complex),
            ("cache_control", cc),
            ("extends", quote!(#extends)),
            ("shareable", quote!(#shareable)),
            ("not_resolvable", quote!(#not_resolvable)),
            ("keys", keys),
            ("visible", vis),
            ("inaccessible", quote!(#inaccessible)),
            ("interface_object", quote!(#interface_object)),
            ("tags", tags),
            ("requires_scopes", requires_scopes),
        ],
    );
    let qualified = format!("{name}!");
    Some(quote! {
        qualified: #qualified,
        description: #description,
        kind: #crate_name::registry::TypeDescKind::Object(#desc),
    })
}

/// The `TYPE_REF` of an input object, or `None` when it cannot be static.
pub fn input_object(
    crate_name: &syn::Path,
    rust_name: &str,
    name: &str,
    object: &InputObject<'_>,
    fields: &[TokenStream],
) -> Option<TokenStream> {
    let description = opt_str(doc_literal(object.attrs).ok()?.as_deref());
    let (oneof, inaccessible) = (object.oneof, object.inaccessible);
    let desc = entry(
        quote!(#crate_name::registry::InputObjectDesc),
        &[
            ("fields", quote!(&[ #(#fields),* ])),
            ("oneof", quote!(#oneof)),
            ("visible", visible(object.visible)?),
            ("inaccessible", quote!(#inaccessible)),
            ("tags", str_slice(object.tags)),
        ],
    );
    let qualified = format!("{name}!");
    Some(type_ref_const(
        crate_name,
        rust_name,
        quote! {
            qualified: #qualified,
            description: #description,
            kind: #crate_name::registry::TypeDescKind::InputObject(#desc),
        },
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

/// `create_type_info` for a type with a table.
fn create_type_info(crate_name: &syn::Path, trait_name: &TokenStream) -> TokenStream {
    let lazily = lazily();
    quote! {
        #lazily
        fn create_type_info(registry: &mut #crate_name::registry::Registry) -> #crate_name::registry::Text {
            registry.create_type_by_ref(<Self as #crate_name::#trait_name>::TYPE_REF)
        }
    }
}

/// What `trait_name`, `InputType` or `OutputType`, says of the type itself: the
/// table if there is one and `code`, which is `create_type_info`, if not. The
/// library finds all of it in the table without `resolvers`.
pub fn type_info(
    crate_name: &syn::Path,
    mode: Mode,
    trait_name: TokenStream,
    name: &TokenStream,
    table: Option<TokenStream>,
    code: impl FnOnce() -> TokenStream,
) -> TokenStream {
    if mode == Mode::SchemaOnly && table.is_some() {
        return quote!(#table);
    }
    let create = match table {
        Some(_) => create_type_info(crate_name, &trait_name),
        None => code(),
    };
    let lazily = lazily();
    quote! {
        #lazily
        fn type_name() -> ::std::borrow::Cow<'static, ::std::primitive::str> {
            #name
        }

        #table

        #create
    }
}
