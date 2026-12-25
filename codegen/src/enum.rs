use darling::ast::Data;
use proc_macro2::TokenStream;
use quote::quote;
use syn::{Error, ext::IdentExt};

use crate::{
    args::{self, RenameRuleExt, RenameTarget, TypeDirectiveLocation},
    static_desc,
    utils::{GeneratorResult, gen_directive_calls, get_crate_path, get_rustdoc, visible_fn},
};

pub fn generate(enum_args: &args::Enum) -> GeneratorResult<TokenStream> {
    let crate_name = get_crate_path(&enum_args.crate_path, enum_args.internal);
    let ident = &enum_args.ident;
    let e = match &enum_args.data {
        Data::Enum(e) => e,
        _ => return Err(Error::new_spanned(ident, "Enum can only be applied to an enum.").into()),
    };

    let gql_typename = if !enum_args.name_type {
        let name = enum_args
            .name
            .clone()
            .unwrap_or_else(|| RenameTarget::Type.rename(ident.to_string()));
        quote!(::std::borrow::Cow::Borrowed(#name))
    } else {
        quote!(<Self as #crate_name::TypeName>::type_name())
    };
    let gql_typename_string = if !enum_args.name_type {
        let name = enum_args
            .name
            .clone()
            .unwrap_or_else(|| RenameTarget::Type.rename(ident.to_string()));
        quote!(::std::string::ToString::to_string(#name))
    } else {
        quote!(::std::string::ToString::to_string(&#gql_typename))
    };

    let inaccessible = enum_args.inaccessible;
    let tags = enum_args
        .tags
        .iter()
        .map(|tag| quote!(::std::string::ToString::to_string(#tag)))
        .collect::<Vec<_>>();
    let requires_scopes = enum_args
        .requires_scopes
        .iter()
        .map(|scopes| quote!(::std::string::ToString::to_string(#scopes)))
        .collect::<Vec<_>>();

    let directives = gen_directive_calls(
        &crate_name,
        &enum_args.directives,
        TypeDirectiveLocation::Enum,
    );
    let desc = get_rustdoc(&enum_args.attrs)?;
    let has_desc = desc.is_some();

    let mut enum_items = Vec::new();
    let mut enum_names = Vec::new();
    let mut items = Vec::new();
    let mut schema_enum_items = Vec::new();
    let mut schema_enum_directives = Vec::new();
    // The static table's values, `None` once one cannot be static.
    let mut static_values: Option<Vec<TokenStream>> =
        (!enum_args.name_type && enum_args.directives.is_empty()).then(Vec::new);

    for variant in e {
        if !variant.fields.is_empty() {
            return Err(Error::new_spanned(
                &variant.ident,
                format!(
                    "Invalid enum variant {}.\nGraphQL enums may only contain unit variants.",
                    variant.ident
                ),
            )
            .into());
        }

        let item_ident = &variant.ident;
        let gql_item_name = variant.name.clone().unwrap_or_else(|| {
            enum_args
                .rename_items
                .rename(variant.ident.unraw().to_string(), RenameTarget::EnumItem)
        });
        let inaccessible = variant.inaccessible;
        let directives = gen_directive_calls(
            &crate_name,
            &variant.directives,
            TypeDirectiveLocation::EnumValue,
        );
        let item_desc = get_rustdoc(&variant.attrs)?;

        enum_items.push(item_ident);
        enum_names.push(gql_item_name.clone());
        items.push(quote! {
            #crate_name::resolver_utils::EnumItem {
                name: #gql_item_name,
                value: #ident::#item_ident,
            }
        });

        let visible = visible_fn(&variant.visible);
        let description = match &item_desc {
            Some(desc) => quote!(::std::option::Option::Some(#desc)),
            None => quote!(::std::option::Option::None),
        };
        let deprecation = match &variant.deprecation {
            args::Deprecation::NoDeprecated => quote!(::std::option::Option::None),
            args::Deprecation::Deprecated { reason: None } => {
                quote!(::std::option::Option::Some(::std::option::Option::None))
            }
            args::Deprecation::Deprecated {
                reason: Some(reason),
            } => quote!(::std::option::Option::Some(::std::option::Option::Some(#reason))),
        };
        let tags = &variant.tags;

        schema_enum_items.push(quote! {
            #crate_name::registry::EnumValueDef {
                name: #gql_item_name,
                description: #description,
                deprecation: #deprecation,
                visible: #visible,
                inaccessible: #inaccessible,
                tags: &[ #(#tags),* ],
            }
        });
        if let Some(values) = &mut static_values {
            let value = (variant.directives.is_empty())
                .then(|| {
                    let description = static_desc::doc_literal(&variant.attrs).ok()?;
                    let description = static_desc::opt_str(description.as_deref());
                    let visible = static_desc::visible(&variant.visible)?;
                    Some(static_desc::entry(
                        quote!(#crate_name::registry::EnumValueDef),
                        &[
                            ("name", quote!(#gql_item_name)),
                            ("description", description),
                            ("deprecation", deprecation.clone()),
                            ("visible", visible),
                            ("inaccessible", quote!(#inaccessible)),
                            ("tags", quote!(&[ #(#tags),* ])),
                        ],
                    ))
                })
                .flatten();
            match value {
                Some(value) => values.push(value),
                None => static_values = None,
            }
        }
        if !variant.directives.is_empty() {
            schema_enum_directives.push(quote! {
                enum_items[#gql_item_name].directive_invocations = ::std::vec![ #(#directives),* ];
            });
        }
    }

    let remote_conversion = if let Some(remote_ty) = &enum_args.remote {
        let local_to_remote_items = enum_items.iter().map(|item| {
            quote! {
                #ident::#item => #remote_ty::#item,
            }
        });
        let remote_to_local_items = enum_items.iter().map(|item| {
            quote! {
                #remote_ty::#item => #ident::#item,
            }
        });
        Some(quote! {
            impl ::std::convert::From<#ident> for #remote_ty {
                fn from(value: #ident) -> Self {
                    match value {
                        #(#local_to_remote_items)*
                    }
                }
            }

            impl ::std::convert::From<#remote_ty> for #ident {
                fn from(value: #remote_ty) -> Self {
                    match value {
                        #(#remote_to_local_items)*
                    }
                }
            }
        })
    } else {
        None
    };

    if schema_enum_items.is_empty() {
        return Err(Error::new_spanned(
            ident,
            "A GraphQL Enum type must define one or more unique enum values.",
        )
        .into());
    }

    let display = if enum_args.display {
        let items = enum_items.iter().zip(&enum_names).map(|(item, name)| {
            quote! {
                #ident::#item => #name,
            }
        });
        Some(quote! {
            impl ::std::fmt::Display for #ident {
                fn fmt(&self, f: &mut ::std::fmt::Formatter<'_>) -> ::std::fmt::Result {
                    f.write_str(match self {
                        #(#items)*
                    })
                }
            }
        })
    } else {
        None
    };

    let visible = visible_fn(&enum_args.visible);
    let has_visible = !matches!(enum_args.visible, None | Some(args::Visible::None));
    let has_tags = !enum_args.tags.is_empty();
    let has_directives = !enum_args.directives.is_empty();
    let has_requires_scopes = !enum_args.requires_scopes.is_empty();
    let mut enum_builder_calls = Vec::new();
    if has_desc {
        let desc = desc.as_ref().expect("checked desc");
        enum_builder_calls.push(quote! {
            .description(::std::option::Option::Some(::std::string::ToString::to_string(#desc)))
        });
    }
    if has_visible {
        enum_builder_calls.push(quote!(.visible(#visible)));
    }
    if inaccessible {
        enum_builder_calls.push(quote!(.inaccessible(true)));
    }
    if has_tags {
        enum_builder_calls.push(quote!(.tags(::std::vec![ #(#tags),* ])));
    }
    enum_builder_calls.push(quote!(.rust_typename(::std::any::type_name::<Self>())));
    if has_directives {
        enum_builder_calls.push(quote!(.directive_invocations(::std::vec![ #(#directives),* ])));
    }
    if has_requires_scopes {
        enum_builder_calls.push(quote!(.requires_scopes(::std::vec![ #(#requires_scopes),* ])));
    }
    let static_desc = static_values.and_then(|values| {
        let description = static_desc::doc_literal(&enum_args.attrs).ok()?;
        let description = static_desc::opt_str(description.as_deref());
        let name = enum_args
            .name
            .clone()
            .unwrap_or_else(|| RenameTarget::Type.rename(ident.to_string()));
        let visible = static_desc::visible(&enum_args.visible)?;
        let tags = static_desc::str_slice(&enum_args.tags);
        let requires_scopes = static_desc::str_slice(&enum_args.requires_scopes);
        let desc = static_desc::entry(
            quote!(#crate_name::registry::EnumDesc),
            &[
                ("values", quote!(&[ #(#values),* ])),
                ("visible", quote!(#visible)),
                ("inaccessible", quote!(#inaccessible)),
                ("tags", quote!(#tags)),
                ("requires_scopes", quote!(#requires_scopes)),
            ],
        );
        Some(static_desc::type_ref_const(
            &crate_name,
            &ident.to_string(),
            quote! {
                name: #name,
                description: #description,
                kind: #crate_name::registry::TypeDescKind::Enum(#desc),
            },
        ))
    });
    let (input_type_ref, output_type_ref, create_type_info_body) = match &static_desc {
        Some(desc) => (
            desc.clone(),
            quote! {
                #[doc(hidden)]
                const TYPE_REF: #crate_name::registry::TypeRef = <Self as #crate_name::InputType>::TYPE_REF;
            },
            quote! {
                registry.create_type_by_ref(<Self as #crate_name::InputType>::TYPE_REF)
            },
        ),
        None => (
            quote!(),
            quote!(),
            quote! {
                registry.create_input_type::<Self, _>(#crate_name::registry::MetaTypeId::Enum, |registry| {
                    #crate_name::registry::EnumBuilder::new(
                        #gql_typename_string,
                        {
                            #[allow(unused_mut)]
                            let mut enum_items = #crate_name::registry::enum_values(&[ #(#schema_enum_items),* ]);
                            #(#schema_enum_directives)*
                            enum_items
                        },
                    )
                    #(#enum_builder_calls)*
                    .build()
                })
            },
        ),
    };

    let expanded = quote! {
        #[allow(clippy::all, clippy::pedantic)]
        impl #crate_name::resolver_utils::EnumType for #ident {
            fn items() -> &'static [#crate_name::resolver_utils::EnumItem<#ident>] {
                &[#(#items),*]
            }
        }

        #[allow(clippy::all, clippy::pedantic)]
        impl #ident {
            // Matches rather than searching `EnumType::items`, so no generic
            // search is compiled per enum.
            fn __gql_name(self) -> &'static ::std::primitive::str {
                match self {
                    #(#ident::#enum_items => #enum_names,)*
                }
            }

            fn __parse_gql(value: #crate_name::Value) -> #crate_name::InputValueResult<Self> {
                match #crate_name::resolver_utils::enum_name_of(&value) {
                    #[allow(unreachable_patterns)]
                    ::std::option::Option::Some(name) => match name {
                        #(#enum_names => ::std::result::Result::Ok(#ident::#enum_items),)*
                        _ => ::std::result::Result::Err(#crate_name::InputValueError::custom(::std::format_args!(
                            r#"Enumeration type does not contain value "{}"."#,
                            name,
                        ))),
                    },
                    ::std::option::Option::None => {
                        ::std::result::Result::Err(#crate_name::InputValueError::expected_type(value))
                    }
                }
            }

            fn __type_name() -> ::std::borrow::Cow<'static, ::std::primitive::str> {
                #gql_typename
            }

            fn __create_type_info(registry: &mut #crate_name::registry::Registry) -> ::std::string::String {
                #create_type_info_body
            }
        }

        #[allow(clippy::all, clippy::pedantic)]
        impl #crate_name::InputType for #ident {
            type RawValueType = Self;

            #input_type_ref

            fn type_name() -> ::std::borrow::Cow<'static, ::std::primitive::str> {
                Self::__type_name()
            }

            fn create_type_info(registry: &mut #crate_name::registry::Registry) -> ::std::string::String {
                Self::__create_type_info(registry)
            }

            fn parse(value: ::std::option::Option<#crate_name::Value>) -> #crate_name::InputValueResult<Self> {
                Self::__parse_gql(value.unwrap_or_default())
            }

            fn to_value(&self) -> #crate_name::Value {
                #crate_name::resolver_utils::enum_name_value(self.__gql_name())
            }

            fn as_raw_value(&self) -> ::std::option::Option<&Self::RawValueType> {
                ::std::option::Option::Some(self)
            }
        }

        impl #crate_name::OutputType for #ident {
            #output_type_ref
            fn type_name() -> ::std::borrow::Cow<'static, ::std::primitive::str> {
                Self::__type_name()
            }

            fn create_type_info(registry: &mut #crate_name::registry::Registry) -> ::std::string::String {
                Self::__create_type_info(registry)
            }

        }

        impl #crate_name::resolver_utils::Output for #ident {
            fn view(&self) -> #crate_name::resolver_utils::View<'_> {
                #crate_name::resolver_utils::View::enumeration(self.__gql_name())
            }

            fn into_returned<'__gql>(self) -> #crate_name::resolver_utils::Returned<'__gql> {
                #crate_name::resolver_utils::Returned::view(
                    #crate_name::resolver_utils::View::enumeration(self.__gql_name())
                )
            }
        }

        impl ::std::convert::From<#ident> for #crate_name::Value {
            fn from(value: #ident) -> #crate_name::Value {
                #crate_name::resolver_utils::enum_name_value(value.__gql_name())
            }
        }

        #remote_conversion
        #display
    };
    Ok(expanded)
}
