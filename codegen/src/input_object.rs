use crate::attrs::Data;
use proc_macro2::TokenStream;
use quote::{ToTokens, quote};
use syn::{Error, ext::IdentExt};

use crate::{
    Mode,
    args::{self, RenameRuleExt, RenameTarget, TypeDirectiveLocation},
    assertion::{TypeKind, assert_kind},
    entry::{InputMap, InputObject, InputValue},
    static_desc,
    utils::{
        GeneratorResult, Names, default_text, gen_directive_calls, generate_default,
        get_crate_path, get_rustdoc, refuse, some_text, texts, type_name_of, visible_fn,
    },
};

pub fn generate(object_args: &args::InputObject, mode: Mode) -> GeneratorResult<TokenStream> {
    static_desc::table_or_code(|tabled| expand(object_args, mode, tabled))
}

/// With `tabled` the type describes itself in a table, and it is `None` if it
/// cannot. Without, it does so in code.
fn expand(
    object_args: &args::InputObject,
    mode: Mode,
    tabled: bool,
) -> GeneratorResult<Option<TokenStream>> {
    let crate_name = get_crate_path(&object_args.crate_path, object_args.internal);
    let lazily = static_desc::lazily();
    let (impl_generics, ty_generics, where_clause) = object_args.generics.split_for_impl();
    let ident = &object_args.ident;
    let tags = texts(&object_args.tags);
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

    let type_name = object_args
        .input_name
        .clone()
        .or_else(|| object_args.name.clone())
        .unwrap_or_else(|| RenameTarget::Type.rename(ident.to_string()));
    let gql_typename = type_name_of(&crate_name, object_args.name_type, &type_name);

    let desc = get_rustdoc(&object_args.attrs)?.map(|docs| some_text(Some(&docs)));

    let mut get_fields = Vec::new();
    let mut value_names = Vec::new();
    let mut value_fields = Vec::new();
    let mut fields = Vec::new();
    let mut schema_fields = Vec::new();
    let mut flatten_fields = Vec::new();
    // The static table's fields, `None` once one cannot be static.
    let self_type: syn::Type = syn::parse_quote!(#ident);
    let mut static_fields: Option<Vec<TokenStream>> = (tabled
        && object_args.generics.params.is_empty()
        && object_args.concretes.is_empty()
        && !object_args.name_type
        && object_args.directives.is_empty())
    .then(Vec::new);
    if tabled && static_fields.is_none() {
        return Ok(None);
    }

    // A flattened field reads the whole object, so the others leave their
    // values in it.
    let keep_values = s
        .fields
        .iter()
        .any(|field| field.flatten && !(field.skip || field.skip_input));
    let fail = quote!(return ::std::option::Option::None);
    let mut reads = false;

    let mut names = Names::of("a field");
    for field in &s.fields {
        let ident = field.ident.as_ref().unwrap();
        let ty = &field.ty;
        let name = field.name.clone().unwrap_or_else(|| {
            object_args
                .rename_fields
                .rename(ident.unraw().to_string(), RenameTarget::Field)
        });
        if field.skip || field.skip_input {
            fields.push(quote!(#ident: ::std::default::Default::default()));
            continue;
        }
        if !field.flatten {
            names.add(&name, ident)?;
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
            .filter(|_| mode == Mode::Full)
            .unwrap_or_default()
            .create_validators(&crate_name, quote!(&#ident), field.secret, &|check| {
                refuse(check, (!field.flatten).then_some(&*name))
            });
        let fail = if field.secret {
            quote! {
                __fields.hide_value();
                #fail
            }
        } else {
            fail.clone()
        };

        if tabled && field.flatten {
            return Ok(None);
        }
        if field.flatten {
            flatten_fields.push((ident, ty));

            let params = &object_args.generics.params;
            let assertion = assert_kind(
                &crate_name,
                &quote!(#params),
                &quote!(#ty),
                TypeKind::InputObject,
            );

            schema_fields.push(quote! {
                #assertion
                <#ty as  #crate_name::InputType>::create_type_info(registry);
                if let #crate_name::registry::MetaType::InputObject { input_fields, .. } =
                    registry.create_fake_input_type::<#ty>() {
                    ::std::iter::Extend::extend(&mut fields, input_fields);
                }
            });

            get_fields.push(quote! {
                let ::std::option::Option::Some(#mutable #ident) #annotation =
                    #crate_name::resolver_utils::input_flatten(__fields) else { #fail };
                #process_with
                #validators
            });

            fields.push(quote!(#ident));

            value_names.push(quote!(::std::option::Option::None));
            value_fields.push(ident);
            continue;
        }

        let value = InputValue {
            name: &name,
            default: generate_default(&field.default, &field.default_with, ty)?,
            default_text: default_text(&field.default, ty),
            deprecation: &field.deprecation,
            visible: &field.visible,
            inaccessible: field.inaccessible,
            tags: &field.tags,
            secret: field.secret,
            pattern: crate::validators::pattern(&field.validator),
        };
        if tabled && !field.directives.is_empty() {
            return Ok(None);
        }
        if let Some(fields) = &mut static_fields {
            let entry = static_desc::doc_literal(&field.attrs)
                .ok()
                .and_then(|description| {
                    let ty = static_desc::static_type(ty, Some(&self_type))?;
                    static_desc::input_value(&crate_name, &value, &ty, description.as_deref())
                });
            match entry {
                Some(entry) => fields.push(entry),
                None => return Ok(None),
            }
        }
        if !tabled {
            let desc = get_rustdoc(&field.attrs)?;
            schema_fields.push(value.register(
                &crate_name,
                InputMap::Object,
                ty,
                desc.as_ref().map(|desc| desc as &dyn ToTokens),
                &gen_directive_calls(
                    &crate_name,
                    &field.directives,
                    TypeDirectiveLocation::InputFieldDefinition,
                ),
            ));
        }

        if let Some(default) = &value.default {
            get_fields.push(quote! {
                let #ident: #ty = if __fields.given(#name) {
                    let ::std::option::Option::Some(#mutable #ident) =
                        #crate_name::resolver_utils::input_field(__fields, #name) else { #fail };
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
                    #crate_name::resolver_utils::input_field(__fields, #name) else { #fail };
                #process_with
                #validators
            });
        }

        value_names.push(quote!(::std::option::Option::Some(#name)));
        value_fields.push(ident);

        fields.push(quote!(#ident));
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
                    __fields.reject(error);
                    #fail;
                }
            }
        });
    let check = (!reads).then(|| quote!(if __fields.failed() { #fail; }));
    let parse_body = quote! {
        #crate_name::resolver_utils::input_object(value, #keep_values, |__fields| {
            #check
            #(#get_fields)*
            let obj = Self { #(#fields),* };
            #obj_validator
            ::std::option::Option::Some(obj)
        })
    };
    let read = |body: TokenStream| {
        (mode == Mode::Full).then(|| quote! {
            fn parse(value: ::std::option::Option<#crate_name::Value>) -> #crate_name::InputValueResult<Self> {
                #body
            }

            #lazily
            fn as_raw_value(&self) -> ::std::option::Option<&Self::RawValueType> {
                ::std::option::Option::Some(self)
            }
        })
    };
    let to_value_body = quote! {
        #crate_name::resolver_utils::input_object_value(
            &[ #(#value_names),* ],
            &[ #(&self.#value_fields),* ],
        )
    };

    let mut input_object_builder = Vec::new();
    input_object_builder.push(quote!(.rust_typename(::std::any::type_name::<Self>())));
    if let Some(desc) = desc {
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
                oneof: false,
            },
            &fields,
        )
    });
    if tabled && static_desc.is_none() {
        return Ok(None);
    }
    let type_info = static_desc::type_info(
        &crate_name,
        mode,
        quote!(InputType),
        &gql_typename,
        static_desc,
        || {
            quote! {
                fn create_type_info(registry: &mut #crate_name::registry::Registry) -> #crate_name::registry::Text {
                    registry.create_input_type::<Self, _>(#crate_name::registry::MetaTypeId::InputObject, |registry| {
                        #crate_name::registry::InputObjectBuilder::new(
                            #gql_typename,
                            {
                                let mut fields = #crate_name::hash::map();
                                #(#schema_fields)*
                                fields
                            },
                        )
                        #(#input_object_builder)*
                        .build()
                    })
                }
            }
        },
    );

    let expanded = if object_args.concretes.is_empty() {
        let read = read(parse_body);
        quote! {
            #[allow(clippy::all, clippy::pedantic, non_snake_case, unused_mut)]
            impl #impl_generics #crate_name::InputType for #ident #ty_generics #where_clause {
                type RawValueType = Self;

                #type_info

                #read

                #lazily
                fn to_value(&self) -> #crate_name::Result<#crate_name::Value> {
                    #to_value_body
                }
            }

            impl #impl_generics #crate_name::InputObjectType for #ident #ty_generics #where_clause {}
        }
    } else {
        let mut code = Vec::new();
        let internal_parse = (mode == Mode::Full).then(|| quote! {
            fn __internal_parse(value: ::std::option::Option<#crate_name::Value>) -> #crate_name::InputValueResult<Self> where Self: #crate_name::InputType {
                #parse_body
            }
        });
        let read = read(quote!(Self::__internal_parse(value)));

        code.push(quote! {
            #[allow(clippy::all, clippy::pedantic, non_snake_case, unused_mut)]
            impl #impl_generics #ident #ty_generics #where_clause {
                fn __internal_create_type_info_input_object(registry: &mut #crate_name::registry::Registry, name: &'static ::std::primitive::str) -> #crate_name::registry::Text where Self: #crate_name::InputType {
                    registry.create_input_type::<Self, _>(#crate_name::registry::MetaTypeId::InputObject, |registry| {
                        #crate_name::registry::InputObjectBuilder::new(
                            ::std::borrow::Cow::Borrowed(name),
                            {
                                let mut fields = #crate_name::hash::map();
                                #(#schema_fields)*
                                fields
                            },
                        )
                        #(#input_object_builder)*
                        .build()
                    })
                }

                #internal_parse

                fn __internal_to_value(&self) -> #crate_name::Result<#crate_name::Value> where Self: #crate_name::InputType {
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

                    fn create_type_info(registry: &mut #crate_name::registry::Registry) -> #crate_name::registry::Text {
                        Self::__internal_create_type_info_input_object(registry, #gql_typename)
                    }

                    #read

                    #lazily
                    fn to_value(&self) -> #crate_name::Result<#crate_name::Value> {
                        self.__internal_to_value()
                    }
                }

                impl #def_bounds #crate_name::InputObjectType for #concrete_type {}
            };
            code.push(expanded);
        }
        quote!(#(#code)*)
    };

    Ok(Some(expanded))
}
