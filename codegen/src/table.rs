// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The table of an object's fields, and the code behind its slots.
//!
//! An object says which fields it has in a table, where each field has a
//! number. What is generated beyond it is one short piece for each field, which
//! hands out what the object holds or calls the resolver. All of the rest is in
//! the library, which reads the table.

use proc_macro2::{Delimiter, Group, Literal, Punct, Spacing, Span, TokenStream, TokenTree};
use quote::{ToTokens, TokenStreamExt, format_ident, quote, quote_spanned};
use syn::{
    Attribute, Expr, Ident, ImplItemFn, Meta, PatIdent, Type, ext::IdentExt, spanned::Spanned,
};

use crate::{
    Mode,
    args::Argument,
    checked::{Checked, Variable},
    code::code,
    static_desc,
    utils::{Text, mentions, odd_name, quiet, quiet_method},
};

/// An argument of a resolver.
#[derive(Clone)]
pub struct Arg<'a> {
    pub ident: &'a PatIdent,
    pub ty: &'a Type,
    pub name: String,
    pub default: Option<TokenStream>,
    pub marks: &'a Argument,
}

/// How many arguments the functions of the library take that call a method.
const MOST_BY_NAME: usize = 4;

/// How many arguments the library reads at once.
const MOST_ARGS: usize = 12;

impl<'a> Arg<'a> {
    /// Whether the library can read it together with others.
    fn is_plain(&self) -> bool {
        let is_alone = self.marks.secret || self.marks.flatten;
        self.default.is_none() && !is_alone && Text::of(self.ty).is_none()
    }

    fn has_code(&self) -> bool {
        self.checked().has_code()
    }

    fn checked(&self) -> Checked<'a> {
        Checked::new(&self.ident.ident, self.ty, self.marks)
    }

    /// Whether the resolver borrows it from the request.
    fn is_lent(&self) -> bool {
        Text::of(self.ty).is_some()
    }

    /// The value of an argument, or a return from the function around it. For one that
    /// is lent and `is_first`, the reader does what `begin_args` does for others.
    fn value(&self, crate_name: &syn::Path, outcome: &Ident, is_first: bool) -> TokenStream {
        let Self {
            name,
            default,
            marks,
            ..
        } = self;
        let stop = quote!(return #crate_name::__private::#outcome::stop(__err));
        let fail = if marks.secret {
            code! {[stop]
                ::std::result::Result::Err(mut __err) => {
                    __err.hide_value();
                    #stop
                }
            }
        } else {
            code!([stop] ::std::result::Result::Err(__err) => #stop,)
        };
        if marks.flatten {
            let ty = self.ty;
            return code! {[crate_name, ty, fail]
                match #crate_name::__private::flat_arg::<#ty>(__ctx) {
                    ::std::result::Result::Ok(value) => value,
                    #fail
                }
            };
        }
        let borrowed = |text: Text| {
            let name = match (text.is_optional, default.is_some(), is_first) {
                (false, false, false) => "text",
                (false, false, true) => "first_text",
                (false, true, false) => "text_or",
                (false, true, true) => "first_text_or",
                (true, false, false) => "text_opt",
                (true, false, true) => "first_text_opt",
                (true, true, false) => "text_opt_or",
                (true, true, true) => "first_text_opt_or",
            };
            let value = match (text.is_optional, text.is_cow) {
                (_, false) => quote!(value),
                (false, true) => quote!(::std::borrow::Cow::Borrowed(value)),
                (true, true) => {
                    code!([] ::std::option::Option::map(
                        value,
                        ::std::borrow::Cow::Borrowed
                    ))
                }
            };
            (
                Ident::new(name, Span::call_site()).into_token_stream(),
                value,
            )
        };
        let (function, value) = match (Text::of(self.ty), default) {
            (Some(text), _) => borrowed(text),
            (None, Some(_)) => (quote!(arg_or), quote!(value)),
            (None, None) => {
                let ty = self.ty;
                return code! {[crate_name, ty, name, fail]
                    match #crate_name::__private::some_args::<(#ty,)>(__ctx, &[#name]) {
                        ::std::result::Result::Ok((value,)) => value,
                        #fail
                    }
                };
            }
        };
        match default {
            Some(default) => code! {[crate_name, function, name, value, default, fail]
                match #crate_name::__private::#function (__ctx, #name) {
                    ::std::result::Result::Ok(::std::option::Option::Some(value)) => #value,
                    ::std::result::Result::Ok(::std::option::Option::None) => #default,
                    #fail
                }
            },
            None => code! {[crate_name, function, name, value, fail]
                match #crate_name::__private::#function (__ctx, #name) {
                    ::std::result::Result::Ok(value) => #value,
                    #fail
                }
            },
        }
    }

    /// The variable that it is read into.
    fn variable(&self) -> std::borrow::Cow<'a, Ident> {
        self.checked().variable()
    }

    /// Reads the argument into a variable of its name, or returns from a
    /// function that gives an `outcome`: a `Call`, a `Subscribed` or a
    /// `NotStarted`. If `is_read` it is in its variable already.
    fn read(&self, crate_name: &syn::Path, outcome: &Ident, is_read: bool) -> TokenStream {
        let name = &self.name;
        self.checked().read(
            crate_name,
            &|Variable { mutable, ident, ty }| {
                if !is_read {
                    let value = self.value(crate_name, outcome, false);
                    return quote!(let #mutable #ident: #ty = #value;);
                }
                mutable.map_or_else(TokenStream::new, |mutable| {
                    quote!(let #mutable #ident = #ident;)
                })
            },
            // One with the fields of its type as arguments always has a value.
            (!self.marks.flatten).then(|| quote!(__ctx.is_given(#name))),
            &|err| {
                code!([crate_name, outcome, name, err] return #crate_name::__private::#outcome::fail(__ctx.arg_error(#name, #err));)
            },
        )
    }
}

/// A method that resolves a field.
pub struct Method<'a> {
    pub ident: &'a Ident,
    /// Where an error about what it takes or returns is.
    pub at: Span,
    pub is_async: bool,
    /// Whether it returns a `Result`.
    pub fallible: bool,
    pub args: Vec<Arg<'a>>,
    pub cfg: Vec<Attribute>,
}

impl Method<'_> {
    /// What makes a `Call` of the value the method returns. It is where the
    /// method is, so that errors about what it returns are too.
    fn constructor(&self) -> Ident {
        let name = match (self.is_async, self.fallible) {
            (true, true) => "try_later",
            (true, false) => "later",
            (false, true) => "try_now",
            (false, false) => "now",
        };
        Ident::new(name, quiet(self.ident))
    }

    /// Where the method is, for what is generated. An error about the future of
    /// a resolver, such as that it is not `Send`, is at the expression that makes
    /// it, so that has this span too.
    fn span(&self) -> Span {
        quiet(self.ident)
    }

    /// Makes a `Call` of a call of the method, which only happens if the guard
    /// agrees. For what has no slot of its own, where the library asks.
    pub fn guarded_call(
        &self,
        crate_name: &syn::Path,
        call: TokenStream,
        guard: Option<&Expr>,
    ) -> TokenStream {
        let Some(guard) = guard else {
            let constructor = self.constructor();
            let sent = self.sent(crate_name);
            return code!([crate_name, constructor, sent, call] #crate_name::__private::#constructor(#sent #call));
        };
        let check = check(crate_name, guard);
        let wait = self.is_async.then(|| quote!(.await));
        let result = if self.fallible {
            code!([call, wait] #call #wait.map_err(::std::convert::Into::into))
        } else {
            quote!(#crate_name::Result::Ok(#call #wait))
        };
        let sent = sent_alone(crate_name);
        quote_spanned! {self.span()=>
            #crate_name::__private::try_later(#sent, async move {
                #check
                let result: #crate_name::Result<_> = #result;
                result
            })
        }
    }

    fn idents(&self) -> Vec<&Ident> {
        self.args.iter().map(|arg| &arg.ident.ident).collect()
    }

    /// The call of the function of the library that does all there is to do, if the
    /// arguments are such that it can.
    fn by_name(&self, crate_name: &syn::Path, sent: Option<&TokenStream>) -> Option<TokenStream> {
        if self.args.len() > MOST_BY_NAME
            || !self
                .args
                .iter()
                .all(|arg| arg.is_plain() && !arg.has_code())
        {
            return None;
        }
        let (ident, constructor) = (self.ident, self.constructor());
        let function = Ident::new(
            &format!("{constructor}_{}", self.args.len()),
            constructor.span(),
        );
        let names: Vec<_> = self.args.iter().map(|arg| &arg.name).collect();
        // All of it comes from here for the compiler, or it is not where the method is.
        let mut ident = ident.clone();
        ident.set_span(self.at);
        let method = quote_spanned!(self.at=> Self::#ident);
        Some(code!([crate_name, function, sent, method; names]
            #crate_name::__private::#function(#sent #method, self, __ctx, &[#(#names),*])))
    }

    /// What reads the arguments and makes a `Call` of the call of the method with them.
    fn call(&self, crate_name: &syn::Path, sent: Option<TokenStream>) -> TokenStream {
        let constructor = self.constructor();
        let mut ident = self.ident.clone();
        ident.set_span(self.at);
        let outcome = Ident::new("Call", Span::call_site());
        if let [arg] = self.args.as_slice()
            && !arg.has_code()
        {
            // A variable for it would be code to drop it, for a call that it is moved
            // into at once.
            let begin =
                (!arg.is_lent()).then(|| quote!(#crate_name::__private::begin_args(__ctx);));
            let value = arg.value(crate_name, &outcome, true);
            let call = quote_spanned!(self.at=> self.#ident(__ctx, #value));
            return code! {[crate_name, constructor, sent, call, begin] {
                #begin
                #crate_name::__private::#constructor(#sent #call)
            }};
        }
        let args = self.idents();
        let call = quote_spanned!(self.at=> self.#ident(__ctx, #(#args),*));
        let constructor = located(crate_name, &constructor, self.at);
        let call = code!([constructor, sent, call] #constructor(#sent #call));
        if self.args.is_empty() {
            return call;
        }
        if self.args.len() <= MOST_ARGS
            && self
                .args
                .iter()
                .all(|arg| arg.is_plain() && !arg.has_code())
        {
            // Variables after a `let` would be code to drop them, for a call that they
            // are moved into at once.
            let read = args_at_once(crate_name, "args", &self.args);
            let args = self.idents();
            return code! {[read, call, crate_name; args]
                match #read {
                    ::std::result::Result::Ok((#(#args,)*)) => #call,
                    ::std::result::Result::Err(__err) => #crate_name::__private::Call::stop(__err),
                }
            };
        }
        let read = read_args(crate_name, &outcome, &self.args);
        code! {[crate_name, read, call] {
            #crate_name::__private::begin_args(__ctx);
            #read
            #call
        }}
    }

    /// The proof that its future is `Send`, for one that is not proven with others.
    fn sent(&self, crate_name: &syn::Path) -> Option<TokenStream> {
        self.is_async.then(|| {
            let sent = sent_alone(crate_name);
            quote!(#sent,)
        })
    }

    fn shim(&self) -> Ident {
        format_ident!("__gql_{}", self.ident.unraw(), span = quiet(self.ident))
    }
}

/// A function of the library, whose whole name is at `at`. That is where some errors about
/// what it is called with are.
pub fn located(crate_name: &syn::Path, function: &Ident, at: Span) -> TokenStream {
    let name = quote!(#crate_name::__private::#function);
    let located = |mut token: TokenTree| {
        token.set_span(at);
        token
    };
    name.into_iter().map(located).collect()
}

/// The proof for one future. Its type is that of what is next to it.
fn sent_alone(crate_name: &syn::Path) -> TokenStream {
    quote!(#crate_name::__private::sent(::std::marker::PhantomData))
}

/// The same for a future and the stream that it gives.
pub fn sent_pair_alone(crate_name: &syn::Path, at: Span) -> TokenStream {
    let sent = sent_alone(crate_name);
    quote_spanned!(at=> (#sent, #sent))
}

/// One proof that all futures of an `impl` are `Send`.
#[derive(Default)]
pub struct Sent {
    /// A variable for each type. What the calls take says which types these are.
    types: Vec<Ident>,
    methods: usize,
}

impl Sent {
    /// How many types a proof takes.
    const MOST: usize = 16;

    /// The `Sent` of the future of a method, which is for one use of it in the same
    /// function.
    fn future(&mut self, method: &Ident) -> Ident {
        self.methods += 1;
        self.of(method)
    }

    /// The same for a method whose future gives a stream: one for each of the two. An
    /// error about what it returns is at `at`.
    pub fn stream(&mut self, method: &Ident, at: Span) -> TokenStream {
        self.methods += 1;
        let (future, stream) = (self.of(method), self.of(method));
        quote_spanned!(at=> (#future, #stream))
    }

    fn of(&mut self, method: &Ident) -> Ident {
        let name = format_ident!("__gql_sent{}", self.types.len(), span = quiet(method));
        self.types.push(name.clone());
        name
    }

    /// The proof. An error is where the method is if it is for one method. For more of
    /// them it would be at the first one, whichever it is about, so it is at the macro.
    pub fn prove(&self, crate_name: &syn::Path) -> Option<TokenStream> {
        if self.types.is_empty() {
            return None;
        }
        let proofs = self.types.chunks(Self::MOST).map(|types| {
            let sent = format_ident!("sent_{}", types.len());
            let of = types.iter().cloned().map(|mut it| {
                if self.methods > 1 {
                    it.set_span(Span::call_site());
                }
                it
            });
            quote!(#sent (#(#of),*) #(#types)*;)
        });
        Some(quote!(#crate_name::__prove_send! { #(#proofs)* }))
    }
}

struct Slot {
    cfg: Vec<Attribute>,
    name: String,
    body: TokenStream,
    /// The guard of the field itself.
    guard: Option<TokenStream>,
    /// Whether the guard of the object is not for it.
    skips_object: bool,
}

/// What the attributes of a field say of its guards.
#[derive(Clone, Copy, Default)]
pub struct FieldGuard<'a> {
    pub guard: Option<&'a Expr>,
    pub skip_object_guard: bool,
}

/// The guard that is for all fields of an object.
struct ObjectGuard {
    ask: TokenStream,
    /// Whether it may look at the object.
    each: bool,
}

/// Something with fields that are the object's as well.
struct Flattened {
    cfg: Vec<Attribute>,
    body: TokenStream,
    skips_object: bool,
}

/// A field that the struct of an object has.
pub struct Held {
    pub field: Ident,
    /// Where its type is.
    pub at: Span,
    pub name: String,
    pub description: String,
    /// A `FieldExtra`, if it is not at its default.
    pub extra: Option<TokenStream>,
}

/// Whether a guard may look at the object that has the field. A macro may read `self` out
/// of a string, so one with that in it counts as well.
fn may_read_object(guard: &Expr) -> bool {
    fn reads(tokens: TokenStream) -> bool {
        tokens.into_iter().any(|token| match token {
            TokenTree::Ident(ident) => ident == "self",
            TokenTree::Group(group) => reads(group.stream()),
            TokenTree::Literal(literal) => literal.to_string().contains("self"),
            TokenTree::Punct(_) => false,
        })
    }
    reads(guard.to_token_stream())
}

/// The fields of an object.
pub struct Table {
    crate_name: syn::Path,
    mode: Mode,
    held: Vec<Slot>,
    /// The fields of these.
    entries: Vec<Held>,
    calls: Vec<Slot>,
    /// How many of `calls` do not wait. They come first.
    now: usize,
    /// The methods whose futures one proof is for.
    sent: Sent,
    batches: Vec<Slot>,
    /// Which of these have a guard that gives one answer for all objects.
    guarded_once: Vec<usize>,
    parts: Vec<TokenStream>,
    flattened: Vec<Flattened>,
    object_guard: Option<ObjectGuard>,
    /// Whether it is of a `ComplexObject` impl.
    is_complex: bool,
    /// Methods the slots call, for an `impl` of the type itself.
    shims: Vec<TokenStream>,
    /// Methods of the user that a slot calls something else for.
    outer: Vec<ImplItemFn>,
}

impl Table {
    pub fn new(crate_name: &syn::Path, mode: Mode) -> Self {
        Self {
            crate_name: crate_name.clone(),
            mode,
            held: Vec::new(),
            entries: Vec::new(),
            calls: Vec::new(),
            now: 0,
            sent: Sent::default(),
            batches: Vec::new(),
            guarded_once: Vec::new(),
            parts: Vec::new(),
            flattened: Vec::new(),
            object_guard: None,
            is_complex: false,
            shims: Vec::new(),
            outer: Vec::new(),
        }
    }

    /// The same for a `ComplexObject` impl.
    pub fn of_complex(crate_name: &syn::Path, mode: Mode) -> Self {
        Self {
            is_complex: true,
            ..Self::new(crate_name, mode)
        }
    }

    pub fn is_empty(&self) -> bool {
        self.held.is_empty()
            && self.calls.is_empty()
            && self.batches.is_empty()
            && self.parts.is_empty()
            && self.flattened.is_empty()
    }

    /// Sets the guard of the object, which the library asks before that of a field. It has
    /// one slot, however many fields there are.
    pub fn guard_object(&mut self, guard: Option<&Expr>) {
        self.object_guard = guard.map(|guard| ObjectGuard {
            ask: ask(&self.crate_name, guard),
            each: may_read_object(guard),
        });
    }

    /// Adds a field that the struct has.
    pub fn hold(&mut self, entry: Held, guards: FieldGuard<'_>) {
        let guard = self.guard(guards.guard, &[]);
        self.held.push(Slot {
            cfg: Vec::new(),
            name: String::new(),
            body: TokenStream::new(),
            guard,
            skips_object: guards.skip_object_guard,
        });
        self.entries.push(entry);
    }

    /// Whether all fields are such ones.
    pub fn only_holds(&self) -> bool {
        self.calls.is_empty()
            && self.batches.is_empty()
            && self.parts.is_empty()
            && self.flattened.is_empty()
    }

    /// Whether the library can do all there is to do with such an object.
    pub fn is_plain(&self) -> bool {
        self.mode == Mode::Full
            && !self.held.is_empty()
            && self.only_holds()
            && self.object_guard.is_none()
            && self.held.iter().all(|slot| slot.guard.is_none())
    }

    /// The names and the descriptions of the fields that it holds, and an entry for each
    /// that has something else.
    fn held_texts(&self) -> (String, Vec<TokenStream>) {
        let mut texts = String::new();
        for it in &self.entries {
            static_desc::push_text(&mut texts, &it.name);
            static_desc::push_text(&mut texts, &it.description);
        }
        let more = self.entries.iter().enumerate().filter_map(|(index, it)| {
            let (index, extra) = (Literal::usize_unsuffixed(index), it.extra.as_ref()?);
            Some(quote!((#index, #extra)))
        });
        (texts, more.collect())
    }

    /// All there is to an object that only holds its fields and is described with these,
    /// from a macro of the library. `None` if that cannot be a static.
    pub fn whole(
        &self,
        internal: bool,
        ident: &Ident,
        desc: &static_desc::Desc,
    ) -> Option<TokenStream> {
        let crate_name = &self.crate_name;
        let (texts, more) = self.held_texts();
        let desc_more = desc.more_or(crate_name, !more.is_empty());
        let more = desc_more
            .map(|desc| code!([crate_name, desc; more] #crate_name::__private::HeldMore(&[ #(#more),* ], #desc)));
        if more.as_ref().is_some_and(static_desc::mentions_self) {
            return None;
        }
        let (name, description) = (&desc.listed, &desc.description);
        let count = Literal::usize_unsuffixed(self.entries.len());
        let places = places(self.entries.iter().map(|it| (&it.field, it.at)));
        let allow = allow_unsafe(internal);
        Some(
            code! {[crate_name, allow, ident, count, name, description, texts, places, more]
                #crate_name::__held_object! {
                    #ident #allow #count #name #description #texts #places #more
                }
            },
        )
    }

    /// The impl of `HeldFields` with their table, for an `impl` with this header.
    pub fn fields(&self, internal: bool, header: [TokenStream; 3]) -> Option<TokenStream> {
        if self.held.is_empty() || self.mode == Mode::SchemaOnly {
            return None;
        }
        let crate_name = &self.crate_name;
        let (texts, more) = self.held_texts();
        let count = Literal::usize_unsuffixed(self.entries.len());
        let places = places(self.entries.iter().map(|it| (&it.field, it.at)));
        Some(fields_impl(
            crate_name,
            internal,
            header,
            &quote!(HeldFields),
            &quote!(HeldColumns),
            code!([crate_name, count, places, texts; more] #crate_name::__held_fields!(#count #places #texts [#(#more),*])),
        ))
    }

    /// Adds a field whose value is made each time it is asked for.
    pub fn make(&mut self, name: String, value: TokenStream, guards: FieldGuard<'_>) {
        let crate_name = &self.crate_name;
        let body = quote!(#crate_name::__private::now(#value));
        let guard = self.guard(guards.guard, &[]);
        self.add_call(
            false,
            Slot {
                cfg: Vec::new(),
                name,
                body,
                guard,
                skips_object: guards.skip_object_guard,
            },
        );
    }

    fn add_call(&mut self, waits: bool, slot: Slot) {
        if waits {
            self.calls.push(slot);
        } else {
            self.calls.insert(self.now, slot);
            self.now += 1;
        }
    }

    /// Adds a field with a resolver.
    pub fn call(&mut self, name: String, method: Method<'_>, guards: FieldGuard<'_>) {
        let crate_name = &self.crate_name;
        let guard = self.guard(guards.guard, &method.args);
        let ident = method.ident;
        let body = if method.is_async {
            // What the type of its future is has to be known where the proof is, so
            // this is in the same function. The closure has the future to itself: a
            // function with those of all fields would take much of the stack.
            let sent = if method.cfg.is_empty() {
                self.sent.future(ident).into_token_stream()
            } else {
                sent_alone(crate_name)
            };
            let sent = quote!(#sent,);
            method.by_name(crate_name, Some(&sent)).unwrap_or_else(|| {
                let call = method.call(crate_name, Some(sent));
                code!([call] (|| #call)())
            })
        } else if method.args.is_empty() {
            method.call(crate_name, None)
        } else if let Some(call) = method.by_name(crate_name, None) {
            call
        } else {
            let shim = method.shim();
            let cfg = &method.cfg;
            let call = method.call(crate_name, None);
            self.shims.push(code! {[shim, crate_name, call; cfg]
                #(#cfg)*
                fn #shim<'__gql>(&'__gql self, __ctx: &'__gql #crate_name::Context<'__gql>) -> #crate_name::__private::Call<'__gql> {
                    #call
                }
            });
            quote!(self.#shim(__ctx))
        };
        let waits = method.is_async;
        self.add_call(
            waits,
            Slot {
                cfg: method.cfg,
                name,
                body,
                guard,
                skips_object: guards.skip_object_guard,
            },
        );
    }

    /// Adds a field with a resolver that takes many objects at once.
    pub fn batch(&mut self, name: String, method: Method<'_>, guards: FieldGuard<'_>) {
        let crate_name = &self.crate_name;
        if guards.guard.is_some_and(|guard| !may_read_object(guard)) {
            self.guarded_once.push(self.batches.len());
        }
        let guard = self.guard(guards.guard, &method.args);
        let (ident, constructor, shim) = (method.ident, method.constructor(), method.shim());
        let sent = method.sent(crate_name);
        let read = read_args(
            crate_name,
            &Ident::new("Call", Span::call_site()),
            &method.args,
        );
        let args = method.idents();
        let future = quote_spanned! {method.span()=>
            async move {
                Self::#ident(&__objects, __ctx, #(#args),*).await
            }
        };
        self.shims
            .push(code! {[shim, crate_name, read, constructor, future, sent]
                fn #shim<'__gql>(
                    &'__gql self,
                    __objects: &'__gql [#crate_name::__private::ObjectRef<'__gql>],
                    __ctx: &'__gql #crate_name::Context<'__gql>,
                ) -> #crate_name::__private::Call<'__gql> {
                    #read
                    let __objects = #crate_name::__private::batch_objects(self, __objects);
                    #crate_name::__private::#constructor(#sent #future)
                }
            });
        self.batches.push(Slot {
            cfg: method.cfg,
            name,
            body: quote!(self.#shim(__objects, __ctx)),
            guard,
            skips_object: guards.skip_object_guard,
        });
    }

    /// Adds an object whose fields are this one's as well: `value` is a
    /// reference to it. The library looks for fields in one without a guard while it plans.
    pub fn part(&mut self, value: TokenStream, guards: FieldGuard<'_>) {
        let crate_name = &self.crate_name;
        let is_guarded = self.object_guard.is_some() && !guards.skip_object_guard;
        let body = match guards.guard {
            Some(guard) => {
                let check = check(crate_name, guard);
                let sent = sent_alone(crate_name);
                code! {[crate_name, check, value, sent]
                    #crate_name::__private::try_later(#sent, async move {
                        #check
                        ::std::result::Result::Ok::<_, #crate_name::Error>(#value)
                    })
                }
            }
            None if is_guarded => quote!(#crate_name::__private::now(#value)),
            None => {
                let part = quote!(#crate_name::__private::Output::view(#value));
                return self.parts.push(part);
            }
        };
        self.flattened.push(Flattened {
            cfg: Vec::new(),
            body,
            skips_object: guards.skip_object_guard,
        });
    }

    /// Adds a resolver that returns such an object.
    pub fn flatten(&mut self, method: Method<'_>, guards: FieldGuard<'_>) {
        let ident = method.ident;
        let call = quote_spanned!(method.span()=> self.#ident(__ctx));
        let body = method.guarded_call(&self.crate_name, call, guards.guard);
        self.flattened.push(Flattened {
            cfg: method.cfg,
            body,
            skips_object: guards.skip_object_guard,
        });
    }

    /// The code that asks a guard, which reads the arguments it uses.
    fn guard(&self, guard: Option<&Expr>, args: &[Arg<'_>]) -> Option<TokenStream> {
        let expr = guard?;
        let crate_name = &self.crate_name;
        let tokens = expr.to_token_stream();
        let args: Vec<_> = args
            .iter()
            .filter(|arg| mentions(tokens.clone(), &arg.ident.ident))
            .cloned()
            .collect();
        if args.is_empty() {
            return Some(ask(crate_name, expr));
        }
        let guard = in_block(crate_name, expr);
        let read = read_args(crate_name, &Ident::new("Call", Span::call_site()), &args);
        Some(code!([read, crate_name, guard] {
            #read
            #crate_name::__private::Call::check(async move {
                #crate_name::Guard::check(&#guard, __ctx).await
            })
        }))
    }

    fn slots(&self) -> impl Iterator<Item = &Slot> {
        self.held.iter().chain(&self.calls).chain(&self.batches)
    }

    /// The slots of the fields that the guard of the object is not for, and after these the
    /// same for `flattened`. Only of a `ComplexObject` impl it is not known here whether
    /// the object has one.
    fn skips(&self) -> Vec<Literal> {
        if self.object_guard.is_none() && !self.is_complex {
            return Vec::new();
        }
        let slots = self.slots().map(|slot| slot.skips_object);
        let flattened = self.flattened.iter().map(|it| it.skips_object);
        (0..)
            .zip(slots.chain(flattened))
            .filter(|(_, skips)| *skips)
            .map(|(number, _)| Literal::u16_unsuffixed(number))
            .collect()
    }

    /// The table. `complex` is that of a `ComplexObject`.
    pub fn table(
        &self,
        name: Option<TokenStream>,
        serial: bool,
        complex: Option<TokenStream>,
    ) -> TokenStream {
        let crate_name = &self.crate_name;
        let mut sets = Vec::new();
        if let Some(name) = name {
            sets.push(quote!(name: #crate_name::__private::ObjectName::#name));
        }
        if serial {
            sets.push(quote!(serial: true));
        }
        if !self.held.is_empty() {
            let entries = held_entries(crate_name, &quote!(Self));
            sets.push(quote!(fields: #entries));
        }
        for (key, slots) in [
            (quote!(calls), &self.calls),
            (quote!(batches), &self.batches),
        ] {
            if !slots.is_empty() {
                let names = slots.iter().map(|slot| name_of(&slot.name, &slot.cfg));
                sets.push(quote!(#key: &[ #(#names),* ]));
            }
        }
        let guards: Vec<_> = (0..)
            .zip(self.slots())
            .filter(|(_, slot)| slot.guard.is_some())
            .map(|(number, _)| Literal::u16_unsuffixed(number))
            .collect();
        if !guards.is_empty() {
            sets.push(quote!(guards: &[ #(#guards),* ]));
        }
        if let Some(ObjectGuard { each, .. }) = &self.object_guard {
            let asked = match each {
                true => quote!(Each),
                false => quote!(Once),
            };
            sets.push(quote!(object_guard: #crate_name::__private::Asked::#asked));
        }
        let skips = self.skips();
        if !skips.is_empty() {
            sets.push(quote!(skips: &[ #(#skips),* ]));
        }
        if !self.guarded_once.is_empty() {
            let from = self.held.len() + self.calls.len();
            let slots = self.guarded_once.iter();
            let slots = slots.map(|slot| Literal::usize_unsuffixed(from + slot));
            sets.push(quote!(guards_once: &[ #(#slots),* ]));
        }
        for (key, count) in [
            (quote!(now), self.now),
            (quote!(parts), self.parts.len()),
            (quote!(flattened), self.flattened.len()),
        ] {
            if count > 0 {
                let count = Literal::usize_unsuffixed(count);
                sets.push(quote!(#key: #count));
            }
        }
        if let Some(complex) = complex {
            sets.push(code!([complex] complex: ::std::option::Option::Some(#complex)));
        }
        code! {[crate_name; sets]
            &#crate_name::__private::ObjectTable {
                #(#sets,)*
                ..#crate_name::__private::ObjectTable::EMPTY
            }
        }
    }

    /// The methods of `ContainerType` that are behind the slots, or of
    /// `ComplexObject`, whose methods of the same names go on with the slots
    /// after these if there is one.
    pub fn methods(&self, complex: bool) -> TokenStream {
        let crate_name = &self.crate_name;
        let context = quote!(__ctx: &'__gql #crate_name::Context<'__gql>);
        let call = quote!(#crate_name::__private::Call<'__gql>);
        let next = |method: TokenStream, from: usize, args: TokenStream| {
            let slot = if from == 0 {
                quote!(slot)
            } else {
                let from = Literal::usize_unsuffixed(from);
                quote!(slot.wrapping_sub(#from))
            };
            code!([crate_name, method, slot, args] <Self as #crate_name::__private::ComplexObject>::#method(self, #slot, #args))
        };
        let len = self.slots().count();
        let mut methods = Vec::new();

        if !self.held.is_empty() {
            methods.push(code! {[crate_name]
                fn held(&self, slot: ::std::primitive::u16) -> #crate_name::__private::View<'_> {
                    #crate_name::__private::held(self, slot)
                }
            });
        }

        let other = if complex {
            next(quote!(call), len, quote!(__ctx))
        } else {
            quote!(#crate_name::__private::Call::none())
        };
        let sent = self.sent.prove(crate_name);
        methods.extend(
            choose(arms(self.held.len(), &self.calls), other, complex).map(|body| {
                code! {[context, call, sent, body]
                    fn call<'__gql>(&'__gql self, slot: ::std::primitive::u16, #context) -> #call {
                        #sent
                        #body
                    }
                }
            }),
        );

        let other = if complex {
            next(quote!(guard), len, quote!(__ctx))
        } else {
            quote!(#crate_name::__private::Call::refuse(__ctx))
        };
        methods.extend(choose(self.guard_arms(), other, complex).map(|body| {
            code! {[context, call, body]
                fn guard<'__gql>(&'__gql self, slot: ::std::primitive::u16, #context) -> #call {
                    #body
                }
            }
        }));

        let other = if complex {
            next(quote!(batch), len, quote!(__objects, __ctx))
        } else {
            quote!(#crate_name::__private::Call::none())
        };
        let from = self.held.len() + self.calls.len();
        methods.extend(
            choose(arms(from, &self.batches), other, complex).map(|body| {
                code! {[crate_name, context, call, body]
                    fn batch<'__gql>(
                        &'__gql self,
                        slot: ::std::primitive::u16,
                        __objects: &'__gql [#crate_name::__private::ObjectRef<'__gql>],
                        #context,
                    ) -> #call {
                        #body
                    }
                }
            }),
        );

        if !self.parts.is_empty() {
            let arms = self
                .parts
                .iter()
                .enumerate()
                .map(|(number, part)| {
                    let number = Literal::usize_unsuffixed(number);
                    quote!(#number => #part,)
                })
                .collect::<Vec<_>>();
            methods.push(code! {[crate_name; arms]
                fn part(&self, slot: ::std::primitive::u16) -> #crate_name::__private::View<'_> {
                    match slot {
                        #(#arms)*
                        _ => #crate_name::__private::View::null(),
                    }
                }
            });
        }

        let arms = self
            .flattened
            .iter()
            .enumerate()
            .map(|(number, Flattened { cfg, body, .. })| {
                let number = Literal::usize_unsuffixed(number);
                quote!(#(#cfg)* #number => #body,)
            })
            .collect();
        let other = if complex {
            next(quote!(flattened), self.flattened.len(), quote!(__ctx))
        } else {
            quote!(#crate_name::__private::Call::none())
        };
        methods.extend(choose(arms, other, complex).map(|body| {
            code! {[context, call, body]
                fn flattened<'__gql>(&'__gql self, slot: ::std::primitive::u16, #context) -> #call {
                    #body
                }
            }
        }));
        quote!(#(#methods)*)
    }

    /// The guards by slot. Fields that share one share its code.
    fn guard_arms(&self) -> Vec<TokenStream> {
        let mut arms: Vec<(String, Vec<Literal>, &[Attribute], &TokenStream)> = Vec::new();
        for (number, slot) in (0..).zip(self.slots()) {
            let Some(guard) = &slot.guard else {
                continue;
            };
            let number = Literal::u16_unsuffixed(number);
            let text = guard.to_string();
            let shared = arms
                .iter_mut()
                .find(|(it, _, cfg, _)| *it == text && cfg.is_empty() && slot.cfg.is_empty());
            match shared {
                Some((_, numbers, ..)) => numbers.push(number),
                None => arms.push((text, vec![number], &slot.cfg, guard)),
            }
        }
        if let Some(ObjectGuard { ask, .. }) = &self.object_guard {
            // No field has this slot. That of an impl goes on after those of the object,
            // which has a guard at the last one itself.
            let number = match self.is_complex {
                true => Literal::usize_unsuffixed(self.slots().count()),
                false => Literal::u16_unsuffixed(u16::MAX),
            };
            arms.push((String::new(), vec![number], &[], ask));
        }
        arms.into_iter()
            .map(|(_, numbers, cfg, guard)| code!([guard; cfg, numbers] #(#cfg)* #(#numbers)|* => #guard,))
            .collect()
    }

    /// Keeps the method the user wrote, whose code is in another one now.
    pub fn keep(&mut self, mut method: ImplItemFn) {
        // Nothing may call it.
        quiet_method(&mut method);
        self.outer.push(method);
    }

    /// The methods the slots call, in an `impl` with this header.
    pub fn shims(&self, header: TokenStream, where_clause: TokenStream) -> TokenStream {
        if self.mode == Mode::SchemaOnly {
            return TokenStream::new();
        }
        let (shims, outer) = (&self.shims, &self.outer);
        let shims = (!shims.is_empty()).then(|| {
            code! {[header, where_clause; shims]
                #[doc(hidden)]
                #header #where_clause {
                    #(#shims)*
                }
            }
        });
        let outer = (!outer.is_empty()).then(|| {
            code! {[header, where_clause; outer]
                #header #where_clause {
                    #(#outer)*
                }
            }
        });
        quote!(#shims #outer)
    }
}

/// A `match` on the slot. Nothing if the default of the trait does the same.
fn choose(arms: Vec<TokenStream>, other: TokenStream, complex: bool) -> Option<TokenStream> {
    if arms.is_empty() {
        return complex.then_some(other);
    }
    Some(code! {[other; arms]
        match slot {
            #(#arms)*
            _ => #other,
        }
    })
}

fn arms(from: usize, slots: &[Slot]) -> Vec<TokenStream> {
    (from..)
        .zip(slots)
        .map(|(number, Slot { cfg, body, .. })| {
            let number = Literal::usize_unsuffixed(number);
            quote!(#(#cfg)* #number => #body,)
        })
        .collect()
}

/// Another crate is not asked about the `unsafe` in a macro of the library.
pub fn allow_unsafe(internal: bool) -> Option<TokenStream> {
    internal.then(|| quote!(#[allow(unsafe_code)]))
}

/// How many fields the largest of the `Places` in the library is for.
const MOST_PLACES: usize = 16;
/// The same for fields that are not in the schema.
const MOST_MADE: usize = 4;

/// What the macros of the library take for the places of these fields, each with where its
/// type is: the name of what puts groups of them together if there are more, and then the
/// name for a group of this size with each such group. A name is there once, for the macros
/// import it.
pub fn places<'a>(fields: impl Iterator<Item = (&'a Ident, Span)>) -> TokenStream {
    let fields: Vec<_> = fields.collect();
    // An error about a field is in the calls of these, and the compiler shows it at the
    // field only if the names of the calls come from this macro as well.
    let named = |count: usize| Ident::new(&format!("__Places{count}"), Span::call_site());
    let group = |some: &[(&Ident, Span)]| {
        let mut group = TokenStream::new();
        for (field, at) in some {
            let mut field = (*field).clone();
            field.set_span(quiet(&field));
            let mut and = Punct::new('&', Spacing::Alone);
            and.set_span(Span::call_site().located_at(*at));
            group.append(field);
            group.append(and);
        }
        Group::new(Delimiter::Bracket, group)
    };
    if fields.len() <= MOST_PLACES {
        let (places, fields) = (named(fields.len()), group(&fields));
        return quote!([] [{ #places #fields }]);
    }
    let all = fields.chunks_exact(MOST_PLACES);
    let last = match all.remainder() {
        [] => None,
        rest => {
            let (places, fields) = (named(rest.len()), group(rest));
            Some(quote!({ #places #fields }))
        }
    };
    let (places, all) = (named(MOST_PLACES), all.map(group));
    quote!([__PlacesThen] [{ #places #(#all)* } #last])
}

/// The same for fields that are not in the schema.
pub fn made_places(fields: &[&Ident]) -> TokenStream {
    if fields.is_empty() {
        return quote!([__Places0]);
    }
    let groups = fields.chunks(MOST_MADE).map(|fields| {
        let places = Ident::new(&format!("__Places{}", fields.len()), Span::call_site());
        quote!(#places #(#fields)*)
    });
    quote!([#(#groups);*])
}

/// Where the field with this index is in these, of so many. An error about it is at `at`.
pub fn slot(index: usize, count: usize, at: Span) -> TokenStream {
    let (group, last) = (index / MOST_PLACES, (count - 1) / MOST_PLACES);
    let mut way = vec![1; group];
    if group < last {
        way.push(0);
    }
    way.push(index % MOST_PLACES);
    let way = way.into_iter().map(|index| {
        let mut index = Literal::usize_unsuffixed(index);
        index.set_span(at);
        index
    });
    quote_spanned!(at=> #(#way).*)
}

/// An impl of a trait of the library that has the table of a struct's fields.
pub fn fields_impl(
    crate_name: &syn::Path,
    internal: bool,
    [generics, ty, where_clause]: [TokenStream; 3],
    name: &TokenStream,
    entries: &TokenStream,
    table: TokenStream,
) -> TokenStream {
    let allow = allow_unsafe(internal);
    code! {[allow, generics, crate_name, name, ty, where_clause, entries, table]
        #allow
        impl #generics #crate_name::__private::#name for #ty #where_clause {
            const FIELDS: #crate_name::__private::Fields<Self, #crate_name::__private::#entries> = #table;
        }
    }
}

/// The where clause with a bound on `Self` more, for the types that have the trait
/// only for some parameters.
pub fn where_self(clause: Option<&syn::WhereClause>, bound: Option<TokenStream>) -> TokenStream {
    let Some(bound) = bound else {
        return quote!(#clause);
    };
    let predicates = clause.map(|clause| clause.predicates.iter());
    let predicates = predicates.into_iter().flatten();
    quote!(where #(#predicates,)* Self: #bound)
}

/// The entries of the table of an object's fields.
pub fn held_entries(crate_name: &syn::Path, ty: &TokenStream) -> TokenStream {
    code!([ty, crate_name] <#ty as #crate_name::__private::HeldFields>::FIELDS.entries())
}

/// The name of a field. It is empty when the field is not compiled in, so that
/// the slots of the others stay the same.
pub fn name_of(name: &str, cfg: &[Attribute]) -> TokenStream {
    if cfg.is_empty() {
        return quote!(#name);
    }
    let conditions = cfg.iter().filter_map(|attr| match &attr.meta {
        Meta::List(list) => Some(&list.tokens),
        _ => None,
    });
    quote! {
        #(#cfg)* #name,
        #[cfg(not(all(#(#conditions),*)))] ""
    }
}

/// The call of the function of the library that reads these arguments, all of them plain ones:
/// `args` for all that a field has, or `some_args`.
fn args_at_once(crate_name: &syn::Path, function: &str, args: &[Arg<'_>]) -> TokenStream {
    let types = args.iter().map(|arg| arg.ty).collect::<Vec<_>>();
    let names = args.iter().map(|arg| &arg.name).collect::<Vec<_>>();
    let function = Ident::new(function, Span::call_site());
    code!([crate_name, function; types, names] #crate_name::__private::#function::<(#(#types,)*)>(__ctx, &[#(#names),*]))
}

/// Reads arguments into variables of their names, or returns an `outcome` from the
/// function around it: a `Call`, or a `Subscribed`.
pub fn read_args(crate_name: &syn::Path, outcome: &Ident, args: &[Arg<'_>]) -> TokenStream {
    let mut read = TokenStream::new();
    let mut rest = args;
    while let Some(first) = rest.first() {
        // Those that can be read at once, up to one that has code of the user, which
        // comes before the next argument is looked at.
        let plain = rest
            .iter()
            .take(MOST_ARGS)
            .take_while(|arg| arg.is_plain())
            .count();
        let count = rest
            .iter()
            .take(plain)
            .position(Arg::has_code)
            .map_or(plain, |last| last + 1);
        if count < 2 {
            read.extend(first.read(crate_name, outcome, false));
            rest = rest.get(1..).unwrap_or_default();
            continue;
        }
        let (now, later) = rest.split_at(count);
        let values = args_at_once(crate_name, "some_args", now);
        let names = now.iter().map(Arg::variable).collect::<Vec<_>>();
        let odd = names.iter().find_map(|name| odd_name(name));
        read.extend(code! {[odd, values, crate_name, outcome; names]
            #odd
            let (#(#names,)*) = match #values {
                ::std::result::Result::Ok(values) => values,
                ::std::result::Result::Err(err) => return #crate_name::__private::#outcome::stop(err),
            };
        });
        for arg in now {
            read.extend(arg.read(crate_name, outcome, true));
        }
        rest = later;
    }
    read
}

/// The `ObjectName` of a type.
pub fn object_name(crate_name: &syn::Path, name_type: bool, name: &str) -> TokenStream {
    if name_type {
        quote!(Code(<Self as #crate_name::TypeName>::type_name))
    } else {
        quote!(Static(#name))
    }
}

/// A guard, where its methods to combine it with others are known. It is where the user
/// wrote it, so that an error that it is none is too.
fn in_block(crate_name: &syn::Path, guard: &Expr) -> Group {
    let at = guard.span();
    let block = quote! {
        use #crate_name::GuardExt as _;
        #guard
    };
    let mut block = Group::new(Delimiter::Brace, block);
    block.set_span(Span::call_site().located_at(at));
    block
}

/// A `Call` that asks a guard which uses no arguments.
pub fn ask(crate_name: &syn::Path, guard: &Expr) -> TokenStream {
    let guard = in_block(crate_name, guard);
    code!([crate_name, guard] #crate_name::__private::Call::guard(#guard, __ctx))
}

/// Asks a guard, in a future that returns a `Result`.
pub fn check(crate_name: &syn::Path, guard: &Expr) -> TokenStream {
    let guard = in_block(crate_name, guard);
    code!([crate_name, guard] #crate_name::Guard::check(&#guard, __ctx).await?;)
}

/// An object type to implement the traits for.
pub struct ObjectImpl<'a> {
    pub crate_name: &'a syn::Path,
    /// The generics of the `impl`, the type and its `where` clause.
    pub generics: TokenStream,
    pub ty: TokenStream,
    pub where_clause: TokenStream,
    /// An `ObjectName`.
    pub name: TokenStream,
    pub serial: bool,
    /// Whether the type has a `ComplexObject` impl.
    pub complex: bool,
    /// Whether the type is a trait object.
    pub is_dyn: bool,
    /// Whether the type has a table in its `TYPE_REF`.
    pub tabled: bool,
    /// More methods of `ContainerType`.
    pub methods: TokenStream,
}

impl ObjectImpl<'_> {
    /// The impls that do not depend on what kind of object it is.
    pub fn generate(&self, table: &Table) -> TokenStream {
        let Self {
            crate_name,
            generics,
            ty,
            where_clause,
            name,
            serial,
            complex,
            is_dyn,
            tabled,
            methods,
        } = self;
        if table.mode == Mode::SchemaOnly {
            return code! {[generics, crate_name, ty, where_clause]
                impl #generics #crate_name::__private::Output for #ty #where_clause {}

                impl #generics #crate_name::ObjectType for #ty #where_clause {}
            };
        }
        // Most objects only hold their fields, and the library knows all of that.
        let plain = !(*serial || *complex || *is_dyn || !methods.is_empty()) && table.is_plain();
        if plain {
            let view = if *tabled {
                code!([crate_name] #crate_name::__private::View::plain(#crate_name::__private::plain(self)))
            } else {
                code!([crate_name] #crate_name::__private::View::plain(#crate_name::__private::plain_coded(self)))
            };
            let lazily = static_desc::lazily();
            return code! {[generics, crate_name, ty, where_clause, lazily, view]
                impl #generics #crate_name::__private::Output for #ty #where_clause {
                    #lazily
                    fn view(&self) -> #crate_name::__private::View<'_> {
                        #view
                    }
                }

                impl #generics #crate_name::ObjectType for #ty #where_clause {}
            };
        }
        let more = complex.then(|| quote!(<Self as #crate_name::__private::ComplexObject>::TABLE));
        let entries = table.table(Some(name.clone()), *serial, more);
        let slots = table.methods(*complex);
        let view = if *is_dyn {
            quote!(#crate_name::__private::View::object_ref)
        } else {
            quote!(#crate_name::__private::object)
        };
        code! {[generics, crate_name, ty, where_clause, entries, slots, methods, view]
            impl #generics #crate_name::__private::ContainerType for #ty #where_clause {
                fn table(&self) -> &'static #crate_name::__private::ObjectTable {
                    const { #entries }
                }

                #slots
                #methods
            }

            impl #generics #crate_name::__private::Output for #ty #where_clause {
                fn view(&self) -> #crate_name::__private::View<'_> {
                    #view(self)
                }
            }

            impl #generics #crate_name::ObjectType for #ty #where_clause {}
        }
    }
}
