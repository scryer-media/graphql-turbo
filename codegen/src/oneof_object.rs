// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use crate::attrs::{Data, Style};
use proc_macro2::TokenStream;
use quote::{ToTokens, quote};
use syn::{Error, Type, ext::IdentExt};

use crate::{
    Mode,
    args::{self, RenameRuleExt, RenameTarget, TypeDirectiveLocation},
    assertion::{Also, Derived},
    code::code,
    entry::{InputMap, InputObject, InputValue},
    static_desc,
    utils::{
        GeneratorResult, Named, Names, description, gen_directive_calls, get_crate_path,
        get_rustdoc, quiet, refuse, texts, type_name_of, visible_fn,
    },
};

pub fn generate(object_args: &args::OneofObject, mode: Mode) -> GeneratorResult<TokenStream> {
    let mut expanded = static_desc::table_or_code(|tabled| expand(object_args, mode, tabled))?;
    let derived = Derived {
        crate_path: &object_args.crate_path,
        internal: object_args.internal,
        ident: &object_args.ident,
        generics: &object_args.generics,
        concretes: &object_args.concretes,
    };
    expanded.extend(derived.assert_also(
        Also::Output,
        (!object_args.fields.is_empty()).then_some(&object_args.ident),
    ));
    Ok(expanded)
}

/// With `tabled` the type describes itself in a table, and it is `None` if it
/// cannot. Without, it does so in code.
fn expand(
    object_args: &args::OneofObject,
    mode: Mode,
    tabled: bool,
) -> GeneratorResult<Option<TokenStream>> {
    let crate_name = get_crate_path(&object_args.crate_path, object_args.internal);
    let lazily = static_desc::lazily();
    let (impl_generics, ty_generics, where_clause) = object_args.generics.split_for_impl();
    let ident = &object_args.ident;
    let desc = description(&object_args.attrs)?;
    let inaccessible = object_args.inaccessible;
    let tags = texts(&object_args.tags);
    let directives = gen_directive_calls(
        &crate_name,
        &object_args.directives,
        TypeDirectiveLocation::InputObject,
    );
    let type_name = object_args
        .input_name
        .clone()
        .or_else(|| object_args.name.clone())
        .unwrap_or_else(|| RenameTarget::Type.rename(ident.to_string()));
    let gql_typename = type_name_of(
        &crate_name,
        Named::ty(object_args.internal),
        object_args.name_type,
        &type_name,
        ident,
    )?;
    let s = match &object_args.data {
        Data::Enum(s) => s,
        _ => {
            return Err(
                Error::new_spanned(ident, "InputObject can only be applied to an enum.").into(),
            );
        }
    };

    let mut enum_names = Vec::new();
    let mut schema_fields = Vec::new();
    let mut parse_item = Vec::new();
    let mut has_secret = false;
    let mut put_fields = Vec::new();
    // The static table's fields, `None` once one cannot be static.
    let mut static_fields: Option<Vec<static_desc::Column>> = (tabled
        && object_args.generics.params.is_empty()
        && object_args.concretes.is_empty()
        && !object_args.name_type
        && object_args.directives.is_empty())
    .then(Vec::new);
    if tabled && static_fields.is_none() {
        return Ok(None);
    }

    let mut names = Names::of(Named::Field);
    for variant in s {
        let enum_name = &variant.ident;
        let field_name = variant.name.clone().unwrap_or_else(|| {
            object_args
                .rename_fields
                .rename(enum_name.unraw().to_string(), RenameTarget::Field)
        });
        names.add(&field_name, enum_name)?;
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

        // Type may be wrapped in `Type::Group` if the type comes from a macro
        // substitution, so unwrap it.
        let ty = match ty.parsed() {
            Type::Group(tg) => &*tg.elem,
            ty => ty,
        };

        if let Type::Path(path) = ty {
            if path
                .path
                .segments
                .last()
                .is_some_and(|it| it.ident == "Option")
            {
                return Err(Error::new_spanned(
                    ty,
                    "The one field that is there is never null: write the type without `Option`.",
                )
                .into());
            }
            enum_names.push(enum_name);

            let value = InputValue {
                name: &field_name,
                default: None,
                default_text: None,
                number: None,
                deprecation: &variant.deprecation,
                visible: &variant.visible,
                inaccessible: variant.inaccessible,
                tags: &variant.tags,
                secret: variant.secret,
                pattern: crate::validators::pattern(&variant.validator),
            };
            let option_ty = quote!(::std::option::Option<#ty>);
            if tabled && !variant.directives.is_empty() {
                return Ok(None);
            }
            if let Some(fields) = &mut static_fields {
                let entry = static_desc::doc_literal(&variant.attrs)
                    .ok()
                    .and_then(|description| {
                        let ty = static_desc::static_type(&option_ty, Some(ident))?;
                        static_desc::input_value(&crate_name, &value, &ty, description.as_deref())
                    });
                match entry {
                    Some(entry) => fields.push(entry),
                    None => return Ok(None),
                }
            }
            if !tabled {
                let desc = get_rustdoc(&variant.attrs)?;
                schema_fields.push(value.register(
                    &crate_name,
                    InputMap::Object,
                    &option_ty,
                    desc.as_ref().map(|desc| desc as &dyn ToTokens),
                    &gen_directive_calls(
                        &crate_name,
                        &variant.directives,
                        TypeDirectiveLocation::InputFieldDefinition,
                    ),
                ));
            }

            let validators = variant
                .validator
                .clone()
                .filter(|_| mode == Mode::Full)
                .unwrap_or_default()
                .create_validators(
                    (&crate_name, quiet(enum_name)),
                    quote!(&__gql_value),
                    variant.secret,
                    &|check| refuse(check, Some(&field_name)),
                );
            let hide = variant.secret.then(|| quote!(__fields.hide_value();));
            has_secret |= variant.secret;

            let read = code! {[crate_name, ty, field_name]
                #crate_name::resolver_utils::input_field::<#ty>(__fields, #field_name)
            };
            let read = match hide {
                Some(hide) => code! {[read, hide]
                    let ::std::option::Option::Some(__gql_value) = #read else {
                        #hide
                        return ::std::option::Option::None;
                    };
                },
                None => code!([read] let __gql_value = #read?;),
            };
            parse_item.push(code! {[field_name, read, validators, enum_name]
                if __fields.only(#field_name) {
                    #read
                    #validators
                    return ::std::option::Option::Some(Self::#enum_name(__gql_value));
                }
            });

            put_fields.push(code! {[enum_name, field_name]
                Self::#enum_name(value) => (#field_name, value),
            });
        } else {
            return Err(Error::new_spanned(ty, "Invalid type").into());
        }
    }

    let static_desc = static_fields.and_then(|fields| {
        static_desc::input_object(
            &crate_name,
            [&ident.to_string(), &type_name],
            &InputObject {
                attrs: &object_args.attrs,
                visible: &object_args.visible,
                inaccessible: object_args.inaccessible,
                tags: &object_args.tags,
                oneof: true,
            },
            &static_desc::described_inputs(&crate_name, &fields),
        )
    });
    if tabled && static_desc.is_none() {
        return Ok(None);
    }

    let visible = visible_fn(&object_args.visible);
    if has_secret {
        parse_item.push(quote!(__fields.hide_object();));
    }
    let parse_body = code! {[crate_name; parse_item]
        #crate_name::resolver_utils::input_object(__gql_input, |__fields| {
            #(#parse_item)*
            ::std::option::Option::None
        })
    };
    let read = |body: TokenStream| {
        (mode == Mode::Full).then(|| code! {[crate_name, body, lazily]
            fn parse(__gql_input: ::std::option::Option<#crate_name::Value>) -> #crate_name::InputValueResult<Self> {
                #crate_name::resolver_utils::from_read(Self::read_value(&mut ::std::convert::From::from(__gql_input)))
            }

            fn read_value(__gql_input: &mut #crate_name::resolver_utils::Supplied<'_>) -> ::std::result::Result<Self, ::std::boxed::Box<#crate_name::resolver_utils::InputErrorParts>> {
                #body
            }

            #lazily
            fn as_raw_value(&self) -> ::std::option::Option<&Self::RawValueType> {
                ::std::option::Option::Some(self)
            }
        })
    };
    let type_info = static_desc::type_info(&gql_typename, static_desc, || {
        code! {[crate_name, gql_typename, desc, visible, inaccessible; schema_fields, tags, directives]
                fn create_type_info(registry: &mut #crate_name::registry::Registry) -> #crate_name::registry::Text {
                    registry.create_input_type::<Self, _>(#crate_name::registry::MetaTypeId::InputObject, |registry| #crate_name::registry::MetaType::InputObject {
                        name: #gql_typename,
                        description: #desc,
                        input_fields: {
                            let mut fields = #crate_name::hash::map();
                            #(#schema_fields)*
                            fields
                        },
                        visible: #visible,
                        inaccessible: #inaccessible,
                        tags: ::std::vec![ #(#tags),* ],
                        rust_typename: ::std::option::Option::Some(::std::any::type_name::<Self>()),
                        oneof: true,
                        directive_invocations: ::std::vec![ #(#directives),* ],
                    })
                }
        }
    });
    let expanded = if object_args.concretes.is_empty() {
        let read = read(parse_body);
        code! {[crate_name, ident, type_info, read, lazily; put_fields]
            impl #crate_name::InputType for #ident {
                type RawValueType = Self;

                #type_info

                #read

                #lazily
                fn to_value(&self) -> #crate_name::Result<#crate_name::Value> {
                    let (name, value): (&'static ::std::primitive::str, &dyn #crate_name::resolver_utils::InputFieldValue) = match self {
                        #(#put_fields)*
                    };
                    #crate_name::resolver_utils::input_object_value(name, &[value])
                }
            }

            impl #crate_name::InputObjectType for #ident {}
            impl #crate_name::OneofObjectType for #ident {}
        }
    } else {
        let mut code = Vec::new();
        let internal_parse = (mode == Mode::Full).then(|| code! {[crate_name, parse_body]
            fn __internal_parse(__gql_input: &mut #crate_name::resolver_utils::Supplied<'_>) -> ::std::result::Result<Self, ::std::boxed::Box<#crate_name::resolver_utils::InputErrorParts>> where Self: #crate_name::InputType {
                #parse_body
            }
        });
        let read = read(quote!(Self::__internal_parse(__gql_input)));

        code.push(code! {[impl_generics, ident, ty_generics, where_clause, crate_name, desc, visible, inaccessible, internal_parse; schema_fields, tags, directives, put_fields]
            impl #impl_generics #ident #ty_generics #where_clause {
                fn __internal_create_type_info(registry: &mut #crate_name::registry::Registry, name: &'static ::std::primitive::str) -> #crate_name::registry::Text where Self: #crate_name::InputType {
                    registry.create_input_type::<Self, _>(#crate_name::registry::MetaTypeId::InputObject, |registry| #crate_name::registry::MetaType::InputObject {
                        name: ::std::borrow::Cow::Borrowed(name),
                        description: #desc,
                        input_fields: {
                            let mut fields = #crate_name::hash::map();
                            #(#schema_fields)*
                            fields
                        },
                        visible: #visible,
                        inaccessible: #inaccessible,
                        tags: ::std::vec![ #(#tags),* ],
                        rust_typename: ::std::option::Option::Some(::std::any::type_name::<Self>()),
                        oneof: true,
                        directive_invocations: ::std::vec![ #(#directives),* ],
                    })
                }

                #internal_parse

                fn __internal_to_value(&self) -> #crate_name::Result<#crate_name::Value> where Self: #crate_name::InputType {
                    let (name, value): (&'static ::std::primitive::str, &dyn #crate_name::resolver_utils::InputFieldValue) = match self {
                        #(#put_fields)*
                    };
                    #crate_name::resolver_utils::input_object_value(name, &[value])
                }
            }
        });

        for concrete in &object_args.concretes {
            let gql_typename = concrete.input_name.as_ref().unwrap_or(&concrete.name);
            Named::Type.check(gql_typename, ident)?;
            let params = &concrete.params.0;
            let concrete_type = quote! { #ident<#(#params),*> };

            let def_bounds = if !concrete.bounds.0.is_empty() {
                let bounds = concrete.bounds.0.iter().map(|b| quote!(#b));
                Some(quote!(<#(#bounds),*>))
            } else {
                None
            };

            let expanded = code! {[def_bounds, crate_name, concrete_type, gql_typename, read, lazily]
                impl #def_bounds #crate_name::InputType for #concrete_type {
                    type RawValueType = Self;

                    fn type_name() -> ::std::borrow::Cow<'static, ::std::primitive::str> {
                        ::std::borrow::Cow::Borrowed(#gql_typename)
                    }

                    fn create_type_info(registry: &mut #crate_name::registry::Registry) -> #crate_name::registry::Text {
                        Self::__internal_create_type_info(registry, #gql_typename)
                    }

                    #read

                    #lazily
                    fn to_value(&self) -> #crate_name::Result<#crate_name::Value> {
                        self.__internal_to_value()
                    }
                }

                impl #def_bounds #crate_name::InputObjectType for #concrete_type {}
                impl #def_bounds #crate_name::OneofObjectType for #concrete_type {}
            };
            code.push(expanded);
        }
        quote!(#(#code)*)
    };

    Ok(Some(expanded))
}
