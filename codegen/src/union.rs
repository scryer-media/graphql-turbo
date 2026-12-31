// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use proc_macro2::TokenStream;
use quote::quote;
use syn::Error;

use crate::{
    Mode,
    args::{self, RenameTarget, TypeDirectiveLocation},
    assertion::{Also, Derived, TypeKind, assert_kind, parameters},
    code::code,
    entry::{About, calls},
    static_desc,
    utils::{
        GeneratorResult, Named, description_if_any, gen_directive_calls, get_crate_path,
        type_name_of, without_lifetimes,
    },
    variant::{check_unique, single_types},
};

pub fn generate(union_args: &args::Union, mode: Mode) -> GeneratorResult<TokenStream> {
    let mut expanded = expand(union_args, mode)?;
    let derived = Derived {
        crate_path: &union_args.crate_path,
        internal: union_args.internal,
        ident: &union_args.ident,
        generics: &union_args.generics,
        concretes: &union_args.concretes,
    };
    let for_input = union_args.for_input();
    expanded.extend(derived.assert_also(Also::Input, for_input));
    Ok(expanded)
}

fn expand(union_args: &args::Union, mode: Mode) -> GeneratorResult<TokenStream> {
    let crate_name = get_crate_path(&union_args.crate_path, union_args.internal);
    let ident = &union_args.ident;
    let type_params = union_args.generics.type_params().collect::<Vec<_>>();
    let (impl_generics, ty_generics, where_clause) = union_args.generics.split_for_impl();
    let parameters = parameters(&union_args.generics);
    let variants = single_types(&union_args.data, ident, "Union")?;
    check_unique(&variants)?;
    let mut type_into_impls = Vec::new();
    let type_name = union_args
        .name
        .clone()
        .unwrap_or_else(|| RenameTarget::Type.rename(ident.to_string()));
    let gql_typename = type_name_of(
        &crate_name,
        Named::ty(union_args.internal),
        union_args.name_type,
        &type_name,
        ident,
    )?;

    let inaccessible = union_args.inaccessible;
    let desc = description_if_any(&union_args.attrs)?;
    let directives = gen_directive_calls(
        &crate_name,
        &union_args.directives,
        TypeDirectiveLocation::Union,
    )?;

    let mut lazy_types = Vec::new();

    #[derive(Clone)]
    struct LazyType {
        ty: syn::Type,
        flatten: bool,
    }

    let mut views = Vec::new();

    for (variant, ty) in variants {
        let enum_name = &variant.ident;
        let kind = if variant.flatten {
            TypeKind::Union
        } else {
            TypeKind::Object
        };
        let assertion = assert_kind(&crate_name, &parameters, &without_lifetimes(ty), kind);
        type_into_impls.push(code! {[assertion, impl_generics, ty, ident, ty_generics, where_clause, enum_name]
            #assertion

            impl #impl_generics ::std::convert::From<#ty> for #ident #ty_generics #where_clause {
                fn from(obj: #ty) -> Self {
                    #ident::#enum_name(obj)
                }
            }
        });

        lazy_types.push(LazyType {
            ty: ty.clone(),
            flatten: variant.flatten,
        });

        views.push(code! {[ident, enum_name, crate_name]
            #ident::#enum_name(obj) => #crate_name::__private::Output::view(obj)
        });
    }

    if lazy_types.is_empty() {
        return Err(Error::new_spanned(
            ident,
            "A GraphQL Union type must include one or more unique member types.",
        )
        .into());
    }

    let mut about = About {
        description: desc,
        visible: &union_args.visible,
        inaccessible,
        tags: &union_args.tags,
        directives: &directives,
    }
    .build();
    about.extend(calls([(
        "federation",
        union_args.federation().value(&crate_name),
    )]));

    let registry_types = |lazy_types: Vec<LazyType>| {
        lazy_types
            .into_iter()
            .filter_map(|lazy| {
                let ty = lazy.ty;
                if !lazy.flatten {
                    Some(code! {[ty, crate_name]
                        <#ty as #crate_name::OutputType>::create_type_info(registry);
                    })
                } else {
                    None
                }
            })
            .collect::<Vec<_>>()
    };

    let possible_types = |lazy_types: Vec<LazyType>| {
        lazy_types.into_iter().map(|lazy| {
        let ty = lazy.ty;
        if !lazy.flatten {
            code! {[ty, crate_name]
                possible_types.insert(<#ty as #crate_name::OutputType>::type_name());
            }
        } else {
            code! {[crate_name, ty]
                if let ::std::option::Option::Some(#crate_name::__private::MetaType::Union { possible_types: possible_types2, .. }) =
                    registry.create_fake_output_type::<#ty>() {
                    ::std::iter::Extend::extend(&mut possible_types, possible_types2);
                }
            }
        }
    }).collect::<Vec<_>>()
    };

    let type_ref = |lazy_types: &[LazyType]| {
        let members: Vec<_> = lazy_types
            .iter()
            .map(|LazyType { ty, .. }| quote!(#ty))
            .collect();
        static_desc::one_of_ref(&crate_name, &members)
    };

    let static_desc = (union_args.generics.params.is_empty()
        && directives.is_empty()
        && union_args.concretes.is_empty()
        && !union_args.name_type
        && lazy_types.iter().all(|lazy| !lazy.flatten))
    .then(|| {
        let members = lazy_types
            .iter()
            .map(|lazy| {
                let ty = static_desc::static_type(&lazy.ty, Some(ident))?;
                Some(static_desc::type_ref(&crate_name, &ty, false))
            })
            .collect::<Option<Vec<_>>>()?;
        let description = static_desc::doc_literal(&union_args.attrs).ok()?;
        let visible = static_desc::visible(&union_args.visible)?;
        let tags = static_desc::str_slice(&union_args.tags);
        let federation = union_args.federation().slice(&crate_name);
        Some(
            static_desc::Desc::new(
                &crate_name,
                [&ident.to_string(), &type_name],
                description.as_deref(),
                "Union",
                None,
                &[
                    ("possible_types", quote!(&[ #(#members),* ])),
                    ("visible", quote!(#visible)),
                    ("inaccessible", quote!(#inaccessible)),
                    ("tags", quote!(#tags)),
                    ("federation", federation),
                ],
            )
            .type_ref(&crate_name),
        )
    })
    .flatten();

    // Without resolvers no value is made or looked at.
    let view = (mode == Mode::Full).then(|| {
        code! {[crate_name; views]
            fn view(&self) -> #crate_name::__private::View<'_> {
                match self { #(#views),* }
            }
        }
    });
    if mode == Mode::SchemaOnly {
        type_into_impls.clear();
    }

    let expanded = if union_args.concretes.is_empty() {
        let registry_types = registry_types(lazy_types.clone());
        let possible_types = possible_types(lazy_types.clone());
        let type_ref = type_ref(&lazy_types);
        let type_info = static_desc::type_info(&gql_typename, static_desc, || {
            code! {[type_ref, crate_name, gql_typename, about; registry_types, possible_types]
                    #type_ref

                    fn create_type_info(registry: &mut #crate_name::__private::Registry) -> #crate_name::__private::Text {
                        registry.create_output_type::<Self, _>(#crate_name::__private::MetaTypeId::Union, |registry| {
                            #(#registry_types)*

                            #crate_name::__private::UnionBuilder::new(
                                #gql_typename,
                                {
                                    let mut possible_types = #crate_name::__private::set();
                                    #(#possible_types)*
                                    possible_types
                                },
                            )
                            #about
                            .build()
                        })
                    }
            }
        });

        code! {[impl_generics, crate_name, ident, ty_generics, where_clause, view, type_info; type_into_impls]
            #(#type_into_impls)*

            impl #impl_generics #crate_name::__private::Output for #ident #ty_generics #where_clause {
                #view
            }

            impl #impl_generics #crate_name::OutputType for #ident #ty_generics #where_clause {
                #type_info
            }

            impl #impl_generics #crate_name::UnionType for #ident #ty_generics #where_clause {}
        }
    } else {
        let mut code = Vec::new();

        let lifetimes: Vec<_> = union_args.generics.lifetimes().collect();

        let type_lifetimes = if !lifetimes.is_empty() {
            Some(quote!(#(#lifetimes,)*))
        } else {
            None
        };

        for concrete in &union_args.concretes {
            let gql_typename = &concrete.name;
            Named::Type.check(gql_typename, ident)?;
            let params = &concrete.params.0;
            let concrete_type = quote! { #ident<#type_lifetimes #(#params),*> };

            let def_bounds = if !lifetimes.is_empty() || !concrete.bounds.0.is_empty() {
                let bounds = lifetimes
                    .iter()
                    .map(|l| quote!(#l))
                    .chain(concrete.bounds.0.iter().map(|b| quote!(#b)));
                Some(quote!(<#(#bounds),*>))
            } else {
                None
            };

            let given = |path: &syn::Path| {
                let first = &path.segments.first()?.ident;
                let at = type_params.iter().position(|param| param.ident == *first)?;
                params.get(at)
            };
            let mut lazy_types = lazy_types.clone();
            for lazy in &mut lazy_types {
                let ty = &mut lazy.ty;
                let refused = "A member of a union with type parameters is a type with a name.";
                let refused = Error::new_spanned(&*ty, refused);
                let syn::Type::Path(path) = ty else {
                    return Err(refused.into());
                };
                let whole = given(&path.path).filter(|_| path.path.segments.len() == 1);
                match path
                    .path
                    .segments
                    .last_mut()
                    .map(|last| &mut last.arguments)
                {
                    Some(syn::PathArguments::None) => {
                        if let Some(param) = whole {
                            *ty = syn::Type::Path(syn::TypePath {
                                attrs: Vec::new(),
                                qself: None,
                                path: param.clone(),
                            });
                        }
                    }
                    Some(syn::PathArguments::AngleBracketed(inner)) => {
                        for arg in &mut inner.args {
                            let (syn::GenericArgument::Type(ty)
                            | syn::GenericArgument::AssocType(syn::AssocType { ty, .. })) = arg
                            else {
                                continue;
                            };
                            // A parameter stands for the type that is given for it.
                            if let syn::Type::Path(path) = ty
                                && let Some(param) = given(&path.path)
                            {
                                *ty = syn::Type::Path(syn::TypePath {
                                    attrs: Vec::new(),
                                    qself: None,
                                    path: param.clone(),
                                });
                            }
                        }
                    }
                    _ => return Err(refused.into()),
                }
            }

            let registry_types = registry_types(lazy_types.clone());
            let possible_types = possible_types(lazy_types.clone());
            let type_ref = type_ref(&lazy_types);

            let expanded = code! {[def_bounds, crate_name, concrete_type, view, type_ref, gql_typename, about; registry_types, possible_types]
                impl #def_bounds #crate_name::__private::Output for #concrete_type {
                    #view
                }

                impl #def_bounds #crate_name::OutputType for #concrete_type {
                    #type_ref

                    fn type_name() -> ::std::borrow::Cow<'static, ::std::primitive::str> {
                        ::std::borrow::Cow::Borrowed(#gql_typename)
                    }

                    fn create_type_info(registry: &mut #crate_name::__private::Registry) -> #crate_name::__private::Text {
                        registry.create_output_type::<Self, _>(#crate_name::__private::MetaTypeId::Union, |registry| {
                            #(#registry_types)*

                            #crate_name::__private::UnionBuilder::new(
                                ::std::borrow::Cow::Borrowed(#gql_typename),
                                {
                                    let mut possible_types = #crate_name::__private::set();
                                    #(#possible_types)*
                                    possible_types
                                },
                            )
                            #about
                            .build()
                        })
                    }
                }

                impl #def_bounds #crate_name::UnionType for #concrete_type {}
            };
            code.push(expanded);
        }

        quote!(#(#code)*)
    };

    Ok(expanded)
}
