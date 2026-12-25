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
    table::{fields_impl, one_table, where_self},
    utils::{
        GeneratorResult, default_text, gen_directive_calls, generate_default, get_crate_path,
        get_rustdoc, some_text, texts, type_name_of, visible_fn,
    },
    validators::Check,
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

    // The table with all that is known of the fields.
    let mut read_fields = Vec::new();
    let mut skipped = Vec::new();
    let mut value_names = Vec::new();
    let mut value_fields = Vec::new();
    let mut schema_fields = Vec::new();
    let mut flatten_fields = Vec::new();
    let mut empty_description = false;
    // The table of the fields for the schema, `None` once one needs code.
    let self_type: syn::Type = syn::parse_quote!(#ident);
    let mut static_fields = Some(Vec::new());
    if tabled
        && !(object_args.generics.params.is_empty()
            && object_args.concretes.is_empty()
            && !object_args.name_type
            && object_args.directives.is_empty())
    {
        return Ok(None);
    }

    for field in &s.fields {
        let ident = field.ident.as_ref().unwrap();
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

        let process_with = field
            .process_with
            .as_ref()
            .map(|fn_path| quote!(if __given { #fn_path(&mut *#ident); }));
        let validators = field
            .validator
            .clone()
            .filter(|_| mode == Mode::Full)
            .unwrap_or_default()
            .create_validators(&crate_name, quote!(#ident), field.secret, &|check| {
                let Check { result, complete } = check;
                quote! {
                    if let ::std::result::Result::Err(error) = #result {
                        return #crate_name::resolver_utils::refusal(error #complete);
                    }
                }
            });
        let checked = (!validators.is_empty()).then(|| {
            quote! {
                let #ident: &#ty = #ident;
                #validators
            }
        });
        // A closure that is made a pointer has a second function around it, which a
        // function has not, but that knows neither `Self` nor the type's parameters.
        let named = tabled && !static_desc::mentions_self(&quote!(#ty #checked #process_with));
        let check = (process_with.is_some() || checked.is_some()).then(|| {
            let params = quote!(#ident: &mut #ty, __given: ::std::primitive::bool);
            let body = quote! {
                #process_with
                #checked
                ::std::option::Option::None
            };
            if named {
                quote! {
                    .check({
                        fn __gql_check(#params) -> ::std::option::Option<#crate_name::resolver_utils::Refusal> {
                            #body
                        }
                        __gql_check
                    })
                }
            } else {
                quote!(.check(|#params| { #body }))
            }
        });
        let secret = field.secret.then(|| quote!(.secret()));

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
                    fields.extend(input_fields);
                }
            });

            read_fields.push(quote!(#ident "" "" [(.flattened() #check #secret)]));
            static_fields = None;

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
        // The type, the description and the rest.
        let parts = (|| {
            let description = static_desc::doc_literal(&field.attrs).ok()?;
            let ty = if tabled {
                static_desc::static_type(ty, Some(&self_type))?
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
            if named && !static_desc::mentions_self(default) {
                quote!(.or(#text, {
                    fn __gql_default() -> #ty { #default }
                    __gql_default
                }))
            } else {
                quote!(.or(#text, || -> #ty { #default }))
            }
        });
        let options = quote!(#default #check #secret #extra);
        let options = (!options.is_empty()).then(|| quote!((#options)));
        read_fields.push(quote!(#ident #name #described [#options]));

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

        value_names.push(quote!(::std::option::Option::Some(#name)));
        value_fields.push(ident);
    }

    if read_fields.is_empty() && skipped.is_empty() {
        return Err(Error::new_spanned(
            ident,
            "A GraphQL Input Object type must define one or more input fields.",
        )
        .into());
    }

    let visible = visible_fn(&object_args.visible);

    let read_object = quote!(#crate_name::resolver_utils::read_object(value));
    let read_object = match &object_args.validator {
        Some(expr) => quote! {
            let object: Self = #read_object?;
            match #crate_name::CustomValidator::check(&#expr, &object) {
                ::std::result::Result::Ok(()) => ::std::result::Result::Ok(object),
                ::std::result::Result::Err(error) => #crate_name::resolver_utils::rejected(error),
            }
        },
        None => read_object,
    };
    let entries = {
        let skipped = (!skipped.is_empty()).then(|| quote!(; #(#skipped),*));
        quote!(#(#read_fields),* #skipped)
    };
    let in_one = tabled
        && mode == Mode::Full
        && !empty_description
        && object_args.validator.is_none()
        && object_args.concretes.is_empty()
        && object_args.generics.params.is_empty()
        && !static_desc::mentions_self(&entries);
    let read = (mode == Mode::Full && !in_one).then(|| {
        quote! {
            #[inline]
            fn parse(mut value: ::std::option::Option<#crate_name::Value>) -> #crate_name::InputValueResult<Self> {
                #crate_name::resolver_utils::from_read(Self::read_value(&mut value))
            }

            fn read_value(
                value: &mut ::std::option::Option<#crate_name::Value>,
            ) -> ::std::result::Result<Self, ::std::boxed::Box<#crate_name::resolver_utils::InputErrorParts>> {
                #read_object
            }

            #lazily
            fn as_raw_value(&self) -> ::std::option::Option<&Self::RawValueType> {
                ::std::option::Option::Some(self)
            }
        }
    });
    let to_value_body = match mode {
        Mode::Full => quote!(#crate_name::resolver_utils::write_object(self)),
        Mode::SchemaOnly => quote! {
            #crate_name::resolver_utils::input_object_value(
                &[ #(#value_names),* ],
                &[ #(&self.#value_fields),* ],
            )
        },
    };
    let table = (mode == Mode::Full && !in_one).then(|| {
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
            &quote!(ReadField),
            quote!(#crate_name::__read_fields!(#entries)),
        )
    });
    // They are described once, where it says how they are read.
    let fields = static_fields.map(|fields| {
        if mode == Mode::Full && !empty_description {
            let ty = if tabled { quote!(#ident) } else { quote!(Self) };
            quote! {
                #crate_name::registry::InputFields::Read(
                    <#ty as #crate_name::resolver_utils::ReadFields>::FIELDS.entries()
                )
            }
        } else {
            quote!(#crate_name::registry::InputFields::Described(&[ #(#fields),* ]))
        }
    });
    let map = match &fields {
        Some(fields) => quote!(registry.described_inputs(const { #fields })),
        None => quote!({
            let mut fields = #crate_name::hash::map();
            #(#schema_fields)*
            fields
        }),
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

    let input = InputObject {
        attrs: &object_args.attrs,
        visible: &object_args.visible,
        inaccessible: object_args.inaccessible,
        tags: &object_args.tags,
        oneof: false,
    };
    let static_desc = fields.as_ref().filter(|_| tabled).and_then(|fields| {
        let names = [&*ident.to_string(), &type_name];
        if !in_one {
            return static_desc::input_object(&crate_name, names, &input, fields);
        }
        let desc = static_desc::input_object_desc(&crate_name, names, &input, fields)?.args()?;
        Some(one_table(
            &crate_name,
            object_args.internal,
            ["READS", "Reads", "ReadTable", "__read_fields"],
            [ident, &desc, &entries],
            read_fields.len() + skipped.len(),
        ))
    });
    if tabled && static_desc.is_none() {
        return Ok(None);
    }
    let type_info = static_desc::type_info(&gql_typename, static_desc, || {
        quote! {
            fn create_type_info(registry: &mut #crate_name::registry::Registry) -> #crate_name::registry::Text {
                registry.create_input_type::<Self, _>(#crate_name::registry::MetaTypeId::InputObject, |registry| {
                    #crate_name::registry::InputObjectBuilder::new(
                        #gql_typename,
                        #map,
                    )
                    #(#input_object_builder)*
                    .build()
                })
            }
        }
    });

    let to_value = (!in_one).then(|| {
        quote! {
            #lazily
            fn to_value(&self) -> #crate_name::Result<#crate_name::Value> {
                #to_value_body
            }
        }
    });
    let expanded = if object_args.concretes.is_empty() {
        quote! {
            #table

            #[allow(clippy::all, clippy::pedantic, non_snake_case, unused_mut)]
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
            let fields = quote!(<#ty>::__INTERNAL_INPUT_FIELDS);
            static_desc::input_object(&crate_name, names, &input, &fields)
        };
        let has_table = |concrete: &args::ConcreteType| {
            object_args.generics.lifetimes().next().is_none()
                && desc_of("", concrete, &quote!(#ident)).is_some()
        };
        if object_args.concretes.iter().any(has_table) {
            let where_clause = where_self(where_clause, Some(quote!(#crate_name::InputType)));
            code.push(quote! {
                impl #impl_generics #ident #ty_generics #where_clause {
                    const __INTERNAL_INPUT_FIELDS: #crate_name::registry::InputFields = #fields;
                }
            });
        }
        let create = (!object_args.concretes.iter().all(has_table)).then(|| {
            quote! {
                fn __internal_create_type_info_input_object(registry: &mut #crate_name::registry::Registry, name: &'static str) -> #crate_name::registry::Text where Self: #crate_name::InputType {
                    registry.create_input_type::<Self, _>(#crate_name::registry::MetaTypeId::InputObject, |registry| {
                        #crate_name::registry::InputObjectBuilder::new(
                            ::std::borrow::Cow::Borrowed(name),
                            #map,
                        )
                        #(#input_object_builder)*
                        .build()
                    })
                }
            }
        });
        code.push(quote! {
            #table

            #[allow(clippy::all, clippy::pedantic, non_snake_case, unused_mut)]
            impl #impl_generics #ident #ty_generics #where_clause {
                #create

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

            let desc = has_table(concrete)
                .then(|| desc_of(gql_typename, concrete, &concrete_type))
                .flatten();
            let name = quote!(::std::borrow::Cow::Borrowed(#gql_typename));
            let type_info = static_desc::type_info(&name, desc, || {
                quote! {
                    fn create_type_info(registry: &mut #crate_name::registry::Registry) -> #crate_name::registry::Text {
                        Self::__internal_create_type_info_input_object(registry, #gql_typename)
                    }
                }
            });

            let expanded = quote! {
                #[allow(clippy::all, clippy::pedantic, non_snake_case, unused_mut)]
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
