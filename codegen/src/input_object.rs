// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use crate::attrs::Data;
use proc_macro2::{Ident, Literal, Punct, Spacing, Span, TokenStream};
use quote::{ToTokens, quote, quote_spanned};
use syn::{Error, ext::IdentExt};

use crate::{
    Mode,
    args::{self, RenameRuleExt, RenameTarget, TypeDirectiveLocation},
    assertion::{Also, Derived, TypeKind, assert_kind, parameters},
    code::code,
    entry::{InputMap, InputObject, InputValue},
    item::Ty,
    static_desc::{self, FieldTable},
    table::{allow_unsafe, fields_impl, made_places, places, slot, where_self},
    utils::{
        GeneratorResult, Named, Names, converted_number, default_text, description_if_any,
        gen_directive_calls, generate_default, get_crate_path, get_rustdoc, plain_default, quiet,
        texts, type_name_of, visible_fn,
    },
    validators::Check,
};

pub fn generate(object_args: &args::InputObject, mode: Mode) -> GeneratorResult<TokenStream> {
    let mut expanded = static_desc::table_or_code(|tabled| expand(object_args, mode, tabled))?;
    let derived = Derived {
        crate_path: &object_args.crate_path,
        internal: object_args.internal,
        ident: &object_args.ident,
        generics: &object_args.generics,
        concretes: &object_args.concretes,
    };
    expanded.extend(derived.assert_also(Also::Output, object_args.for_output()));
    Ok(expanded)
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
    )?;
    let s = match &object_args.data {
        Data::Struct(s) => s,
        _ => {
            return Err(
                Error::new_spanned(ident, "InputObject can only be applied to a struct.").into(),
            );
        }
    };

    for field in &s.fields {
        if field.ident.is_none() {
            return Err(Error::new_spanned(ident, "All fields must be named.").into());
        }
    }

    let suffix = object_args.input_name_suffix.as_ref();
    args::refuse_suffix_of_name_type(object_args.name_type, suffix)?;
    let type_name = args::input_name(object_args.input_name.as_ref(), suffix, || {
        let name = object_args.name.clone();
        name.unwrap_or_else(|| RenameTarget::Type.rename(ident.to_string()))
    })?;
    let gql_typename = type_name_of(
        &crate_name,
        Named::ty(object_args.internal),
        object_args.name_type,
        &type_name,
        ident,
    )?;

    let desc = description_if_any(&object_args.attrs)?;

    // The table with all that is known of the fields.
    let mut read_fields = Vec::new();
    let mut read_names = Vec::new();
    let mut descriptions = Vec::new();
    let mut read_options = Vec::new();
    let mut skipped = Vec::new();
    let mut value_names = Vec::new();
    let mut value_fields = Vec::new();
    let mut schema_fields = Vec::new();
    let mut flatten_fields = Vec::new();
    let mut empty_description = false;
    // The table of the fields for the schema, `None` once one needs code.
    let mut static_fields = Some(Vec::new());
    if tabled
        && !(object_args.generics.params.is_empty()
            && object_args.concretes.is_empty()
            && !object_args.name_type
            && object_args.directives.is_empty())
    {
        return Ok(None);
    }

    // All that is needed then is the table and the names of the fields.
    let only_table = tabled && mode == Mode::SchemaOnly;

    let mut names = Names::of(Named::Field);
    for field in &s.fields {
        let Some(ident) = &field.ident else {
            return Err(
                Error::new_spanned(&field.ty, "A field of an input object has a name.").into(),
            );
        };
        let ty = &field.ty;
        let name = field.name.clone().unwrap_or_else(|| {
            object_args
                .rename_fields
                .rename(ident.unraw().to_string(), RenameTarget::Field)
        });
        if field.skip || field.skip_input {
            skipped.push(ident);
            continue;
        }
        if ty.is_reference() {
            return Err(Error::new_spanned(
                ty.parsed(),
                "An input object owns what is in it: use `String` for text, `Vec` for a list, or \
                 the type itself.",
            )
            .into());
        }
        if !field.flatten {
            names.add(&name, ident)?;
        } else {
            if let Some(guard) = &field.guard {
                return Err(Error::new_spanned(
                    guard,
                    "A flattened field is not in the schema, so no request gives it: put the guard \
                 on the fields of its input object.",
                )
                .into());
            }
            field.federation().refuse(ident, "A flattened field")?;
        }

        let input_value = |ty: &Ty| -> GeneratorResult<_> {
            // Only a default depends on what the type is.
            let ty = (field.default.is_some() || field.default_with.is_some()).then(|| ty.parsed());
            let default = ty.map(|ty| generate_default(&field.default, &field.default_with, ty));
            Ok(InputValue {
                name: &name,
                default: default.transpose()?.flatten(),
                default_text: ty.and_then(|ty| default_text(&field.default, ty)),
                number: ty.and_then(|ty| converted_number(&field.default, ty)),
                deprecation: &field.deprecation,
                visible: &field.visible,
                inaccessible: field.inaccessible,
                tags: &field.tags,
                secret: field.secret,
                pattern: crate::validators::pattern(&field.validator),
                guard: field.guard.as_ref().filter(|_| mode == Mode::Full),
                federation: field.federation(),
            })
        };
        if only_table {
            let value = input_value(ty)?;
            let entry = (!field.flatten && field.directives.is_empty())
                .then(|| {
                    let description = static_desc::doc_literal(&field.attrs).ok()?;
                    let ty = static_desc::static_type(ty, Some(ident))?;
                    static_desc::input_value(&crate_name, &value, &ty, description.as_deref())
                })
                .flatten();
            let (Some(entry), Some(fields)) = (entry, &mut static_fields) else {
                return Ok(None);
            };
            fields.push(entry);
            value_names.push(name.to_string());
            value_fields.push(ident);
            continue;
        }

        let process_with = field
            .process_with
            .as_ref()
            .map(|fn_path| quote!(if __given { #fn_path(&mut *__gql_value); }));
        let validator = field.validator.as_ref().filter(|_| mode == Mode::Full);
        let limits = validator
            .filter(|_| field.process_with.is_none())
            .and_then(|validator| validator.limits(&crate_name, quiet(ident)));
        let validators = validator
            .filter(|_| limits.is_none())
            .cloned()
            .unwrap_or_default()
            .create_validators(
                (&crate_name, quiet(ident)),
                quote!(__gql_value),
                field.secret,
                &|check| {
                    let Check { result, complete } = check;
                    code! {[result, crate_name, complete]
                        if let ::std::result::Result::Err(error) = #result {
                            return #crate_name::__private::refusal(error #complete);
                        }
                    }
                },
            );
        let checked = (!validators.is_empty()).then(|| {
            quote! {
                let __gql_value: &#ty = __gql_value;
                #validators
            }
        });
        // A closure that is made a pointer has a second function around it, which a
        // function has not, but that knows neither `Self` nor the type's parameters.
        let named = tabled && !static_desc::mentions_self(&quote!(#ty #checked #process_with));
        let check = (process_with.is_some() || checked.is_some()).then(|| {
            let params = code!([ty] __gql_value: &mut #ty, __given: ::std::primitive::bool);
            let body = quote! {
                #process_with
                #checked
                ::std::option::Option::None
            };
            if named {
                code! {[params, crate_name, body]
                    .check({
                        fn __gql_check(#params) -> ::std::option::Option<#crate_name::__private::Refusal> {
                            #body
                        }
                        __gql_check
                    })
                }
            } else {
                quote!(.check(|#params| { #body }))
            }
        });
        let check = limits.or(check);
        let secret = field.secret.then(|| quote!(.secret()));

        if tabled && field.flatten {
            return Ok(None);
        }
        if field.flatten {
            flatten_fields.push((ident, ty));

            let assertion = assert_kind(
                &crate_name,
                &parameters(&object_args.generics),
                &quote!(#ty),
                TypeKind::InputObject,
            );

            let is_secret = field.secret;
            schema_fields.push(code! {[assertion, ty, is_secret]
                #assertion
                registry.flatten_input::<#ty>(&mut fields, #is_secret);
            });

            read_options.push((read_fields.len(), quote!(.flattened() #check #secret)));
            read_fields.push((ident, ty.span()));
            read_names.push(String::new());
            descriptions.push(String::new());
            static_fields = None;

            value_names.push(String::new());
            value_fields.push(ident);
            continue;
        }

        let value = input_value(ty)?;
        // The type, the description and the rest.
        let parts = (|| {
            let description = static_desc::doc_literal(&field.attrs).ok()?;
            let ty = if tabled {
                static_desc::static_type(ty, Some(ident))?
            } else {
                quote!(#ty)
            };
            let parts = static_desc::input_parts(&crate_name, &value, &ty)?;
            Some((ty, description, parts))
        })();
        let entry = parts
            .as_ref()
            .filter(|_| field.directives.is_empty())
            .and_then(|(ty, description, _)| {
                static_desc::input_value(&crate_name, &value, ty, description.as_deref())
            });
        match (entry, &mut static_fields) {
            (Some(entry), Some(fields)) => fields.push(entry),
            (None, _) if tabled => return Ok(None),
            (None, _) => static_fields = None,
            (Some(_), None) => {}
        }
        let (described, default_text, extra) = match parts {
            Some((_, description, parts)) => (description, parts.default_value, parts.extra),
            None => Default::default(),
        };
        // An empty description is not in the table that is read.
        empty_description |= described.as_deref() == Some("");
        let described = described.unwrap_or_default();
        let extra = extra.map(|extra| quote!(.extra(const { &#extra })));
        let default = value.default.as_ref().map(|default| {
            let text = default_text.unwrap_or_else(|| static_desc::opt_str(None));
            if let Some(value) = plain_default(&field.default, ty.parsed()) {
                let text = value.to_string();
                quote!(.is(#text, &#value))
            } else if matches!(field.default, Some(args::DefaultValue::Default)) {
                quote!(.or(#text, ::std::default::Default::default))
            } else if named && !static_desc::mentions_self(default) {
                code!([text, ty, default] .or(#text, {
                    fn __gql_default() -> #ty { #default }
                    __gql_default
                }))
            } else {
                code!([text, ty, default] .or(#text, || -> #ty { #default }))
            }
        });
        let options = quote!(#default #check #secret #extra);
        if !options.is_empty() {
            read_options.push((read_fields.len(), options));
        }
        read_fields.push((ident, ty.span()));
        read_names.push(name.to_string());
        descriptions.push(described);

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
                )?,
            ));
        }

        value_names.push(name.to_string());
        value_fields.push(ident);
    }

    if value_fields.is_empty() && skipped.is_empty() {
        return Err(Error::new_spanned(
            ident,
            "A GraphQL Input Object type must define one or more input fields.",
        )
        .into());
    }

    let input = InputObject {
        attrs: &object_args.attrs,
        visible: &object_args.visible,
        inaccessible: object_args.inaccessible,
        tags: &object_args.tags,
        oneof: false,
    };
    if only_table && let Some(fields) = &static_fields {
        let fields = static_desc::described_inputs(&crate_name, fields);
        let names = [&*ident.to_string(), &type_name];
        let Some(desc) = static_desc::input_object_desc(&crate_name, names, &input, &fields) else {
            return Ok(None);
        };
        let members = value_fields.chunks(static_desc::MOST_IN_TUPLE);
        let members = Some(quote!([ #([ #(#members)* ])* ]));
        if let Some(object) = desc.by_library(&crate_name, "__input_object", ident, members) {
            return Ok(Some(object));
        }
    }

    let visible = visible_fn(&object_args.visible);

    let check = match &object_args.validator {
        Some(expr) => code! {[crate_name, expr]
            ::std::option::Option::Some(|object: &Self| {
                #crate_name::__private::rejected(#crate_name::CustomValidator::check(&#expr, object))
            })
        },
        None => quote!(::std::option::Option::None),
    };
    let entries = {
        let all = read_fields.len();
        let count = Literal::usize_unsuffixed(all + skipped.len());
        let options = read_options.iter().map(|(index, options)| {
            // An error about these options is where the field is.
            let at = read_fields.get(*index).map(|(field, _)| quiet(field));
            let at = at.unwrap_or_else(Span::call_site);
            let slot = slot(*index, all, at);
            let mut and = Punct::new('&', Spacing::Alone);
            and.set_span(at);
            let given = Ident::new("Given", at);
            let all = Ident::new("__gql_all", at);
            quote_spanned!(at=> [#and #given #all.#slot](#options))
        });
        let all = (!read_options.is_empty()).then(|| quote!(__gql_all));
        let mut texts = String::new();
        if !descriptions.iter().all(String::is_empty) {
            for description in &descriptions {
                static_desc::push_text(&mut texts, description);
            }
        }
        let fields = places(read_fields.iter().copied());
        let skipped = made_places(&skipped);
        quote!(#count [#(#read_names)*] #texts #fields [#all #(#options)*] #skipped)
    };
    let in_one = tabled
        && mode == Mode::Full
        && !empty_description
        && object_args.validator.is_none()
        && object_args.concretes.is_empty()
        && object_args.generics.params.is_empty()
        && !static_desc::mentions_self(&entries);
    let read = (mode == Mode::Full).then(|| {
        code! {[crate_name, check, lazily]
            const READS: #crate_name::__private::Reads<Self> = #crate_name::__private::Reads::fields(#check);

            #[inline]
            fn parse(value: ::std::option::Option<#crate_name::Value>) -> #crate_name::InputValueResult<Self> {
                #crate_name::__private::from_read(Self::read_value(&mut ::std::convert::From::from(value)))
            }

            fn read_value(
                value: &mut #crate_name::__private::Supplied<'_>,
            ) -> ::std::result::Result<Self, ::std::boxed::Box<#crate_name::__private::InputErrorParts>> {
                #crate_name::__private::read_object(value)
            }

            #lazily
            fn as_raw_value(&self) -> ::std::option::Option<&Self::RawValueType> {
                ::std::option::Option::Some(self)
            }
        }
    });
    let value_names = value_names.join("\0");
    let to_value_body = match mode {
        Mode::Full => quote!(#crate_name::__private::write_object(self)),
        Mode::SchemaOnly => code! {[crate_name, value_names; value_fields]
            #crate_name::__private::input_object_value(
                #value_names,
                &[ #(&self.#value_fields),* ],
            )
        },
    };
    let table = (mode == Mode::Full).then(|| {
        let bound = (!object_args.concretes.is_empty()).then(|| quote!(#crate_name::InputType));
        fields_impl(
            &crate_name,
            object_args.internal,
            [
                quote!(#impl_generics),
                quote!(#ident #ty_generics),
                where_self(where_clause, bound),
            ],
            &quote!(ReadFields),
            &quote!(ReadColumns),
            quote!(#crate_name::__read_fields!(#entries)),
        )
    });
    // They are described once, where it says how they are read.
    let fields = static_fields.map(|fields| {
        if mode == Mode::Full && !empty_description {
            let ty = if tabled { quote!(#ident) } else { quote!(Self) };
            FieldTable::Other(code! {[crate_name, ty]
                #crate_name::__private::InputFields::Read(
                    <#ty as #crate_name::__private::ReadFields>::FIELDS.entries()
                )
            })
        } else {
            static_desc::described_inputs(&crate_name, &fields)
        }
    });
    let map = match &fields {
        Some(fields) => quote!(registry.described_inputs(const { #fields })),
        None => code!([crate_name; schema_fields] {
            let mut fields = #crate_name::__private::map();
            #(#schema_fields)*
            fields
        }),
    };

    let mut input_object_builder = Vec::new();
    input_object_builder.push(code!([].rust_typename(::std::any::type_name::<Self>())));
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
        input_object_builder.push(code!([; tags] .tags(::std::vec![ #(#tags),* ])));
    }
    if !object_args.directives.is_empty() {
        input_object_builder
            .push(code!([; directives] .directive_invocations(::std::vec![ #(#directives),* ])));
    }

    let static_desc = fields.as_ref().filter(|_| tabled).and_then(|fields| {
        let names = [&*ident.to_string(), &type_name];
        if !in_one {
            return static_desc::input_object(&crate_name, names, &input, fields);
        }
        let desc = static_desc::input_object_desc(&crate_name, names, &input, fields)?;
        let (listed, description) = (&desc.listed, &desc.description);
        let more = desc.more_or(&crate_name, false);
        let allow = allow_unsafe(object_args.internal);
        Some(
            code! {[crate_name, allow, ident, listed, description, entries, more]
                #crate_name::__read_object! { #ident #allow #listed #description #entries #more }
            },
        )
    });
    if tabled && static_desc.is_none() {
        return Ok(None);
    }
    if in_one {
        return Ok(static_desc);
    }
    let type_info = static_desc::type_info(&gql_typename, static_desc, || {
        code! {[crate_name, gql_typename, map; input_object_builder]
            fn create_type_info(registry: &mut #crate_name::__private::Registry) -> #crate_name::__private::Text {
                registry.create_input_type::<Self, _>(#crate_name::__private::MetaTypeId::InputObject, |registry| {
                    #crate_name::__private::InputObjectBuilder::new(
                        #gql_typename,
                        #map,
                    )
                    #(#input_object_builder)*
                    .build()
                })
            }
        }
    });

    let to_value = code! {[lazily, crate_name, to_value_body]
        #lazily
        fn to_value(&self) -> #crate_name::Result<#crate_name::Value> {
            #to_value_body
        }
    };
    let expanded = if object_args.concretes.is_empty() {
        code! {[table, impl_generics, crate_name, ident, ty_generics, where_clause, type_info, read, to_value]
            #table

            impl #impl_generics #crate_name::InputType for #ident #ty_generics #where_clause {
                type RawValueType = Self;

                #type_info

                #read

                #to_value
            }

            impl #impl_generics #crate_name::InputObjectType for #ident #ty_generics #where_clause {}
        }
    } else {
        let mut code = Vec::new();
        // As in `simple_object`.
        let desc_of = |name: &str, concrete: &args::ConcreteType, ty: &TokenStream| {
            fields.as_ref()?;
            if !object_args.directives.is_empty() || !concrete.bounds.0.is_empty() {
                return None;
            }
            let names = [&*static_desc::rust_name(ty), name];
            let fields = FieldTable::Other(quote!(<#ty>::__INTERNAL_INPUT_FIELDS));
            static_desc::input_object(&crate_name, names, &input, &fields)
        };
        let has_table = |concrete: &args::ConcreteType| {
            object_args.generics.lifetimes().next().is_none()
                && desc_of("", concrete, &quote!(#ident)).is_some()
        };
        if object_args.concretes.iter().any(has_table) {
            let where_clause = where_self(where_clause, Some(quote!(#crate_name::InputType)));
            code.push(
                code! {[impl_generics, ident, ty_generics, where_clause, crate_name, fields]
                    impl #impl_generics #ident #ty_generics #where_clause {
                        const __INTERNAL_INPUT_FIELDS: #crate_name::__private::InputFields = #fields;
                    }
                },
            );
        }
        let create = (!object_args.concretes.iter().all(has_table)).then(|| {
            code! {[crate_name, map; input_object_builder]
                fn __internal_create_type_info_input_object(registry: &mut #crate_name::__private::Registry, name: &'static ::std::primitive::str) -> #crate_name::__private::Text where Self: #crate_name::InputType {
                    registry.create_input_type::<Self, _>(#crate_name::__private::MetaTypeId::InputObject, |registry| {
                        #crate_name::__private::InputObjectBuilder::new(
                            ::std::borrow::Cow::Borrowed(name),
                            #map,
                        )
                        #(#input_object_builder)*
                        .build()
                    })
                }
            }
        });
        code.push(code! {[table, impl_generics, ident, ty_generics, where_clause, create, crate_name, to_value_body]
            #table

            impl #impl_generics #ident #ty_generics #where_clause {
                #create

                fn __internal_to_value(&self) -> #crate_name::Result<#crate_name::Value> where Self: #crate_name::InputType {
                    #to_value_body
                }
            }
        });

        for concrete in &object_args.concretes {
            let gql_typename = &concrete.name_as_input(suffix)?;
            Named::Type.check(gql_typename, ident)?;
            let params = &concrete.params.0;
            let concrete_type = quote! { #ident<#(#params),*> };

            let def_bounds = if !concrete.bounds.0.is_empty() {
                let bounds = concrete.bounds.0.iter().map(|b| quote!(#b));
                Some(quote!(<#(#bounds),*>))
            } else {
                None
            };

            let desc = has_table(concrete)
                .then(|| desc_of(gql_typename, concrete, &concrete_type))
                .flatten();
            let name = quote!(::std::borrow::Cow::Borrowed(#gql_typename));
            let type_info = static_desc::type_info(&name, desc, || {
                code! {[crate_name, gql_typename]
                    fn create_type_info(registry: &mut #crate_name::__private::Registry) -> #crate_name::__private::Text {
                        Self::__internal_create_type_info_input_object(registry, #gql_typename)
                    }
                }
            });

            let expanded = code! {[def_bounds, crate_name, concrete_type, type_info, read, lazily]
                impl #def_bounds #crate_name::InputType for #concrete_type {
                    type RawValueType = Self;

                    #type_info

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
