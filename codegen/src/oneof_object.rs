use crate::attrs::{Data, Style};
use proc_macro2::TokenStream;
use quote::{ToTokens, quote};
use syn::{Error, Type};

use crate::{
    Mode,
    args::{self, RenameRuleExt, RenameTarget, TypeDirectiveLocation},
    entry::{InputMap, InputObject, InputValue},
    static_desc,
    utils::{
        GeneratorResult, description, gen_directive_calls, get_crate_path, get_rustdoc, refuse,
        texts, type_name_of, visible_fn,
    },
};

pub fn generate(object_args: &args::OneofObject, mode: Mode) -> GeneratorResult<TokenStream> {
    let crate_name = get_crate_path(&object_args.crate_path, object_args.internal);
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
    let gql_typename = type_name_of(&crate_name, object_args.name_type, &type_name);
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
    let mut put_fields = Vec::new();
    // The static table's fields, `None` once one cannot be static.
    let self_type: Type = syn::parse_quote!(#ident);
    let mut static_fields: Option<Vec<TokenStream>> = (object_args.generics.params.is_empty()
        && object_args.concretes.is_empty()
        && !object_args.name_type
        && object_args.directives.is_empty())
    .then(Vec::new);

    for variant in s {
        let enum_name = &variant.ident;
        let field_name = variant.name.clone().unwrap_or_else(|| {
            object_args
                .rename_fields
                .rename(enum_name.to_string(), RenameTarget::Field)
        });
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
        let ty = match ty {
            Type::Group(tg) => &*tg.elem,
            ty => ty,
        };

        if let Type::Path(_) = ty {
            enum_names.push(enum_name);

            let value = InputValue {
                name: &field_name,
                default: None,
                deprecation: &variant.deprecation,
                visible: &variant.visible,
                inaccessible: variant.inaccessible,
                tags: &variant.tags,
                secret: variant.secret,
                pattern: crate::validators::pattern(&variant.validator),
            };
            let option_ty: Type = syn::parse_quote!(::std::option::Option<#ty>);
            if !variant.directives.is_empty() {
                static_fields = None;
            }
            if let Some(fields) = &mut static_fields {
                let entry = static_desc::doc_literal(&variant.attrs)
                    .ok()
                    .and_then(|description| {
                        let ty = static_desc::static_type(&option_ty, Some(&self_type))?;
                        static_desc::input_value(&crate_name, &value, &ty, description.as_deref())
                    });
                match entry {
                    Some(entry) => fields.push(entry),
                    None => static_fields = None,
                }
            }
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

            let validators = variant
                .validator
                .clone()
                .unwrap_or_default()
                .create_validators(&crate_name, quote!(&value), variant.secret, &|check| {
                    refuse(&crate_name, check, Some(&field_name))
                });
            let hide = variant.secret.then(|| quote!(__fields.hide_value();));

            parse_item.push(quote! {
                if __fields.only(#field_name) {
                    let ::std::option::Option::Some(value): ::std::option::Option<#ty> =
                        #crate_name::resolver_utils::input_field(&mut __fields, #field_name)
                    else {
                        #hide
                        return __fields.fail();
                    };
                    #validators
                    return ::std::result::Result::Ok(Self::#enum_name(value));
                }
            });

            put_fields.push(quote! {
                Self::#enum_name(value) => {
                    #crate_name::resolver_utils::put_field(&mut __values, #field_name, value);
                }
            });
        } else {
            return Err(Error::new_spanned(ty, "Invalid type").into());
        }
    }

    let static_desc = static_fields.and_then(|fields| {
        static_desc::input_object(
            &crate_name,
            &ident.to_string(),
            &type_name,
            &InputObject {
                attrs: &object_args.attrs,
                visible: &object_args.visible,
                inaccessible: object_args.inaccessible,
                tags: &object_args.tags,
                oneof: true,
            },
            &fields,
        )
    });

    let visible = visible_fn(&object_args.visible);
    let parse_body = match mode {
        Mode::Full => quote! {
            let mut __fields = #crate_name::resolver_utils::input_fields(
                value,
                <Self as #crate_name::InputType>::type_name,
                false,
            );
            #(#parse_item)*
            __fields.fail()
        },
        Mode::SchemaOnly => quote!(#crate_name::resolver_utils::schema_only_input()),
    };
    let create_type_info = match &static_desc {
        Some(_) => static_desc::create_type_info(&crate_name, quote!(InputType)),
        None => quote! {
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
        },
    };
    let expanded = if object_args.concretes.is_empty() {
        quote! {
            impl #crate_name::InputType for #ident {
                type RawValueType = Self;

                fn type_name() -> ::std::borrow::Cow<'static, ::std::primitive::str> {
                    #gql_typename
                }

                #static_desc

                #create_type_info

                fn parse(value: ::std::option::Option<#crate_name::Value>) -> #crate_name::InputValueResult<Self> {
                    #parse_body
                }

                fn to_value(&self) -> #crate_name::Result<#crate_name::Value> {
                    let mut __values = #crate_name::resolver_utils::input_values();
                    match self {
                        #(#put_fields)*
                    }
                    __values.finish()
                }

                fn as_raw_value(&self) -> ::std::option::Option<&Self::RawValueType> {
                    ::std::option::Option::Some(self)
                }
            }

            impl #crate_name::InputObjectType for #ident {}
            impl #crate_name::OneofObjectType for #ident {}
        }
    } else {
        let mut code = Vec::new();

        code.push(quote! {
            #[allow(clippy::all, clippy::pedantic)]
            impl #impl_generics #ident #ty_generics #where_clause {
                fn __internal_create_type_info(registry: &mut #crate_name::registry::Registry, name: &'static str) -> #crate_name::registry::Text where Self: #crate_name::InputType {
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

                fn __internal_parse(value: ::std::option::Option<#crate_name::Value>) -> #crate_name::InputValueResult<Self> where Self: #crate_name::InputType {
                    #parse_body
                }

                fn __internal_to_value(&self) -> #crate_name::Result<#crate_name::Value> where Self: #crate_name::InputType {
                    let mut __values = #crate_name::resolver_utils::input_values();
                    match self {
                        #(#put_fields)*
                    }
                    __values.finish()
                }
            }
        });

        for concrete in &object_args.concretes {
            let gql_typename = &concrete.name;
            let params = &concrete.params.0;
            let concrete_type = quote! { #ident<#(#params),*> };

            let def_bounds = if !concrete.bounds.0.is_empty() {
                let bounds = concrete.bounds.0.iter().map(|b| quote!(#b));
                Some(quote!(<#(#bounds),*>))
            } else {
                None
            };

            let expanded = quote! {
                #[allow(clippy::all, clippy::pedantic)]
                impl #def_bounds #crate_name::InputType for #concrete_type {
                    type RawValueType = Self;

                    fn type_name() -> ::std::borrow::Cow<'static, ::std::primitive::str> {
                        ::std::borrow::Cow::Borrowed(#gql_typename)
                    }

                    fn create_type_info(registry: &mut #crate_name::registry::Registry) -> #crate_name::registry::Text {
                        Self::__internal_create_type_info(registry, #gql_typename)
                    }

                    fn parse(value: ::std::option::Option<#crate_name::Value>) -> #crate_name::InputValueResult<Self> {
                        Self::__internal_parse(value)
                    }

                    fn to_value(&self) -> #crate_name::Result<#crate_name::Value> {
                        self.__internal_to_value()
                    }

                    fn as_raw_value(&self) -> ::std::option::Option<&Self::RawValueType> {
                        ::std::option::Option::Some(self)
                    }
                }

                impl #def_bounds #crate_name::InputObjectType for #concrete_type {}
                impl #def_bounds #crate_name::OneofObjectType for #concrete_type {}
            };
            code.push(expanded);
        }
        quote!(#(#code)*)
    };

    Ok(expanded)
}
