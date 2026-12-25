use proc_macro2::{Ident, Span, TokenStream};
use quote::{ToTokens, quote};
use syn::{Expr, Lit};

use crate::attrs::{self, Error, FromMeta, attributes};

#[derive(Clone)]
pub enum Number {
    F64(f64),
    I64(i64),
}

impl FromMeta for Number {
    fn from_value(value: &Lit) -> attrs::Result<Self> {
        match value {
            Lit::Int(n) => Ok(Number::I64(n.base10_parse::<i64>()?)),
            Lit::Float(n) => Ok(Number::F64(n.base10_parse::<f64>()?)),
            _ => Err(Error::unexpected_type("number")),
        }
    }
}

impl ToTokens for Number {
    fn to_tokens(&self, tokens: &mut TokenStream) {
        match self {
            Number::F64(n) => tokens.extend(quote!(#n as f64)),
            Number::I64(n) => tokens.extend(quote!(#n as i64)),
        }
    }
}

attributes! {
    #[derive(Default, Clone)]
    pub struct Validators from list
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

impl Validators {
    /// The code that checks `value`. `on_check` gets each check, which is a
    /// `Result`, and makes a statement of it.
    pub fn create_validators(
        &self,
        crate_name: &syn::Path,
        value: TokenStream,
        on_check: &dyn Fn(TokenStream) -> TokenStream,
    ) -> TokenStream {
        let checks = |checks: &[(&str, Option<TokenStream>)]| -> TokenStream {
            let present = checks.iter().filter_map(|(name, limit)| {
                let name = Ident::new(name, Span::call_site());
                limit.as_ref().map(|limit| {
                    on_check(quote!(#crate_name::validators::#name(__raw_value, #limit)))
                })
            });
            present.collect()
        };
        let number = |value: &Option<Number>| value.as_ref().map(ToTokens::to_token_stream);
        let size = |value: Option<usize>| value.map(ToTokens::into_token_stream);

        let of_list = checks(&[
            ("max_items", size(self.max_items)),
            ("min_items", size(self.min_items)),
        ]);
        let of_elem = checks(&[
            ("multiple_of", number(&self.multiple_of)),
            ("maximum", number(&self.maximum)),
            ("minimum", number(&self.minimum)),
            ("max_length", size(self.max_length)),
            ("min_length", size(self.min_length)),
            ("chars_max_length", size(self.chars_max_length)),
            ("chars_min_length", size(self.chars_min_length)),
            ("regex", self.regex.as_ref().map(ToTokens::to_token_stream)),
        ]);

        // Runs the checks of a list or a value that is not `null`.
        let of_value = |checks: &TokenStream| {
            quote! {
                if let ::std::option::Option::Some(__raw_value) = #crate_name::InputType::as_raw_value(#value) {
                    #checks
                }
            }
        };
        let of_elems = |checks: &TokenStream| {
            if !self.list {
                return of_value(checks);
            }
            quote! {
                if let ::std::option::Option::Some(value) = #crate_name::InputType::as_raw_value(#value) {
                    for __item in value {
                        if let ::std::option::Option::Some(__raw_value) = #crate_name::InputType::as_raw_value(__item) {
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
        for expr in &self.custom {
            codes.extend(of_elems(&on_check(quote! {
                #crate_name::CustomValidator::check(&(#expr), __raw_value)
            })));
        }
        codes
    }
}
