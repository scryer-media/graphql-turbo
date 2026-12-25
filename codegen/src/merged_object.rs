use darling::ast::Data;
use proc_macro2::Span;
use proc_macro2::TokenStream;
use quote::quote;
use syn::{Error, LitInt};

use crate::{
    args::{self, RenameTarget, TypeDirectiveLocation},
    table::{ObjectImpl, Table},
    utils::{GeneratorResult, gen_directive_calls, get_crate_path, get_rustdoc, visible_fn},
};

/// Build a balanced binary tree of `MergedObject` type expressions.
pub(crate) fn build_merge_tree_type(
    crate_name: &TokenStream,
    items: &[TokenStream],
) -> TokenStream {
    match items.len() {
        0 => quote! { #crate_name::MergedObjectTail },
        1 => {
            let item = &items[0];
            let tail = quote! { #crate_name::MergedObjectTail };
            quote! { #crate_name::MergedObject::<#item, #tail> }
        }
        n => {
            let mid = n / 2;
            let left = build_merge_tree_type(crate_name, &items[..mid]);
            let right = build_merge_tree_type(crate_name, &items[mid..]);
            quote! { #crate_name::MergedObject::<#right, #left> }
        }
    }
}

pub fn generate(object_args: &args::MergedObject) -> GeneratorResult<TokenStream> {
    let crate_name = get_crate_path(&object_args.crate_path, object_args.internal);
    let ident = &object_args.ident;
    let (impl_generics, ty_generics, where_clause) = object_args.generics.split_for_impl();
    let extends = object_args.extends;
    let shareable = object_args.shareable;
    let inaccessible = object_args.inaccessible;
    let interface_object = object_args.interface_object;
    let tags = object_args
        .tags
        .iter()
        .map(|tag| quote!(::std::string::ToString::to_string(#tag)))
        .collect::<Vec<_>>();
    let gql_typename = if !object_args.name_type {
        let name = object_args
            .name
            .clone()
            .unwrap_or_else(|| RenameTarget::Type.rename(ident.to_string()));
        quote!(::std::borrow::Cow::Borrowed(#name))
    } else {
        quote!(<Self as #crate_name::TypeName>::type_name())
    };
    let gql_typename_string = if !object_args.name_type {
        let name = object_args
            .name
            .clone()
            .unwrap_or_else(|| RenameTarget::Type.rename(ident.to_string()));
        quote!(::std::string::ToString::to_string(#name))
    } else {
        quote!(::std::string::ToString::to_string(&#gql_typename))
    };

    let directives = gen_directive_calls(
        &crate_name,
        &object_args.directives,
        TypeDirectiveLocation::Object,
    );

    let desc = get_rustdoc(&object_args.attrs)?
        .map(|s| quote! { ::std::option::Option::Some(::std::string::ToString::to_string(#s)) })
        .unwrap_or_else(|| quote! {::std::option::Option::None});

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

    let crate_name_tokens = quote! { #crate_name };

    let merged_type = {
        let type_tokens: Vec<_> = types.iter().map(|ty| quote! { #ty }).collect();
        build_merge_tree_type(&crate_name_tokens, &type_tokens)
    };

    // The members are parts of the object, the last one first: of two fields with
    // one name the later one counts, as in the type `merged_type` is.
    let mut table = Table::new(&crate_name);
    for number in (0..types.len()).rev() {
        let number = LitInt::new(&number.to_string(), Span::call_site());
        table.part(quote!(&self.#number));
    }
    let name = if object_args.name_type {
        quote!(Code(<Self as #crate_name::TypeName>::type_name))
    } else {
        let name = object_args
            .name
            .clone()
            .unwrap_or_else(|| RenameTarget::Type.rename(ident.to_string()));
        quote!(Static(#name))
    };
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
    let expanded = quote! {
        #impls

        #[allow(clippy::all, clippy::pedantic)]
        impl #impl_generics #crate_name::OutputType for #ident #ty_generics #where_clause {
            fn type_name() -> ::std::borrow::Cow<'static, ::std::primitive::str> {
                #gql_typename
            }

            fn create_type_info(registry: &mut #crate_name::registry::Registry) -> ::std::string::String {
                registry.create_output_type::<Self, _>(#crate_name::registry::MetaTypeId::Object, |registry| {
                    let mut fields = ::std::default::Default::default();
                    let mut cache_control = ::std::default::Default::default();

                    if let #crate_name::registry::MetaType::Object {
                        fields: obj_fields,
                        cache_control: obj_cache_control,
                        ..
                    } = registry.create_fake_output_type::<#merged_type>() {
                        fields = obj_fields;
                        cache_control = obj_cache_control;
                    }

                    #crate_name::registry::MetaType::Object {
                        name: #gql_typename_string,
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
