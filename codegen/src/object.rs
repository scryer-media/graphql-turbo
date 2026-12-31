// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use proc_macro2::{Span, TokenStream};
use quote::{ToTokens, quote};
use syn::{Attribute, Error, Ident, ImplItem, Index, ItemImpl, Type, ext::IdentExt};

use crate::{
    Mode,
    args::{self, RenameTarget, Resolvability, TypeDirectiveLocation},
    checked::{Checked, Variable},
    code::code,
    entry::Object,
    item::Docs,
    output_type::OutputType,
    resolver::{
        Resolvers, add_derived, arg_name, batch_value_type, element_of_vec, output_type,
        refuse_unknown,
    },
    schema_only, static_desc,
    table::{Method, ObjectImpl, Table, object_name},
    utils::{
        GeneratorResult, Named, Names, Text, allow_async, allow_signatures, extract_input_args,
        gen_directive_calls, get_cfg_attrs, get_crate_path, get_rustdoc, get_type_path_and_name,
        is_trait_object, parse_graphql_attrs, quiet, refuse_arguments, remove_graphql_attrs,
        some_text, type_name_of, without_parameters,
    },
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
    // Which resolver takes a representation with others, and these resolvers.
    let mut finds_batch = Vec::new();
    let mut batches = Vec::new();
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
        complex: false,
        guard: object_args.guard.as_ref(),
        names: Names::of(Named::Field),
        table: Table::new(&crate_name, mode),
        fields: Vec::new(),
        entries,
    };

    resolvers.table.guard_object(object_args.guard.as_ref());

    add_derived(&crate_name, &mut item_impl.items)?;

    allow_signatures(&mut item_impl.attrs, mode);
    for item in &mut item_impl.items {
        if let ImplItem::Fn(method) = item {
            let method_args: args::ObjectField =
                parse_graphql_attrs(&method.attrs)?.unwrap_or_default();

            let is_batch = method_args.entity && method_args.batch;
            refuse_unknown(method, method_args.batch && !is_batch, "batch")?;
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
                refuse_arguments(object_args.guard.as_ref(), &method.sig.ident, &args)?;

                let ty = output_type(&method.sig)?;

                let entity_type = match is_batch {
                    true => batch_value_type(&ty, "representation")?,
                    false => ty.value_type(),
                };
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

                // What to do with an error of an argument.
                let refuse = |error: TokenStream| match is_batch {
                    true => code!([error] { __batch.refuse(#error); continue; }),
                    false => code! {[crate_name, error]
                        return ::std::option::Option::Some((#crate_name::__private::Call::fail(#error), false));
                    },
                };
                for (ident, ty, arg) in &args {
                    let ty = match is_batch {
                        true => element_of_vec(ty).ok_or_else(|| {
                            let message = "An argument of a batch entity resolver must be a `Vec`, \
                                           which has one value for each representation.";
                            Error::new_spanned(ty, message)
                        })?,
                        false => ty,
                    };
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
                            #crate_name::__private::EntityParam {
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
                    getters.push(Checked::new(argument, ty, arg).read(
                        &crate_name,
                        &|Variable { mutable, ident, ty }| {
                            let refuse = refuse(quote!(__err));
                            code! {[mutable, ident, ty, crate_name, name, mutable_err, hide, refuse]
                                let #mutable #ident: #ty = match #crate_name::__private::entity_param(__params, #name, __ctx) {
                                    ::std::result::Result::Ok(value) => value,
                                    ::std::result::Result::Err(#mutable_err __err) => {
                                        #hide
                                        #refuse
                                    }
                                };
                            }
                        },
                        Some(quote!(#crate_name::__private::has_keys(__params, &[#name]))),
                        &|err| refuse(quote!(#err.into_server_error(__ctx.item.pos),)),
                    ));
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
                    method_args.guard.as_ref(),
                );

                // Whether the library asks the guard of the object before.
                let guarded = object_args.guard.is_some() && !method_args.skip_object_guard;
                if is_batch {
                    let lists: Vec<_> = (0..use_keys.len())
                        .map(|at| Ident::new(&format!("__list_{at}"), Span::call_site()))
                        .collect();
                    // Its place is that among all entity resolvers, so that one that
                    // `cfg` leaves out changes nothing for the others.
                    let number = Index::from(finds_batch.len());
                    batches.push(code! {[number, call, guarded; cfg_attrs, lists, getters, use_keys]
                        #(#cfg_attrs)*
                        #number => {
                            #(let mut #lists = ::std::vec::Vec::new();)*
                            while let ::std::option::Option::Some(__params) = __batch.take_next() {
                                #(#getters)*
                                #(#lists.push(#use_keys);)*
                            }
                            if __batch.is_empty() {
                                return ::std::option::Option::None;
                            }
                            #(let #use_keys = #lists;)*
                            ::std::option::Option::Some((#call, #guarded))
                        }
                    });
                }
                let taken = match is_batch {
                    true => {
                        let number = Index::from(finds_batch.len());
                        code!([number] ::std::option::Option::Some(#number))
                    }
                    false => quote!(::std::option::Option::None),
                };
                finds_batch.push((
                    args.len(),
                    code! {[entity_type, crate_name, taken; cfg_attrs, key_names]
                        #(#cfg_attrs)*
                        if __typename == <#entity_type as #crate_name::OutputType>::type_name()
                            && #crate_name::__private::has_keys(__params, &[ #(#key_names),* ])
                        {
                            return #taken;
                        }
                    },
                ));
                let find_one = || {
                    code! {[entity_type, crate_name, call, guarded; cfg_attrs, key_names, getters]
                        #(#cfg_attrs)*
                        if __typename == <#entity_type as #crate_name::OutputType>::type_name() {
                            if #crate_name::__private::has_keys(__params, &[ #(#key_names),* ]) {
                                #(#getters)*
                                return ::std::option::Option::Some((#call, #guarded));
                            }
                        }
                    }
                };
                if !is_batch {
                    find_entities.push((args.len(), find_one()));
                }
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
        federation: object_args.federation(),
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
            ) -> ::std::option::Option<(#crate_name::__private::Call<'__gql>, ::std::primitive::bool)> {
                #(#find_entities_iter)*
                ::std::option::Option::None
            }
        }
    };

    finds_batch.sort_by(|(a, _), (b, _)| b.cmp(a));
    let find_batches = (!batches.is_empty()).then(|| {
        let finds: Vec<_> = finds_batch.iter().map(|(_, code)| code).collect();
        code! {[crate_name; finds, batches]
            fn entity_batch(
                &self,
                __typename: &::std::primitive::str,
                __params: &#crate_name::hash::IndexMap<#crate_name::Name, #crate_name::Value>,
            ) -> ::std::option::Option<::std::primitive::u16> {
                #(#finds)*
                ::std::option::Option::None
            }

            fn batch_entities<'__gql>(
                &'__gql self,
                __ctx: &'__gql #crate_name::Context<'__gql>,
                __number: ::std::primitive::u16,
                __batch: &mut #crate_name::__private::EntityBatch<'__gql>,
            ) -> ::std::option::Option<(#crate_name::__private::Call<'__gql>, ::std::primitive::bool)> {
                match __number {
                    #(#batches)*
                    _ => ::std::option::Option::None,
                }
            }
        }
    });
    let find_entity = quote!(#find_entity #find_batches);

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
                )?,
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

            fn create_type_info(registry: &mut #crate_name::__private::Registry) -> #crate_name::__private::Text {
                let ty = registry.create_output_type::<Self, _>(#crate_name::__private::MetaTypeId::Object, |registry| {
                    #crate_name::__private::ObjectBuilder::new(
                        #gql_typename,
                        {
                            let mut fields = #crate_name::__private::map_for(#field_count);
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
                    fn __internal_create_type_info(registry: &mut #crate_name::__private::Registry, name: &'static ::std::primitive::str) -> #crate_name::__private::Text  where Self: #crate_name::OutputType {
                        let ty = registry.create_output_type::<Self, _>(#crate_name::__private::MetaTypeId::Object, |registry| {
                            #crate_name::__private::ObjectBuilder::new(
                                ::std::borrow::Cow::Borrowed(name),
                                {
                                    let mut fields = #crate_name::__private::map_for(#field_count);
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
            let ty = without_parameters(self_ty);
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

                    fn create_type_info(registry: &mut #crate_name::__private::Registry) -> #crate_name::__private::Text {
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
