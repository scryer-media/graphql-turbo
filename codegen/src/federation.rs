// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The directives of Apollo Federation that few types, fields and arguments have. All of
//! them are one part of a table or a row, which is not written if there are none.

use proc_macro2::{Ident, TokenStream};
use quote::{ToTokens, quote};
use syn::{Error, Lit};

use crate::{
    attrs::{self, FromMeta, NestedMeta, attributes},
    utils::texts,
};

/// The attributes of all of them.
pub const NAMES: &[&str] = &[
    "authenticated",
    "policy",
    "override_label",
    "cost",
    "list_size",
    "cache_tag",
    "context",
    "from_context",
];

/// Those that a variant cannot have for `OneofObject` either.
pub const NOT_OF_VARIANTS: &[&str] = &[
    "authenticated",
    "policy",
    "override_label",
    "list_size",
    "cache_tag",
    "context",
    "from_context",
];

/// Texts in parentheses.
#[derive(Default)]
pub struct Strings(pub Vec<String>);

impl FromMeta for Strings {
    fn from_list(items: &[NestedMeta]) -> attrs::Result<Self> {
        let read = |item: &NestedMeta| match item {
            NestedMeta::Lit(Lit::Str(text)) => Ok(text.value()),
            _ => Err(attrs::Error::list("Expected a list of strings")),
        };
        items
            .iter()
            .map(read)
            .collect::<attrs::Result<_>>()
            .map(Self)
    }
}

attributes! {
    /// `list_size(..)`
    pub struct ListSize from list
    one {
        assumed_size: Option<i32>,
        slicing_arguments: Strings,
        sized_fields: Strings,
        require_one_slicing_argument: Option<bool>,
    }
}

/// What the attributes of something say of these.
#[derive(Default, Clone, Copy)]
pub struct Federation<'a> {
    pub authenticated: bool,
    pub policy: &'a [String],
    pub override_label: Option<&'a str>,
    pub cost: Option<i32>,
    pub list_size: Option<&'a ListSize>,
    pub cache_tag: &'a [String],
    pub context: &'a [String],
    pub from_context: Option<&'a str>,
}

impl Federation<'_> {
    /// Refuses a label without the `@override` that it is of.
    pub fn check(&self, at: Option<&Ident>, override_from: &Option<String>) -> Result<(), Error> {
        if self.override_label.is_some() && override_from.is_none() {
            let message = "`override_label` is a part of `override_from`, which is missing.";
            return Err(Error::new_spanned(at, message));
        }
        Ok(())
    }

    /// The attribute of the first that there is.
    fn first(&self) -> Option<&'static str> {
        let Federation {
            authenticated,
            policy,
            override_label,
            cost,
            list_size,
            cache_tag,
            context,
            from_context,
        } = self;
        let all = [
            ("authenticated", *authenticated),
            ("policy", !policy.is_empty()),
            ("override_label", override_label.is_some()),
            ("cost", cost.is_some()),
            ("list_size", list_size.is_some()),
            ("cache_tag", !cache_tag.is_empty()),
            ("context", !context.is_empty()),
            ("from_context", from_context.is_some()),
        ];
        all.iter()
            .find(|(_, is_set)| *is_set)
            .map(|(name, _)| *name)
    }

    /// Whether there is one.
    pub fn is_set(&self) -> bool {
        self.first().is_some()
    }

    /// Refuses them on something that is not in the schema.
    pub fn refuse(&self, at: impl ToTokens, whose: &str) -> Result<(), Error> {
        match self.first() {
            Some(name) => Err(no_use(at, whose, name)),
            None => Ok(()),
        }
    }

    /// All of them as a constant.
    pub fn slice(&self, crate_name: &syn::Path) -> TokenStream {
        let cow = quote!(::std::borrow::Cow::Borrowed);
        let mut all = Vec::new();
        if self.authenticated {
            all.push(quote!(Authenticated));
        }
        if !self.policy.is_empty() {
            let policy = texts(self.policy);
            all.push(quote!(Policy(#cow(&[ #(#policy),* ]))));
        }
        all.extend(
            self.override_label
                .map(|it| quote!(OverrideLabel(#cow(#it)))),
        );
        all.extend(self.cost.map(|weight| quote!(Cost(#weight))));
        if let Some(list_size) = self.list_size {
            let option = |value: Option<TokenStream>| match value {
                Some(value) => quote!(::std::option::Option::Some(#value)),
                None => quote!(::std::option::Option::None),
            };
            let assumed_size = option(list_size.assumed_size.map(|size| quote!(#size)));
            let slicing_arguments = texts(&list_size.slicing_arguments.0);
            let sized_fields = texts(&list_size.sized_fields.0);
            let require = option(list_size.require_one_slicing_argument.map(|it| quote!(#it)));
            all.push(quote! {
                ListSize {
                    assumed_size: #assumed_size,
                    slicing_arguments: #cow(&[ #(#slicing_arguments),* ]),
                    sized_fields: #cow(&[ #(#sized_fields),* ]),
                    require_one_slicing_argument: #require,
                }
            });
        }
        all.extend(self.cache_tag.iter().map(|it| quote!(CacheTag(#cow(#it)))));
        all.extend(self.context.iter().map(|it| quote!(Context(#cow(#it)))));
        all.extend(self.from_context.map(|it| quote!(FromContext(#cow(#it)))));
        quote!(&[ #(#crate_name::__private::FederationDirective::#all),* ])
    }

    /// The same for the code that sets them, if there are any.
    pub fn value(&self, crate_name: &syn::Path) -> Option<TokenStream> {
        self.is_set().then(|| {
            let slice = self.slice(crate_name);
            quote!(::std::borrow::Cow::Borrowed(#slice))
        })
    }

    /// The call that adds them to a type that is made, if there are any.
    pub fn call(&self, crate_name: &syn::Path) -> Option<TokenStream> {
        self.value(crate_name)
            .map(|value| quote!(.with_federation(#value)))
    }
}

/// An error about an attribute that says something of what is not in the schema.
pub fn no_use(at: impl ToTokens, whose: &str, name: &str) -> Error {
    let message = format!("{whose} has no use for `{name}`: it is not in the schema.");
    Error::new_spanned(at, message)
}
