use std::collections::HashSet;

use crate::attrs::{Data, Style};
use proc_macro2::{Ident, Span, TokenStream};
use quote::{ToTokens, quote};
use syn::{Error, Type, spanned::Spanned};

use crate::{
    Mode,
    args::{self, InterfaceField, RenameRuleExt, RenameTarget, TypeDirectiveLocation},
    assertion::{Also, Derived, TypeKind, assert_kind},
    code::code,
    entry::{Field, FieldCode, InputMap, InputValue},
    output_type::OutputType,
    static_desc,
    utils::{
        GeneratorResult, Names, at, default_text, description, gen_directive_calls,
        generate_default, get_crate_path, schema_type, texts, type_name_of, visible_fn,
        without_lifetimes,
    },
};

pub fn generate(interface_args: &args::Interface, mode: Mode) -> GeneratorResult<TokenStream> {
    let mut expanded = expand(interface_args, mode)?;
    let derived = Derived {
        crate_path: &interface_args.crate_path,
        internal: interface_args.internal,
        ident: &interface_args.ident,
        generics: &interface_args.generics,
        concretes: &[],
    };
    let for_input = interface_args.for_input();
    expanded.extend(derived.assert_also(Also::Input, for_input));
    Ok(expanded)
}

fn expand(interface_args: &args::Interface, mode: Mode) -> GeneratorResult<TokenStream> {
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
    let mut members = Vec::new();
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

        if let Type::Path(p) = ty.parsed() {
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

            type_into_impls.push(code! {[assertion, impl_generics, p, ident, ty_generics, where_clause, enum_name]
                #assertion

                impl #impl_generics ::std::convert::From<#p> for #ident #ty_generics #where_clause {
                    fn from(obj: #p) -> Self {
                        #ident::#enum_name(obj)
                    }
                }
            });
            enum_names.push((enum_name, at(p.span())));

            registry_types.push(code! {[p, crate_name, gql_typename]
                <#p as #crate_name::OutputType>::create_type_info(registry);
                registry.add_implements(<#p as #crate_name::OutputType>::type_name(), #gql_typename);
            });

            members.push(quote!(#p));

            possible_types.push(code! {[p, crate_name]
                possible_types.insert(<#p as #crate_name::OutputType>::type_name());
            });

            views.push(code! {[ident, enum_name, crate_name]
                #ident::#enum_name(obj) => #crate_name::resolver_utils::Output::view(obj)
            });
        } else {
            return Err(Error::new_spanned(ty, "Invalid type").into());
        }
    }

    let mut methods = Vec::new();
    let mut schema_fields = Vec::new();
    let mut names = Names::of("a field");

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
        names.add(&name, ident)?;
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
                default_text: default_text(&arg.default, ty),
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
                &schema_type(ty),
                arg.desc.as_ref().map(|desc| desc as &dyn ToTokens),
                &gen_directive_calls(
                    &crate_name,
                    &arg.directives,
                    TypeDirectiveLocation::ArgumentDefinition,
                ),
            ));
        }

        for (enum_name, member) in enum_names.iter().filter(|_| mode == Mode::Full) {
            // Where the compiler says that a member has no method for a field.
            let mut method_name = method_name.clone();
            method_name.set_span(*member);
            calls.push(
                code! {[ident, enum_name, crate_name, method_name; use_params]
                    #ident::#enum_name(obj) => {
                        #crate_name::__returned!(obj.#method_name(#(#use_params),*).await)
                            .map(::std::convert::Into::into)
                    }
                },
            );
        }

        let oty = OutputType::parse(ty)?;
        let ty = match oty {
            OutputType::Value(ty) => ty,
            OutputType::Result(ty) => ty,
        };
        let schema_ty = oty.value_type();

        let returned = quote!(#crate_name::Result<#ty>);
        if mode == Mode::Full {
            methods.push(code! {[method_name, returned; decl_params, calls]
                #[doc = "The value of the field of the object that this is."]
                #[inline]
                pub async fn #method_name<'ctx>(&self, #(#decl_params),*) -> #returned {
                    match self {
                        #(#calls,)*
                    }
                }
            });
        }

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
    // Without resolvers no value is made or looked at.
    let view = (mode == Mode::Full).then(|| {
        code! {[crate_name; views]
            fn view(&self) -> #crate_name::resolver_utils::View<'_> {
                match self { #(#views),* }
            }
        }
    });
    if mode == Mode::SchemaOnly {
        type_into_impls.clear();
    }
    let methods = (!methods.is_empty()).then(|| {
        code! {[impl_generics, ident, ty_generics, where_clause; methods]
            impl #impl_generics #ident #ty_generics #where_clause {
                #(#methods)*
            }
        }
    });
    let type_ref = static_desc::one_of_ref(&crate_name, &members);
    let expanded = code! {[methods, impl_generics, crate_name, ident, ty_generics, where_clause, view, type_ref, gql_typename, desc, field_count, extends, visible, inaccessible; type_into_impls, registry_types, schema_fields, possible_types, tags, directives, requires_scopes]
        #(#type_into_impls)*

        #methods

        impl #impl_generics #crate_name::resolver_utils::Output for #ident #ty_generics #where_clause {
            #view
        }

        impl #impl_generics #crate_name::OutputType for #ident #ty_generics #where_clause {
            #type_ref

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
