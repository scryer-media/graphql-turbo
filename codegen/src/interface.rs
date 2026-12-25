use std::collections::HashSet;

use crate::attrs::{Data, Style};
use proc_macro2::{Ident, Span, TokenStream};
use quote::{ToTokens, quote};
use syn::{Error, Type};

use crate::{
    Mode,
    args::{self, InterfaceField, RenameRuleExt, RenameTarget, TypeDirectiveLocation},
    assertion::{TypeKind, assert_kind},
    entry::{Field, FieldCode, InputMap, InputValue},
    output_type::OutputType,
    schema_only,
    utils::{
        GeneratorResult, description, gen_directive_calls, generate_default, get_crate_path, texts,
        type_name_of, visible_fn, without_lifetimes,
    },
};

pub fn generate(interface_args: &args::Interface, mode: Mode) -> GeneratorResult<TokenStream> {
    let crate_name = get_crate_path(&interface_args.crate_path, interface_args.internal);
    let ident = &interface_args.ident;
    let type_params = interface_args.generics.type_params().collect::<Vec<_>>();
    let (impl_generics, ty_generics, where_clause) = interface_args.generics.split_for_impl();

    let type_params_with_bounds: Vec<TokenStream> = type_params
        .iter()
        .map(|tp| {
            let ident = &tp.ident;
            let existing_bounds = &tp.bounds;

            let where_bounds: Vec<_> = interface_args
                .generics
                .where_clause
                .iter()
                .flat_map(|wc| &wc.predicates)
                .filter_map(|pred| {
                    if let syn::WherePredicate::Type(pt) = pred
                        && let syn::Type::Path(type_path) = &pt.bounded_ty
                        && type_path.path.is_ident(ident)
                    {
                        return Some(&pt.bounds);
                    }
                    None
                })
                .flatten()
                .collect();

            if existing_bounds.is_empty() && where_bounds.is_empty() {
                quote!(#ident)
            } else if where_bounds.is_empty() {
                quote!(#tp)
            } else if existing_bounds.is_empty() {
                quote!(#ident: #(#where_bounds)+*)
            } else {
                quote!(#ident: #existing_bounds #(+ #where_bounds)*)
            }
        })
        .collect();

    let s = match &interface_args.data {
        Data::Enum(s) => s,
        _ => {
            return Err(
                Error::new_spanned(ident, "Interface can only be applied to an enum.").into(),
            );
        }
    };
    let extends = interface_args.extends;
    let mut enum_names = Vec::new();
    let mut enum_items = HashSet::new();
    let mut type_into_impls = Vec::new();
    let inaccessible = interface_args.inaccessible;
    let tags = texts(&interface_args.tags);
    let requires_scopes = texts(&interface_args.requires_scopes);

    let directives = gen_directive_calls(
        &crate_name,
        &interface_args.directives,
        TypeDirectiveLocation::Interface,
    );
    let type_name = interface_args
        .name
        .clone()
        .unwrap_or_else(|| RenameTarget::Type.rename(ident.to_string()));
    let gql_typename = type_name_of(&crate_name, interface_args.name_type, &type_name);

    let desc = description(&interface_args.attrs)?;

    let mut registry_types = Vec::new();
    let mut possible_types = Vec::new();
    let mut type_refs = Vec::new();
    let mut views = Vec::new();

    for variant in s {
        let enum_name = &variant.ident;
        let ty = match variant.fields.style {
            Style::Tuple if variant.fields.fields.len() == 1 => &variant.fields.fields[0],
            Style::Tuple => {
                return Err(Error::new_spanned(
                    enum_name,
                    "Only single value variants are supported",
                )
                .into());
            }
            Style::Unit => {
                return Err(
                    Error::new_spanned(enum_name, "Empty variants are not supported").into(),
                );
            }
            Style::Struct => {
                return Err(Error::new_spanned(
                    enum_name,
                    "Variants with named fields are not supported",
                )
                .into());
            }
        };

        if let Type::Path(p) = ty {
            // This validates that the field type wasn't already used
            if !enum_items.insert(quote!(#p).to_string()) {
                return Err(
                    Error::new_spanned(ty, "This type already used in another variant").into(),
                );
            }

            let assertion = assert_kind(
                &crate_name,
                &quote!(#(#type_params_with_bounds),*),
                &without_lifetimes(p),
                TypeKind::InterfaceMember,
            );

            type_into_impls.push(quote! {
                #assertion

                #[allow(clippy::all, clippy::pedantic)]
                impl #impl_generics ::std::convert::From<#p> for #ident #ty_generics #where_clause {
                    fn from(obj: #p) -> Self {
                        #ident::#enum_name(obj)
                    }
                }
            });
            enum_names.push(enum_name);

            registry_types.push(quote! {
                <#p as #crate_name::OutputType>::create_type_info(registry);
                registry.add_implements(<#p as #crate_name::OutputType>::type_name(), #gql_typename);
            });

            type_refs.push(quote!(<#p as #crate_name::OutputType>::TYPE_REF));

            possible_types.push(quote! {
                possible_types.insert(<#p as #crate_name::OutputType>::type_name());
            });

            views.push(quote! {
                #ident::#enum_name(obj) => #crate_name::resolver_utils::Output::view(obj)
            });
        } else {
            return Err(Error::new_spanned(ty, "Invalid type").into());
        }
    }

    let mut methods = Vec::new();
    let mut schema_fields = Vec::new();

    if interface_args.fields.is_empty() {
        return Err(Error::new_spanned(
            ident,
            "A GraphQL Interface type must define one or more fields.",
        )
        .into());
    }

    for InterfaceField {
        name,
        method,
        desc,
        ty,
        args,
        deprecation,
        external,
        provides,
        requires,
        visible,
        shareable,
        inaccessible,
        tags,
        override_from,
        directives,
        requires_scopes,
    } in &interface_args.fields
    {
        let (name, method_name) = if let Some(method) = method {
            (name.to_string(), Ident::new_raw(method, Span::call_site()))
        } else {
            let method_name = Ident::new_raw(name, Span::call_site());
            (
                interface_args
                    .rename_fields
                    .rename(name.as_ref(), RenameTarget::Field),
                method_name,
            )
        };
        let mut calls = Vec::new();
        let mut use_params = Vec::new();
        let mut decl_params = Vec::new();
        let mut schema_args = Vec::new();
        decl_params.push(quote! { ctx: &'ctx #crate_name::Context<'ctx> });
        use_params.push(quote! { ctx });

        for (i, arg) in args.iter().enumerate() {
            let ident = Ident::new(&format!("arg{}", i), Span::call_site());
            let ty = &arg.ty;
            decl_params.push(quote! { #ident: #ty });
            use_params.push(quote! { #ident });

            let name = interface_args
                .rename_args
                .rename(&arg.name, RenameTarget::Argument);
            let value = InputValue {
                name: &name,
                default: generate_default(&arg.default, &arg.default_with, ty)?,
                deprecation: &arg.deprecation,
                visible: &arg.visible,
                inaccessible: arg.inaccessible,
                tags: &arg.tags,
                secret: arg.secret,
                pattern: None,
            };
            schema_args.push(value.register(
                &crate_name,
                InputMap::Field,
                ty,
                arg.desc.as_ref().map(|desc| desc as &dyn ToTokens),
                &gen_directive_calls(
                    &crate_name,
                    &arg.directives,
                    TypeDirectiveLocation::ArgumentDefinition,
                ),
            ));
        }

        for enum_name in enum_names.iter().filter(|_| mode == Mode::Full) {
            calls.push(quote! {
                #ident::#enum_name(obj) => {
                    use #crate_name::resolver_utils::{FieldReturnResult as _, FieldReturnValue as _};
                    let value = obj.#method_name(#(#use_params),*).await;
                    (&value).field_return_kind().convert(value).map(::std::convert::Into::into)
                }
            });
        }

        let oty = OutputType::parse(ty)?;
        let ty = match oty {
            OutputType::Value(ty) => ty,
            OutputType::Result(ty) => ty,
        };
        let schema_ty = oty.value_type();

        let returned = quote!(#crate_name::Result<#ty>);
        methods.push(match mode {
            Mode::Full => quote! {
                #[allow(missing_docs)]
                #[inline]
                pub async fn #method_name<'ctx>(&self, #(#decl_params),*) -> #returned {
                    match self {
                        #(#calls,)*
                    }
                }
            },
            Mode::SchemaOnly => {
                let body = schema_only::refuse(&crate_name);
                quote! {
                    #[allow(missing_docs, unused)]
                    pub fn #method_name<'ctx>(&self, #(#decl_params),*) -> ::std::future::Ready<#returned> {
                        #body
                    }
                }
            }
        });

        let entry = Field {
            name: &name,
            deprecation,
            cache_control: &args::CacheControl::default(),
            external: *external,
            requires: requires.as_deref(),
            provides: provides.as_deref(),
            visible,
            shareable: *shareable,
            inaccessible: *inaccessible,
            tags,
            override_from: override_from.as_deref(),
            requires_scopes,
        };
        schema_fields.push(entry.register(
            &crate_name,
            &schema_ty,
            FieldCode {
                description: desc.as_ref().map(ToTokens::to_token_stream),
                args: &schema_args,
                directives: &gen_directive_calls(
                    &crate_name,
                    directives,
                    TypeDirectiveLocation::FieldDefinition,
                ),
                ..FieldCode::default()
            },
        ));
    }

    let visible = visible_fn(&interface_args.visible);
    let field_count = schema_fields.len();
    let view = match mode {
        Mode::Full => quote!(match self { #(#views),* }),
        Mode::SchemaOnly => quote!(#crate_name::resolver_utils::View::null()),
    };
    let expanded = quote! {
        #(#type_into_impls)*

        #[allow(clippy::all, clippy::pedantic)]
        impl #impl_generics #ident #ty_generics #where_clause {
            #(#methods)*
        }

        #[allow(clippy::all, clippy::pedantic)]
        impl #impl_generics #crate_name::resolver_utils::Output for #ident #ty_generics #where_clause {
            fn view(&self) -> #crate_name::resolver_utils::View<'_> {
                #view
            }
        }

        #[allow(clippy::all, clippy::pedantic)]
        impl #impl_generics #crate_name::OutputType for #ident #ty_generics #where_clause {
            #[doc(hidden)]
            const TYPE_REF: #crate_name::registry::TypeRef = #crate_name::registry::TypeRef::new(
                &#crate_name::registry::TypeRefKind::OneOf(
                    <Self as #crate_name::OutputType>::create_type_info,
                    &[ #(#type_refs),* ],
                ),
            );

            fn type_name() -> ::std::borrow::Cow<'static, ::std::primitive::str> {
                #gql_typename
            }

            fn create_type_info(registry: &mut #crate_name::registry::Registry) -> #crate_name::registry::Text {
                registry.create_output_type::<Self, _>(#crate_name::registry::MetaTypeId::Interface, |registry| {
                    #(#registry_types)*

                    #crate_name::registry::MetaType::Interface {
                        name: #gql_typename,
                        description: #desc,
                        fields: {
                            let mut fields = #crate_name::hash::map_for(#field_count);
                            #(#schema_fields)*
                            fields
                        },
                        possible_types: {
                            let mut possible_types = #crate_name::hash::set();
                            #(#possible_types)*
                            possible_types
                        },
                        extends: #extends,
                        keys: ::std::option::Option::None,
                        visible: #visible,
                        inaccessible: #inaccessible,
                        tags: ::std::vec![ #(#tags),* ],
                        rust_typename: ::std::option::Option::Some(::std::any::type_name::<Self>()),
                        directive_invocations: ::std::vec![ #(#directives),* ],
                        requires_scopes: ::std::vec![ #(#requires_scopes),* ],
                    }
                })
            }
        }

        impl #impl_generics #crate_name::InterfaceType for #ident #ty_generics #where_clause {}
    };
    Ok(expanded)
}
