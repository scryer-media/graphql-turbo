// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use crate::attrs::Data;
use proc_macro2::TokenStream;
use syn::Error;

use crate::{
    Mode,
    args::{self, RenameTarget},
    code::code,
    entry::Object,
    static_desc,
    utils::{
        GeneratorResult, Named, description, get_crate_path, member, type_name_of, visible_fn,
    },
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

    let desc = description(&object_args.attrs)?;

    let s = match &object_args.data {
        Data::Struct(e) => e,
        _ => {
            return Err(Error::new_spanned(
                ident,
                "MergedSubscription can only be applied to an struct.",
            )
            .into());
        }
    };

    let types: Vec<_> = s.fields.iter().map(|field| &field.ty).collect();

    let members: Vec<_> = match mode {
        Mode::Full => (s.fields.iter().enumerate())
            .map(|(number, field)| member(&field.ident, number))
            .collect(),
        Mode::SchemaOnly => Vec::new(),
    };

    let visible = visible_fn(&object_args.visible);
    let table = (object_args.generics.params.is_empty() && !object_args.name_type)
        .then(|| {
            let fields = static_desc::merged(&crate_name, ident, &types, "SubscriptionType")?;
            static_desc::object(
                &crate_name,
                [&ident.to_string(), &type_name],
                static_desc::doc_literal(&object_args.attrs)
                    .ok()?
                    .as_deref(),
                &Object::subscription(extends, &object_args.visible),
                &fields,
                None,
            )
        })
        .flatten();
    let type_info = static_desc::type_info(&gql_typename, table, || {
        code! {[crate_name, gql_typename, desc, extends, visible; types]
                fn create_type_info(registry: &mut #crate_name::registry::Registry) -> #crate_name::registry::Text {
                    registry.create_subscription_type::<Self, _>(|registry| {
                        let (fields, _) = registry.merged_fields(&[
                            #(<#types as #crate_name::SubscriptionType>::create_type_info),*
                        ]);
                        #crate_name::registry::MetaType::Object {
                            name: #gql_typename,
                            description: #desc,
                            fields,
                            cache_control: ::std::default::Default::default(),
                            extends: #extends,
                            keys: ::std::option::Option::None,
                            visible: #visible,
                            shareable: false,
                            resolvable: true,
                            inaccessible: false,
                            interface_object: false,
                            tags: ::std::default::Default::default(),
                            is_subscription: true,
                            rust_typename: ::std::option::Option::Some(::std::any::type_name::<Self>()),
                            directive_invocations: ::std::default::Default::default(),
                            requires_scopes: ::std::default::Default::default(),
                        }
                    })
                }

        }
    });
    let expanded = code! {[impl_generics, crate_name, ident, ty_generics, where_clause, type_info; members]
        impl #impl_generics #crate_name::SubscriptionType for #ident #ty_generics #where_clause {
            #type_info

            fn subscribe<'__gql>(
                &'__gql self,
                ctx: &'__gql #crate_name::Context<'__gql>,
            ) -> #crate_name::resolver_utils::Subscribed<'__gql> {
                #(
                    let subscribed = #crate_name::SubscriptionType::subscribe(&self.#members, ctx);
                    if !subscribed.is_none() {
                        return subscribed;
                    }
                )*
                #crate_name::resolver_utils::Subscribed::none()
            }
        }
    };
    Ok(expanded)
}
