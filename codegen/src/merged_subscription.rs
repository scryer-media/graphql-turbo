// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use crate::attrs::Data;
use proc_macro2::{Literal, TokenStream};
use syn::Error;

use crate::{
    Mode,
    args::{self, RenameTarget},
    code::code,
    entry::Object,
    static_desc,
    utils::{GeneratorResult, Named, description_if_any, get_crate_path, member, type_name_of},
};

pub fn generate(
    object_args: &args::MergedSubscription,
    mode: Mode,
) -> GeneratorResult<TokenStream> {
    let crate_name = get_crate_path(&object_args.crate_path, object_args.internal);
    let ident = &object_args.ident;
    let (impl_generics, ty_generics, where_clause) = object_args.generics.split_for_impl();
    let extends = object_args.extends;
    let type_name = object_args
        .name
        .clone()
        .unwrap_or_else(|| RenameTarget::Type.rename(ident.to_string()));
    let gql_typename = type_name_of(
        &crate_name,
        Named::ty(object_args.internal),
        object_args.name_type,
        &type_name,
        ident,
    )?;

    let desc = description_if_any(&object_args.attrs)?;

    let s = match &object_args.data {
        Data::Struct(e) => e,
        _ => {
            return Err(Error::new_spanned(
                ident,
                "MergedSubscription can only be applied to a struct.",
            )
            .into());
        }
    };

    let types: Vec<_> = s.fields.iter().map(|field| &field.ty).collect();

    // The fields of the members follow one another, and so do their slots.
    let subscribe = (mode == Mode::Full).then(|| {
        let subscribes: Vec<_> = (s.fields.iter().enumerate())
            .map(|(number, field)| {
                let member = member(&field.ident, number);
                let number = Literal::usize_unsuffixed(number);
                code!([number, crate_name, member]
                    #number => #crate_name::SubscriptionType::subscribe(&self.#member, slot, ctx),)
            })
            .collect();
        let guards: Vec<_> = (s.fields.iter().enumerate())
            .map(|(number, field)| {
                let member = member(&field.ident, number);
                let number = Literal::usize_unsuffixed(number);
                code!([number, crate_name, member]
                    #number => #crate_name::SubscriptionType::guard(&self.#member, slot, ctx),)
            })
            .collect();
        code! {[crate_name; types, subscribes, guards]
            const FIELDS: #crate_name::__private::SubscriptionTable =
                #crate_name::__private::SubscriptionTable::merged(&[
                    #(<#types as #crate_name::SubscriptionType>::FIELDS),*
                ]);

            fn guard<'__gql>(
                &'__gql self,
                slot: ::std::primitive::u16,
                ctx: &'__gql #crate_name::Context<'__gql>,
            ) -> #crate_name::__private::Call<'__gql> {
                let (member, slot) = <Self as #crate_name::SubscriptionType>::FIELDS.member(slot);
                match member {
                    #(#guards)*
                    _ => #crate_name::__private::Call::refuse(ctx),
                }
            }

            fn subscribe<'__gql>(
                &'__gql self,
                slot: ::std::primitive::u16,
                ctx: &'__gql #crate_name::Context<'__gql>,
            ) -> #crate_name::__private::Subscribed<'__gql> {
                let (member, slot) = <Self as #crate_name::SubscriptionType>::FIELDS.member(slot);
                match member {
                    #(#subscribes)*
                    _ => #crate_name::__private::Subscribed::none(),
                }
            }
        }
    });

    let object = Object::subscription(extends, &object_args.visible);
    let table = (object_args.generics.params.is_empty() && !object_args.name_type)
        .then(|| {
            let fields = static_desc::merged(&crate_name, ident, &types, "SubscriptionType")?;
            static_desc::object(
                &crate_name,
                [&ident.to_string(), &type_name],
                static_desc::doc_literal(&object_args.attrs)
                    .ok()?
                    .as_deref(),
                &object,
                &fields,
                None,
            )
        })
        .flatten();
    let object_builder = object.build(&crate_name, desc, &[]);
    let type_info = static_desc::type_info(&gql_typename, table, || {
        code! {[crate_name, gql_typename, object_builder; types]
                fn create_type_info(registry: &mut #crate_name::__private::Registry) -> #crate_name::__private::Text {
                    registry.create_subscription_type::<Self, _>(|registry| {
                        let (fields, _) = registry.merged_fields(&[
                            #(<#types as #crate_name::SubscriptionType>::create_type_info),*
                        ]);
                        #crate_name::__private::ObjectBuilder::new(#gql_typename, fields)
                            #object_builder
                            .build()
                    })
                }

        }
    });
    let expanded = code! {[impl_generics, crate_name, ident, ty_generics, where_clause, type_info, subscribe]
        impl #impl_generics #crate_name::SubscriptionType for #ident #ty_generics #where_clause {
            #type_info

            #subscribe
        }
    };
    Ok(expanded)
}
