// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Enums whose variants have one type each: interfaces, unions and objects of which one
//! field is there.

use std::collections::HashSet;

use proc_macro2::Ident;
use quote::ToTokens;
use syn::{Error, Type};

use crate::{
    args::{InterfaceMember, OneofObjectField, UnionItem},
    attrs::{Data, Fields, Ignored, Style},
    item::Ty,
    utils::{GeneratorResult, ungrouped},
};

pub trait Variant {
    fn ident(&self) -> &Ident;
    fn fields(&self) -> &Fields<Ty>;
}

macro_rules! variants {
    ($($variant:ty),*) => {$(
        impl Variant for $variant {
            fn ident(&self) -> &Ident {
                &self.ident
            }

            fn fields(&self) -> &Fields<Ty> {
                &self.fields
            }
        }
    )*};
}

variants!(InterfaceMember, OneofObjectField, UnionItem);

/// The variants of what `derive` is on, each with its type. That is a path or a macro, and
/// not in the group that it has if it comes from a macro.
pub fn single_types<'a, V: Variant>(
    data: &'a Data<V, Ignored>,
    ident: &Ident,
    derive: &str,
) -> GeneratorResult<Vec<(&'a V, &'a Type)>> {
    let Data::Enum(variants) = data else {
        let message = format!("{derive} can only be applied to an enum.");
        return Err(Error::new_spanned(ident, message).into());
    };
    let single_type = |variant: &'a V| {
        let name = variant.ident();
        let ty = match (variant.fields().style, &*variant.fields().fields) {
            (Style::Tuple, [ty]) => ungrouped(ty.parsed()),
            (Style::Tuple, _) => {
                let message = "Only single value variants are supported";
                return Err(Error::new_spanned(name, message).into());
            }
            (Style::Unit, _) => {
                let message = "Empty variants are not supported";
                return Err(Error::new_spanned(name, message).into());
            }
            (Style::Struct, _) => {
                let message = "Variants with named fields are not supported";
                return Err(Error::new_spanned(name, message).into());
            }
        };
        match ty {
            Type::Path(_) | Type::Macro(_) => Ok((variant, ty)),
            _ => Err(Error::new_spanned(ty, "Invalid type").into()),
        }
    };
    variants.iter().map(single_type).collect()
}

/// Refuses a type that two variants have, as a value of it could be either.
pub fn check_unique<V>(variants: &[(&V, &Type)]) -> GeneratorResult<()> {
    let mut seen = HashSet::new();
    for (_, ty) in variants {
        if !seen.insert(ty.to_token_stream().to_string()) {
            let message = "This type is already used in another variant";
            return Err(Error::new_spanned(ty, message).into());
        }
    }
    Ok(())
}
