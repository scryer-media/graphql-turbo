use darling::ast::Data;
use proc_macro2::TokenStream;
use quote::quote;
use syn::{Error, ext::IdentExt};

use crate::{
    args::{self, RenameRuleExt, RenameTarget, TypeDirectiveLocation},
    static_desc,
    utils::{
        GeneratorResult, gen_deprecation, gen_directive_calls, generate_default, get_crate_path,
        get_rustdoc, refuse, visible_fn,
    },
};

pub fn generate(object_args: &args::InputObject) -> GeneratorResult<TokenStream> {
    let crate_name = get_crate_path(&object_args.crate_path, object_args.internal);
    let (impl_generics, ty_generics, where_clause) = object_args.generics.split_for_impl();
    let ident = &object_args.ident;
    let tags = object_args
        .tags
        .iter()
        .map(|tag| quote!(::std::string::ToString::to_string(#tag)))
        .collect::<Vec<_>>();
    let directives = gen_directive_calls(
        &crate_name,
        &object_args.directives,
        TypeDirectiveLocation::InputObject,
    );
    let s = match &object_args.data {
        Data::Struct(s) => s,
        _ => {
            return Err(
                Error::new_spanned(ident, "InputObject can only be applied to an struct.").into(),
            );
        }
    };

    for field in &s.fields {
        if field.ident.is_none() {
            return Err(Error::new_spanned(ident, "All fields must be named.").into());
        }
    }

    let gql_typename = if !object_args.name_type {
        let name = object_args
            .input_name
            .clone()
            .or_else(|| object_args.name.clone())
            .unwrap_or_else(|| RenameTarget::Type.rename(ident.to_string()));

        quote!(::std::borrow::Cow::Borrowed(#name))
    } else {
        quote!(<Self as #crate_name::TypeName>::type_name())
    };
    let gql_typename_string = if !object_args.name_type {
        let name = object_args
            .input_name
            .clone()
            .or_else(|| object_args.name.clone())
            .unwrap_or_else(|| RenameTarget::Type.rename(ident.to_string()));
        quote!(::std::string::ToString::to_string(#name))
    } else {
        quote!(::std::string::ToString::to_string(&#gql_typename))
    };

    let desc = get_rustdoc(&object_args.attrs)?;
    let has_desc = desc.is_some();
    let desc = desc
        .map(|s| quote! { ::std::option::Option::Some(::std::string::ToString::to_string(#s)) })
        .unwrap_or_else(|| quote! {::std::option::Option::None});

    let mut get_fields = Vec::new();
    let mut put_fields = Vec::new();
    let mut fields = Vec::new();
    let mut schema_fields = Vec::new();
    let mut flatten_fields = Vec::new();
    // The static table's fields, `None` once one cannot be static.
    let self_type: syn::Type = syn::parse_quote!(#ident);
    let mut static_fields: Option<Vec<TokenStream>> = (object_args.generics.params.is_empty()
        && object_args.concretes.is_empty()
        && !object_args.name_type
        && object_args.directives.is_empty())
    .then(Vec::new);

    // A flattened field reads the whole object, so the others leave their
    // values in it.
    let keep_values = s
        .fields
        .iter()
        .any(|field| field.flatten && !(field.skip || field.skip_input));
    let fail = quote! {
        return __fields.fail()
    };
    let mut reads = false;

    for field in &s.fields {
        let ident = field.ident.as_ref().unwrap();
        let ty = &field.ty;
        let name = field.name.clone().unwrap_or_else(|| {
            object_args
                .rename_fields
                .rename(ident.unraw().to_string(), RenameTarget::Field)
        });
        let inaccessible = field.inaccessible;
        let tags = field
            .tags
            .iter()
            .map(|tag| quote!(::std::string::ToString::to_string(#tag)))
            .collect::<Vec<_>>();

        let directive_invocations = gen_directive_calls(
            &crate_name,
            &field.directives,
            TypeDirectiveLocation::InputFieldDefinition,
        );

        if field.skip || field.skip_input {
            fields.push(quote!(#ident: ::std::default::Default::default()));
            continue;
        }
        reads = true;

        // A processor or a validator needs the type before the object is made.
        let mutable = field.process_with.is_some().then(|| quote!(mut));
        let annotation = (field.process_with.is_some() || field.validator.is_some())
            .then(|| quote!(: ::std::option::Option<#ty>));
        let process_with = match field.process_with.as_ref() {
            Some(fn_path) => quote! { #fn_path(&mut #ident); },
            None => Default::default(),
        };

        let validators = field
            .validator
            .clone()
            .unwrap_or_default()
            .create_validators(&crate_name, quote!(&#ident), |check| {
                refuse(&crate_name, check)
            })?;

        if field.flatten {
            static_fields = None;
            flatten_fields.push((ident, ty));

            let assert_generics = (!object_args.generics.params.is_empty()).then(|| {
                let generics_list = &object_args.generics.params;
                quote! { for(#generics_list) }
            });

            schema_fields.push(quote! {
                #crate_name::static_assertions_next::assert_impl!(#assert_generics #ty: #crate_name::InputObjectType);
                <#ty as  #crate_name::InputType>::create_type_info(registry);
                if let #crate_name::registry::MetaType::InputObject { input_fields, .. } =
                    registry.create_fake_input_type::<#ty>() {
                    fields.extend(input_fields);
                }
            });

            get_fields.push(quote! {
                let ::std::option::Option::Some(#mutable #ident) #annotation =
                    #crate_name::resolver_utils::input_flatten(&mut __fields) else { #fail };
                #process_with
                #validators
            });

            fields.push(quote!(#ident));

            put_fields.push(quote! {
                #crate_name::resolver_utils::put_flatten(&mut __values, &self.#ident);
            });
            continue;
        }

        let desc = get_rustdoc(&field.attrs)?;
        let has_desc = desc.is_some();
        let default = generate_default(&field.default, &field.default_with, ty)?;
        let schema_default = default.as_ref().map(|value| {
            quote! {
                ::std::option::Option::Some(#crate_name::registry::default_text::<#ty>(&#value))
            }
        });
        let secret = field.secret;

        if let Some(default) = default {
            get_fields.push(quote! {
                let #ident: #ty = if __fields.given(#name) {
                    let ::std::option::Option::Some(#mutable #ident) =
                        #crate_name::resolver_utils::input_field(&mut __fields, #name) else { #fail };
                    #process_with
                    #ident
                } else {
                    #default
                };
                #validators
            });
        } else {
            get_fields.push(quote! {
                let ::std::option::Option::Some(#mutable #ident) #annotation =
                    #crate_name::resolver_utils::input_field(&mut __fields, #name) else { #fail };
                #process_with
                #validators
            });
        }

        put_fields.push(quote! {
            #crate_name::resolver_utils::put_field(&mut __values, #name, &self.#ident);
        });

        fields.push(quote!(#ident));

        let has_visible = field.visible.is_some();
        let visible = visible_fn(&field.visible);
        let has_deprecation = !matches!(field.deprecation, args::Deprecation::NoDeprecated);
        let deprecation_expr = gen_deprecation(&field.deprecation, &crate_name);
        let has_tags = !tags.is_empty();
        let has_directive_invocations = !directive_invocations.is_empty();

        let mut input_sets = Vec::new();
        if has_desc {
            let desc = desc.as_ref().expect("checked desc");
            input_sets.push(quote! {
                input_value.description = ::std::option::Option::Some(::std::string::ToString::to_string(#desc));
            });
        }
        if let Some(schema_default) = schema_default {
            input_sets.push(quote!(input_value.default_value = #schema_default;));
        }
        if has_deprecation {
            input_sets.push(quote!(input_value.deprecation = #deprecation_expr;));
        }
        if has_visible {
            input_sets.push(quote!(input_value.visible = #visible;));
        }
        if inaccessible {
            input_sets.push(quote!(input_value.inaccessible = true;));
        }
        if has_tags {
            input_sets.push(quote!(input_value.tags = ::std::vec![ #(#tags),* ];));
        }
        if secret {
            input_sets.push(quote!(input_value.is_secret = true;));
        }
        if has_directive_invocations {
            input_sets.push(
                quote!(input_value.directive_invocations = ::std::vec![ #(#directive_invocations),* ];),
            );
        }

        if let Some(values) = &mut static_fields {
            let value = field
                .directives
                .is_empty()
                .then(|| {
                    let description = static_desc::doc_literal(&field.attrs).ok()?;
                    let ty = static_desc::static_type(ty, Some(&self_type))?;
                    let default =
                        generate_default(&field.default, &field.default_with, &ty).ok()?;
                    static_desc::input_value(
                        &crate_name,
                        &static_desc::InputValue {
                            name: &name,
                            description: description.as_deref(),
                            ty: &ty,
                            default,
                            deprecation: &field.deprecation,
                            visible: &field.visible,
                            inaccessible,
                            tags: &field.tags,
                            secret,
                        },
                    )
                })
                .flatten();
            match value {
                Some(value) => values.push(value),
                None => static_fields = None,
            }
        }

        schema_fields.push(quote! {
            {
                let input_value = #crate_name::registry::add_input_value(
                    &mut fields,
                    #name,
                    <#ty as #crate_name::InputType>::create_type_info(registry),
                );
                #(#input_sets)*
            }
        })
    }

    if fields.is_empty() {
        return Err(Error::new_spanned(
            ident,
            "A GraphQL Input Object type must define one or more input fields.",
        )
        .into());
    }

    let visible = visible_fn(&object_args.visible);

    let obj_validator = object_args
        .validator
        .as_ref()
        .map(|expr| {
            quote! {
                if let ::std::result::Result::Err(error) = #crate_name::CustomValidator::check(&#expr, &obj) {
                    return ::std::result::Result::Err(error);
                }
            }
        });
    let check = (!reads).then(|| quote!(if __fields.failed() { #fail; }));
    let parse_body = quote! {
        let mut __fields = #crate_name::resolver_utils::input_fields(
            value,
            <Self as #crate_name::InputType>::type_name,
            #keep_values,
        );
        #check
        #(#get_fields)*
        let obj = Self { #(#fields),* };
        #obj_validator
        ::std::result::Result::Ok(obj)
    };
    let to_value_body = quote! {
        let mut __values = #crate_name::resolver_utils::input_values();
        #(#put_fields)*
        __values.finish()
    };

    let mut input_object_builder = Vec::new();
    input_object_builder.push(quote!(.rust_typename(::std::any::type_name::<Self>())));
    if has_desc {
        input_object_builder.push(quote!(.description(#desc)));
    }
    if object_args.visible.is_some() {
        input_object_builder.push(quote!(.visible(#visible)));
    }
    if object_args.inaccessible {
        input_object_builder.push(quote!(.inaccessible(true)));
    }
    if !object_args.tags.is_empty() {
        input_object_builder.push(quote!(.tags(::std::vec![ #(#tags),* ])));
    }
    if !object_args.directives.is_empty() {
        input_object_builder.push(quote!(.directive_invocations(::std::vec![ #(#directives),* ])));
    }

    let static_desc = static_fields.and_then(|values| {
        let description = static_desc::doc_literal(&object_args.attrs).ok()?;
        let description = static_desc::opt_str(description.as_deref());
        let name = object_args
            .input_name
            .clone()
            .or_else(|| object_args.name.clone())
            .unwrap_or_else(|| RenameTarget::Type.rename(ident.to_string()));
        let visible = static_desc::visible(&object_args.visible)?;
        let inaccessible = object_args.inaccessible;
        let tags = static_desc::str_slice(&object_args.tags);
        let desc = static_desc::entry(
            quote!(#crate_name::registry::InputObjectDesc),
            &[
                ("fields", quote!(&[ #(#values),* ])),
                ("oneof", quote!(false)),
                ("visible", quote!(#visible)),
                ("inaccessible", quote!(#inaccessible)),
                ("tags", quote!(#tags)),
            ],
        );
        Some(static_desc::type_ref_const(
            &crate_name,
            &ident.to_string(),
            quote! {
                name: #name,
                description: #description,
                kind: #crate_name::registry::TypeDescKind::InputObject(#desc),
            },
        ))
    });
    let create_type_info = match &static_desc {
        Some(_) => static_desc::create_type_info(&crate_name, quote!(InputType)),
        None => quote! {
            fn create_type_info(registry: &mut #crate_name::registry::Registry) -> ::std::string::String {
                registry.create_input_type::<Self, _>(#crate_name::registry::MetaTypeId::InputObject, |registry| {
                    #crate_name::registry::InputObjectBuilder::new(
                        #gql_typename_string,
                        {
                            let mut fields = #crate_name::indexmap::IndexMap::new();
                            #(#schema_fields)*
                            fields
                        },
                    )
                    #(#input_object_builder)*
                    .build()
                })
            }
        },
    };

    let expanded = if object_args.concretes.is_empty() {
        quote! {
            #[allow(clippy::all, clippy::pedantic, non_snake_case, unused_mut)]
            impl #impl_generics #crate_name::InputType for #ident #ty_generics #where_clause {
                type RawValueType = Self;

                fn type_name() -> ::std::borrow::Cow<'static, ::std::primitive::str> {
                    #gql_typename
                }

                #static_desc

                #create_type_info

                fn parse(value: ::std::option::Option<#crate_name::Value>) -> #crate_name::InputValueResult<Self> {
                    #parse_body
                }

                fn to_value(&self) -> #crate_name::Value {
                    #to_value_body
                }

                fn as_raw_value(&self) -> ::std::option::Option<&Self::RawValueType> {
                    ::std::option::Option::Some(self)
                }
            }

            impl #impl_generics #crate_name::InputObjectType for #ident #ty_generics #where_clause {}
        }
    } else {
        let mut code = Vec::new();

        code.push(quote! {
            #[allow(clippy::all, clippy::pedantic, non_snake_case, unused_mut)]
            impl #impl_generics #ident #ty_generics #where_clause {
                fn __internal_create_type_info_input_object(registry: &mut #crate_name::registry::Registry, name: &str) -> ::std::string::String where Self: #crate_name::InputType {
                    registry.create_input_type::<Self, _>(#crate_name::registry::MetaTypeId::InputObject, |registry| {
                        #crate_name::registry::InputObjectBuilder::new(
                            ::std::string::ToString::to_string(name),
                            {
                                let mut fields = #crate_name::indexmap::IndexMap::new();
                                #(#schema_fields)*
                                fields
                            },
                        )
                        #(#input_object_builder)*
                        .build()
                    })
                }

                fn __internal_parse(value: ::std::option::Option<#crate_name::Value>) -> #crate_name::InputValueResult<Self> where Self: #crate_name::InputType {
                    #parse_body
                }

                fn __internal_to_value(&self) -> #crate_name::Value where Self: #crate_name::InputType {
                    #to_value_body
                }
            }
        });

        for concrete in &object_args.concretes {
            let gql_typename = concrete.input_name.as_ref().unwrap_or(&concrete.name);
            let params = &concrete.params.0;
            let concrete_type = quote! { #ident<#(#params),*> };

            let def_bounds = if !concrete.bounds.0.is_empty() {
                let bounds = concrete.bounds.0.iter().map(|b| quote!(#b));
                Some(quote!(<#(#bounds),*>))
            } else {
                None
            };

            let expanded = quote! {
                #[allow(clippy::all, clippy::pedantic, non_snake_case, unused_mut)]
                impl #def_bounds #crate_name::InputType for #concrete_type {
                    type RawValueType = Self;

                    fn type_name() -> ::std::borrow::Cow<'static, ::std::primitive::str> {
                        ::std::borrow::Cow::Borrowed(#gql_typename)
                    }

                    fn create_type_info(registry: &mut #crate_name::registry::Registry) -> ::std::string::String {
                        Self::__internal_create_type_info_input_object(registry, #gql_typename)
                    }

                    fn parse(value: ::std::option::Option<#crate_name::Value>) -> #crate_name::InputValueResult<Self> {
                        Self::__internal_parse(value)
                    }

                    fn to_value(&self) -> #crate_name::Value {
                        self.__internal_to_value()
                    }

                    fn as_raw_value(&self) -> ::std::option::Option<&Self::RawValueType> {
                        ::std::option::Option::Some(self)
                    }
                }

                impl #def_bounds #crate_name::InputObjectType for #concrete_type {}
            };
            code.push(expanded);
        }
        quote!(#(#code)*)
    };

    Ok(expanded)
}
