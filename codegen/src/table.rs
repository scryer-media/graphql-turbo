//! The table of an object's fields, and the code behind its slots.
//!
//! An object says which fields it has in a table, where each field has a
//! number. What is generated beyond it is one short piece for each field, which
//! hands out what the object holds or calls the resolver. All of the rest is in
//! the library, which reads the table.

use proc_macro2::{Literal, Span, TokenStream};
use quote::{ToTokens, format_ident, quote, quote_spanned};
use syn::{Attribute, Expr, Ident, ImplItemFn, Meta, PatIdent, Type, ext::IdentExt};

use crate::{
    Mode,
    code::code,
    static_desc,
    utils::{Text, mentions, while_checked},
    validators::{Check, Validators},
};

/// An argument of a resolver.
#[derive(Clone)]
pub struct Arg<'a> {
    pub ident: &'a PatIdent,
    pub ty: &'a Type,
    pub name: String,
    pub default: Option<TokenStream>,
    pub process_with: &'a Option<Expr>,
    pub validator: &'a Option<Validators>,
    pub secret: bool,
}

/// How many arguments the functions of the library take that call a method.
const MOST_BY_NAME: usize = 8;

/// How many arguments the library reads at once.
const MOST_ARGS: usize = 12;

impl Arg<'_> {
    /// Whether the library can read it together with others.
    fn is_plain(&self) -> bool {
        self.default.is_none() && !self.secret && Text::of(self.ty).is_none()
    }

    fn has_code(&self) -> bool {
        self.process_with.is_some() || self.validator.is_some()
    }

    /// The value of an argument, or a return from the function around it.
    fn value(&self, crate_name: &syn::Path, outcome: &Ident) -> TokenStream {
        let Self {
            name,
            default,
            secret,
            ..
        } = self;
        let stop = quote!(return #crate_name::resolver_utils::#outcome::stop(err));
        let fail = if *secret {
            code! {[stop]
                ::std::result::Result::Err(mut err) => {
                    err.hide_value();
                    #stop
                }
            }
        } else {
            code!([stop] ::std::result::Result::Err(err) => #stop,)
        };
        let borrowed = |text: Text| {
            let name = match (text.is_optional, default.is_some()) {
                (false, false) => "text",
                (false, true) => "text_or",
                (true, false) => "text_opt",
                (true, true) => "text_opt_or",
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
                    match #crate_name::resolver_utils::args::<(#ty,)>(ctx, &[#name]) {
                        ::std::result::Result::Ok((value,)) => value,
                        #fail
                    }
                };
            }
        };
        match default {
            Some(default) => code! {[crate_name, function, name, value, default, fail]
                match #crate_name::resolver_utils::#function (ctx, #name) {
                    ::std::result::Result::Ok(::std::option::Option::Some(value)) => #value,
                    ::std::result::Result::Ok(::std::option::Option::None) => #default,
                    #fail
                }
            },
            None => code! {[crate_name, function, name, value, fail]
                match #crate_name::resolver_utils::#function (ctx, #name) {
                    ::std::result::Result::Ok(value) => #value,
                    #fail
                }
            },
        }
    }

    /// The variable that it is read into.
    fn variable(&self) -> std::borrow::Cow<'_, Ident> {
        while_checked(&self.ident.ident, self.ty, self.has_code()).0
    }

    /// Reads the argument into a variable of its name, or returns from a
    /// function that gives an `outcome`: a `Call`, or a `Subscribed`. If `is_read`
    /// it is in its variable already.
    fn read(&self, crate_name: &syn::Path, outcome: &Ident, is_read: bool) -> TokenStream {
        let Self {
            ident,
            ty,
            name,
            process_with,
            validator,
            secret,
            ..
        } = self;
        let (ident, named) = while_checked(&ident.ident, ty, self.has_code());
        let mutable = process_with.is_some().then(|| quote!(mut));
        let read = if is_read {
            mutable.map(|mutable| quote!(let #mutable #ident = #ident;))
        } else {
            let value = self.value(crate_name, outcome);
            Some(quote!(let #mutable #ident: #ty = #value;))
        };
        let process = process_with
            .as_ref()
            .map(|process| quote!(#process(&mut #ident);));
        let validators = match validator {
            Some(validators) => {
                let create = match Text::of(ty) {
                    Some(_) => Validators::create_text_validators,
                    None => Validators::create_validators,
                };
                create(validators, crate_name, quote!(&#ident), *secret, &|check| {
                    let Check { result, complete } = check;
                    code! {[result, crate_name, outcome, name, complete]
                        if let ::std::result::Result::Err(err) = #result {
                            return #crate_name::resolver_utils::#outcome::fail(ctx.arg_error(#name, err #complete));
                        }
                    }
                })
            }
            None => TokenStream::new(),
        };
        code! {[read, process, validators, named]
            #read
            #process
            #validators
            #named
        }
    }
}

/// A method that resolves a field.
pub struct Method<'a> {
    pub ident: &'a Ident,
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
        Ident::new(name, Span::call_site().located_at(self.ident.span()))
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
            return code!([crate_name, constructor, sent, call] #crate_name::resolver_utils::#constructor(#sent #call));
        };
        let check = check(crate_name, guard);
        let wait = self.is_async.then(|| quote!(.await));
        let result = if self.fallible {
            code!([call, wait] #call #wait.map_err(::std::convert::Into::into))
        } else {
            quote!(#crate_name::Result::Ok(#call #wait))
        };
        let sent = sent_alone(crate_name);
        code! {[crate_name, check, result, sent]
            #crate_name::resolver_utils::try_later(#sent, async move {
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
        Some(code!([crate_name, function, sent, ident; names]
            #crate_name::resolver_utils::#function(#sent Self::#ident, self, ctx, &[#(#names),*])))
    }

    /// What reads the arguments and makes a `Call` of the call of the method with them.
    fn call(&self, crate_name: &syn::Path, sent: Option<TokenStream>) -> TokenStream {
        let (ident, constructor) = (self.ident, self.constructor());
        let outcome = Ident::new("Call", Span::call_site());
        if let [arg] = self.args.as_slice()
            && !arg.has_code()
        {
            // A variable for it would be code to drop it, for a call that it is moved
            // into at once.
            let value = arg.value(crate_name, &outcome);
            return code!([crate_name, constructor, sent, ident, value]
                #crate_name::resolver_utils::#constructor(#sent self.#ident(ctx, #value)));
        }
        let args = self.idents();
        let call = code!([crate_name, constructor, sent, ident; args]
            #crate_name::resolver_utils::#constructor(#sent self.#ident(ctx, #(#args),*)));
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
            let read = args_at_once(crate_name, &self.args);
            let args = self.idents();
            return code! {[read, call, crate_name; args]
                match #read {
                    ::std::result::Result::Ok((#(#args,)*)) => #call,
                    ::std::result::Result::Err(err) => #crate_name::resolver_utils::Call::stop(err),
                }
            };
        }
        let read = read_args(crate_name, &outcome, &self.args);
        code!([read, call] { #read #call })
    }

    /// The proof that its future is `Send`, for one that is not proven with others.
    fn sent(&self, crate_name: &syn::Path) -> Option<TokenStream> {
        self.is_async.then(|| {
            let sent = sent_alone(crate_name);
            quote!(#sent,)
        })
    }

    fn shim(&self) -> Ident {
        format_ident!("__gql_{}", self.ident.unraw())
    }
}

/// The proof for one future. Its type is that of what is next to it.
fn sent_alone(crate_name: &syn::Path) -> TokenStream {
    quote!(#crate_name::resolver_utils::sent(::std::marker::PhantomData))
}

/// The same for a future and the stream that it gives.
pub fn sent_pair_alone(crate_name: &syn::Path) -> TokenStream {
    quote!(#crate_name::resolver_utils::sent((::std::marker::PhantomData, ::std::marker::PhantomData)))
}

/// One proof that all futures of an `impl` are `Send`.
#[derive(Default)]
pub struct Sent {
    /// The variables of what has to be `Send`.
    types: Vec<Ident>,
    /// For each use, the variables of its `Sent`s, and of their types.
    uses: Vec<[TokenStream; 2]>,
}

impl Sent {
    /// How many the largest tuple is for that a proof takes.
    const MOST: usize = 16;

    /// The `Sent` of the future of a method, which is for one use of it in the same
    /// function. Errors about it are where the method is.
    fn future(&mut self, method: &Ident) -> Ident {
        let future = self.of(method);
        self.add(future.into_token_stream())
    }

    /// The same for a method whose future gives a stream: one for each of the two.
    pub fn stream(&mut self, method: &Ident) -> Ident {
        let (future, stream) = (self.of(method), self.of(method));
        self.add(quote!((#future, #stream)))
    }

    fn of(&mut self, method: &Ident) -> Ident {
        let at = Span::call_site().located_at(method.span());
        let name = format_ident!("__gql_t{}", self.types.len(), span = at);
        self.types.push(name.clone());
        name
    }

    fn add(&mut self, types: TokenStream) -> Ident {
        let name = format_ident!("__gql_sent{}", self.uses.len());
        self.uses.push([name.to_token_stream(), types]);
        name
    }

    /// The proof. Its variables are what the calls take, and that is what says which
    /// types these are.
    ///
    /// It is one for a tuple of all types. An error about that would not say which
    /// of the methods it is, so each is asked for before that where its method is.
    /// That code is never reached. So it only takes part in finding the types, where
    /// what is known already costs nothing, and not in the checks after that.
    pub fn prove(&self, crate_name: &syn::Path) -> Option<TokenStream> {
        // Tuples of tuples, if there are many.
        let mut level = self.uses.clone();
        while level.len() > 1 {
            level = level
                .chunks(Self::MOST)
                .map(|chunk| {
                    let names = chunk.iter().map(|it| &it[0]);
                    let types = chunk.iter().map(|it| &it[1]);
                    [quote!((#(#names,)*)), quote!((#(#types,)*))]
                })
                .collect();
        }
        let [names, of] = level.pop()?;
        let types = &self.types;
        // An error about the only method there is comes from the proof itself.
        let (at, is_one) = match self.uses.as_slice() {
            [_] => (types.first()?.span(), true),
            _ => (Span::call_site(), false),
        };
        let of = quote_spanned!(at=> #of);
        let ask = Ident::new("__gql_send", Span::call_site());
        let asks = types
            .iter()
            .map(|it| (!is_one).then(|| quote_spanned!(it.span()=> __gql_send(#it))))
            .collect::<Vec<_>>();
        Some(code!([crate_name, ask, names, of; types, asks]
            #crate_name::__prove_send! { #ask #(#types #asks,)*; #names = #of }))
    }
}

struct Slot {
    cfg: Vec<Attribute>,
    name: String,
    body: TokenStream,
    guard: Option<TokenStream>,
}

/// A field that the struct of an object has.
pub struct Held {
    pub field: Ident,
    pub name: String,
    pub description: String,
    /// A `FieldExtra`, if it is not at its default.
    pub extra: Option<TokenStream>,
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
    parts: Vec<TokenStream>,
    flattened: Vec<(Vec<Attribute>, TokenStream)>,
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
            parts: Vec::new(),
            flattened: Vec::new(),
            shims: Vec::new(),
            outer: Vec::new(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.held.is_empty()
            && self.calls.is_empty()
            && self.batches.is_empty()
            && self.parts.is_empty()
            && self.flattened.is_empty()
    }

    /// Adds a field that the struct has.
    pub fn hold(&mut self, entry: Held, guard: Option<&Expr>) {
        let guard = self.guard(guard, &[]);
        self.held.push(Slot {
            cfg: Vec::new(),
            name: String::new(),
            body: TokenStream::new(),
            guard,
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
            && self.held.iter().all(|slot| slot.guard.is_none())
    }

    /// The names and the descriptions of the fields that it holds, and an entry for each
    /// that has something else.
    fn held_texts(&self) -> (String, Vec<TokenStream>) {
        let texts: Vec<_> = self
            .entries
            .iter()
            .map(|it| format!("{}\0{}", it.name, it.description))
            .collect();
        let more = self.entries.iter().enumerate().filter_map(|(index, it)| {
            let (index, extra) = (Literal::usize_unsuffixed(index), it.extra.as_ref()?);
            Some(quote!((#index, #extra)))
        });
        (texts.join("\0"), more.collect())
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
            .map(|desc| code!([crate_name, desc; more] #crate_name::resolver_utils::HeldMore(&[ #(#more),* ], #desc)));
        if more.as_ref().is_some_and(static_desc::mentions_self) {
            return None;
        }
        let (name, description) = (&desc.qualified, &desc.description);
        let count = Literal::usize_unsuffixed(self.entries.len());
        let places = places(self.entries.iter().map(|it| &it.field));
        let allow = allow_unsafe(internal);
        Some(
            code! {[crate_name, allow, ident, count, name, description, texts, places, more]
                #crate_name::__held_object! {
                    #allow #ident #count #name #description #texts [#places] #more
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
        let places = places(self.entries.iter().map(|it| &it.field));
        Some(fields_impl(
            crate_name,
            internal,
            header,
            &quote!(HeldFields),
            &quote!(HeldColumns),
            code!([crate_name, count, places, texts; more] #crate_name::__held_fields!(#count [#places] #texts [#(#more),*])),
        ))
    }

    /// Adds a field whose value is made each time it is asked for.
    pub fn make(&mut self, name: String, value: TokenStream, guard: Option<&Expr>) {
        let crate_name = &self.crate_name;
        let body = quote!(#crate_name::resolver_utils::now(#value));
        let guard = self.guard(guard, &[]);
        self.add_call(
            false,
            Slot {
                cfg: Vec::new(),
                name,
                body,
                guard,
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
    pub fn call(&mut self, name: String, method: Method<'_>, guard: Option<&Expr>) {
        let crate_name = &self.crate_name;
        let guard = self.guard(guard, &method.args);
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
                fn #shim<'__gql>(&'__gql self, ctx: &'__gql #crate_name::Context<'__gql>) -> #crate_name::resolver_utils::Call<'__gql> {
                    #call
                }
            });
            quote!(self.#shim(ctx))
        };
        let waits = method.is_async;
        self.add_call(
            waits,
            Slot {
                cfg: method.cfg,
                name,
                body,
                guard,
            },
        );
    }

    /// Adds a field with a resolver that takes many objects at once.
    pub fn batch(&mut self, name: String, method: Method<'_>, guard: Option<&Expr>) {
        let crate_name = &self.crate_name;
        let guard = self.guard(guard, &method.args);
        let (ident, constructor, shim) = (method.ident, method.constructor(), method.shim());
        let sent = method.sent(crate_name);
        let read = read_args(
            crate_name,
            &Ident::new("Call", Span::call_site()),
            &method.args,
        );
        let args = method.idents();
        self.shims.push(
            code! {[shim, crate_name, read, constructor, ident, sent; args]
                fn #shim<'__gql>(
                    &'__gql self,
                    objects: &'__gql [#crate_name::resolver_utils::ObjectRef<'__gql>],
                    ctx: &'__gql #crate_name::Context<'__gql>,
                ) -> #crate_name::resolver_utils::Call<'__gql> {
                    #read
                    let objects = #crate_name::resolver_utils::batch_objects(self, objects);
                    #crate_name::resolver_utils::#constructor(#sent async move {
                        Self::#ident(&objects, ctx, #(#args),*).await
                    })
                }
            },
        );
        self.batches.push(Slot {
            cfg: method.cfg,
            name,
            body: quote!(self.#shim(objects, ctx)),
            guard,
        });
    }

    /// Adds an object whose fields are this one's as well: `value` is a
    /// reference to it.
    pub fn part(&mut self, value: TokenStream) {
        let crate_name = &self.crate_name;
        self.parts
            .push(quote!(#crate_name::resolver_utils::Output::view(#value)));
    }

    /// Adds such an object that has a guard: `value` is a reference to it.
    pub fn guarded_part(&mut self, value: TokenStream, guard: &Expr) {
        let check = check(&self.crate_name, guard);
        let crate_name = &self.crate_name;
        let sent = sent_alone(crate_name);
        self.flattened.push((
            Vec::new(),
            code! {[crate_name, check, value, sent]
                #crate_name::resolver_utils::try_later(#sent, async move {
                    #check
                    ::std::result::Result::Ok::<_, #crate_name::Error>(#value)
                })
            },
        ));
    }

    /// Adds a resolver that returns such an object.
    pub fn flatten(&mut self, method: Method<'_>, guard: Option<&Expr>) {
        let ident = method.ident;
        let call = method.guarded_call(&self.crate_name, quote!(self.#ident(ctx)), guard);
        self.flattened.push((method.cfg, call));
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
        let guard = quote!({
            use #crate_name::GuardExt as _;
            #expr
        });
        if args.is_empty() {
            return Some(
                code!([crate_name, guard] #crate_name::resolver_utils::Call::guard(#guard, ctx)),
            );
        }
        let read = read_args(crate_name, &Ident::new("Call", Span::call_site()), &args);
        Some(code!([read, crate_name, guard] {
            #read
            #crate_name::resolver_utils::Call::check(async move {
                #crate_name::Guard::check(&#guard, ctx).await
            })
        }))
    }

    fn slots(&self) -> impl Iterator<Item = &Slot> {
        self.held.iter().chain(&self.calls).chain(&self.batches)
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
            sets.push(quote!(name: #crate_name::resolver_utils::ObjectName::#name));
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
            &#crate_name::resolver_utils::ObjectTable {
                #(#sets,)*
                ..#crate_name::resolver_utils::ObjectTable::EMPTY
            }
        }
    }

    /// The methods of `ContainerType` that are behind the slots, or of
    /// `ComplexObject`, whose methods of the same names go on with the slots
    /// after these if there is one.
    pub fn methods(&self, complex: bool) -> TokenStream {
        let crate_name = &self.crate_name;
        let context = quote!(ctx: &'__gql #crate_name::Context<'__gql>);
        let call = quote!(#crate_name::resolver_utils::Call<'__gql>);
        let next = |method: TokenStream, from: usize, args: TokenStream| {
            let slot = if from == 0 {
                quote!(slot)
            } else {
                let from = Literal::usize_unsuffixed(from);
                quote!(slot.wrapping_sub(#from))
            };
            code!([crate_name, method, slot, args] <Self as #crate_name::ComplexObject>::#method(self, #slot, #args))
        };
        let len = self.slots().count();
        let mut methods = Vec::new();

        if !self.held.is_empty() {
            methods.push(code! {[crate_name]
                fn held(&self, slot: ::std::primitive::u16) -> #crate_name::resolver_utils::View<'_> {
                    #crate_name::resolver_utils::held(self, slot)
                }
            });
        }

        let other = if complex {
            next(quote!(call), len, quote!(ctx))
        } else {
            quote!(#crate_name::resolver_utils::Call::none())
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
            next(quote!(guard), len, quote!(ctx))
        } else {
            quote!(#crate_name::resolver_utils::Call::refuse(ctx))
        };
        methods.extend(choose(self.guard_arms(), other, complex).map(|body| {
            code! {[context, call, body]
                fn guard<'__gql>(&'__gql self, slot: ::std::primitive::u16, #context) -> #call {
                    #body
                }
            }
        }));

        let other = if complex {
            next(quote!(batch), len, quote!(objects, ctx))
        } else {
            quote!(#crate_name::resolver_utils::Call::none())
        };
        let from = self.held.len() + self.calls.len();
        methods.extend(
            choose(arms(from, &self.batches), other, complex).map(|body| {
                code! {[crate_name, context, call, body]
                    fn batch<'__gql>(
                        &'__gql self,
                        slot: ::std::primitive::u16,
                        objects: &'__gql [#crate_name::resolver_utils::ObjectRef<'__gql>],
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
                fn part(&self, slot: ::std::primitive::u16) -> #crate_name::resolver_utils::View<'_> {
                    match slot {
                        #(#arms)*
                        _ => #crate_name::resolver_utils::View::null(),
                    }
                }
            });
        }

        let arms = self
            .flattened
            .iter()
            .enumerate()
            .map(|(number, (cfg, body))| {
                let number = Literal::usize_unsuffixed(number);
                quote!(#(#cfg)* #number => #body,)
            })
            .collect();
        let other = if complex {
            next(quote!(flattened), self.flattened.len(), quote!(ctx))
        } else {
            quote!(#crate_name::resolver_utils::Call::none())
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
        arms.into_iter()
            .map(|(_, numbers, cfg, guard)| code!([guard; cfg, numbers] #(#cfg)* #(#numbers)|* => #guard,))
            .collect()
    }

    /// Keeps the method the user wrote, whose code is in another one now.
    pub fn keep(&mut self, method: ImplItemFn) {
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
                #[allow(clippy::all, clippy::pedantic, non_snake_case, unused_mut)]
                #header #where_clause {
                    #(#shims)*
                }
            }
        });
        let outer = (!outer.is_empty()).then(|| {
            code! {[header, where_clause; outer]
                #[allow(dead_code, clippy::all, clippy::pedantic)]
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
const MOST_PLACES: usize = 32;

/// What the macros of the library take for the places of these fields.
pub fn places<'a>(fields: impl Iterator<Item = &'a Ident>) -> TokenStream {
    let fields: Vec<_> = fields.collect();
    if fields.is_empty() {
        return quote!(Places0);
    }
    let groups = fields.chunks(MOST_PLACES).map(|fields| {
        let places = Ident::new(&format!("Places{}", fields.len()), Span::call_site());
        quote!(#places #(#fields)*)
    });
    quote!(#(#groups);*)
}

/// Where the field with this index is in these, of so many.
pub fn slot(index: usize, count: usize) -> TokenStream {
    let (group, last) = (index / MOST_PLACES, (count - 1) / MOST_PLACES);
    let mut way = vec![1; group];
    if group < last {
        way.push(0);
    }
    way.push(index % MOST_PLACES);
    let way = way.into_iter().map(Literal::usize_unsuffixed);
    quote!(#(#way).*)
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
        impl #generics #crate_name::resolver_utils::#name for #ty #where_clause {
            const FIELDS: #crate_name::resolver_utils::Fields<Self, #crate_name::resolver_utils::#entries> = #table;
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
    code!([ty, crate_name] <#ty as #crate_name::resolver_utils::HeldFields>::FIELDS.entries())
}

/// The name of a field. It is empty when the field is not compiled in, so that
/// the slots of the others stay the same.
fn name_of(name: &str, cfg: &[Attribute]) -> TokenStream {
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

/// The call of the library that reads these arguments, all of them plain ones.
fn args_at_once(crate_name: &syn::Path, args: &[Arg<'_>]) -> TokenStream {
    let types = args.iter().map(|arg| arg.ty).collect::<Vec<_>>();
    let names = args.iter().map(|arg| &arg.name).collect::<Vec<_>>();
    code!([crate_name; types, names] #crate_name::resolver_utils::args::<(#(#types,)*)>(ctx, &[#(#names),*]))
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
        let values = args_at_once(crate_name, now);
        let names = now.iter().map(Arg::variable).collect::<Vec<_>>();
        read.extend(code! {[values, crate_name, outcome; names]
            let (#(#names,)*) = match #values {
                ::std::result::Result::Ok(values) => values,
                ::std::result::Result::Err(err) => return #crate_name::resolver_utils::#outcome::stop(err),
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

/// Asks a guard, in a future that returns a `Result`.
pub fn check(crate_name: &syn::Path, guard: &Expr) -> TokenStream {
    code! {[crate_name, guard]
        #crate_name::Guard::check(&{
            use #crate_name::GuardExt as _;
            #guard
        }, ctx).await?;
    }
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
                #[allow(clippy::all, clippy::pedantic)]
                impl #generics #crate_name::resolver_utils::Output for #ty #where_clause {}

                impl #generics #crate_name::ObjectType for #ty #where_clause {}
            };
        }
        // Most objects only hold their fields, and the library knows all of that.
        let plain = !(*serial || *complex || *is_dyn || !methods.is_empty()) && table.is_plain();
        if plain {
            let view = if *tabled {
                code!([crate_name] #crate_name::resolver_utils::View::plain(#crate_name::resolver_utils::plain(self)))
            } else {
                code!([crate_name] #crate_name::resolver_utils::View::plain(#crate_name::resolver_utils::plain_coded(self)))
            };
            let lazily = static_desc::lazily();
            return code! {[generics, crate_name, ty, where_clause, lazily, view]
                impl #generics #crate_name::resolver_utils::Output for #ty #where_clause {
                    #lazily
                    fn view(&self) -> #crate_name::resolver_utils::View<'_> {
                        #view
                    }
                }

                impl #generics #crate_name::ObjectType for #ty #where_clause {}
            };
        }
        let more = complex.then(|| quote!(<Self as #crate_name::ComplexObject>::TABLE));
        let entries = table.table(Some(name.clone()), *serial, more);
        let slots = table.methods(*complex);
        let view = if *is_dyn {
            quote!(#crate_name::resolver_utils::View::object_ref)
        } else {
            quote!(#crate_name::resolver_utils::object)
        };
        code! {[generics, crate_name, ty, where_clause, entries, slots, methods, view]
            #[allow(clippy::all, clippy::pedantic, unused_variables, unused_braces, unused_parens)]
            impl #generics #crate_name::resolver_utils::ContainerType for #ty #where_clause {
                fn table(&self) -> &'static #crate_name::resolver_utils::ObjectTable {
                    const { #entries }
                }

                #slots
                #methods
            }

            impl #generics #crate_name::resolver_utils::Output for #ty #where_clause {
                fn view(&self) -> #crate_name::resolver_utils::View<'_> {
                    #view(self)
                }
            }

            impl #generics #crate_name::ObjectType for #ty #where_clause {}
        }
    }
}
