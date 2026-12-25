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
mod code;
mod complex_object;
mod description;
mod directive;
mod entry;
mod r#enum;
mod input_object;
mod interface;
mod item;
mod merged_object;
mod merged_subscription;
mod newtype;
mod object;
mod oneof_object;
mod output_type;
mod resolver;
mod scalar;
mod schema_only;
mod simple_object;
mod static_desc;
mod subscription;
mod table;
mod type_directive;
mod union;
mod utils;
mod validators;
mod wait;

use proc_macro2::TokenStream;
use quote::quote;
use syn::{ItemFn, ItemImpl};

use crate::{
    attrs::{FromItem, FromMeta, NestedMeta},
    item::Item,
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

/// How much the macros generate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Mode {
    /// Everything that a schema needs to be executed.
    #[default]
    Full,
    /// Only what describes the schema. Nothing of it can be executed, and the
    /// bodies of the resolvers are left out before the compiler sees them.
    SchemaOnly,
}

/// Everything a macro on `item` expands to. For a derive that is what it adds to
/// the item, for an attribute it is what replaces it.
///
/// `crate_path` is asked for the path to graphql-turbo if the item does not
/// say it. An error is the `compile_error!` calls that report it.
///
/// The types of graphql-turbo itself are always generated in full, since those of
/// introspection work in either mode.
pub fn expand(
    kind: MacroKind,
    mode: Mode,
    args: TokenStream,
    item: TokenStream,
    crate_path: impl FnOnce() -> syn::Path,
) -> Result<TokenStream, TokenStream> {
    macro_rules! derive {
        ($args:ident, $module:ident $(, $mode:ident)?) => {{
            let input = Item::parse(item).map_err(|err| err.to_compile_error())?;
            let mut args = args::$args::from_item(input).map_err(attrs::Error::write_errors)?;
            if args.crate_path.is_none() && !args.internal {
                args.crate_path = Some(crate_path());
            }
            $module::generate(&args $(, mode_of($mode, args.internal))?).map_err(GeneratorError::write_errors)
        }};
    }
    macro_rules! attribute {
        ($args:ident, $module:ident, $item:ident $(, $mode:ident)?) => {{
            let mut args = NestedMeta::parse_list(args)
                .and_then(|items| args::$args::from_list(&items))
                .map_err(attrs::Error::write_errors)?;
            if args.crate_path.is_none() && !args.internal {
                args.crate_path = Some(crate_path());
            }
            $module::generate(&args, &mut $item $(, mode_of($mode, args.internal))?)
                .map_err(GeneratorError::write_errors)?
        }};
    }
    macro_rules! attribute_impl {
        ($args:ident, $module:ident $(, $mode:ident)?) => {{
            let mut item = parse::<ItemImpl>(item)?;
            let generated = attribute!($args, $module, item $(, $mode)?);
            Ok(quote!(#item #generated))
        }};
    }
    macro_rules! attribute_fn {
        ($args:ident, $module:ident $(, $mode:ident)?) => {{
            let mut item = parse::<ItemFn>(item)?;
            Ok(attribute!($args, $module, item $(, $mode)?))
        }};
    }

    match kind {
        MacroKind::ComplexObject => attribute_impl!(ComplexObject, complex_object, mode),
        MacroKind::Object => attribute_impl!(Object, object, mode),
        MacroKind::Scalar => attribute_impl!(Scalar, scalar, mode),
        MacroKind::Subscription => attribute_impl!(Subscription, subscription, mode),
        MacroKind::Directive => attribute_fn!(Directive, directive, mode),
        MacroKind::TypeDirective => attribute_fn!(TypeDirective, type_directive),
        MacroKind::Description => derive!(Description, description),
        MacroKind::Enum => derive!(Enum, r#enum, mode),
        MacroKind::InputObject => derive!(InputObject, input_object, mode),
        MacroKind::Interface => derive!(Interface, interface, mode),
        MacroKind::MergedObject => derive!(MergedObject, merged_object, mode),
        MacroKind::MergedSubscription => derive!(MergedSubscription, merged_subscription, mode),
        MacroKind::NewType => derive!(NewType, newtype, mode),
        MacroKind::OneofObject => derive!(OneofObject, oneof_object, mode),
        MacroKind::SimpleObject => derive!(SimpleObject, simple_object, mode),
        MacroKind::Union => derive!(Union, union, mode),
    }
}

const fn mode_of(mode: Mode, internal: bool) -> Mode {
    if internal { Mode::Full } else { mode }
}

fn parse<T: syn::parse::Parse>(tokens: TokenStream) -> Result<T, TokenStream> {
    syn::parse2(tokens).map_err(|err| err.to_compile_error())
}
