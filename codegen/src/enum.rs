// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use crate::attrs::Data;
use proc_macro2::TokenStream;
use quote::quote;
use syn::{Error, ext::IdentExt};

use crate::{
    Mode,
    args::{self, RenameRuleExt, RenameTarget, TypeDirectiveLocation},
    code::code,
    entry::has_visible,
    static_desc, table,
    utils::{
        GeneratorResult, Named, Names, gen_directive_calls, get_crate_path, get_rustdoc, texts,
        type_name_of, visible_fn,
    },
};

pub fn generate(enum_args: &args::Enum, mode: Mode) -> GeneratorResult<TokenStream> {
    static_desc::table_or_code(|tabled| expand(enum_args, mode, tabled))
}

/// With `tabled` the type describes itself in a table, and it is `None` if it
/// cannot. Without, it does so in code.
fn expand(
    enum_args: &args::Enum,
    mode: Mode,
    tabled: bool,
) -> GeneratorResult<Option<TokenStream>> {
    let crate_name = get_crate_path(&enum_args.crate_path, enum_args.internal);
    let lazily = static_desc::lazily();
    let ident = &enum_args.ident;
    let e = match &enum_args.data {
        Data::Enum(e) => e,
        _ => return Err(Error::new_spanned(ident, "Enum can only be applied to an enum.").into()),
    };

    let type_name = enum_args
        .name
        .clone()
        .unwrap_or_else(|| RenameTarget::Type.rename(ident.to_string()));
    let gql_typename = type_name_of(
        &crate_name,
        Named::ty(enum_args.internal),
        enum_args.name_type,
        &type_name,
        ident,
    )?;

    let inaccessible = enum_args.inaccessible;
    let tags = texts(&enum_args.tags);
    let requires_scopes = texts(&enum_args.requires_scopes);

    let directives = gen_directive_calls(
        &crate_name,
        &enum_args.directives,
        TypeDirectiveLocation::Enum,
    )?;
    let desc = get_rustdoc(&enum_args.attrs)?;

    let mut enum_items = Vec::new();
    let mut enum_names = Vec::new();
    let mut schema_enum_items = Vec::new();
    let mut schema_enum_directives = Vec::new();
    if tabled && (enum_args.name_type || !enum_args.directives.is_empty()) {
        return Ok(None);
    }
    let mut names = Names::of(Named::EnumItem);
    // The descriptions of the values in the table, and whether these have nothing else.
    let mut descriptions = Vec::new();
    let mut all_plain = true;
    for variant in e {
        if !variant.fields.is_empty() {
            return Err(Error::new_spanned(
                &variant.ident,
                format!(
                    "`{}` has data, and a value of a GraphQL enum has none. For one of several types derive `Union`, \
                     or `OneofObject` for an input.",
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
        names.add(&gql_item_name, item_ident)?;
        let inaccessible = variant.inaccessible;
        let directives = gen_directive_calls(
            &crate_name,
            &variant.directives,
            TypeDirectiveLocation::EnumValue,
        )?;

        enum_items.push(item_ident);
        enum_names.push(gql_item_name.clone());

        let tags = &variant.tags;

        if tabled {
            let Ok(description) = static_desc::doc_literal(&variant.attrs) else {
                return Ok(None);
            };
            if !variant.directives.is_empty() {
                return Ok(None);
            }
            all_plain &= matches!(variant.deprecation, args::Deprecation::NoDeprecated)
                && !has_visible(&variant.visible)
                && !inaccessible
                && tags.is_empty()
                && description.as_deref() != Some("");
            descriptions.push(description);
        } else {
            let deprecation = static_desc::deprecation(&variant.deprecation);
            let item_desc = get_rustdoc(&variant.attrs)?;
            let visible = visible_fn(&variant.visible);
            let description = match &item_desc {
                Some(desc) => quote!(::std::option::Option::Some(#desc)),
                None => quote!(::std::option::Option::None),
            };
            schema_enum_items.push(code! {[crate_name, gql_item_name, description, deprecation, visible, inaccessible; tags]
                #crate_name::__private::EnumValueDef {
                    name: #gql_item_name,
                    description: #description,
                    deprecation: #deprecation,
                    visible: #visible,
                    inaccessible: #inaccessible,
                    tags: &[ #(#tags),* ],
                }
            });
        }
        if !variant.directives.is_empty() {
            schema_enum_directives.push(code! {[gql_item_name; directives]
                enum_items[#gql_item_name].set_directive_invocations(::std::vec![ #(#directives),* ]);
            });
        }
    }

    // The remote type is often one of the crates that resolvers alone need.
    let remote = enum_args.remote.as_ref().filter(|_| mode == Mode::Full);
    let remote_conversion = if let Some(remote_ty) = remote {
        let local_to_remote_items = enum_items
            .iter()
            .map(|item| {
                quote! {
                    #ident::#item => #remote_ty::#item,
                }
            })
            .collect::<Vec<_>>();
        let remote_to_local_items = enum_items
            .iter()
            .map(|item| {
                quote! {
                    #remote_ty::#item => #ident::#item,
                }
            })
            .collect::<Vec<_>>();
        Some(
            code! {[ident, remote_ty; local_to_remote_items, remote_to_local_items]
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
            },
        )
    } else {
        None
    };

    if enum_items.is_empty() {
        return Err(Error::new_spanned(
            ident,
            "A GraphQL Enum type must define one or more unique enum values.",
        )
        .into());
    }

    let display = if enum_args.display {
        let items = enum_items
            .iter()
            .zip(&enum_names)
            .map(|(item, name)| {
                quote! {
                    #ident::#item => #name,
                }
            })
            .collect::<Vec<_>>();
        Some(code! {[ident; items]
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

    // What the type and the names say is one constant, which the library writes with
    // all else that such an enum needs.
    if tabled {
        let described = enum_table(
            &crate_name,
            enum_args,
            &type_name,
            &enum_names,
            &descriptions,
            all_plain,
        );
        let Some(described) = described else {
            return Ok(None);
        };
        let value = (mode == Mode::Full).then(|| quote!(value));
        let allow = table::allow_unsafe(enum_args.internal);
        return Ok(Some(
            code! {[crate_name, allow, value, described, remote_conversion, display]
                #crate_name::__enum! { #allow [#value] #described }
                #remote_conversion
                #display
            },
        ));
    }

    let visible = visible_fn(&enum_args.visible);
    let has_visible = !matches!(enum_args.visible, None | Some(args::Visible::None));
    let has_tags = !enum_args.tags.is_empty();
    let has_directives = !enum_args.directives.is_empty();
    let has_requires_scopes = !enum_args.requires_scopes.is_empty();
    let mut enum_builder_calls = Vec::new();
    if let Some(desc) = &desc {
        enum_builder_calls.push(code! {[desc]
            .description(::std::option::Option::Some(::std::borrow::Cow::Borrowed(#desc)))
        });
    }
    if has_visible {
        enum_builder_calls.push(quote!(.visible(#visible)));
    }
    if inaccessible {
        enum_builder_calls.push(quote!(.inaccessible(true)));
    }
    if has_tags {
        enum_builder_calls.push(code!([; tags] .tags(::std::vec![ #(#tags),* ])));
    }
    enum_builder_calls.push(code!([].rust_typename(::std::any::type_name::<Self>())));
    if has_directives {
        enum_builder_calls
            .push(code!([; directives] .directive_invocations(::std::vec![ #(#directives),* ])));
    }
    if has_requires_scopes {
        enum_builder_calls.push(
            code!([; requires_scopes] .requires_scopes(::std::vec![ #(#requires_scopes),* ])),
        );
    }
    if let Some(federation) = enum_args.federation().value(&crate_name) {
        enum_builder_calls.push(quote!(.federation(#federation)));
    }
    let type_info = code! {[gql_typename, crate_name; schema_enum_items, schema_enum_directives, enum_builder_calls]
            fn type_name() -> ::std::borrow::Cow<'static, ::std::primitive::str> {
                #gql_typename
            }

            fn create_type_info(registry: &mut #crate_name::__private::Registry) -> #crate_name::__private::Text {
                registry.create_input_type::<Self, _>(#crate_name::__private::MetaTypeId::Enum, |registry| {
                    #crate_name::__private::EnumBuilder::new(
                        #gql_typename,
                        {
                            let mut enum_items = #crate_name::__private::enum_values(&[ #(#schema_enum_items),* ]);
                            #(#schema_enum_directives)*
                            enum_items
                        },
                    )
                    #(#enum_builder_calls)*
                    .build()
                })
            }
    };
    // Both traits say the same.
    let output_info = code! {[lazily, crate_name]
        #lazily
        fn type_name() -> ::std::borrow::Cow<'static, ::std::primitive::str> {
            <Self as #crate_name::InputType>::type_name()
        }

        #lazily
        fn create_type_info(registry: &mut #crate_name::__private::Registry) -> #crate_name::__private::Text {
            <Self as #crate_name::InputType>::create_type_info(registry)
        }
    };

    // Without numbers of their own, the variants count from 0 like the names.
    let name = if e.iter().any(|variant| variant.numbered) {
        code! {[ident; enum_items, enum_names]
            match self {
                #(#ident::#enum_items => #enum_names,)*
            }
        }
    } else {
        code!([crate_name] #crate_name::__private::enum_name(
            <Self as #crate_name::__private::EnumType>::NAMES,
            self as ::std::primitive::usize,
        ))
    };

    let (name, input, output, into_value) = match mode {
        // The name is only needed for a default, and is found in the tables.
        Mode::SchemaOnly => (
            TokenStream::new(),
            code! {[lazily, crate_name]
                #lazily
                fn to_value(&self) -> #crate_name::Result<#crate_name::Value> {
                    ::std::result::Result::Ok(#crate_name::__private::enum_value(*self))
                }
            },
            TokenStream::new(),
            TokenStream::new(),
        ),
        Mode::Full => (
            code! {[name]
                fn name(self) -> &'static ::std::primitive::str {
                    #name
                }
            },
            code! {[crate_name]
                #[doc(hidden)]
                const READS: #crate_name::__private::Reads<Self> =
                    #crate_name::__private::Reads::enumeration();
            },
            code! {[lazily, crate_name]
                #lazily
                fn view(&self) -> #crate_name::__private::View<'_> {
                    #crate_name::__private::View::enumeration(#crate_name::__private::EnumType::name(*self))
                }

                #lazily
                fn into_returned<'__gql>(self) -> #crate_name::__private::Returned<'__gql> {
                    #crate_name::__private::Returned::view(
                        #crate_name::__private::View::enumeration(#crate_name::__private::EnumType::name(self))
                    )
                }
            },
            code! {[ident, crate_name, lazily]
                impl ::std::convert::From<#ident> for #crate_name::Value {
                    #lazily
                    fn from(value: #ident) -> #crate_name::Value {
                        #crate_name::__private::enum_value(value)
                    }
                }
            },
        ),
    };

    let expanded = code! {[crate_name, ident, name, type_info, input, output_info, output, into_value, remote_conversion, display; enum_names, enum_items]
        impl #crate_name::__private::EnumType for #ident {
            const NAMES: &'static [&'static ::std::primitive::str] = &[ #(#enum_names),* ];
            const VALUES: &'static [Self] = &[ #(#ident::#enum_items),* ];

            #name
        }

        impl #crate_name::InputType for #ident {
            type RawValueType = Self;

            #type_info

            #input

        }

        impl #crate_name::OutputType for #ident {
            #output_info
        }

        impl #crate_name::__private::Output for #ident {
            #output
        }

        #into_value
        #remote_conversion
        #display
    };
    Ok(Some(expanded))
}

/// The call that makes an enum's table, or `None` if it needs code. `names` are those of
/// the values.
fn enum_table(
    crate_name: &syn::Path,
    enum_args: &args::Enum,
    type_name: &str,
    names: &[String],
    descriptions: &[Option<String>],
    all_plain: bool,
) -> Option<TokenStream> {
    let Data::Enum(variants) = &enum_args.data else {
        return None;
    };
    let description = static_desc::doc_literal(&enum_args.attrs).ok()?;
    let description = static_desc::type_description(description.as_deref());
    let ident = &enum_args.ident;
    let listed = format!("[{type_name}!]!");
    let values = variants.iter().map(|variant| &variant.ident);
    let texts = descriptions
        .iter()
        .map(Option::as_deref)
        .map(Option::unwrap_or_default);
    let texts = (descriptions.iter().any(Option::is_some)).then(|| quote!(#(#texts)*));
    let table = quote! {
        #ident #listed #description [ #(#names)* ] [ #(#values)* ] [ #texts ]
    };
    let described = if all_plain {
        None
    } else {
        let mut entries = Vec::new();
        for ((variant, name), description) in variants.iter().zip(names).zip(descriptions) {
            let (inaccessible, tags) = (variant.inaccessible, &variant.tags);
            entries.push(static_desc::entry(
                quote!(#crate_name::__private::EnumValueDef),
                &[
                    ("name", quote!(#name)),
                    ("description", static_desc::opt_str(description.as_deref())),
                    (
                        "deprecation",
                        static_desc::deprecation(&variant.deprecation),
                    ),
                    ("visible", static_desc::visible(&variant.visible)?),
                    ("inaccessible", quote!(#inaccessible)),
                    ("tags", quote!(&[ #(#tags),* ])),
                ],
            ));
        }
        Some(code!([; entries] .described(&[ #(#entries),* ])))
    };
    let inaccessible = enum_args.inaccessible;
    let parts = [
        ("visible", static_desc::visible(&enum_args.visible)?),
        ("inaccessible", quote!(#inaccessible)),
        ("tags", static_desc::str_slice(&enum_args.tags)),
        (
            "requires_scopes",
            static_desc::str_slice(&enum_args.requires_scopes),
        ),
        ("federation", enum_args.federation().slice(crate_name)),
    ];
    let more = static_desc::unless_default(quote!(#crate_name::__private::EnumDesc), &parts)
        .map(|more| quote!(.with(&#more)));
    Some(quote!(#table #described #more))
}
