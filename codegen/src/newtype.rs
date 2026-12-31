// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use crate::attrs::{Data, Style};
use proc_macro2::TokenStream;
use quote::{ToTokens, quote};
use syn::Error;

use crate::{
    Mode,
    args::{self, NewTypeName, RenameTarget},
    code::code,
    federation::no_use,
    utils::{GeneratorResult, Named, description, get_crate_path, some_text, texts, visible_fn},
};

pub fn generate(newtype_args: &args::NewType, mode: Mode) -> GeneratorResult<TokenStream> {
    let crate_name = get_crate_path(&newtype_args.crate_path, newtype_args.internal);
    let ident = &newtype_args.ident;
    let (impl_generics, ty_generics, where_clause) = newtype_args.generics.split_for_impl();
    let inaccessible = newtype_args.inaccessible;
    let tags = texts(&newtype_args.tags);
    let gql_typename = match &newtype_args.name {
        NewTypeName::New(name) => Some(name.clone()),
        NewTypeName::Rust => Some(RenameTarget::Type.rename(ident.to_string())),
        NewTypeName::Original => None,
    };
    let federation = newtype_args.federation();
    match &gql_typename {
        Some(name) => Named::ty(newtype_args.internal).check(name, ident)?,
        None => {
            let whose = "A newtype without a name of its own";
            if !newtype_args.requires_scopes.is_empty() {
                return Err(no_use(ident, whose, "requires_scopes").into());
            }
            federation.refuse(ident, whose)?;
        }
    }
    let requires_scopes = if newtype_args.requires_scopes.is_empty() {
        quote!(::std::vec::Vec::new())
    } else {
        let scopes = texts(&newtype_args.requires_scopes);
        quote!(::std::vec![ #(#scopes),* ])
    };
    let federation = federation.call(&crate_name);
    let desc = description(&newtype_args.attrs)?;
    let visible = visible_fn(&newtype_args.visible);

    let fields = match &newtype_args.data {
        Data::Struct(e) => e,
        _ => {
            return Err(
                Error::new_spanned(ident, "NewType can only be applied to a struct.").into(),
            );
        }
    };

    if fields.style == Style::Tuple && fields.fields.len() != 1 {
        return Err(Error::new_spanned(ident, "Invalid type.").into());
    }
    let inner_ty = &fields.fields[0];
    let type_name = match &gql_typename {
        Some(name) => quote! { ::std::borrow::Cow::Borrowed(#name) },
        None => quote! { <#inner_ty as #crate_name::InputType>::type_name() },
    };
    // The bounds of `Int` are those of an `i64` that has that name, and not of a
    // scalar of its own that is made of one. Errors are about the outermost name.
    let renamed = gql_typename.is_some().then(|| quote! { .renamed(self) });
    let renamed_returned = gql_typename
        .is_some()
        .then(|| quote! { .renamed(name.unwrap_or_default()) });
    let outermost = gql_typename.as_ref().map(|gql_typename| {
        code! {[gql_typename]
            let name = ::std::option::Option::Some(name.unwrap_or(#gql_typename));
        }
    });
    let (parse, parse_ref, check) = match &gql_typename {
        Some(_) => (
            quote!(parse_long),
            quote!(parse_long_ref),
            quote!(check_long),
        ),
        None => (quote!(parse), quote!(parse_ref), quote!(check)),
    };
    let create_type_info = if let Some(name) = &gql_typename {
        let specified_by_url = match &newtype_args.specified_by_url {
            Some(specified_by_url) => {
                code! {[specified_by_url] ::std::option::Option::Some(::std::borrow::Cow::Borrowed(#specified_by_url)) }
            }
            None => quote! { ::std::option::Option::None },
        };

        code! {[ident, crate_name, name, desc, visible, inaccessible, specified_by_url, requires_scopes, federation; tags]
            registry.create_input_type::<#ident, _>(#crate_name::__private::MetaTypeId::Scalar, |_| #crate_name::__private::ScalarParts {
                name: ::std::borrow::Cow::Borrowed(#name),
                description: #desc,
                check: #crate_name::__private::scalar_check::<#ident>(),
                visible: #visible,
                inaccessible: #inaccessible,
                tags: ::std::vec![ #(#tags),* ],
                specified_by_url: #specified_by_url,
                directive_invocations: ::std::vec::Vec::new(),
                requires_scopes: #requires_scopes,
                rust_typename: ::std::any::type_name::<#ident>(),
            }.build() #federation)
        }
    } else {
        code! {[inner_ty, crate_name] <#inner_ty as #crate_name::InputType>::create_type_info(registry) }
    };

    if mode == Mode::SchemaOnly {
        let create_type_info = match &gql_typename {
            Some(name) => {
                let specified_by_url = some_text(
                    newtype_args
                        .specified_by_url
                        .as_ref()
                        .map(|url| url as &dyn ToTokens),
                );
                code! {[ident, crate_name, name, desc, visible, inaccessible, specified_by_url, requires_scopes, federation; tags]
                    registry.create_input_type::<#ident, _>(#crate_name::__private::MetaTypeId::Scalar, |_| {
                        #crate_name::__private::ScalarParts {
                            name: ::std::borrow::Cow::Borrowed(#name),
                            description: #desc,
                            check: ::std::option::Option::None,
                            visible: #visible,
                            inaccessible: #inaccessible,
                            tags: ::std::vec![ #(#tags),* ],
                            specified_by_url: #specified_by_url,
                            directive_invocations: ::std::vec::Vec::new(),
                            requires_scopes: #requires_scopes,
                            rust_typename: ::std::any::type_name::<#ident>(),
                        }.build() #federation
                    })
                }
            }
            None => create_type_info,
        };
        // A default may be written as what is inside, and is shown in the schema.
        return Ok(
            code! {[impl_generics, crate_name, ident, ty_generics, where_clause, inner_ty, outermost, type_name, create_type_info]
                impl #impl_generics #crate_name::ScalarType for #ident #ty_generics #where_clause {
                    fn parse(_: #crate_name::Value) -> #crate_name::InputValueResult<Self> {
                        #crate_name::__private::schema_only_input()
                    }

                    #[inline]
                    fn to_value(&self) -> #crate_name::Value {
                        <#inner_ty as #crate_name::ScalarType>::to_value(&self.0)
                    }

                    #[inline]
                    fn try_to_value(&self, name: ::std::option::Option<&::std::primitive::str>) -> #crate_name::Result<#crate_name::Value> {
                        #outermost
                        <#inner_ty as #crate_name::ScalarType>::try_to_value(&self.0, name)
                    }
                }

                impl #impl_generics ::std::convert::From<#inner_ty> for #ident #ty_generics #where_clause {
                    fn from(value: #inner_ty) -> Self {
                        Self(value)
                    }
                }

                impl #impl_generics #crate_name::InputType for #ident #ty_generics #where_clause {
                    type RawValueType = <#inner_ty as #crate_name::InputType>::RawValueType;

                    fn type_name() -> ::std::borrow::Cow<'static, ::std::primitive::str> {
                        #type_name
                    }

                    fn create_type_info(registry: &mut #crate_name::__private::Registry) -> #crate_name::__private::Text {
                        #create_type_info
                    }

                    #[inline]
                    fn to_value(&self) -> #crate_name::Result<#crate_name::Value> {
                        <#ident as #crate_name::ScalarType>::try_to_value(self, ::std::option::Option::None)
                    }
                }

                impl #impl_generics #crate_name::OutputType for #ident #ty_generics #where_clause {
                    fn type_name() -> ::std::borrow::Cow<'static, ::std::primitive::str> {
                        <Self as #crate_name::InputType>::type_name()
                    }

                    fn create_type_info(registry: &mut #crate_name::__private::Registry) -> #crate_name::__private::Text {
                        <Self as #crate_name::InputType>::create_type_info(registry)
                    }
                }

                impl #impl_generics #crate_name::__private::Output for #ident #ty_generics #where_clause {}
            },
        );
    }

    // With a name these are what `parse`, `parse_ref` and `check` are, and so are the
    // defaults of the trait.
    let long = gql_typename.is_none().then(|| {
        code! {[crate_name, inner_ty, ident]
            fn parse_long(value: #crate_name::Value) -> #crate_name::InputValueResult<Self> {
                <#inner_ty as #crate_name::ScalarType>::parse_long(value).map(#ident).map_err(#crate_name::InputValueError::propagate)
            }

            fn parse_long_ref(value: &#crate_name::Value) -> #crate_name::InputValueResult<Self> {
                <#inner_ty as #crate_name::ScalarType>::parse_long_ref(value).map(#ident).map_err(#crate_name::InputValueError::propagate)
            }

            fn check_long(value: &#crate_name::Value) -> ::std::result::Result<(), #crate_name::InputValueError<Self>> {
                <#inner_ty as #crate_name::ScalarType>::check_long(value).map_err(#crate_name::InputValueError::propagate)
            }
        }
    });

    let expanded = code! {[impl_generics, crate_name, ident, ty_generics, where_clause, inner_ty, parse, parse_ref, check, long, outermost, renamed, renamed_returned, type_name, create_type_info]
        impl #impl_generics #crate_name::ScalarType for #ident #ty_generics #where_clause {
            const LOOKS: ::std::primitive::bool = <#inner_ty as #crate_name::ScalarType>::LOOKS;

            fn parse(value: #crate_name::Value) -> #crate_name::InputValueResult<Self> {
                <#inner_ty as #crate_name::ScalarType>::#parse(value).map(#ident).map_err(#crate_name::InputValueError::propagate)
            }

            fn parse_ref(value: &#crate_name::Value) -> #crate_name::InputValueResult<Self> {
                <#inner_ty as #crate_name::ScalarType>::#parse_ref(value).map(#ident).map_err(#crate_name::InputValueError::propagate)
            }

            fn check(value: &#crate_name::Value) -> ::std::result::Result<(), #crate_name::InputValueError<Self>> {
                <#inner_ty as #crate_name::ScalarType>::#check(value).map_err(#crate_name::InputValueError::propagate)
            }

            #long

            fn to_value(&self) -> #crate_name::Value {
                <#inner_ty as #crate_name::ScalarType>::to_value(&self.0)
            }

            fn try_to_value(&self, name: ::std::option::Option<&::std::primitive::str>) -> #crate_name::Result<#crate_name::Value> {
                #outermost
                <#inner_ty as #crate_name::ScalarType>::try_to_value(&self.0, name)
            }

            fn write_json(&self, out: &mut #crate_name::JsonWriter) {
                <#inner_ty as #crate_name::ScalarType>::write_json(&self.0, out)
            }

            fn try_write_json(&self, out: &mut #crate_name::JsonWriter) -> ::std::primitive::bool {
                <#inner_ty as #crate_name::ScalarType>::try_write_json(&self.0, out)
            }

            fn scalar_view(&self) -> #crate_name::__private::View<'_> {
                <#inner_ty as #crate_name::ScalarType>::scalar_view(&self.0)#renamed
            }

            fn into_scalar_returned<'__gql>(self, name: ::std::option::Option<&::std::primitive::str>) -> #crate_name::__private::Returned<'__gql> {
                #outermost
                <#inner_ty as #crate_name::ScalarType>::into_scalar_returned(self.0, name)#renamed_returned
            }
        }

        impl #impl_generics ::std::convert::From<#inner_ty> for #ident #ty_generics #where_clause {
            fn from(value: #inner_ty) -> Self {
                Self(value)
            }
        }

        impl #impl_generics ::std::convert::Into<#inner_ty> for #ident #ty_generics #where_clause {
            fn into(self) -> #inner_ty {
                self.0
            }
        }

        impl #impl_generics #crate_name::InputType for #ident #ty_generics #where_clause {
            type RawValueType = <#inner_ty as #crate_name::InputType>::RawValueType;

            fn type_name() -> ::std::borrow::Cow<'static, ::std::primitive::str> {
                #type_name
            }

            fn create_type_info(registry: &mut #crate_name::__private::Registry) -> #crate_name::__private::Text {
                #create_type_info
            }

            fn parse(value: ::std::option::Option<#crate_name::Value>) -> #crate_name::InputValueResult<Self> {
                <#ident as #crate_name::ScalarType>::parse(value.unwrap_or_default())
            }

            fn read_value(value: &mut #crate_name::__private::Supplied<'_>) -> ::std::result::Result<Self, ::std::boxed::Box<#crate_name::__private::InputErrorParts>> {
                #crate_name::__private::read_scalar(value)
            }

            fn to_value(&self) -> #crate_name::Result<#crate_name::Value> {
                <#ident as #crate_name::ScalarType>::try_to_value(self, ::std::option::Option::None)
            }

            fn as_raw_value(&self) -> ::std::option::Option<&Self::RawValueType> {
                #crate_name::InputType::as_raw_value(&self.0)
            }
        }

        impl #impl_generics #crate_name::OutputType for #ident #ty_generics #where_clause {
            fn type_name() -> ::std::borrow::Cow<'static, ::std::primitive::str> {
                #type_name
            }

            fn create_type_info(registry: &mut #crate_name::__private::Registry) -> #crate_name::__private::Text {
                #create_type_info
            }

        }

        impl #impl_generics #crate_name::__private::Output for #ident #ty_generics #where_clause {
            fn view(&self) -> #crate_name::__private::View<'_> {
                #crate_name::ScalarType::scalar_view(self)
            }

            fn into_returned<'__gql>(self) -> #crate_name::__private::Returned<'__gql>
            where
                Self: '__gql,
            {
                #crate_name::ScalarType::into_scalar_returned(self, ::std::option::Option::None)
            }
        }
    };

    Ok(expanded)
}
