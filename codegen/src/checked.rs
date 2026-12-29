// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What the user has to say about an argument once it has a value: the code that changes
//! it, and its checks. Where the value comes from and what an error becomes is all that
//! resolvers, entity resolvers and the two kinds of directives do on their own.

use std::borrow::Cow;

use proc_macro2::{Ident, TokenStream};
use quote::{ToTokens, quote};
use syn::{Expr, Type};

use crate::{
    args::Argument,
    code::code,
    utils::{Text, odd_name, quiet, while_checked, without_lifetimes},
    validators::{Check, Validators},
};

/// An argument that has a value.
#[derive(Clone, Copy)]
pub struct Checked<'a> {
    pub ident: &'a Ident,
    pub ty: &'a Type,
    pub process_with: &'a Option<Expr>,
    pub validator: &'a Option<Validators>,
    pub secret: bool,
}

/// The variable that an argument is read into.
pub struct Variable<'a> {
    /// `mut`, if code of the user changes it.
    pub mutable: Option<TokenStream>,
    pub ident: &'a Ident,
    pub ty: &'a TokenStream,
}

impl<'a> Checked<'a> {
    pub fn new(ident: &'a Ident, ty: &'a Type, marks: &'a Argument) -> Self {
        Self {
            ident,
            ty,
            process_with: &marks.process_with,
            validator: &marks.validator,
            secret: marks.secret,
        }
    }

    pub fn has_code(&self) -> bool {
        self.process_with.is_some() || self.validator.is_some()
    }

    /// The variable that it is read into.
    pub fn variable(&self) -> Cow<'a, Ident> {
        while_checked(self.ident, self.ty, self.has_code()).0
    }

    /// Reads the argument into a variable of its name. `declare` makes the `let` that
    /// gives it its value, or nothing if it has that already, and `fail` the statement
    /// that leaves the function with the error of a check. `given` is whether the request
    /// has a value for it: a default is checked and not processed. Without it there always
    /// is one.
    pub fn read(
        &self,
        crate_name: &syn::Path,
        declare: &dyn Fn(Variable<'_>) -> TokenStream,
        given: Option<TokenStream>,
        fail: &dyn Fn(TokenStream) -> TokenStream,
    ) -> TokenStream {
        // A lifetime of the method has no name here.
        let ty = match Text::of(self.ty) {
            Some(_) => without_lifetimes(self.ty),
            None => self.ty.to_token_stream(),
        };
        let (ident, named) = while_checked(self.ident, &ty, self.has_code());
        let declared = declare(Variable {
            mutable: self.process_with.is_some().then(|| quote!(mut)),
            ident: &ident,
            ty: &ty,
        });
        let odd = odd_name(&ident).filter(|_| !declared.is_empty());
        let process = self.process_with.as_ref().map(|process| {
            let process = quote!(#process(&mut #ident););
            match &given {
                Some(given) => quote!(if #given { #process }),
                None => process,
            }
        });
        let validators = self.validator.as_ref().map(|validators| {
            let create = match Text::of(self.ty) {
                Some(_) => Validators::create_text_validators,
                None => Validators::create_validators,
            };
            create(
                validators,
                (crate_name, quiet(self.ident)),
                quote!(&#ident),
                self.secret,
                &|Check { result, complete }| {
                    let fail = fail(quote!(__err #complete));
                    code! {[result, fail]
                        if let ::std::result::Result::Err(__err) = #result {
                            #fail
                        }
                    }
                },
            )
        });
        code! {[odd, declared, process, validators, named]
            #odd
            #declared
            #process
            #validators
            #named
        }
    }
}
