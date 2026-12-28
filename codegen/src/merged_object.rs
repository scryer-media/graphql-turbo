// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use crate::attrs::Data;
use proc_macro2::TokenStream;
use quote::quote;
use syn::Error;

use crate::{
    Mode,
    args::{self, RenameTarget, TypeDirectiveLocation},
    code::code,
    entry::Object,
    static_desc,
    table::{ObjectImpl, Table, object_name},
    utils::{
        GeneratorResult, Named, description, gen_directive_calls, get_crate_path, member, texts,
        type_name_of, visible_fn,
    },
};

pub fn generate(object_args: &args::MergedObject, mode: Mode) -> GeneratorResult<TokenStream> {
    let crate_name = get_crate_path(&object_args.crate_path, object_args.internal);
    let ident = &object_args.ident;
    let (impl_generics, ty_generics, where_clause) = object_args.generics.split_for_impl();
    let extends = object_args.extends;
    let shareable = object_args.shareable;
    let inaccessible = object_args.inaccessible;
    let interface_object = object_args.interface_object;
    let tags = texts(&object_args.tags);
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

    let directives = gen_directive_calls(
        &crate_name,
        &object_args.directives,
        TypeDirectiveLocation::Object,
    );

    let desc = description(&object_args.attrs)?;

    let s = match &object_args.data {
        Data::Struct(e) => e,
        _ => {
            return Err(Error::new_spanned(
                ident,
                "MergedObject can only be applied to an struct.",
            )
            .into());
        }
    };

    let mut types = Vec::new();
    for field in &s.fields {
        types.push(&field.ty);
    }

    // The members are parts of the object, the last one first: of two fields with
    // one name the later one counts, as in the schema.
    let mut table = Table::new(&crate_name, mode);
    for (number, field) in s.fields.iter().enumerate().rev() {
        let member = member(&field.ident, number);
        table.part(quote!(&self.#member));
    }
    let name = object_name(&crate_name, object_args.name_type, &type_name);
    let impls = ObjectImpl {
        crate_name: &crate_name,
        generics: quote!(#impl_generics),
        ty: quote!(#ident #ty_generics),
        where_clause: quote!(#where_clause),
        name,
        serial: object_args.serial,
        complex: false,
        is_dyn: false,
        tabled: false,
        methods: TokenStream::new(),
    }
    .generate(&table);

    let visible = visible_fn(&object_args.visible);
    let table = (object_args.generics.params.is_empty()
        && !object_args.name_type
        && object_args.directives.is_empty())
    .then(|| {
        let fields = static_desc::merged(&crate_name, ident, &types, "OutputType")?;
        static_desc::object(
            &crate_name,
            [&ident.to_string(), &type_name],
            static_desc::doc_literal(&object_args.attrs)
                .ok()?
                .as_deref(),
            &Object {
                cache_control: &object_args.cache_control,
                extends,
                shareable,
                resolvable: true,
                keys: None,
                visible: &object_args.visible,
                inaccessible,
                interface_object,
                subscription: false,
                tags: &object_args.tags,
                requires_scopes: &[],
            },
            &fields,
            None,
        )
    })
    .flatten();
    let type_ref = static_desc::object_ref(&crate_name);
    let cache_control = static_desc::cache_control(&crate_name, &object_args.cache_control)
        .unwrap_or_else(|| quote!(::std::default::Default::default()));
    let type_info = static_desc::type_info(&gql_typename, table, || {
        code! {[type_ref, crate_name, gql_typename, desc, extends, shareable, inaccessible, interface_object, visible, cache_control; types, tags, directives]
                #type_ref

                fn create_type_info(registry: &mut #crate_name::registry::Registry) -> #crate_name::registry::Text {
                    registry.create_output_type::<Self, _>(#crate_name::registry::MetaTypeId::Object, |registry| {
                        let (fields, cache_control) = registry.merged_object(#cache_control, &[
                            #(<#types as #crate_name::OutputType>::create_type_info),*
                        ]);
                        #crate_name::registry::MetaType::Object {
                            name: #gql_typename,
                            description: #desc,
                            fields,
                            cache_control,
                            extends: #extends,
                            shareable: #shareable,
                            resolvable: true,
                            inaccessible: #inaccessible,
                            interface_object: #interface_object,
                            tags: ::std::vec![ #(#tags),* ],
                            keys: ::std::option::Option::None,
                            visible: #visible,
                            is_subscription: false,
                            rust_typename: ::std::option::Option::Some(::std::any::type_name::<Self>()),
                            directive_invocations: ::std::vec![ #(#directives),* ],
                            requires_scopes: ::std::vec![],
                        }
                    })
                }
        }
    });
    let expanded = code! {[impls, impl_generics, crate_name, ident, ty_generics, where_clause, type_info]
        #impls

        impl #impl_generics #crate_name::OutputType for #ident #ty_generics #where_clause {
            #type_info
        }
    };
    Ok(expanded)
}
