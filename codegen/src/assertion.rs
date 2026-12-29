// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Items that only compile if a type is what the generated code needs.

use proc_macro2::{Ident, TokenStream};
use quote::quote;
use syn::{GenericParam, Generics, PredicateType, Type, WherePredicate};

use crate::{args::ConcreteType, code::code, utils::get_crate_path};

/// What a type in the generated code has to be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TypeKind {
    Object,
    Union,
    InputObject,
    /// An object or an interface.
    InterfaceMember,
}

/// An item that does not compile if `ty` is of another kind. `generics` are the
/// parameters that `ty` uses, without the angle brackets.
pub fn assert_kind(
    crate_name: &syn::Path,
    generics: &TokenStream,
    ty: &TokenStream,
    kind: TypeKind,
) -> TokenStream {
    let assertion = match kind {
        TypeKind::Object => quote!(object::<#ty>),
        TypeKind::Union => quote!(union_::<#ty>),
        TypeKind::InputObject => quote!(input_object::<#ty>),
        TypeKind::InterfaceMember => quote!(interface_member::<#ty, _>),
    };
    if generics.is_empty() {
        code!([crate_name, assertion] const _: fn() = #crate_name::__private::assertions::#assertion;)
    } else {
        code! {[generics, crate_name, assertion]
            const _: () = {
                fn _assert<#generics>() {
                    #crate_name::__private::assertions::#assertion();
                }
            };
        }
    }
}

/// The parameters of a type for an item that is in no `impl` of it, without the angle
/// brackets: the lifetimes are left out, and what the `where` clause says of a parameter is
/// with it.
pub fn parameters(generics: &Generics) -> TokenStream {
    let bounds_of = |ident: &Ident| {
        let predicates = generics.where_clause.iter().flat_map(|it| &it.predicates);
        let bounds = predicates.filter_map(|predicate| match predicate {
            WherePredicate::Type(PredicateType {
                bounded_ty: Type::Path(ty),
                bounds,
                ..
            }) if ty.path.is_ident(ident) => Some(bounds),
            _ => None,
        });
        bounds.flatten().cloned().collect::<Vec<_>>()
    };
    let parameters = generics.params.iter().filter_map(|parameter| {
        let mut parameter = parameter.clone();
        match &mut parameter {
            GenericParam::Lifetime(_) => return None,
            GenericParam::Type(ty) => {
                ty.bounds.extend(bounds_of(&ty.ident));
                ty.default = None;
            }
            GenericParam::Const(parameter) => parameter.default = None,
        }
        Some(parameter)
    });
    quote!(#(#parameters),*)
}

/// What another derive macro makes of the same type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Also {
    Input,
    Output,
}

/// The type a derive macro is on.
pub struct Derived<'a> {
    pub crate_path: &'a Option<syn::Path>,
    pub internal: bool,
    pub ident: &'a Ident,
    pub generics: &'a Generics,
    pub concretes: &'a [ConcreteType],
}

impl Derived<'_> {
    /// Items that do not compile if the type is not `also` that, for the attribute `at`
    /// that is there for another derive macro. One does not see the others of its type,
    /// so the compiler has to say it if none of them is there to read the attribute.
    pub fn assert_also(&self, also: Also, at: Option<&Ident>) -> TokenStream {
        let Some(at) = at else {
            return TokenStream::new();
        };
        let crate_name = get_crate_path(self.crate_path, self.internal);
        let mut ident = self.ident.clone();
        ident.set_span(at.span());
        if self.concretes.is_empty() {
            let (generics, ty_generics, where_clause) = self.generics.split_for_impl();
            return assert_also(
                &crate_name,
                also,
                (!self.generics.params.is_empty()).then(|| quote!(#generics)),
                &quote!(#ident #ty_generics),
                &quote!(#where_clause),
            );
        }
        let lifetimes: Vec<_> = self.generics.lifetimes().collect();
        self.concretes
            .iter()
            .map(|concrete| {
                let (params, bounds) = (&concrete.params.0, &concrete.bounds.0);
                assert_also(
                    &crate_name,
                    also,
                    (!(lifetimes.is_empty() && bounds.is_empty()))
                        .then(|| quote!(<#(#lifetimes,)* #(#bounds),*>)),
                    &quote!(#ident<#(#lifetimes,)* #(#params),*>),
                    &TokenStream::new(),
                )
            })
            .collect()
    }
}

/// `generics` are with their angle brackets.
fn assert_also(
    crate_name: &syn::Path,
    also: Also,
    generics: Option<TokenStream>,
    ty: &TokenStream,
    where_clause: &TokenStream,
) -> TokenStream {
    let assertion = match also {
        Also::Input => quote!(also_input),
        Also::Output => quote!(also_output),
    };
    let Some(generics) = generics else {
        return code!([crate_name, assertion, ty]
            const _: fn() = #crate_name::__private::assertions::#assertion::<#ty>;
        );
    };
    code! {[generics, where_clause, crate_name, assertion, ty]
        const _: () = {
            fn _assert #generics () #where_clause {
                #crate_name::__private::assertions::#assertion::<#ty>();
            }
        };
    }
}

#[cfg(test)]
mod tests {
    use syn::parse_quote;

    use super::*;

    #[test]
    fn kinds_are_asserted_without_a_macro() {
        let path = parse_quote!(::graphql_turbo);
        let assert = |generics, ty, kind| assert_kind(&path, &generics, &ty, kind).to_string();
        assert_eq!(
            assert(quote!(), quote!(User), TypeKind::Object),
            quote!(
                const _: fn() = ::graphql_turbo::__private::assertions::object::<User>;
            )
            .to_string()
        );
        assert_eq!(
            assert(
                quote!(T: OutputType),
                quote!(Page<T>),
                TypeKind::InterfaceMember
            ),
            quote!(
                const _: () = {
                    fn _assert<T: OutputType>() {
                        ::graphql_turbo::__private::assertions::interface_member::<Page<T>, _>();
                    }
                };
            )
            .to_string()
        );
    }
}
