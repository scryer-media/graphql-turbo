//! The code generator behind the macros of graphql-turbo, as a library.
//!
//! The macros in `graphql-turbo-derive` and the `graphql-turbo-generator` tool
//! both call [`expand`], so they produce the same code.

#![allow(clippy::cognitive_complexity)]
#![allow(clippy::vec_init_then_push)]
#![allow(clippy::uninlined_format_args)]
#![forbid(unsafe_code)]

mod args;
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

use darling::{FromDeriveInput, FromMeta};
pub use graphql_turbo_pregenerated_core::{MacroKind, MacroStyle};
use proc_macro2::TokenStream;
use quote::quote;
use syn::{DeriveInput, ImplItem, ItemFn, ItemImpl};

use crate::utils::GeneratorError;

/// What a macro makes of an item.
pub struct Expansion {
    /// The annotated `impl` block as the macro leaves it, for the macros that
    /// are applied to one.
    pub item: Option<ItemImpl>,
    /// The methods the macro added at the end of that `impl` block.
    pub added_items: Vec<ImplItem>,
    /// The code the macro adds, or for a macro on a function, the code that
    /// replaces it.
    pub generated: TokenStream,
}

impl Expansion {
    /// Everything the macro expands to.
    pub fn into_tokens(self) -> TokenStream {
        let Self {
            item,
            added_items,
            generated,
        } = self;
        let item = item.map(|mut item| {
            item.items.extend(added_items);
            item
        });
        quote!(#item #generated)
    }
}

/// Runs a macro.
///
/// `crate_path` is asked for the path to graphql-turbo if the item does not
/// say it. An error is the `compile_error!` calls that report it.
pub fn expand(
    kind: MacroKind,
    args: TokenStream,
    item: TokenStream,
    crate_path: impl FnOnce() -> syn::Path,
) -> Result<Expansion, TokenStream> {
    macro_rules! derive {
        ($args:ident, $module:ident) => {{
            let input = parse::<DeriveInput>(item)?;
            let mut args =
                args::$args::from_derive_input(&input).map_err(|err| err.write_errors())?;
            if args.crate_path.is_none() && !args.internal {
                args.crate_path = Some(crate_path());
            }
            Ok(Expansion {
                item: None,
                added_items: Vec::new(),
                generated: $module::generate(&args).map_err(GeneratorError::write_errors)?,
            })
        }};
    }
    macro_rules! attribute {
        ($args:ident, $module:ident, $item:ident) => {{
            let meta = darling::ast::NestedMeta::parse_meta_list(args)
                .map_err(|err| darling::Error::from(err).write_errors())?;
            let mut args = args::$args::from_list(&meta).map_err(|err| err.write_errors())?;
            if args.crate_path.is_none() && !args.internal {
                args.crate_path = Some(crate_path());
            }
            $module::generate(&args, &mut $item).map_err(GeneratorError::write_errors)?
        }};
    }
    macro_rules! attribute_impl {
        ($args:ident, $module:ident) => {{
            let mut item = parse::<ItemImpl>(item)?;
            let len = item.items.len();
            let generated = attribute!($args, $module, item);
            Ok(Expansion {
                added_items: item.items.split_off(len.min(item.items.len())),
                item: Some(item),
                generated,
            })
        }};
    }
    macro_rules! attribute_fn {
        ($args:ident, $module:ident) => {{
            let mut item = parse::<ItemFn>(item)?;
            Ok(Expansion {
                item: None,
                added_items: Vec::new(),
                generated: attribute!($args, $module, item),
            })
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
