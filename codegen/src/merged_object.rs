use crate::attrs::Data;
use proc_macro2::Span;
use proc_macro2::TokenStream;
use quote::quote;
use syn::{Error, LitInt};

use crate::{
    Mode,
    args::{self, RenameTarget, TypeDirectiveLocation},
    static_desc,
    table::{ObjectImpl, Table, object_name},
    utils::{
        GeneratorResult, description, gen_directive_calls, get_crate_path, texts, type_name_of,
        visible_fn,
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
    let gql_typename = type_name_of(&crate_name, object_args.name_type, &type_name);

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
    for number in (0..types.len()).rev() {
        let number = LitInt::new(&number.to_string(), Span::call_site());
        table.part(quote!(&self.#number));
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
        methods: TokenStream::new(),
    }
    .generate(&table);

    let visible = visible_fn(&object_args.visible);
    let type_ref = static_desc::object_ref(&crate_name);
    let expanded = quote! {
        #impls

        #[allow(clippy::all, clippy::pedantic)]
        impl #impl_generics #crate_name::OutputType for #ident #ty_generics #where_clause {
            #type_ref

            fn type_name() -> ::std::borrow::Cow<'static, ::std::primitive::str> {
                #gql_typename
            }

            fn create_type_info(registry: &mut #crate_name::registry::Registry) -> #crate_name::registry::Text {
                registry.create_output_type::<Self, _>(#crate_name::registry::MetaTypeId::Object, |registry| {
                    let (fields, cache_control) = registry.merged_fields(&[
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
    };
    Ok(expanded)
}
