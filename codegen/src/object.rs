// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use proc_macro2::{Span, TokenStream};
use quote::{ToTokens, quote};
use syn::{Attribute, Error, Ident, ImplItem, ItemImpl, Type, ext::IdentExt};

use crate::{
    Mode,
    args::{self, RenameTarget, Resolvability, TypeDirectiveLocation},
    code::code,
    entry::Object,
    item::Docs,
    output_type::OutputType,
    resolver::{Resolvers, add_derived, arg_name, output_type, refuse_unknown},
    schema_only, static_desc,
    table::{Method, ObjectImpl, Table, object_name},
    utils::{
        GeneratorResult, Named, Names, Text, allow_async, allow_signatures, extract_input_args,
        gen_directive_calls, get_cfg_attrs, get_crate_path, get_rustdoc, get_type_path_and_name,
        is_trait_object, odd_name, parse_graphql_attrs, quiet, remove_graphql_attrs, some_text,
        type_name_of, while_checked,
    },
    validators::Check,
};

/// Statements that are there if a method with these `cfg` attributes is.
fn where_compiled(cfg_attrs: &[Attribute], statements: TokenStream) -> TokenStream {
    if cfg_attrs.is_empty() {
        return statements;
    }
    code!([statements; cfg_attrs] #(#cfg_attrs)* { #statements })
}

pub fn generate(
    object_args: &args::Object,
    item_impl: &mut ItemImpl,
    mode: Mode,
) -> GeneratorResult<TokenStream> {
    let crate_name = get_crate_path(&object_args.crate_path, object_args.internal);
    let (self_ty, self_name) = get_type_path_and_name(item_impl.self_ty.as_ref())?;
    let (impl_generics, _, where_clause) = item_impl.generics.split_for_impl();
    let type_name = object_args
        .name
        .clone()
        .unwrap_or_else(|| RenameTarget::Type.rename(self_name.clone()));
    let gql_typename = type_name_of(
        &crate_name,
        Named::ty(object_args.internal),
        object_args.name_type,
        &type_name,
        &self_ty,
    )?;

    let mut find_entities = Vec::new();
    let mut add_keys = Vec::new();
    let mut create_entity_types = Vec::new();

    let mut unresolvable_key = String::new();
    let mut has_fields = false;

    // The static table's fields, `None` once something cannot be static.
    let self_type: Option<Type> = match item_impl.self_ty.as_ref() {
        Type::Path(_) => Some(item_impl.self_ty.as_ref().clone()),
        _ => None,
    };
    let entries = (item_impl.generics.params.is_empty()
        && self_type.is_some()
        && object_args.concretes.is_empty()
        && !object_args.name_type
        && object_args.directives.is_empty()
        && !object_args.use_type_description)
        .then(Vec::new);
    let mut resolvers = Resolvers {
        crate_name: &crate_name,
        mode,
        self_type: self_type.as_ref(),
        rename_fields: object_args.rename_fields,
        rename_args: object_args.rename_args,
        guard: object_args.guard.as_ref(),
        complex: false,
        names: Names::of(Named::Field),
        table: Table::new(&crate_name, mode),
        fields: Vec::new(),
        entries,
    };

    add_derived(&crate_name, &mut item_impl.items)?;

    allow_signatures(&mut item_impl.attrs, mode);
    for item in &mut item_impl.items {
        if let ImplItem::Fn(method) = item {
            let method_args: args::ObjectField =
                parse_graphql_attrs(&method.attrs)?.unwrap_or_default();

            refuse_unknown(method, method_args.batch, "batch")?;
            let skip = method_args.skip;
            if method_args.entity {
                resolvers.entries = None;
                let cfg_attrs = get_cfg_attrs(&method.attrs);

                if method.sig.asyncness.is_none() {
                    return Err(Error::new_spanned(method, "Must be asynchronous").into());
                }
                if let Some(name) = method_args.unused_by_entity() {
                    let at = method
                        .attrs
                        .iter()
                        .find(|attr| attr.path().is_ident("graphql"));
                    return Err(no_use(at, "An entity resolver", name).into());
                }

                allow_async(method);
                let args = extract_input_args(&crate_name, method)?;

                let ty = output_type(&method.sig)?;

                let entity_type = ty.value_type();
                let mut key_names = Vec::new();
                let mut use_keys = Vec::new();
                let mut entity_params = Vec::new();
                let mut getters = Vec::new();
                let all_key = args.iter().all(|(_, _, arg)| !arg.key);

                if args.is_empty() {
                    return Err(Error::new_spanned(
                        method,
                        "Entity need to have at least one key.",
                    )
                    .into());
                }

                for (ident, ty, arg) in &args {
                    Text::refuse(ty, "an entity resolver")?;
                    if let Some(name) = arg.unused_by_entity() {
                        return Err(no_use(
                            &ident.ident,
                            "An argument of an entity resolver",
                            name,
                        )
                        .into());
                    }
                    let is_key = all_key || arg.key;
                    let name = arg_name(ident, arg, object_args.rename_args);

                    // What is no key is not in the schema.
                    let type_name = Ident::new(
                        if is_key {
                            "create_type_info"
                        } else {
                            "qualified_type_name"
                        },
                        Span::call_site(),
                    );
                    let registry = is_key.then(|| quote!(registry));
                    let is_secret = if arg.secret {
                        quote!(true)
                    } else {
                        quote!(<#ty as #crate_name::InputType>::TYPE_REF.is_secret())
                    };
                    entity_params.push(
                        code! {[name, ty, crate_name, type_name, registry, is_key, is_secret]
                            #crate_name::registry::EntityParam {
                                name: #name,
                                ty: <#ty as #crate_name::InputType>::#type_name(#registry),
                                is_key: #is_key,
                                is_secret: #is_secret,
                            }
                        },
                    );
                    if is_key {
                        key_names.push(name.clone());
                    }
                    let argument = &ident.ident;
                    let has_code = arg.process_with.is_some() || arg.validator.is_some();
                    let (ident, named) = while_checked(argument, ty, has_code);
                    let mutable = arg.process_with.is_some().then(|| quote!(mut));
                    let process = arg
                        .process_with
                        .as_ref()
                        .map(|process| quote!(#process(&mut #ident);));
                    let validators = arg.validator.clone().unwrap_or_default().create_validators(
                        (&crate_name, quiet(&ident)),
                        quote!(&#ident),
                        arg.secret,
                        &|Check { result, complete }| {
                            code! {[result, crate_name, complete]
                                if let ::std::result::Result::Err(__err) = #result {
                                    return ::std::option::Option::Some(
                                        #crate_name::resolver_utils::Call::fail(
                                            __err #complete .into_server_error(__ctx.item.pos),
                                        ),
                                    );
                                }
                            }
                        },
                    );
                    let mutable_err = arg.secret.then(|| quote!(mut));
                    let hide = arg.secret.then(|| quote!(__err.hide_value();));
                    if let Some(pattern) = crate::validators::pattern(&arg.validator) {
                        let method = method.sig.ident.unraw().to_string();
                        create_entity_types.push(where_compiled(
                            &cfg_attrs,
                            code! {[entity_type, crate_name, method, name, pattern]
                                registry.check_entity_pattern(
                                    &<#entity_type as #crate_name::OutputType>::type_name(),
                                    #method,
                                    #name,
                                    #pattern,
                                );
                            },
                        ));
                    }
                    let odd = odd_name(&ident);
                    getters.push(code! {[odd, mutable, ident, ty, crate_name, name, mutable_err, hide, process, validators, named]
                        #odd
                        let #mutable #ident: #ty = match #crate_name::resolver_utils::entity_param(__params, #name, __ctx) {
                            ::std::result::Result::Ok(value) => value,
                            ::std::result::Result::Err(#mutable_err __err) => {
                                #hide
                                return ::std::option::Option::Some(#crate_name::resolver_utils::Call::fail(__err));
                            }
                        };
                        #process
                        #validators
                        #named
                    });
                    use_keys.push(argument);
                }

                let keys = code! {[entity_type, crate_name; entity_params]
                    let params = [ #(#entity_params),* ];
                    registry.add_entity_params(&<#entity_type as #crate_name::OutputType>::type_name(), &params);
                };
                add_keys.push(where_compiled(&cfg_attrs, keys));
                create_entity_types.push(where_compiled(
                    &cfg_attrs,
                    code! {[entity_type, crate_name] <#entity_type as #crate_name::OutputType>::create_type_info(registry); },
                ));

                let field_ident = &method.sig.ident;
                let call = Method {
                    ident: field_ident,
                    at: quiet(field_ident),
                    is_async: true,
                    fallible: matches!(ty, OutputType::Result(_)),
                    args: Vec::new(),
                    cfg: Vec::new(),
                }
                .guarded_call(
                    &crate_name,
                    code!([field_ident; use_keys] self.#field_ident(__ctx, #(#use_keys),*)),
                    method_args.guard.as_ref().or(object_args.guard.as_ref()),
                );

                find_entities.push((
                    args.len(),
                    code! {[entity_type, crate_name, call; cfg_attrs, key_names, getters]
                        #(#cfg_attrs)*
                        if __typename == <#entity_type as #crate_name::OutputType>::type_name() {
                            if #crate_name::resolver_utils::has_keys(__params, &[ #(#key_names),* ]) {
                                #(#getters)*
                                return ::std::option::Option::Some(#call);
                            }
                        }
                    },
                ));
            } else if method_args.flatten && !method_args.skip {
                resolvers.flatten(method, &method_args)?;
                has_fields = true;
            } else if !method_args.skip {
                unresolvable_key.push_str(&resolvers.field(method, method_args)?);
                unresolvable_key.push(' ');
                has_fields = true;
            }

            if mode == Mode::SchemaOnly && !skip {
                schema_only::empty(&crate_name, method);
            }
            remove_graphql_attrs(&mut method.attrs);
        }
    }

    find_entities.sort_by(|(a, _), (b, _)| b.cmp(a));
    let find_entities_iter: Vec<_> = find_entities.iter().map(|(_, code)| code).collect();

    if !has_fields && create_entity_types.is_empty() {
        return Err(Error::new_spanned(
            self_ty,
            "A GraphQL Object type must define one or more fields.",
        )
        .into());
    }

    let keys = match &object_args.resolvability {
        Resolvability::Resolvable => None,
        Resolvability::Unresolvable { key: Some(key) } => Some(key.clone()),
        Resolvability::Unresolvable { key: None } => {
            unresolvable_key.pop(); // need to remove the trailing space
            Some(unresolvable_key.clone())
        }
    };
    let object = Object {
        cache_control: &object_args.cache_control,
        extends: object_args.extends,
        shareable: object_args.shareable,
        resolvable: matches!(object_args.resolvability, Resolvability::Resolvable),
        keys,
        visible: &object_args.visible,
        inaccessible: object_args.inaccessible,
        interface_object: object_args.interface_object,
        subscription: false,
        tags: &object_args.tags,
        requires_scopes: &object_args.requires_scopes,
    };

    let find_entity = if find_entities.is_empty() {
        quote!()
    } else {
        code! {[crate_name; find_entities_iter]
            fn find_entity<'__gql>(
                &'__gql self,
                __ctx: &'__gql #crate_name::Context<'__gql>,
                __typename: &::std::primitive::str,
                __params: &'__gql #crate_name::hash::IndexMap<#crate_name::Name, #crate_name::Value>,
            ) -> ::std::option::Option<#crate_name::resolver_utils::Call<'__gql>> {
                #(#find_entities_iter)*
                ::std::option::Option::None
            }
        }
    };

    let name = object_name(&crate_name, object_args.name_type, &type_name);
    let static_desc = resolvers.entries.as_ref().and_then(|entries| {
        let description = static_desc::doc_literal(&Docs::of(&item_impl.attrs)).ok()?;
        static_desc::object(
            &crate_name,
            [&static_desc::path_name(self_ty, &self_name), &type_name],
            description.as_deref(),
            &object,
            &static_desc::described(&crate_name, entries),
            None,
        )
    });
    // Only what has no table needs code.
    let code = match static_desc {
        Some(_) => None,
        None => Some((
            resolvers.register()?,
            object.build(
                &crate_name,
                description(object_args, &item_impl.attrs, &crate_name)?,
                &gen_directive_calls(
                    &crate_name,
                    &object_args.directives,
                    TypeDirectiveLocation::Object,
                ),
            ),
        )),
    };
    let (schema_fields, object_builder) = code.unwrap_or_default();
    let field_count = schema_fields.len();
    let table = resolvers.table;
    let shims = table.shims(quote!(impl #impl_generics #self_ty), quote!(#where_clause));
    let type_ref = static_desc::object_ref(&crate_name);
    let type_info = static_desc::type_info(&gql_typename, static_desc, || {
        code! {[type_ref, crate_name, gql_typename, field_count, object_builder; schema_fields, create_entity_types, add_keys]
            #type_ref

            fn create_type_info(registry: &mut #crate_name::registry::Registry) -> #crate_name::registry::Text {
                let ty = registry.create_output_type::<Self, _>(#crate_name::registry::MetaTypeId::Object, |registry| {
                    #crate_name::registry::ObjectBuilder::new(
                        #gql_typename,
                        {
                            let mut fields = #crate_name::hash::map_for(#field_count);
                            #(#schema_fields)*
                            fields
                        },
                    )
                    #object_builder
                    .build()
                });
                #(#create_entity_types)*
                #(#add_keys)*
                ty
            }
        }
    });

    let expanded = if object_args.concretes.is_empty() {
        let impls = ObjectImpl {
            crate_name: &crate_name,
            generics: quote!(#impl_generics),
            ty: quote!(#self_ty),
            where_clause: quote!(#where_clause),
            name,
            serial: object_args.serial,
            complex: false,
            is_dyn: is_trait_object(self_ty),
            tabled: false,
            methods: find_entity,
        }
        .generate(&table);
        code! {[shims, impls, impl_generics, crate_name, self_ty, where_clause, type_info]
            #[doc(hidden)]
            const _: () = {
                #shims

                #impls

                impl #impl_generics #crate_name::OutputType for #self_ty #where_clause {
                    #type_info
                }
            };
        }
    } else {
        let mut codes = Vec::new();

        codes.push(code! {[shims, impl_generics, self_ty, where_clause, crate_name, field_count, object_builder; schema_fields, create_entity_types, add_keys]
            #[doc(hidden)]
            const _: () = {
                #shims

                impl #impl_generics #self_ty #where_clause {
                    fn __internal_create_type_info(registry: &mut #crate_name::registry::Registry, name: &'static ::std::primitive::str) -> #crate_name::registry::Text  where Self: #crate_name::OutputType {
                        let ty = registry.create_output_type::<Self, _>(#crate_name::registry::MetaTypeId::Object, |registry| {
                            #crate_name::registry::ObjectBuilder::new(
                                ::std::borrow::Cow::Borrowed(name),
                                {
                                    let mut fields = #crate_name::hash::map_for(#field_count);
                                    #(#schema_fields)*
                                    fields
                                },
                            )
                            #object_builder
                            .build()
                        });
                        #(#create_entity_types)*
                        #(#add_keys)*
                        ty
                    }

                }
            };
        });

        for concrete in &object_args.concretes {
            if concrete.input_name.is_some() {
                let message = "`input_name` is for the derive macros, not for `#[Object]`.";
                return Err(Error::new_spanned(self_ty, message).into());
            }
            let gql_typename = &concrete.name;
            Named::Type.check(gql_typename, &self_ty)?;
            let params = &concrete.params.0;
            let ty = {
                let s = quote!(#self_ty).to_string();
                match s.rfind('<') {
                    Some(pos) => syn::parse_str(&s[..pos]).unwrap(),
                    None => self_ty.clone(),
                }
            };
            let concrete_type = quote! { #ty<#(#params),*> };

            let def_bounds = if !concrete.bounds.0.is_empty() {
                let bounds = concrete.bounds.0.iter().map(|b| quote!(#b));
                Some(quote!(<#(#bounds),*>))
            } else {
                None
            };

            let impls = ObjectImpl {
                crate_name: &crate_name,
                generics: quote!(#def_bounds),
                ty: concrete_type.clone(),
                where_clause: TokenStream::new(),
                name: quote!(Static(#gql_typename)),
                serial: object_args.serial,
                complex: false,
                is_dyn: false,
                tabled: false,
                methods: find_entity.clone(),
            }
            .generate(&table);
            codes.push(code! {[impls, def_bounds, crate_name, concrete_type, type_ref, gql_typename]
                #impls

                impl #def_bounds #crate_name::OutputType for #concrete_type {
                    #type_ref

                    fn type_name() -> ::std::borrow::Cow<'static, ::std::primitive::str> {
                        ::std::borrow::Cow::Borrowed(#gql_typename)
                    }

                    fn create_type_info(registry: &mut #crate_name::registry::Registry) -> #crate_name::registry::Text {
                        Self::__internal_create_type_info(registry, #gql_typename)
                    }
                }
            });
        }

        quote!(#(#codes)*)
    };

    Ok(expanded)
}

fn description(
    object_args: &args::Object,
    attrs: &[Attribute],
    crate_name: &syn::Path,
) -> GeneratorResult<Option<TokenStream>> {
    if object_args.use_type_description {
        return Ok(Some(some_text(Some(
            &quote!(<Self as #crate_name::Description>::description()),
        ))));
    }
    Ok(get_rustdoc(&Docs::of(attrs))?.map(|docs| some_text(Some(&docs))))
}

/// An error for what is given a value that nothing reads.
fn no_use(at: impl ToTokens, whose: &str, name: &str) -> Error {
    let message = format!("{whose} has no use for `{name}`: it is not in the schema.");
    Error::new_spanned(at, message)
}
