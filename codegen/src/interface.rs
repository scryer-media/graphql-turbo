// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use proc_macro2::{Ident, Span, TokenStream};
use quote::{ToTokens, quote};
use syn::{Error, spanned::Spanned};

use crate::{
    Mode,
    args::{self, InterfaceField, RenameRuleExt, RenameTarget, TypeDirectiveLocation},
    assertion::{Also, Derived, TypeKind, assert_kind, parameters},
    code::code,
    entry::{
        About, Field, FieldCode, InputMap, InputValue, calls, register_flat_args, text_list, yes,
    },
    output_type::OutputType,
    static_desc,
    utils::{
        GeneratorResult, Named, Names, at, converted_number, default_text, description_if_any,
        gen_directive_calls, generate_default, get_crate_path, schema_type, type_name_of,
        without_lifetimes,
    },
    variant::{check_unique, single_types},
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
    let interface = ident;
    let (impl_generics, ty_generics, where_clause) = interface_args.generics.split_for_impl();
    let parameters = parameters(&interface_args.generics);
    let variants = single_types(&interface_args.data, ident, "Interface")?;
    check_unique(&variants)?;
    let mut enum_names = Vec::new();
    let mut type_into_impls = Vec::new();

    let directives = gen_directive_calls(
        &crate_name,
        &interface_args.directives,
        TypeDirectiveLocation::Interface,
    )?;
    let type_name = interface_args
        .name
        .clone()
        .unwrap_or_else(|| RenameTarget::Type.rename(ident.to_string()));
    let gql_typename = type_name_of(
        &crate_name,
        Named::ty(interface_args.internal),
        interface_args.name_type,
        &type_name,
        ident,
    )?;

    let desc = description_if_any(&interface_args.attrs)?;

    let mut members = Vec::new();
    let mut views = Vec::new();

    for (variant, ty) in variants {
        let enum_name = &variant.ident;
        let assertion = assert_kind(
            &crate_name,
            &parameters,
            &without_lifetimes(ty),
            TypeKind::InterfaceMember,
        );

        type_into_impls.push(code! {[assertion, impl_generics, ty, ident, ty_generics, where_clause, enum_name]
            #assertion

            impl #impl_generics ::std::convert::From<#ty> for #ident #ty_generics #where_clause {
                fn from(obj: #ty) -> Self {
                    #ident::#enum_name(obj)
                }
            }
        });
        enum_names.push((enum_name, at(ty.span())));

        members.push(quote!(#ty));

        views.push(code! {[ident, enum_name, crate_name]
            #ident::#enum_name(obj) => #crate_name::__private::Output::view(obj)
        });
    }

    let mut methods = Vec::new();
    let mut schema_fields = Vec::new();
    let mut names = Names::of(Named::Field);

    if interface_args.fields.is_empty() {
        return Err(Error::new_spanned(
            ident,
            "A GraphQL Interface type must define one or more fields.",
        )
        .into());
    }

    for field @ InterfaceField {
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
        ..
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

            arg.check_flatten(interface)?;
            if arg.flatten {
                schema_args.push(register_flat_args(&schema_type(ty), arg.secret));
                continue;
            }
            let name = interface_args
                .rename_args
                .rename(&arg.name, RenameTarget::Argument);
            Named::Argument.check(&name, interface)?;
            let value = InputValue {
                name: &name,
                default: generate_default(&arg.default, &arg.default_with, ty)?,
                default_text: default_text(&arg.default, ty),
                number: converted_number(&arg.default, ty),
                deprecation: &arg.deprecation,
                visible: &arg.visible,
                inaccessible: arg.inaccessible,
                tags: &arg.tags,
                secret: arg.secret,
                pattern: None,
                guard: None,
                federation: arg.federation(),
            };
            schema_args.push(value.register(
                &crate_name,
                match args.iter().any(|arg| arg.flatten) {
                    true => InputMap::FlatField,
                    false => InputMap::Field,
                },
                &schema_type(ty),
                arg.desc.as_ref().map(|desc| desc as &dyn ToTokens),
                &gen_directive_calls(
                    &crate_name,
                    &arg.directives,
                    TypeDirectiveLocation::ArgumentDefinition,
                )?,
            ));
        }

        for (enum_name, member) in enum_names.iter().filter(|_| mode == Mode::Full) {
            // Where the compiler says that a member has no method for a field.
            let mut method_name = method_name.clone();
            method_name.set_span(*member);
            calls.push(
                code! {[ident, enum_name, crate_name, method_name; use_params]
                    #ident::#enum_name(obj) => {
                        #crate_name::__awaited!(obj.#method_name(#(#use_params),*))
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
            shared: false,
            // The registry takes it from the objects.
            unshared: false,
            federation: field.federation(),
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
                )?,
                ..FieldCode::default()
            },
        ));
    }

    let mut about = About {
        description: desc,
        visible: &interface_args.visible,
        inaccessible: interface_args.inaccessible,
        tags: &interface_args.tags,
        directives: &directives,
    }
    .build();
    about.extend(calls([
        ("extends", yes(interface_args.extends)),
        (
            "requires_scopes",
            text_list(&interface_args.requires_scopes),
        ),
        ("federation", interface_args.federation().value(&crate_name)),
    ]));
    let field_count = schema_fields.len();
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
    let methods = (!methods.is_empty()).then(|| {
        code! {[impl_generics, ident, ty_generics, where_clause; methods]
            impl #impl_generics #ident #ty_generics #where_clause {
                #(#methods)*
            }
        }
    });
    let type_ref = static_desc::one_of_ref(&crate_name, &members);
    let expanded = code! {[methods, impl_generics, crate_name, ident, ty_generics, where_clause, view, type_ref, gql_typename, field_count, about; type_into_impls, schema_fields]
        #(#type_into_impls)*

        #methods

        impl #impl_generics #crate_name::__private::Output for #ident #ty_generics #where_clause {
            #view
        }

        impl #impl_generics #crate_name::OutputType for #ident #ty_generics #where_clause {
            #type_ref

            fn type_name() -> ::std::borrow::Cow<'static, ::std::primitive::str> {
                #gql_typename
            }

            fn create_type_info(registry: &mut #crate_name::__private::Registry) -> #crate_name::__private::Text {
                registry.create_output_type::<Self, _>(#crate_name::__private::MetaTypeId::Interface, |registry| {
                    let possible_types = registry.create_implementors(
                        const { <Self as #crate_name::OutputType>::TYPE_REF },
                        #gql_typename,
                    );
                    #crate_name::__private::InterfaceBuilder::new(
                        #gql_typename,
                        {
                            let mut fields = #crate_name::__private::map_for(#field_count);
                            #(#schema_fields)*
                            fields
                        },
                    )
                    .possible_types(possible_types)
                    #about
                    .build()
                })
            }
        }

        impl #impl_generics #crate_name::InterfaceType for #ident #ty_generics #where_clause {}
    };
    Ok(expanded)
}
