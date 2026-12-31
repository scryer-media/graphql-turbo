// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use proc_macro2::TokenStream;
use quote::quote;
use syn::{ImplItem, ItemImpl, Type};

use crate::{
    Mode, args,
    code::code,
    resolver::{Resolvers, add_derived, refuse_unknown},
    schema_only, static_desc,
    table::Table,
    utils::{
        GeneratorResult, Named, Names, allow_signatures, get_crate_path, get_type_path_and_name,
        parse_graphql_attrs, remove_graphql_attrs,
    },
};

pub fn generate(
    object_args: &args::ComplexObject,
    item_impl: &mut ItemImpl,
    mode: Mode,
) -> GeneratorResult<TokenStream> {
    let crate_name = get_crate_path(&object_args.crate_path, object_args.internal);
    let (self_ty, _) = get_type_path_and_name(item_impl.self_ty.as_ref())?;
    let generics = item_impl.generics.clone();
    let where_clause = &generics.where_clause;

    // The static table's fields, `None` once something cannot be static.
    let self_type: Option<Type> = match item_impl.self_ty.as_ref() {
        Type::Path(_) => Some(item_impl.self_ty.as_ref().clone()),
        _ => None,
    };
    let entries = (generics.params.is_empty() && self_type.is_some()).then(Vec::new);
    let mut resolvers = Resolvers {
        crate_name: &crate_name,
        mode,
        self_type: self_type.as_ref(),
        rename_fields: object_args.rename_fields,
        rename_args: object_args.rename_args,
        complex: true,
        guard: object_args.guard.as_ref(),
        unshared: object_args.unshared,
        names: Names::of(Named::Field),
        table: Table::of_complex(&crate_name, mode),
        fields: Vec::new(),
        entries,
    };

    resolvers.table.guard_object(object_args.guard.as_ref());

    add_derived(&crate_name, &mut item_impl.items)?;

    allow_signatures(&mut item_impl.attrs, mode);
    for item in &mut item_impl.items {
        if let ImplItem::Fn(method) = item {
            let field: args::ObjectField = parse_graphql_attrs(&method.attrs)?.unwrap_or_default();
            refuse_unknown(method, field.entity, "entity")?;
            let skip = field.skip;
            if field.flatten && !field.skip {
                resolvers.flatten(method, &field)?;
            } else if !field.skip {
                resolvers.field(method, field)?;
            }
            if mode == Mode::SchemaOnly && !skip {
                schema_only::empty(&crate_name, method);
            }
            remove_graphql_attrs(&mut method.attrs);
        }
    }

    let field_list = match &resolvers.entries {
        Some(fields) => {
            let fields = static_desc::complex(&crate_name, fields);
            code! {[crate_name, fields]
            const FIELD_LIST: #crate_name::__private::FieldList =
                #crate_name::__private::FieldList::Static(#fields);
            }
        }
        None => {
            let schema_fields = resolvers.register()?;
            code! {[crate_name; schema_fields]
                fn fields(registry: &mut #crate_name::__private::Registry) -> ::std::vec::Vec<(#crate_name::__private::Text, #crate_name::__private::MetaField)> {
                    let mut fields = ::std::vec::Vec::new();
                    #(#schema_fields)*
                    fields
                }
            }
        }
    };
    let table = resolvers.table;

    let (table_entries, slots) = match mode {
        Mode::Full => (table.table(None, false, None), table.methods(false)),
        Mode::SchemaOnly => (
            quote!(&#crate_name::__private::ObjectTable::EMPTY),
            TokenStream::new(),
        ),
    };
    let shims = table.shims(quote!(impl #generics #self_ty), quote!(#where_clause));
    let expanded = code! {[shims, generics, crate_name, self_ty, where_clause, field_list, table_entries, slots]
        #shims

        impl #generics #crate_name::__private::ComplexObject for #self_ty #where_clause {
            #field_list

            const TABLE: &'static #crate_name::__private::ObjectTable = #table_entries;

            #slots
        }
    };

    Ok(expanded)
}
