// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Fields and arguments as the macros read them, and the code that puts them
//! in the registry while the schema is built. It is for what a static table
//! ([`static_desc`]) cannot describe, and sets only what is
//! not at its default.

use crate::item::Docs;
use proc_macro2::{Ident, Span, TokenStream};
use quote::{ToTokens, quote};

use crate::{
    args::{CacheControl, Deprecation, Mark, Visible},
    code::code,
    federation::Federation,
    static_desc, table,
    utils::{gen_deprecation, some_text, texts, visible_fn},
};

/// Whether there is something to say about the visibility.
pub fn has_visible(visible: &Option<Visible>) -> bool {
    !matches!(visible, None | Some(Visible::None))
}

/// `Some` of the tokens if the condition holds.
fn when(holds: bool, value: impl FnOnce() -> TokenStream) -> Option<TokenStream> {
    holds.then(value)
}

fn text_option(value: Option<&str>) -> Option<TokenStream> {
    value.map(|value| some_text(Some(&value)))
}

pub fn text_list(values: &[String]) -> Option<TokenStream> {
    list(&texts(values))
}

fn list(values: &[TokenStream]) -> Option<TokenStream> {
    when(
        !values.is_empty(),
        || code!([; values] ::std::vec![ #(#values),* ]),
    )
}

pub fn yes(value: bool) -> Option<TokenStream> {
    when(value, || quote!(true))
}

/// The parts of what `add` adds to the registry that are not at their default.
type Parts<'a> = Vec<(&'a str, Option<TokenStream>)>;

/// Runs `add`, which returns what it added, and sets the parts of that. The
/// statements in `first` know it as `variable` too.
fn add_with(
    variable: &str,
    add: TokenStream,
    first: &[TokenStream],
    parts: Parts<'_>,
) -> TokenStream {
    let variable = Ident::new(variable, Span::call_site());
    let set = parts.into_iter().filter_map(|(part, value)| {
        let set = Ident::new(&format!("set_{part}"), Span::call_site());
        value.map(|value| quote!(#variable.#set(#value);))
    });
    let set: TokenStream = set.collect();
    if set.is_empty() && first.is_empty() {
        return quote!({ #add; });
    }
    code! {[variable, add, set; first]
        {
            let #variable = #add;
            #(#first)*
            #set
        }
    }
}

/// The map that an argument or an input field goes to.
#[derive(Clone, Copy)]
pub enum InputMap {
    /// The arguments of the field in `field`.
    Field,
    /// The same, where others are the fields of an input object, so one may be there twice.
    FlatField,
    /// The arguments of a directive, in `args`.
    Directive,
    /// The fields of an input object, in `fields`.
    Object,
}

/// An argument or an input field.
pub struct InputValue<'a> {
    pub name: &'a str,
    pub default: Option<TokenStream>,
    /// The same as the schema has it, if that is known here.
    pub default_text: Option<String>,
    /// The number that it is made from, if that may not fit.
    pub number: Option<TokenStream>,
    pub deprecation: &'a Deprecation,
    pub visible: &'a Option<Visible>,
    pub inaccessible: bool,
    pub tags: &'a [String],
    pub secret: bool,
    /// That of its `regex` validator.
    pub pattern: Option<&'a str>,
    /// What is asked if a request gives the field of an input object.
    pub guard: Option<&'a syn::Expr>,
    pub federation: Federation<'a>,
}

impl InputValue<'_> {
    /// The function that asks the guard: this is all the code there is for one.
    pub fn ask(&self, crate_name: &syn::Path) -> Option<TokenStream> {
        let ask = table::ask(crate_name, self.guard?);
        Some(code!([ask] |__ctx| #ask))
    }
}

impl InputValue<'_> {
    /// The call that gives the default as the schema has it.
    pub fn computed_text(&self, crate_name: &syn::Path, ty: &TokenStream) -> Option<TokenStream> {
        let value = self.default.as_ref()?;
        Some(match &self.number {
            Some(number) => {
                code!([crate_name, ty, number] #crate_name::__private::number_text::<#ty, _>(#number))
            }
            None => {
                code!([crate_name, ty, value] #crate_name::__private::default_text::<#ty>(&#value))
            }
        })
    }

    /// The statement that puts it in the registry. `directives` are the values
    /// of its directive invocations.
    pub fn register(
        &self,
        crate_name: &syn::Path,
        map: InputMap,
        ty: &dyn ToTokens,
        description: Option<&dyn ToTokens>,
        directives: &[TokenStream],
    ) -> TokenStream {
        let name = self.name;
        let ty = ty.to_token_stream();
        let default = self
            .computed_text(crate_name, &ty)
            .map(|text| code!([text] ::std::option::Option::Some(#text)));
        let (add, map) = match map {
            InputMap::Field => (quote!(add_input), quote!(field.args_mut())),
            InputMap::FlatField => (quote!(add_arg), quote!(field)),
            InputMap::Directive => (quote!(add_input), quote!(&mut args)),
            InputMap::Object => (quote!(add_input), quote!(&mut fields)),
        };
        add_with(
            "arg",
            code! {[crate_name, add, ty, map, name]
                #crate_name::__private::#add::<#ty>(#map, registry, #name)
            },
            &[],
            vec![
                ("description", description.map(|it| some_text(Some(it)))),
                ("default_value", default),
                ("deprecation", deprecated(crate_name, self.deprecation)),
                ("visible", visible(self.visible)),
                ("inaccessible", yes(self.inaccessible)),
                ("tags", text_list(self.tags)),
                ("is_secret", yes(self.secret)),
                ("pattern", text_option(self.pattern)),
                ("directive_invocations", list(directives)),
                ("guard", self.ask(crate_name)),
                ("federation", self.federation.value(crate_name)),
            ],
        )
    }
}

/// The statement that makes the fields of an input object arguments of the field in `field`.
pub fn register_flat_args(ty: &dyn ToTokens, secret: bool) -> TokenStream {
    code!([ty, secret] registry.flatten_args::<#ty>(field, #secret);)
}

fn deprecated(crate_name: &syn::Path, deprecation: &Deprecation) -> Option<TokenStream> {
    when(!matches!(deprecation, Deprecation::NoDeprecated), || {
        gen_deprecation(deprecation, crate_name)
    })
}

fn visible(visible: &Option<Visible>) -> Option<TokenStream> {
    when(has_visible(visible), || visible_fn(visible))
}

/// A field of an output type.
pub struct Field<'a> {
    pub name: &'a str,
    pub deprecation: &'a Deprecation,
    pub cache_control: &'a CacheControl,
    pub external: bool,
    pub requires: Option<&'a str>,
    pub provides: Option<&'a str>,
    pub visible: &'a Option<Visible>,
    pub shareable: bool,
    pub inaccessible: bool,
    pub tags: &'a [String],
    pub override_from: Option<&'a str>,
    pub requires_scopes: &'a [String],
    /// A subscription whose subscribers may have their answers together.
    pub shared: bool,
    /// See [`Unshared::marks`](crate::args::Unshared::marks).
    pub unshared: Option<Mark>,
    pub federation: Federation<'a>,
}

/// What only the code that puts a field in the registry can have.
#[derive(Default)]
pub struct FieldCode<'a> {
    pub description: Option<TokenStream>,
    /// The statements that add its arguments.
    pub args: &'a [TokenStream],
    pub complexity: Option<TokenStream>,
    pub directives: &'a [TokenStream],
    /// Whether `fields` is a list and not a map.
    pub to_list: bool,
}

impl Field<'_> {
    /// The statement that puts it in the registry.
    pub fn register(
        &self,
        crate_name: &syn::Path,
        ty: &dyn ToTokens,
        code: FieldCode<'_>,
    ) -> TokenStream {
        let name = self.name;
        let function = if code.to_list {
            quote!(push_field)
        } else {
            quote!(add_field)
        };
        add_with(
            "field",
            code! {[function, name, ty, crate_name]
                registry.#function(
                    &mut fields,
                    #name,
                    <#ty as #crate_name::OutputType>::TYPE_REF,
                )
            },
            code.args,
            vec![
                (
                    "description",
                    code.description.map(|it| some_text(Some(&it))),
                ),
                ("deprecation", deprecated(crate_name, self.deprecation)),
                (
                    "cache_control",
                    static_desc::cache_control(crate_name, self.cache_control),
                ),
                ("external", yes(self.external)),
                ("provides", text_option(self.provides)),
                ("requires", text_option(self.requires)),
                ("shareable", yes(self.shareable)),
                ("inaccessible", yes(self.inaccessible)),
                ("tags", text_list(self.tags)),
                ("override_from", text_option(self.override_from)),
                ("visible", visible(self.visible)),
                ("compute_complexity", code.complexity),
                ("directive_invocations", list(code.directives)),
                ("requires_scopes", text_list(self.requires_scopes)),
                ("shared", yes(self.shared)),
                ("unshared", yes(self.unshared == Some(Mark::Unshared))),
                ("guarded", yes(self.unshared == Some(Mark::Guarded))),
                ("federation", self.federation.value(crate_name)),
            ],
        )
    }
}

/// What is known about an object beside its fields.
pub struct Object<'a> {
    pub cache_control: &'a CacheControl,
    pub extends: bool,
    pub shareable: bool,
    pub resolvable: bool,
    pub keys: Option<String>,
    pub visible: &'a Option<Visible>,
    pub inaccessible: bool,
    pub interface_object: bool,
    pub subscription: bool,
    pub tags: &'a [String],
    pub requires_scopes: &'a [String],
    /// Whether the fields of its `ComplexObject` are marked, see
    /// [`Unshared::marks`](crate::args::Unshared::marks).
    pub complex_unshared: Option<Mark>,
    pub federation: Federation<'a>,
}

impl<'a> Object<'a> {
    /// All there is to say of a subscription.
    pub fn subscription(extends: bool, visible: &'a Option<Visible>) -> Self {
        const NO_CACHE_CONTROL: &CacheControl = &CacheControl {
            no_cache: false,
            public: None,
            private: false,
            max_age: None,
        };
        Self {
            cache_control: NO_CACHE_CONTROL,
            extends,
            shareable: false,
            resolvable: true,
            keys: None,
            visible,
            inaccessible: false,
            interface_object: false,
            subscription: true,
            tags: &[],
            requires_scopes: &[],
            complex_unshared: None,
            federation: Federation::default(),
        }
    }

    /// The calls on an `ObjectBuilder` that say it, with a leading dot each.
    pub fn build(
        &self,
        crate_name: &syn::Path,
        description: Option<TokenStream>,
        directives: &[TokenStream],
    ) -> TokenStream {
        let keys = self
            .keys
            .as_ref()
            .map(|keys| code!([keys] ::std::vec![ ::std::borrow::Cow::Borrowed(#keys) ]));
        calls([
            (
                "rust_typename",
                Some(quote!(::std::any::type_name::<Self>())),
            ),
            ("description", description),
            (
                "cache_control",
                static_desc::cache_control(crate_name, self.cache_control),
            ),
            ("extends", yes(self.extends)),
            ("shareable", yes(self.shareable)),
            ("resolvable", when(!self.resolvable, || quote!(false))),
            ("keys", keys),
            ("visible", visible(self.visible)),
            ("inaccessible", yes(self.inaccessible)),
            ("interface_object", yes(self.interface_object)),
            ("is_subscription", yes(self.subscription)),
            ("tags", text_list(self.tags)),
            ("directive_invocations", list(directives)),
            ("requires_scopes", text_list(self.requires_scopes)),
            ("federation", self.federation.value(crate_name)),
        ])
    }
}

/// What is known about an interface, a union or an input object beside its members.
pub struct About<'a> {
    pub description: Option<TokenStream>,
    pub visible: &'a Option<Visible>,
    pub inaccessible: bool,
    pub tags: &'a [String],
    pub directives: &'a [TokenStream],
}

impl About<'_> {
    /// The calls on its builder that say it, with a leading dot each.
    pub fn build(&self) -> TokenStream {
        calls([
            (
                "rust_typename",
                Some(quote!(::std::any::type_name::<Self>())),
            ),
            ("description", self.description.clone()),
            ("visible", visible(self.visible)),
            ("inaccessible", yes(self.inaccessible)),
            ("tags", text_list(self.tags)),
            ("directive_invocations", list(self.directives)),
        ])
    }
}

/// The calls on a builder that set what there is of `parts`.
pub fn calls<const N: usize>(parts: [(&str, Option<TokenStream>); N]) -> TokenStream {
    parts
        .into_iter()
        .filter_map(|(part, value)| {
            let part = Ident::new(part, Span::call_site());
            value.map(|value| quote!(.#part(#value)))
        })
        .collect()
}

/// What is known about an input object beside its fields.
pub struct InputObject<'a> {
    pub attrs: &'a Docs,
    pub visible: &'a Option<Visible>,
    pub inaccessible: bool,
    pub tags: &'a [String],
    pub oneof: bool,
}
