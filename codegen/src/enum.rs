use crate::attrs::Data;
use proc_macro2::TokenStream;
use quote::quote;
use syn::{Error, ext::IdentExt};

use crate::{
    Mode,
    args::{self, RenameRuleExt, RenameTarget, TypeDirectiveLocation},
    entry::has_visible,
    static_desc,
    table::table_name,
    utils::{
        GeneratorResult, gen_directive_calls, get_crate_path, get_rustdoc, texts, type_name_of,
        visible_fn,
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
    let gql_typename = type_name_of(&crate_name, enum_args.name_type, &type_name);

    let inaccessible = enum_args.inaccessible;
    let tags = texts(&enum_args.tags);
    let requires_scopes = texts(&enum_args.requires_scopes);

    let directives = gen_directive_calls(
        &crate_name,
        &enum_args.directives,
        TypeDirectiveLocation::Enum,
    );
    let desc = get_rustdoc(&enum_args.attrs)?;
    let has_desc = desc.is_some();

    let mut enum_items = Vec::new();
    let mut enum_names = Vec::new();
    let mut schema_enum_items = Vec::new();
    let mut schema_enum_directives = Vec::new();
    // The static table's values, `None` once one cannot be static.
    let mut static_values: Option<Vec<TokenStream>> =
        (tabled && !enum_args.name_type && enum_args.directives.is_empty()).then(Vec::new);
    if tabled && static_values.is_none() {
        return Ok(None);
    }

    // The descriptions of the values, as long as these have nothing else.
    let mut plain_values = Some(Vec::new());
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

        enum_items.push(item_ident);
        enum_names.push(gql_item_name.clone());

        let deprecation = static_desc::deprecation(&variant.deprecation);
        let tags = &variant.tags;

        if !tabled {
            let item_desc = get_rustdoc(&variant.attrs)?;
            let visible = visible_fn(&variant.visible);
            let description = match &item_desc {
                Some(desc) => quote!(::std::option::Option::Some(#desc)),
                None => quote!(::std::option::Option::None),
            };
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
        }
        if let Some(values) = &mut static_values {
            let value = (variant.directives.is_empty())
                .then(|| {
                    let description = static_desc::doc_literal(&variant.attrs).ok()?;
                    if matches!(variant.deprecation, args::Deprecation::NoDeprecated)
                        && !has_visible(&variant.visible)
                        && !inaccessible
                        && tags.is_empty()
                        && description.as_deref() != Some("")
                    {
                        let entry = static_desc::plain_entry(
                            quote!(#crate_name::registry::enum_value),
                            &gql_item_name,
                            description.as_deref(),
                            None,
                        );
                        if let Some(plain) = &mut plain_values {
                            plain.push(description.unwrap_or_default());
                        }
                        return Some(entry);
                    }
                    plain_values = None;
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
                None => return Ok(None),
            }
        }
        if !variant.directives.is_empty() {
            schema_enum_directives.push(quote! {
                enum_items[#gql_item_name].directive_invocations = ::std::vec![ #(#directives),* ];
            });
        }
    }

    // The remote type is often one of the crates that resolvers alone need.
    let remote = enum_args.remote.as_ref().filter(|_| mode == Mode::Full);
    let remote_conversion = if let Some(remote_ty) = remote {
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

    if enum_items.is_empty() {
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
        let visible = static_desc::visible(&enum_args.visible)?;
        let tags = static_desc::str_slice(&enum_args.tags);
        let requires_scopes = static_desc::str_slice(&enum_args.requires_scopes);
        let values = match plain_values {
            // The names are there once, for this and for reading and writing one.
            Some(mut texts) => {
                if texts.iter().all(String::is_empty) {
                    texts.clear();
                }
                quote! {
                    #crate_name::registry::EnumValues::Named(
                        <#ident as #crate_name::resolver_utils::EnumType>::NAMES,
                        &[ #(#texts),* ],
                    )
                }
            }
            None => quote!(#crate_name::registry::EnumValues::Described(&[ #(#values),* ])),
        };
        let desc = static_desc::Desc::new(
            &crate_name,
            [&ident.to_string(), &type_name],
            description.as_deref(),
            "Enum",
            Some(&values),
            &[
                ("visible", quote!(#visible)),
                ("inaccessible", quote!(#inaccessible)),
                ("tags", quote!(#tags)),
                ("requires_scopes", quote!(#requires_scopes)),
            ],
        );
        let args = desc.args().filter(|_| mode == Mode::Full);
        let Some(args) = args else {
            return Some((desc.type_ref(&crate_name), false));
        };
        let this = table_name();
        let table = quote! {
            #[doc(hidden)]
            const READS: #crate_name::resolver_utils::Reads<Self> = {
                static #this: #crate_name::resolver_utils::EnumTable<#ident> =
                    #crate_name::resolver_utils::EnumTable::new(&#this, #args, #values);
                #crate_name::resolver_utils::Reads::values(&#this)
            };
        };
        Some((table, true))
    });
    let in_one = matches!(&static_desc, Some((_, true)));
    let static_desc = static_desc.map(|(table, _)| table);
    if tabled && static_desc.is_none() {
        return Ok(None);
    }
    // Both traits say the same.
    let output_info = match &static_desc {
        Some(_) => TokenStream::new(),
        _ => quote! {
            #lazily
            fn type_name() -> ::std::borrow::Cow<'static, ::std::primitive::str> {
                <Self as #crate_name::InputType>::type_name()
            }

            #lazily
            fn create_type_info(registry: &mut #crate_name::registry::Registry) -> #crate_name::registry::Text {
                <Self as #crate_name::InputType>::create_type_info(registry)
            }
        },
    };
    let output_type_ref = static_desc.is_some().then(|| {
        quote! {
            #[doc(hidden)]
            const TYPE_REF: #crate_name::registry::TypeRef = <Self as #crate_name::InputType>::TYPE_REF;
        }
    });
    let type_info = static_desc::type_info(&gql_typename, static_desc, || {
        quote! {
            fn create_type_info(registry: &mut #crate_name::registry::Registry) -> #crate_name::registry::Text {
                registry.create_input_type::<Self, _>(#crate_name::registry::MetaTypeId::Enum, |registry| {
                    #crate_name::registry::EnumBuilder::new(
                        #gql_typename,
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
            }
        }
    });

    // Without numbers of their own, the variants count from 0 like the names.
    let name = if e.iter().any(|variant| variant.numbered) {
        quote! {
            match self {
                #(#ident::#enum_items => #enum_names,)*
            }
        }
    } else {
        quote!(#crate_name::resolver_utils::enum_name(
            <Self as #crate_name::resolver_utils::EnumType>::NAMES,
            self as ::std::primitive::usize,
        ))
    };

    let to_value = (mode == Mode::SchemaOnly).then(|| {
        quote! {
            #lazily
            fn to_value(&self) -> #crate_name::Result<#crate_name::Value> {
                ::std::result::Result::Ok(#crate_name::resolver_utils::enum_value(*self))
            }
        }
    });
    let (name, input, output, into_value) = match mode {
        // The name is only needed for a default, and is found in the tables.
        Mode::SchemaOnly => Default::default(),
        Mode::Full => (
            quote! {
                fn name(self) -> &'static ::std::primitive::str {
                    #name
                }
            },
            // The table for the schema is the one for reading as well.
            (!in_one).then(|| {
                quote! {
                    #[doc(hidden)]
                    const READS: #crate_name::resolver_utils::Reads<Self> =
                        #crate_name::resolver_utils::Reads::enumeration();
                }
            }),
            quote! {
                #lazily
                fn view(&self) -> #crate_name::resolver_utils::View<'_> {
                    #crate_name::resolver_utils::View::enumeration(#crate_name::resolver_utils::EnumType::name(*self))
                }

                #lazily
                fn into_returned<'__gql>(self) -> #crate_name::resolver_utils::Returned<'__gql> {
                    #crate_name::resolver_utils::Returned::view(
                        #crate_name::resolver_utils::View::enumeration(#crate_name::resolver_utils::EnumType::name(self))
                    )
                }
            },
            quote! {
                impl ::std::convert::From<#ident> for #crate_name::Value {
                    #lazily
                    fn from(value: #ident) -> #crate_name::Value {
                        #crate_name::resolver_utils::enum_value(value)
                    }
                }
            },
        ),
    };

    let expanded = quote! {
        #[allow(clippy::all, clippy::pedantic)]
        impl #crate_name::resolver_utils::EnumType for #ident {
            const NAMES: &'static [&'static ::std::primitive::str] = &[ #(#enum_names),* ];
            const VALUES: &'static [Self] = &[ #(#ident::#enum_items),* ];

            #name
        }

        #[allow(clippy::all, clippy::pedantic)]
        impl #crate_name::InputType for #ident {
            type RawValueType = Self;

            #type_info

            #input

            #to_value
        }

        impl #crate_name::OutputType for #ident {
            #output_type_ref

            #output_info
        }

        impl #crate_name::resolver_utils::Output for #ident {
            #output
        }

        #into_value
        #remote_conversion
        #display
    };
    Ok(Some(expanded))
}
