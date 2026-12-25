use proc_macro2::TokenStream;
use quote::quote;
use syn::{ImplItem, ItemImpl, Type};

use crate::{
    Mode, args,
    resolver::{Resolvers, add_derived, refuse_unknown},
    schema_only, static_desc,
    table::Table,
    utils::{
        GeneratorResult, get_crate_path, get_type_path_and_name, parse_graphql_attrs,
        remove_graphql_attrs,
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
        guard: object_args.guard.as_ref(),
        complex: Some(&generics),
        table: Table::new(&crate_name, mode),
        fields: Vec::new(),
        entries,
    };

    add_derived(&crate_name, self_ty, &mut item_impl.items)?;

    if mode == Mode::SchemaOnly {
        schema_only::allow_unused(&mut item_impl.attrs);
    }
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
            let fields = static_desc::columns(&crate_name, fields);
            quote! {
            const FIELD_LIST: #crate_name::registry::FieldList =
                #crate_name::registry::FieldList::Static(#fields);

            fn fields(registry: &mut #crate_name::registry::Registry) -> ::std::vec::Vec<(#crate_name::registry::Text, #crate_name::registry::MetaField)> {
                <Self as #crate_name::ComplexObject>::FIELD_LIST.build(registry)
            }
            }
        }
        None => {
            let schema_fields = resolvers.register()?;
            quote! {
                fn fields(registry: &mut #crate_name::registry::Registry) -> ::std::vec::Vec<(#crate_name::registry::Text, #crate_name::registry::MetaField)> {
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
            quote!(&#crate_name::resolver_utils::ObjectTable::EMPTY),
            TokenStream::new(),
        ),
    };
    let shims = table.shims(quote!(impl #generics #self_ty), quote!(#where_clause));
    let expanded = quote! {
        #shims

        #[allow(clippy::all, clippy::pedantic, unused_variables, unused_braces, unused_parens)]
        impl #generics #crate_name::ComplexObject for #self_ty #where_clause {
            #field_list

            const TABLE: &'static #crate_name::resolver_utils::ObjectTable = #table_entries;

            #slots
        }
    };

    Ok(expanded)
}
