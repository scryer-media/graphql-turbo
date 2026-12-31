// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use proc_macro2::{Literal, Span, TokenStream};
use quote::{ToTokens, quote, quote_spanned};
use syn::{
    Error, Ident, ImplItem, ItemImpl, Type, TypeImplTrait, TypeParamBound, ext::IdentExt,
    spanned::Spanned,
};

use crate::{
    Mode,
    args::{self, RenameRuleExt, RenameTarget, SubscriptionField, TypeDirectiveLocation},
    code::code,
    entry::{Field, FieldCode, Object},
    federation::Federation,
    item::Docs,
    output_type::OutputType,
    resolver::{Arguments, output_type, register_args},
    schema_only, static_desc,
    table::{Sent, ask, check, located, name_of, read_args, sent_pair_alone},
    utils::{
        GeneratorResult, Named, Names, allow_async, allow_signatures, description_if_any,
        extract_input_args, gen_complexity, gen_directive_calls, get_cfg_attrs, get_crate_path,
        get_rustdoc, get_type_path_and_name, mentions, parse_graphql_attrs, refuse_arguments,
        remove_graphql_attrs, some_text, type_name_of, without_lifetimes,
    },
};

pub fn generate(
    subscription_args: &args::Subscription,
    item_impl: &mut ItemImpl,
    mode: Mode,
) -> GeneratorResult<TokenStream> {
    let crate_name = get_crate_path(&subscription_args.crate_path, subscription_args.internal);
    let (self_ty, self_name) = get_type_path_and_name(item_impl.self_ty.as_ref())?;
    let generics = &item_impl.generics;
    let where_clause = &item_impl.generics.where_clause;
    let extends = subscription_args.extends;
    let directives = gen_directive_calls(
        &crate_name,
        &subscription_args.directives,
        TypeDirectiveLocation::Object,
    )?;

    let type_name = subscription_args
        .name
        .clone()
        .unwrap_or_else(|| RenameTarget::Type.rename(self_name.clone()));
    let gql_typename = type_name_of(
        &crate_name,
        Named::ty(subscription_args.internal),
        subscription_args.name_type,
        &type_name,
        &self_ty,
    )?;

    let desc = if subscription_args.use_type_description {
        Some(some_text(Some(
            &quote!(<Self as #crate_name::Description>::description()),
        )))
    } else {
        description_if_any(&Docs::of(&item_impl.attrs))?
    };

    let mut subscribes = Vec::new();
    let mut slots = Vec::new();
    // Those of them that the guard of the type is not for.
    let mut skips = Vec::new();
    let mut schema_fields = Vec::new();
    let mut sent = Sent::default();
    // The table's fields, `None` once something needs code.
    let self_type = item_impl.self_ty.as_ref().clone();
    let mut entries = (generics.params.is_empty()
        && matches!(self_type, Type::Path(_))
        && !subscription_args.name_type
        && subscription_args.directives.is_empty()
        && !subscription_args.use_type_description)
        .then(Vec::new);

    allow_signatures(&mut item_impl.attrs, mode);
    let mut names = Names::of(Named::Field);
    for item in &mut item_impl.items {
        if let ImplItem::Fn(method) = item {
            let field: SubscriptionField = parse_graphql_attrs(&method.attrs)?.unwrap_or_default();
            if field.skip {
                remove_graphql_attrs(&mut method.attrs);
                continue;
            }

            let ident = method.sig.ident.clone();
            let field_name = field.name.clone().unwrap_or_else(|| {
                subscription_args
                    .rename_fields
                    .rename(method.sig.ident.unraw().to_string(), RenameTarget::Field)
            });
            let cfg_attrs = get_cfg_attrs(&method.attrs);
            if cfg_attrs.is_empty() {
                names.add(&field_name, &ident)?;
            } else {
                Named::Field.check(&field_name, &ident)?;
            }

            if method.sig.asyncness.is_none() {
                return Err(Error::new_spanned(
                    method,
                    "The subscription stream function must be asynchronous",
                )
                .into());
            }

            if field.shared && !cfg!(feature = "shared-subscriptions") {
                return Err(Error::new_spanned(
                    &ident,
                    "`shared` needs the feature `shared-subscriptions` of `graphql-turbo`",
                )
                .into());
            }

            allow_async(method);
            let args = extract_input_args(&crate_name, method)?;
            refuse_arguments(subscription_args.guard.as_ref(), &ident, &args)?;
            let arguments = Arguments::new(
                &crate_name,
                &args,
                subscription_args.rename_args,
                Some(&self_type),
                entries.is_some(),
            )?;
            let ty = output_type(&method.sig)?;
            let res_ty = ty.value_type();
            let stream_ty = if let Type::ImplTrait(TypeImplTrait { bounds, .. }) = &res_ty {
                let mut r = None;
                for b in bounds {
                    if let TypeParamBound::Trait(b) = b {
                        r = Some(quote! { dyn #b });
                    }
                }
                quote! { #r }
            } else {
                quote! { #res_ty }
            };
            // Those of the method are not known where its type is registered.
            let stream_ty = match method.sig.generics.lifetimes().next() {
                Some(_) => without_lifetimes(&stream_ty),
                None => stream_ty,
            };

            let entry = Field {
                name: &field_name,
                deprecation: &field.deprecation,
                cache_control: &args::CacheControl::default(),
                external: false,
                requires: None,
                provides: None,
                visible: &field.visible,
                shareable: false,
                inaccessible: false,
                tags: &[],
                override_from: None,
                requires_scopes: &[],
                shared: field.shared && mode == Mode::Full,
                unshared: false,
                federation: Federation::default(),
            };
            if let Some(fields) = &mut entries {
                let field = (cfg_attrs.is_empty()
                    && field.directives.is_empty()
                    && field
                        .complexity
                        .as_ref()
                        .filter(|_| mode == Mode::Full)
                        .is_none())
                .then(|| {
                    let ty = static_desc::static_type(&stream_ty, Some(&self_type))?;
                    static_desc::field(
                        &crate_name,
                        &entry,
                        &code!([ty, crate_name] <#ty as #crate_name::__private::Stream>::Item),
                        static_desc::doc_literal(&Docs::of(&method.attrs))
                            .ok()?
                            .as_deref(),
                        arguments.entries.as_ref()?,
                    )
                })
                .flatten();
                match field {
                    Some(field) => fields.push(field),
                    None => entries = None,
                }
            }
            let register = entry.register(
                &crate_name,
                &code!([stream_ty, crate_name] <#stream_ty as #crate_name::__private::Stream>::Item),
                FieldCode {
                    description: get_rustdoc(&Docs::of(&method.attrs))?,
                    args: &register_args(&crate_name, &args, subscription_args.rename_args)?,
                    complexity: gen_complexity(
                        // What a field costs only matters to a query.
                        field.complexity.as_ref().filter(|_| mode == Mode::Full),
                        &args,
                        subscription_args.rename_args,
                    )?,
                    directives: &gen_directive_calls(
                        &crate_name,
                        &field.directives,
                        TypeDirectiveLocation::FieldDefinition,
                    )?,
                    to_list: false,
                },
            );
            schema_fields.push(quote!(#(#cfg_attrs)* #register));
            if mode == Mode::SchemaOnly {
                schema_only::empty(&crate_name, method);
                remove_graphql_attrs(&mut method.attrs);
                continue;
            }

            let params = arguments.params;
            let read = |outcome, args: &[_]| {
                read_args(&crate_name, &Ident::new(outcome, Span::call_site()), args)
            };
            let use_params = params.iter().map(|arg| &arg.ident.ident);
            let at = Span::call_site().located_at(ty.value_type().span());
            let mut its_name = ident.clone();
            its_name.set_span(at);
            let call = quote_spanned!(at=> self.#its_name(__ctx, #(#use_params),*));
            let fallible = matches!(ty, OutputType::Result(_));
            // It is where the type is, so that errors about what the method returns are
            // too.
            let constructor = |name| located(&crate_name, &Ident::new(name, at), at);
            let its = if cfg_attrs.is_empty() {
                sent.stream(&ident, at)
            } else {
                sent_pair_alone(&crate_name, at)
            };
            let subscribe = match &field.guard {
                Some(guard) => {
                    // Who is refused is not told what is wrong with the arguments, but for
                    // those that the guard asks for.
                    let asked = guard.to_token_stream();
                    let (first, rest): (Vec<_>, Vec<_>) = (params.iter().cloned())
                        .partition(|arg| mentions(asked.clone(), &arg.ident.ident));
                    let (first, rest) = (read("NotStarted", &first), read("NotStarted", &rest));
                    let check = check(&crate_name, guard);
                    let constructor = constructor(match field.shared {
                        true => "subscribe_guarded_shared",
                        false => "subscribe_guarded",
                    });
                    let result = if fallible {
                        code! {[call, crate_name]
                            #call.await.map_err(|err| {
                                #crate_name::__private::NotStarted::Refused(
                                    ::std::convert::Into::into(err)
                                )
                            })
                        }
                    } else {
                        quote!(::std::result::Result::Ok(#call.await))
                    };
                    code! {[constructor, first, check, rest, result, its]
                        #constructor(#its, async move {
                            #first
                            #check
                            #rest
                            #result
                        })
                    }
                }
                None => {
                    let constructor = constructor(match (fallible, field.shared) {
                        (true, false) => "try_subscribe",
                        (false, false) => "subscribe",
                        (true, true) => "try_subscribe_shared",
                        (false, true) => "subscribe_shared",
                    });
                    let read_args = read("Subscribed", &params);
                    code!([read_args, constructor, its, call]
                        #read_args
                        #constructor(#its, #call)
                    )
                }
            };
            let slot = Literal::usize_unsuffixed(slots.len());
            subscribes.push(code! {[slot, subscribe; cfg_attrs]
                #(#cfg_attrs)*
                #slot => {
                    #subscribe
                }
            });
            if field.skip_object_guard {
                skips.push(Literal::usize_unsuffixed(slots.len()));
            }
            slots.push(name_of(&field_name, &cfg_attrs));

            remove_graphql_attrs(&mut method.attrs);
        }
    }

    if schema_fields.is_empty() {
        return Err(Error::new_spanned(
            self_ty,
            "A GraphQL Object type must define one or more fields.",
        )
        .into());
    }

    let field_count = schema_fields.len();

    let subscribe = (mode == Mode::Full).then(|| {
        let sent = sent.prove(&crate_name);
        // The library asks it before anything here is called.
        let guard = subscription_args.guard.as_ref().map(|guard| {
            let ask = ask(&crate_name, guard);
            code! {[crate_name, ask; skips]
                const FIELDS: #crate_name::__private::SubscriptionTable =
                    #crate_name::__private::SubscriptionTable::guarded(Self::NAMES, &[#(#skips),*]);

                fn guard<'__gql>(
                    &'__gql self,
                    _: ::std::primitive::u16,
                    __ctx: &'__gql #crate_name::Context<'__gql>,
                ) -> #crate_name::__private::Call<'__gql> {
                    #ask
                }
            }
        });
        code! {[crate_name, sent, guard; slots, subscribes]
            const NAMES: &'static [&'static ::std::primitive::str] = &[#(#slots),*];

            #guard

            fn subscribe<'__gql>(
                &'__gql self,
                slot: ::std::primitive::u16,
                __ctx: &'__gql #crate_name::Context<'__gql>,
            ) -> #crate_name::__private::Subscribed<'__gql> {
                #sent
                match slot {
                    #(#subscribes)*
                    _ => #crate_name::__private::Subscribed::none(),
                }
            }
        }
    });

    let object = Object::subscription(extends, &subscription_args.visible);
    let table = entries.and_then(|entries| {
        static_desc::object(
            &crate_name,
            [&static_desc::path_name(self_ty, &self_name), &type_name],
            static_desc::doc_literal(&Docs::of(&item_impl.attrs))
                .ok()?
                .as_deref(),
            &object,
            &static_desc::described(&crate_name, &entries),
            None,
        )
    });
    let object_builder = object.build(&crate_name, desc, &directives);
    let type_info = static_desc::type_info(&gql_typename, table, || {
        code! {[crate_name, gql_typename, field_count, object_builder; schema_fields]
                fn create_type_info(registry: &mut #crate_name::__private::Registry) -> #crate_name::__private::Text {
                    registry.create_subscription_type::<Self, _>(|registry| #crate_name::__private::ObjectBuilder::new(
                        #gql_typename,
                        {
                            let mut fields = #crate_name::__private::map_for(#field_count);
                            #(#schema_fields)*
                            fields
                        },
                    )
                    #object_builder
                    .build())
                }

        }
    });
    let expanded = code! {[generics, crate_name, self_ty, where_clause, type_info, subscribe]
        impl #generics #crate_name::SubscriptionType for #self_ty #where_clause {
            #type_info

            #subscribe
        }
    };

    Ok(expanded)
}
