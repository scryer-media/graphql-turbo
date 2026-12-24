//! Helpers for the static type tables (`registry::TypeDesc`) the derives emit
//! for non-generic types. A type the tables cannot describe (generic, with
//! directives, flattened fields, docs from `include_str!` and the like) keeps
//! its generated `create_type_info`.

use proc_macro2::{Span, TokenStream, TokenTree};
use quote::quote;
use syn::{Attribute, Expr, ExprLit, Lifetime, Lit, Meta, Type, visit_mut::VisitMut};

use crate::args::{self, CacheControl};

/// The arguments of a field: `InputValueDesc`s, or `None` when one cannot be
/// static. Each comes with its GraphQL name.
pub fn args<'a>(
    crate_name: &syn::Path,
    self_ty: Option<&Type>,
    args: impl IntoIterator<Item = (String, &'a Type, &'a args::Argument)>,
) -> Option<Vec<TokenStream>> {
    args.into_iter()
        .map(|(name, ty, arg)| {
            if !arg.directives.is_empty() {
                return None;
            }
            let ty = static_type(ty, self_ty)?;
            let default = crate::utils::generate_default(&arg.default, &arg.default_with).ok()?;
            input_value(
                crate_name,
                &InputValue {
                    name: &name,
                    description: arg.desc.as_deref(),
                    ty: &ty,
                    default,
                    deprecation: &arg.deprecation,
                    visible: &arg.visible,
                    inaccessible: arg.inaccessible,
                    tags: &arg.tags,
                    secret: arg.secret,
                },
            )
        })
        .collect()
}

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

/// Rewrites a field's type for use in a static: every named lifetime becomes
/// `'static` and `Self` becomes the type itself. `None` when the type cannot
/// be named there (`impl Trait`, `_`, `Self::Assoc` and the like).
pub fn static_type(ty: &Type, self_ty: Option<&Type>) -> Option<Type> {
    struct Rewrite<'a> {
        self_ty: Option<&'a Type>,
        ok: bool,
    }

    impl VisitMut for Rewrite<'_> {
        fn visit_lifetime_mut(&mut self, lifetime: &mut Lifetime) {
            *lifetime = Lifetime::new("'static", Span::call_site());
        }

        fn visit_type_mut(&mut self, ty: &mut Type) {
            match ty {
                Type::ImplTrait(_) | Type::Infer(_) | Type::Macro(_) | Type::Verbatim(_) => {
                    self.ok = false;
                }
                Type::Path(path)
                    if path.qself.is_none()
                        && path
                            .path
                            .segments
                            .first()
                            .is_some_and(|s| s.ident == "Self") =>
                {
                    match self.self_ty {
                        Some(self_ty) if path.path.segments.len() == 1 => {
                            *ty = self_ty.clone();
                        }
                        _ => self.ok = false,
                    }
                }
                _ => syn::visit_mut::visit_type_mut(self, ty),
            }
        }
    }

    let mut ty = ty.clone();
    let mut rewrite = Rewrite { self_ty, ok: true };
    rewrite.visit_type_mut(&mut ty);
    rewrite.ok.then_some(ty)
}

/// Whether tokens mention `Self`, which a static cannot name.
pub fn mentions_self(tokens: &TokenStream) -> bool {
    tokens.clone().into_iter().any(|tree| match tree {
        TokenTree::Ident(ident) => ident == "Self",
        TokenTree::Group(group) => mentions_self(&group.stream()),
        _ => false,
    })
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

pub fn cache_control(crate_name: &syn::Path, cache_control: &CacheControl) -> TokenStream {
    let public = cache_control.is_public();
    let max_age = if cache_control.no_cache {
        -1
    } else {
        cache_control.max_age as i32
    };
    quote!(#crate_name::CacheControl { public: #public, max_age: #max_age })
}

/// A `visible` function for a static: `None` when its path mentions `Self`.
pub fn visible(visible: &Option<args::Visible>) -> Option<TokenStream> {
    let tokens = crate::utils::visible_fn(visible);
    (!mentions_self(&tokens)).then_some(tokens)
}

/// `TypeRef` of a type as an output or input type.
pub fn type_ref(crate_name: &syn::Path, ty: &Type, input: bool) -> TokenStream {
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
            #crate_name::registry::TypeRef::new(&raw const DESC)
        };
    }
}

/// One argument or input field, from what the derive parsed.
pub struct InputValue<'a> {
    pub name: &'a str,
    pub description: Option<&'a str>,
    pub ty: &'a Type,
    pub default: Option<TokenStream>,
    pub deprecation: &'a args::Deprecation,
    pub visible: &'a Option<args::Visible>,
    pub inaccessible: bool,
    pub tags: &'a [String],
    pub secret: bool,
}

/// An `InputValueDesc`, or `None` when it cannot be static. `ty` is the type
/// its `TYPE_REF` is taken from, already rewritten by [`static_type`].
pub fn input_value(crate_name: &syn::Path, value: &InputValue<'_>) -> Option<TokenStream> {
    let InputValue {
        name,
        description,
        ty,
        default,
        deprecation: dep,
        visible: vis,
        inaccessible,
        tags,
        secret,
    } = value;
    let ty_ref = type_ref(crate_name, ty, true);
    let description = opt_str(*description);
    let default_value = match default {
        Some(value) => {
            if mentions_self(value) {
                return None;
            }
            quote! {
                ::std::option::Option::Some(|| ::std::string::ToString::to_string(
                    &<#ty as #crate_name::InputType>::to_value(&#value)
                ))
            }
        }
        None => quote!(::std::option::Option::None),
    };
    let has_extra = !matches!(dep, args::Deprecation::NoDeprecated)
        || !matches!(vis, None | Some(args::Visible::None))
        || *inaccessible
        || !tags.is_empty()
        || *secret;
    let extra = if has_extra {
        let dep = deprecation(dep);
        let vis = visible(vis)?;
        let tags = str_slice(tags);
        quote! {
            ::std::option::Option::Some(&#crate_name::registry::InputValueExtra {
                deprecation: #dep,
                visible: #vis,
                inaccessible: #inaccessible,
                tags: #tags,
                is_secret: #secret,
            })
        }
    } else {
        quote!(::std::option::Option::None)
    };
    Some(quote! {
        #crate_name::registry::InputValueDesc {
            name: #name,
            description: #description,
            ty: #ty_ref,
            default_value: #default_value,
            extra: #extra,
        }
    })
}

/// One output field, from what the derive parsed.
pub struct Field<'a> {
    pub name: &'a str,
    pub description: Option<&'a str>,
    pub ty: &'a Type,
    pub args: Vec<TokenStream>,
    pub deprecation: &'a args::Deprecation,
    pub cache_control: &'a CacheControl,
    pub external: bool,
    pub requires: Option<&'a str>,
    pub provides: Option<&'a str>,
    pub visible: &'a Option<args::Visible>,
    pub shareable: bool,
    pub inaccessible: bool,
    pub tags: &'a [String],
    pub override_from: Option<&'a str>,
    pub requires_scopes: &'a [String],
}

/// A `FieldDesc`, or `None` when it cannot be static. `ty` is already
/// rewritten by [`static_type`].
pub fn field(crate_name: &syn::Path, field: &Field<'_>) -> Option<TokenStream> {
    let Field {
        name,
        description,
        ty,
        args,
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
    let description = opt_str(*description);
    let has_cache_control = cc.no_cache || cc.max_age != 0 || !cc.is_public();
    let has_extra = !matches!(dep, args::Deprecation::NoDeprecated)
        || has_cache_control
        || *external
        || requires.is_some()
        || provides.is_some()
        || !matches!(vis, None | Some(args::Visible::None))
        || *shareable
        || *inaccessible
        || !tags.is_empty()
        || override_from.is_some()
        || !requires_scopes.is_empty();
    let extra = if has_extra {
        let dep = deprecation(dep);
        let cc = cache_control(crate_name, cc);
        let requires = opt_str(*requires);
        let provides = opt_str(*provides);
        let vis = visible(vis)?;
        let tags = str_slice(tags);
        let override_from = opt_str(*override_from);
        let requires_scopes = str_slice(requires_scopes);
        quote! {
            ::std::option::Option::Some(&#crate_name::registry::FieldExtra {
                deprecation: #dep,
                cache_control: #cc,
                external: #external,
                requires: #requires,
                provides: #provides,
                visible: #vis,
                shareable: #shareable,
                inaccessible: #inaccessible,
                tags: #tags,
                override_from: #override_from,
                compute_complexity: ::std::option::Option::None,
                requires_scopes: #requires_scopes,
            })
        }
    } else {
        quote!(::std::option::Option::None)
    };
    Some(quote! {
        #crate_name::registry::FieldDesc {
            name: #name,
            description: #description,
            ty: #ty_ref,
            args: &[ #(#args),* ],
            extra: #extra,
        }
    })
}

/// Object-level parts of an `ObjectDesc`.
pub struct Object<'a> {
    pub fields: Vec<TokenStream>,
    pub complex: Option<TokenStream>,
    pub cache_control: &'a CacheControl,
    pub extends: bool,
    pub shareable: bool,
    pub resolvable: bool,
    pub keys: Option<String>,
    pub visible: &'a Option<args::Visible>,
    pub inaccessible: bool,
    pub interface_object: bool,
    pub tags: &'a [String],
    pub requires_scopes: &'a [String],
}

/// The fields of a `TypeDesc` for an object (all but `rust_typename`).
pub fn object(
    crate_name: &syn::Path,
    name: &str,
    description: Option<&str>,
    object: &Object<'_>,
) -> Option<TokenStream> {
    let Object {
        fields,
        complex,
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
    let cc = cache_control(crate_name, cc);
    let keys = opt_str(keys.as_deref());
    let vis = visible(vis)?;
    let tags = str_slice(tags);
    let requires_scopes = str_slice(requires_scopes);
    Some(quote! {
        name: #name,
        description: #description,
        kind: #crate_name::registry::TypeDescKind::Object(#crate_name::registry::ObjectDesc {
            fields: &[ #(#fields),* ],
            complex: #complex,
            cache_control: #cc,
            extends: #extends,
            shareable: #shareable,
            resolvable: #resolvable,
            keys: #keys,
            visible: #vis,
            inaccessible: #inaccessible,
            interface_object: #interface_object,
            tags: #tags,
            requires_scopes: #requires_scopes,
        }),
    })
}

/// `create_type_info` for a type with a table.
pub fn create_type_info(crate_name: &syn::Path, trait_name: TokenStream) -> TokenStream {
    quote! {
        fn create_type_info(registry: &mut #crate_name::registry::Registry) -> ::std::string::String {
            registry.create_type_by_ref(<Self as #crate_name::#trait_name>::TYPE_REF)
        }
    }
}
