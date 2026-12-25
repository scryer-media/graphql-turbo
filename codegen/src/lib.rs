//! The code generator behind the macros of graphql-turbo, as a library.
//!
//! The macros in `graphql-turbo-derive` only call [`expand`].

#![allow(clippy::cognitive_complexity)]
#![allow(clippy::vec_init_then_push)]
#![allow(clippy::uninlined_format_args)]
#![forbid(unsafe_code)]

mod args;
mod assertion;
mod attrs;
mod case;
mod complex_object;
mod description;
mod directive;
mod r#enum;
mod input_object;
mod interface;
mod merged_object;
mod merged_subscription;
mod newtype;
mod object;
mod oneof_object;
mod output_type;
mod scalar;
mod simple_object;
mod static_desc;
mod subscription;
mod type_directive;
mod union;
mod utils;
mod validators;

// `Data` and `Style` under the path that the generators import them from.
extern crate self as darling;
mod ast {
    pub use crate::attrs::{Data, Style};
}

use proc_macro2::TokenStream;
use quote::quote;
use syn::{DeriveInput, ItemFn, ItemImpl};

use crate::{
    attrs::{FromItem, FromMeta, NestedMeta},
    utils::GeneratorError,
};

/// A macro of graphql-turbo.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MacroKind {
    ComplexObject,
    Description,
    Directive,
    Enum,
    InputObject,
    Interface,
    MergedObject,
    MergedSubscription,
    NewType,
    Object,
    OneofObject,
    Scalar,
    SimpleObject,
    Subscription,
    TypeDirective,
    Union,
}

/// Everything a macro on `item` expands to. For a derive that is what it adds to
/// the item, for an attribute it is what replaces it.
///
/// `crate_path` is asked for the path to graphql-turbo if the item does not
/// say it. An error is the `compile_error!` calls that report it.
pub fn expand(
    kind: MacroKind,
    args: TokenStream,
    item: TokenStream,
    crate_path: impl FnOnce() -> syn::Path,
) -> Result<TokenStream, TokenStream> {
    macro_rules! derive {
        ($args:ident, $module:ident) => {{
            let input = parse::<DeriveInput>(item)?;
            let mut args = args::$args::from_item(&input).map_err(attrs::Error::write_errors)?;
            if args.crate_path.is_none() && !args.internal {
                args.crate_path = Some(crate_path());
            }
            $module::generate(&args).map_err(GeneratorError::write_errors)
        }};
    }
    macro_rules! attribute {
        ($args:ident, $module:ident, $item:ident) => {{
            let mut args = NestedMeta::parse_list(args)
                .and_then(|items| args::$args::from_list(&items))
                .map_err(attrs::Error::write_errors)?;
            if args.crate_path.is_none() && !args.internal {
                args.crate_path = Some(crate_path());
            }
            $module::generate(&args, &mut $item).map_err(GeneratorError::write_errors)?
        }};
    }
    macro_rules! attribute_impl {
        ($args:ident, $module:ident) => {{
            let mut item = parse::<ItemImpl>(item)?;
            let generated = attribute!($args, $module, item);
            Ok(quote!(#item #generated))
        }};
    }
    macro_rules! attribute_fn {
        ($args:ident, $module:ident) => {{
            let mut item = parse::<ItemFn>(item)?;
            Ok(attribute!($args, $module, item))
        }};
    }

    match kind {
        MacroKind::ComplexObject => attribute_impl!(ComplexObject, complex_object),
        MacroKind::Object => attribute_impl!(Object, object),
        MacroKind::Scalar => attribute_impl!(Scalar, scalar),
        MacroKind::Subscription => attribute_impl!(Subscription, subscription),
        MacroKind::Directive => attribute_fn!(Directive, directive),
        MacroKind::TypeDirective => attribute_fn!(TypeDirective, type_directive),
        MacroKind::Description => derive!(Description, description),
        MacroKind::Enum => derive!(Enum, r#enum),
        MacroKind::InputObject => derive!(InputObject, input_object),
        MacroKind::Interface => derive!(Interface, interface),
        MacroKind::MergedObject => derive!(MergedObject, merged_object),
        MacroKind::MergedSubscription => derive!(MergedSubscription, merged_subscription),
        MacroKind::NewType => derive!(NewType, newtype),
        MacroKind::OneofObject => derive!(OneofObject, oneof_object),
        MacroKind::SimpleObject => derive!(SimpleObject, simple_object),
        MacroKind::Union => derive!(Union, union),
    }
}

fn parse<T: syn::parse::Parse>(tokens: TokenStream) -> Result<T, TokenStream> {
    syn::parse2(tokens).map_err(|err| err.to_compile_error())
}
