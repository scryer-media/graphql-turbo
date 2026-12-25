//! Items that only compile if a type is what the generated code needs.

use crate::code::code;
use proc_macro2::TokenStream;
use quote::quote;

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
        code!([crate_name, assertion] const _: fn() = #crate_name::assertions::#assertion;)
    } else {
        code! {[generics, crate_name, assertion]
            const _: () = {
                fn _assert<#generics>() {
                    #crate_name::assertions::#assertion();
                }
            };
        }
    }
}

/// An item that does not compile if `ty` is no input type. `generics` are with
/// their angle brackets.
pub fn assert_also_input(
    crate_name: &syn::Path,
    generics: &TokenStream,
    ty: &TokenStream,
    where_clause: &TokenStream,
) -> TokenStream {
    code! {[generics, where_clause, crate_name, ty]
        const _: () = {
            fn _assert #generics () #where_clause {
                #crate_name::assertions::also_input::<#ty>();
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
                const _: fn() = ::graphql_turbo::assertions::object::<User>;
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
                        ::graphql_turbo::assertions::interface_member::<Page<T>, _>();
                    }
                };
            )
            .to_string()
        );
    }
}
