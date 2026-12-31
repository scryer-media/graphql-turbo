// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use proc_macro2::TokenStream;
use quote::quote;
use syn::ItemImpl;

use crate::{
    Mode,
    args::{self, RenameTarget, TypeDirectiveLocation},
    code::code,
    item::Docs,
    utils::{
        GeneratorResult, Named, gen_directive_calls, get_crate_path, get_rustdoc,
        get_type_path_and_name, texts, visible_fn,
    },
};

pub fn generate(
    scalar_args: &args::Scalar,
    item_impl: &mut ItemImpl,
    mode: Mode,
) -> GeneratorResult<TokenStream> {
    let crate_name = get_crate_path(&scalar_args.crate_path, scalar_args.internal);
    let self_name = get_type_path_and_name(item_impl.self_ty.as_ref())?.1;
    let gql_typename = if !scalar_args.name_type {
        let name = scalar_args
            .name
            .clone()
            .unwrap_or_else(|| RenameTarget::Type.rename(self_name.clone()));
        Named::ty(scalar_args.internal).check(&name, &item_impl.self_ty)?;
        quote!(::std::borrow::Cow::Borrowed(#name))
    } else {
        quote!(<Self as #crate_name::TypeName>::type_name())
    };
    // The name with its bang is written down, unless it is made at run time.
    let qualified = (!scalar_args.name_type).then(|| {
        let name = scalar_args
            .name
            .clone()
            .unwrap_or_else(|| RenameTarget::Type.rename(self_name.clone()));
        let name = format!("{name}!");
        code! {[crate_name, name]
            fn qualified_type_name() -> #crate_name::__private::Text {
                ::std::borrow::Cow::Borrowed(#name)
            }
        }
    });

    let desc = if scalar_args.use_type_description {
        code! {[crate_name] ::std::option::Option::Some(::std::borrow::Cow::Borrowed(<Self as #crate_name::Description>::description())) }
    } else {
        get_rustdoc(&Docs::of(&item_impl.attrs))?
            .map(|s| code!([s] ::std::option::Option::Some(::std::borrow::Cow::Borrowed(#s))))
            .unwrap_or_else(|| quote!(::std::option::Option::None))
    };

    let self_ty = &item_impl.self_ty;
    // The numbers of Rust are two scalars, of which one type stands for all.
    let registered = match scalar_args.name.as_deref() {
        Some("Int") if scalar_args.internal => quote!(::std::primitive::i32),
        Some("Float") if scalar_args.internal => quote!(::std::primitive::f32),
        _ => quote!(#self_ty),
    };
    // A list of numbers is read in one go.
    let is_integer = matches!(
        &*self_name,
        "i8" | "i16" | "i32" | "i64" | "isize" | "u8" | "u16" | "u32" | "u64" | "usize"
    );
    let reads = (scalar_args.internal && is_integer).then(|| {
        code! {[crate_name]
            const READS: #crate_name::__private::Reads<Self> = #crate_name::__private::Reads::whole();
        }
    });
    let generic = &item_impl.generics;
    let where_clause = &item_impl.generics.where_clause;
    let visible = visible_fn(&scalar_args.visible);
    let inaccessible = scalar_args.inaccessible;
    let tags = texts(&scalar_args.tags);
    let requires_scopes = texts(&scalar_args.requires_scopes);
    let federation = scalar_args.federation().call(&crate_name);
    let specified_by_url = match &scalar_args.specified_by_url {
        Some(specified_by_url) => {
            code! {[specified_by_url] ::std::option::Option::Some(::std::borrow::Cow::Borrowed(#specified_by_url)) }
        }
        None => quote! { ::std::option::Option::None },
    };
    let directives = gen_directive_calls(
        &crate_name,
        &scalar_args.directives,
        TypeDirectiveLocation::Scalar,
    )?;

    // Those of the library write the default values that are in the schema.
    if mode == Mode::SchemaOnly && !scalar_args.internal {
        return Ok(
            code! {[generic, crate_name, self_ty, where_clause, gql_typename, desc, visible, inaccessible, specified_by_url, registered, federation; tags, directives, requires_scopes]
                impl #generic #crate_name::InputType for #self_ty #where_clause {
                    type RawValueType = Self;

                    fn type_name() -> ::std::borrow::Cow<'static, ::std::primitive::str> {
                        #gql_typename
                    }

                    fn create_type_info(registry: &mut #crate_name::__private::Registry) -> #crate_name::__private::Text {
                        registry.create_input_type::<#self_ty, _>(#crate_name::__private::MetaTypeId::Scalar, |registry| {
                            #crate_name::__private::ScalarParts {
                                name: #gql_typename,
                                description: #desc,
                                check: ::std::option::Option::None,
                                visible: #visible,
                                inaccessible: #inaccessible,
                                tags: ::std::vec![ #(#tags),* ],
                                specified_by_url: #specified_by_url,
                                directive_invocations: ::std::vec![ #(#directives),* ],
                                requires_scopes: ::std::vec![ #(#requires_scopes),* ],
                                rust_typename: ::std::any::type_name::<#registered>(),
                            }.build() #federation
                        })
                    }

                    #[inline]
                    fn to_value(&self) -> #crate_name::Result<#crate_name::Value> {
                        <#self_ty as #crate_name::ScalarType>::try_to_value(self, ::std::option::Option::None)
                    }
                }

                impl #generic #crate_name::OutputType for #self_ty #where_clause {
                    fn type_name() -> ::std::borrow::Cow<'static, ::std::primitive::str> {
                        <Self as #crate_name::InputType>::type_name()
                    }

                    fn create_type_info(registry: &mut #crate_name::__private::Registry) -> #crate_name::__private::Text {
                        <Self as #crate_name::InputType>::create_type_info(registry)
                    }
                }

                impl #generic #crate_name::__private::Output for #self_ty #where_clause {}
            },
        );
    }

    // The library reads some of its own without a view.
    let held = scalar_args.internal.then(|| {
        code! {[crate_name]
            const HELD: #crate_name::__private::Shows<Self> = #crate_name::__private::Shows::scalar();
        }
    });

    let expanded = code! {[generic, crate_name, self_ty, where_clause, reads, gql_typename, qualified, held, registered, desc, visible, inaccessible, specified_by_url, federation; tags, directives, requires_scopes]
        impl #generic #crate_name::InputType for #self_ty #where_clause {
            type RawValueType = Self;

            #reads

            fn type_name() -> ::std::borrow::Cow<'static, ::std::primitive::str> {
                #gql_typename
            }

            #qualified

            fn create_type_info(registry: &mut #crate_name::__private::Registry) -> #crate_name::__private::Text {
                registry.create_input_type::<#registered, _>(#crate_name::__private::MetaTypeId::Scalar, |registry| #crate_name::__private::ScalarParts {
                    name: #gql_typename,
                    description: #desc,
                    check: #crate_name::__private::scalar_check::<#self_ty>(),
                    visible: #visible,
                    inaccessible: #inaccessible,
                    tags: ::std::vec![ #(#tags),* ],
                    specified_by_url: #specified_by_url,
                    directive_invocations: ::std::vec![ #(#directives),* ],
                    requires_scopes: ::std::vec![ #(#requires_scopes),* ],
                    rust_typename: ::std::any::type_name::<#registered>(),
                }.build() #federation)
            }

            fn parse(value: ::std::option::Option<#crate_name::Value>) -> #crate_name::InputValueResult<Self> {
                <#self_ty as #crate_name::ScalarType>::parse(value.unwrap_or_default())
            }

            fn read_value(value: &mut #crate_name::__private::Supplied<'_>) -> ::std::result::Result<Self, ::std::boxed::Box<#crate_name::__private::InputErrorParts>> {
                #crate_name::__private::read_scalar(value)
            }

            fn to_value(&self) -> #crate_name::Result<#crate_name::Value> {
                <#self_ty as #crate_name::ScalarType>::try_to_value(self, ::std::option::Option::None)
            }

            fn as_raw_value(&self) -> ::std::option::Option<&Self::RawValueType> {
                ::std::option::Option::Some(self)
            }
        }

        impl #generic #crate_name::OutputType for #self_ty #where_clause {
            fn type_name() -> ::std::borrow::Cow<'static, ::std::primitive::str> {
                #gql_typename
            }

            #qualified

            fn create_type_info(registry: &mut #crate_name::__private::Registry) -> #crate_name::__private::Text {
                registry.create_output_type::<#registered, _>(#crate_name::__private::MetaTypeId::Scalar, |registry| #crate_name::__private::ScalarParts {
                    name: #gql_typename,
                    description: #desc,
                    check: #crate_name::__private::scalar_check::<#self_ty>(),
                    visible: #visible,
                    inaccessible: #inaccessible,
                    tags: ::std::vec![ #(#tags),* ],
                    specified_by_url: #specified_by_url,
                    directive_invocations: ::std::vec![ #(#directives),* ],
                    requires_scopes: ::std::vec![ #(#requires_scopes),* ],
                    rust_typename: ::std::any::type_name::<#registered>(),
                }.build() #federation)
            }

        }

        impl #generic #crate_name::__private::Output for #self_ty #where_clause {
            #held

            fn view(&self) -> #crate_name::__private::View<'_> {
                #crate_name::ScalarType::scalar_view(self)
            }

            fn into_returned<'__gql>(self) -> #crate_name::__private::Returned<'__gql>
            where
                Self: '__gql,
            {
                #crate_name::ScalarType::into_scalar_returned(self, ::std::option::Option::None)
            }
        }
    };
    Ok(expanded)
}
