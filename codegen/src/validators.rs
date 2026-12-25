// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use crate::code::code;
use proc_macro2::{Ident, Span, TokenStream};
use quote::{ToTokens, quote, quote_spanned};
use syn::{Expr, Lit, Meta};

use crate::attrs::{self, Error, FromMeta, attributes};

#[derive(Clone)]
pub enum Number {
    F64(f64),
    Int(i128),
}

impl FromMeta for Number {
    fn from_value(value: &Lit) -> attrs::Result<Self> {
        match value {
            Lit::Int(n) => Ok(Number::Int(n.base10_parse::<i128>()?)),
            Lit::Float(n) => Ok(Number::F64(n.base10_parse::<f64>()?)),
            _ => Err(Error::unexpected_type("number")),
        }
    }
}

impl ToTokens for Number {
    fn to_tokens(&self, tokens: &mut TokenStream) {
        match self {
            Number::F64(n) => tokens.extend(quote!(#n)),
            // The check of an `i64` is compiled once for most of them.
            Number::Int(n) => tokens.extend(match i64::try_from(*n) {
                Ok(n) => quote!(#n),
                Err(_) => quote!(#n),
            }),
        }
    }
}

impl Number {
    fn is_finite(&self) -> bool {
        match self {
            Number::F64(n) => n.is_finite(),
            Number::Int(_) => true,
        }
    }

    fn is_zero(&self) -> bool {
        match self {
            Number::F64(n) => *n == 0.0,
            Number::Int(n) => *n == 0,
        }
    }

    fn is_above(&self, other: &Self) -> bool {
        let float = |number: &Self| match number {
            Number::F64(n) => *n,
            Number::Int(n) => *n as f64,
        };
        match (self, other) {
            (Number::Int(a), Number::Int(b)) => a > b,
            _ => float(self) > float(other),
        }
    }
}

/// The arguments of `validator(..)`, which make sense together.
#[derive(Default, Clone)]
pub struct Validators(Args);

impl FromMeta for Validators {
    fn from_meta(item: &Meta) -> attrs::Result<Self> {
        let args = Args::from_meta(item)?;
        match args.problem() {
            Some(problem) => Err(Error::list(problem).with_span(item)),
            None => Ok(Self(args)),
        }
    }
}

/// The pattern that the check of the schema compiles.
pub fn pattern(validators: &Option<Validators>) -> Option<&str> {
    validators.as_ref()?.0.regex.as_deref()
}

attributes! {
    #[derive(Default, Clone)]
    pub struct Args from list
    one {
        multiple_of: Option<Number>,
        maximum: Option<Number>,
        minimum: Option<Number>,
        max_length: Option<usize>,
        min_length: Option<usize>,
        max_items: Option<usize>,
        min_items: Option<usize>,
        chars_max_length: Option<usize>,
        chars_min_length: Option<usize>,
        regex: Option<String>,
        list: bool,
    }
    many {
        custom: Expr,
    }
}

impl Args {
    /// Why no value, or every value, would pass.
    fn problem(&self) -> Option<&'static str> {
        let limits = [&self.minimum, &self.maximum, &self.multiple_of];
        let of_items = limits.iter().any(|limit| limit.is_some())
            || self.max_length.is_some()
            || self.min_length.is_some()
            || self.chars_max_length.is_some()
            || self.chars_min_length.is_some()
            || self.regex.is_some()
            || !self.custom.is_empty();
        let is_above = |min: Option<usize>, max: Option<usize>| min > max && max.is_some();
        if !of_items && self.list {
            Some("`list` needs a validator for the items")
        } else if !of_items && self.max_items.is_none() && self.min_items.is_none() {
            Some("There is no validator here")
        } else if limits.into_iter().flatten().any(|limit| !limit.is_finite()) {
            Some("A limit is too large for a number")
        } else if self.multiple_of.as_ref().is_some_and(Number::is_zero) {
            Some("Nothing is a multiple of 0")
        } else if let (Some(minimum), Some(maximum)) = (&self.minimum, &self.maximum)
            && minimum.is_above(maximum)
        {
            Some("`minimum` is greater than `maximum`")
        } else if is_above(self.min_length, self.max_length) {
            Some("`min_length` is greater than `max_length`")
        } else if is_above(self.chars_min_length, self.chars_max_length) {
            Some("`chars_min_length` is greater than `chars_max_length`")
        } else if is_above(self.min_items, self.max_items) {
            Some("`min_items` is greater than `max_items`")
        } else {
            None
        }
    }
}

/// The code of one check.
pub struct Check {
    /// A `Result` with the error of the check.
    pub result: TokenStream,
    /// What is called on that error for all that is known of the value.
    pub complete: TokenStream,
}

impl Validators {
    /// The method of a field's options that takes the limits there are, if there is
    /// nothing else to check: no pattern, no code of the user and no items on their own.
    pub fn limits(&self, crate_name: &syn::Path, at: Span) -> Option<TokenStream> {
        let this = &self.0;
        if this.regex.is_some() || !this.custom.is_empty() || this.list {
            return None;
        }
        let limit = |name: &str, value: TokenStream| {
            let name = Ident::new(name, Span::call_site());
            code!([crate_name, name, value] #crate_name::validators::limits::Limit::#name(#value),)
        };
        let number = |name, value: &Option<Number>| {
            let bound = match value.as_ref()? {
                Number::F64(value) => quote!(Float(#value)),
                Number::Int(value) => quote!(Int(#value)),
            };
            let bound = quote!(#crate_name::validators::limits::Bound::#bound);
            Some(limit(name, bound))
        };
        let size = |name, value: Option<usize>| Some(limit(name, value?.into_token_stream()));
        let mut of_each = [
            (
                "text",
                vec![
                    size("MaxLength", this.max_length),
                    size("MinLength", this.min_length),
                    size("CharsMaxLength", this.chars_max_length),
                    size("CharsMinLength", this.chars_min_length),
                ],
            ),
            (
                "number",
                vec![
                    number("MultipleOf", &this.multiple_of),
                    number("Maximum", &this.maximum),
                    number("Minimum", &this.minimum),
                ],
            ),
            (
                "items",
                vec![
                    size("MaxItems", this.max_items),
                    size("MinItems", this.min_items),
                ],
            ),
        ]
        .into_iter()
        .map(|(method, limits)| (method, limits.into_iter().flatten().collect::<Vec<_>>()))
        .filter(|(_, limits)| !limits.is_empty());
        // No type has two kinds of them.
        let (Some((method, limits)), None) = (of_each.next(), of_each.next()) else {
            return None;
        };
        let method = Ident::new(method, at);
        let limits: TokenStream = limits.into_iter().collect();
        Some(quote_spanned!(at=> .#method(&[#limits])))
    }

    /// The code that checks `value`. An error is at `at` if the type of it is one that a
    /// check is not for. `on_check` gets each check and makes a
    /// statement of it.
    pub fn create_validators(
        &self,
        (crate_name, at): (&syn::Path, Span),
        value: TokenStream,
        secret: bool,
        on_check: &dyn Fn(Check) -> TokenStream,
    ) -> TokenStream {
        let hide = quote!(.hide_if_secret(#value));
        let raw = |value: &TokenStream| quote!(#crate_name::InputType::as_raw_value(#value));
        let custom = quote!(__raw_value);
        let of_text = quote!(#crate_name::validators);
        let parts = [value, hide, custom, of_text];
        self.checks((crate_name, at), parts, secret, &raw, on_check)
    }

    /// The same for text that is borrowed from the request. The checks are those
    /// of a `String`, and only a custom one needs one to look at.
    pub fn create_text_validators(
        &self,
        (crate_name, at): (&syn::Path, Span),
        value: TokenStream,
        secret: bool,
        on_check: &dyn Fn(Check) -> TokenStream,
    ) -> TokenStream {
        let raw =
            |value: &TokenStream| quote!(#crate_name::resolver_utils::BorrowedText::text(#value));
        let custom = quote!(&<::std::string::String as ::std::convert::From<
            &::std::primitive::str,
        >>::from(__raw_value));
        let of_text = quote!(#crate_name::validators::borrowed);
        let parts = [value, TokenStream::new(), custom, of_text];
        self.checks((crate_name, at), parts, secret, &raw, on_check)
    }

    /// `raw` gives what is in a value, if it is not `null`, and `of_text` is where
    /// the checks of strings are.
    fn checks(
        &self,
        (crate_name, at): (&syn::Path, Span),
        [value, hide_if_secret, custom_value, of_text]: [TokenStream; 4],
        secret: bool,
        raw: &dyn Fn(&TokenStream) -> TokenStream,
        on_check: &dyn Fn(Check) -> TokenStream,
    ) -> TokenStream {
        let this = &self.0;
        let hide = if secret {
            quote!(.hide_value())
        } else {
            hide_if_secret
        };
        let raw_value = raw(&value);
        let raw_item = raw(&quote!(__item));
        let on_check = |result: TokenStream, is_item: bool| {
            let item = is_item.then(|| quote!(.at_item(__list, __index)));
            on_check(Check {
                result,
                complete: quote!(#item #hide),
            })
        };
        let all = quote!(#crate_name::validators);
        let checks = |is_item: bool, checks: &[(&str, Option<TokenStream>)]| -> TokenStream {
            let present = checks.iter().filter_map(|(name, limit)| {
                let place = match *name {
                    "regex" => &of_text,
                    name if name.ends_with("length") => &of_text,
                    _ => &all,
                };
                let name = Ident::new(name, at);
                limit.as_ref().map(|limit| {
                    let check = quote_spanned!(at=> #place::#name(__raw_value, #limit));
                    on_check(check, is_item)
                })
            });
            present.collect()
        };
        let number = |value: &Option<Number>| value.as_ref().map(ToTokens::to_token_stream);
        let size = |value: Option<usize>| value.map(ToTokens::into_token_stream);

        let of_list = checks(
            false,
            &[
                ("max_items", size(this.max_items)),
                ("min_items", size(this.min_items)),
            ],
        );
        let of_elem = checks(
            this.list,
            &[
                ("multiple_of", number(&this.multiple_of)),
                ("maximum", number(&this.maximum)),
                ("minimum", number(&this.minimum)),
                ("max_length", size(this.max_length)),
                ("min_length", size(this.min_length)),
                ("chars_max_length", size(this.chars_max_length)),
                ("chars_min_length", size(this.chars_min_length)),
                (
                    "regex",
                    this.regex.as_ref().map(|pattern| {
                        code!([crate_name, pattern] {
                            static PATTERN: #crate_name::validators::Pattern =
                                #crate_name::validators::Pattern::new(#pattern);
                            &PATTERN
                        })
                    }),
                ),
            ],
        );

        // Runs the checks of a list or a value that is not `null`.
        let of_value = |checks: &TokenStream| {
            code! {[raw_value, checks]
                if let ::std::option::Option::Some(__raw_value) = #raw_value {
                    #checks
                }
            }
        };
        let of_elems = |checks: &TokenStream| {
            if !this.list {
                return of_value(checks);
            }
            code! {[raw_value, raw_item, checks]
                if let ::std::option::Option::Some(__list) = #raw_value {
                    for (__index, __item) in ::std::iter::Iterator::enumerate(
                        ::std::iter::IntoIterator::into_iter(__list),
                    ) {
                        if let ::std::option::Option::Some(__raw_value) = #raw_item {
                            #checks
                        }
                    }
                }
            }
        };
        let mut codes = TokenStream::new();
        if !of_list.is_empty() {
            codes.extend(of_value(&of_list));
        }
        if !of_elem.is_empty() {
            codes.extend(of_elems(&of_elem));
        }
        for expr in &this.custom {
            let check = code!([crate_name, expr, custom_value] #crate_name::CustomValidator::check(&(#expr), #custom_value));
            codes.extend(of_elems(&on_check(check, this.list)));
        }
        codes
    }
}
