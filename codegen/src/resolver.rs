// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The resolvers of an `impl` with `#[Object]` or `#[ComplexObject]`, which
//! are the same but for what the two macros put around them.

use std::str::FromStr;

use proc_macro2::{Ident, Span, TokenStream};
use quote::{ToTokens, quote};
use syn::{
    Attribute, Error, Expr, FnArg, GenericArgument, ImplItem, ImplItemFn, Pat, PatIdent,
    PathArguments, ReturnType, Signature, Type, ext::IdentExt, parse_quote, spanned::Spanned,
};

use crate::{
    Mode,
    args::{
        Argument, DerivedField, Mark, ObjectField, RenameRule, RenameRuleExt, RenameTarget,
        TypeDirectiveLocation, Unshared,
    },
    code::code,
    entry::{Field, FieldCode, InputMap, InputValue, register_flat_args},
    item::Docs,
    output_type::OutputType,
    static_desc::{self, Column},
    table::{Arg, FieldGuard, Method, Table},
    utils::{
        GeneratorResult, InputArg, Named, Names, Text, allow_async, converted_number, default_text,
        extract_input_args, gen_complexity, gen_directive_calls, generate_default, get_cfg_attrs,
        get_rustdoc, is_context, parse_graphql_attrs, quiet, refuse_arguments, schema_type,
        ungrouped,
    },
    wait,
};

/// The arguments of a field.
pub struct Arguments<'a> {
    /// Their table entries, or `None` when one cannot be static or none are
    /// needed.
    pub entries: Option<Vec<Column>>,
    pub params: Vec<Arg<'a>>,
}

impl<'a> Arguments<'a> {
    pub fn new(
        crate_name: &syn::Path,
        args: &'a [InputArg],
        rename_args: Option<RenameRule>,
        self_type: Option<&Type>,
        tabled: bool,
    ) -> GeneratorResult<Self> {
        let mut all = Self {
            entries: tabled.then(Vec::new),
            params: Vec::new(),
        };
        let mut names = Names::of(Named::Argument);
        for (ident, ty, arg) in args {
            if arg.key {
                let message = "Only an argument of an `entity` resolver can be a `key`.";
                return Err(Error::new_spanned(ident, message).into());
            }
            arg.check_flatten(&ident.ident, ty)?;
            // The library takes the fields of the type for an argument without a name.
            let name = match arg.flatten {
                true => String::new(),
                false => arg_name(ident, arg, rename_args),
            };
            if !arg.flatten {
                names.add(&name, ident)?;
            }
            let value = InputValue::argument(&name, ty, arg)?;
            if let Some(entries) = &mut all.entries {
                let entry = arg
                    .directives
                    .is_empty()
                    .then(|| {
                        let ty = static_desc::static_type(
                            &*schema_type(ty),
                            self_type.map(|ty| ty as _),
                        )?;
                        static_desc::input_value(crate_name, &value, &ty, arg.desc.as_deref())
                    })
                    .flatten();
                match entry {
                    Some(entry) => entries.push(entry),
                    None => all.entries = None,
                }
            }
            let default = match Text::of(ty) {
                Some(text) => text.default(arg)?,
                None => value.default,
            };
            all.params.push(Arg {
                ident,
                ty,
                name,
                default,
                marks: arg,
            });
        }
        Ok(all)
    }
}

/// The statements that put arguments in the registry.
pub fn register_args(
    crate_name: &syn::Path,
    args: &[InputArg],
    rename_args: Option<RenameRule>,
) -> GeneratorResult<Vec<TokenStream>> {
    let map = match args.iter().any(|(_, _, arg)| arg.flatten) {
        true => InputMap::FlatField,
        false => InputMap::Field,
    };
    let register = |(ident, ty, arg): &InputArg| {
        if arg.flatten {
            return Ok(register_flat_args(&schema_type(ty), arg.secret));
        }
        let name = arg_name(ident, arg, rename_args);
        Ok(InputValue::argument(&name, ty, arg)?.register(
            crate_name,
            map,
            &schema_type(ty),
            arg.desc.as_ref().map(|desc| desc as &dyn ToTokens),
            &gen_directive_calls(
                crate_name,
                &arg.directives,
                TypeDirectiveLocation::ArgumentDefinition,
            )?,
        ))
    };
    args.iter().map(register).collect()
}

/// The name of an argument in the schema.
pub fn arg_name(ident: &PatIdent, arg: &Argument, rename_args: Option<RenameRule>) -> String {
    arg.name.clone().unwrap_or_else(|| {
        rename_args.rename(ident.ident.unraw().to_string(), RenameTarget::Argument)
    })
}

impl<'a> InputValue<'a> {
    /// What an argument is marked with.
    pub fn argument(name: &'a str, ty: &Type, arg: &'a Argument) -> GeneratorResult<Self> {
        Ok(Self {
            name,
            default: generate_default(&arg.default, &arg.default_with, ty)?,
            default_text: default_text(&arg.default, ty),
            number: converted_number(&arg.default, ty),
            deprecation: &arg.deprecation,
            visible: &arg.visible,
            inaccessible: arg.inaccessible,
            tags: &arg.tags,
            secret: arg.secret,
            pattern: crate::validators::pattern(&arg.validator),
            guard: None,
            federation: arg.federation(),
        })
    }
}

/// The type a resolver returns.
pub fn output_type(signature: &Signature) -> GeneratorResult<OutputType<'_>> {
    match &signature.output {
        ReturnType::Type(_, ty) => Ok(OutputType::parse(ty)?),
        ReturnType::Default => Err(Error::new_spanned(
            &signature.ident,
            "Resolver must have a return type: every field has a value. A mutation without a \
             result can return `bool`",
        )
        .into()),
    }
}

/// The fields of an object, from the resolvers that were read so far.
pub struct Resolvers<'a> {
    pub crate_name: &'a syn::Path,
    pub mode: Mode,
    /// The type itself, for a table that has to name it.
    pub self_type: Option<&'a Type>,
    pub rename_fields: Option<RenameRule>,
    pub rename_args: Option<RenameRule>,
    /// Whether it is a `ComplexObject`, whose fields go to a list.
    pub complex: bool,
    /// The guard that is for all fields.
    pub guard: Option<&'a Expr>,
    /// What the type says of all fields.
    pub unshared: Unshared,
    pub names: Names,
    pub table: Table,
    /// What was read, for an object that needs code to register itself.
    pub fields: Vec<Read>,
    /// The table entries of the fields, `None` once one cannot be static.
    pub entries: Option<Vec<Column>>,
}

/// What a method adds to the fields.
pub enum Read {
    /// The fields of this type, and whether they are marked, see [`Unshared::marks`].
    Flattened(Box<Type>, Option<Mark>),
    Field(Box<ReadField>),
}

/// A field as it was read.
pub struct ReadField {
    name: String,
    ty: Type,
    description: Option<TokenStream>,
    field: ObjectField,
    args: Vec<InputArg>,
    cfg: Vec<Attribute>,
}

impl Resolvers<'_> {
    /// The statements that put the fields in the registry. Hardly any object
    /// needs them, so they are not made before that is known.
    pub fn register(&self) -> GeneratorResult<Vec<TokenStream>> {
        self.fields
            .iter()
            .map(|read| match read {
                Read::Flattened(ty, unshared) => Ok(register_flattened(
                    self.crate_name,
                    &quote!(#ty),
                    self.complex,
                    *unshared,
                )),
                Read::Field(field) => self.register_field(field),
            })
            .collect()
    }

    fn register_field(&self, read: &ReadField) -> GeneratorResult<TokenStream> {
        let crate_name = self.crate_name;
        let ReadField {
            name,
            ty,
            description,
            field,
            args,
            cfg,
        } = read;
        let register = field.entry(name, self.marks(field)).register(
            crate_name,
            ty,
            FieldCode {
                description: description.clone(),
                args: &register_args(crate_name, args, self.rename_args)?,
                complexity: gen_complexity(self.complexity(field), args, self.rename_args)?,
                directives: &gen_directive_calls(
                    crate_name,
                    &field.directives,
                    TypeDirectiveLocation::FieldDefinition,
                )?,
                to_list: self.complex,
            },
        );
        Ok(quote!(#(#cfg)* #register))
    }

    /// See [`Unshared::marks`].
    fn marks(&self, field: &ObjectField) -> Option<Mark> {
        let of_type = self.guard.is_some() && !field.skip_object_guard;
        let is_guarded = field.guard.is_some() || of_type;
        field.unshared.marks(self.unshared, is_guarded, self.mode)
    }

    /// What a field costs, which only matters to a query.
    fn complexity<'a>(&self, field: &'a ObjectField) -> Option<&'a Expr> {
        field
            .complexity
            .as_ref()
            .filter(|_| self.mode == Mode::Full)
    }

    /// Adds the fields of what a method returns.
    pub fn flatten(&mut self, method: &mut ImplItemFn, field: &ObjectField) -> GeneratorResult<()> {
        let whose = "A flattened field";
        field.federation().refuse(&method.sig.ident, whose)?;
        self.entries = None;
        // Only used to inject the context placeholder if required.
        extract_input_args(self.crate_name, method)?;

        let ty = output_type(&method.sig)?;
        self.table.flatten(
            Method {
                ident: &method.sig.ident,
                at: quiet(&method.sig.ident),
                is_async: method.sig.asyncness.is_some(),
                fallible: matches!(ty, OutputType::Result(_)),
                args: Vec::new(),
                cfg: get_cfg_attrs(&method.attrs),
            },
            field.guards(),
        );
        let unshared = self.marks(field);
        self.fields
            .push(Read::Flattened(Box::new(ty.value_type()), unshared));
        Ok(())
    }

    /// Adds the field a method resolves, and returns its name.
    pub fn field(
        &mut self,
        method: &mut ImplItemFn,
        field: ObjectField,
    ) -> GeneratorResult<String> {
        let crate_name = self.crate_name;
        let cfg = get_cfg_attrs(&method.attrs);
        let name = field.name.clone().unwrap_or_else(|| {
            self.rename_fields
                .rename(method.sig.ident.unraw().to_string(), RenameTarget::Field)
        });
        // One of two with the same name may be left out by its `cfg`.
        if cfg.is_empty() {
            self.names.add(&name, &method.sig.ident)?;
        } else {
            Named::Field.check(&name, &method.sig.ident)?;
        }

        field
            .federation()
            .check(Some(&method.sig.ident), &field.override_from)?;

        // The first parameter of a batch resolver is the objects instead of
        // `self`.
        let objects = match field.batch {
            true => Some(take_batch_objects(method)?),
            false => None,
        };
        let args = extract_input_args(crate_name, method)?;
        refuse_arguments(self.guard, &method.sig.ident, &args)?;
        if let Some(objects) = objects {
            method.sig.inputs[0] = objects;
            allow_async(method);
        }
        if !cfg.is_empty() || !field.directives.is_empty() || self.complexity(&field).is_some() {
            self.entries = None;
        }
        let arguments = Arguments::new(
            crate_name,
            &args,
            self.rename_args,
            self.self_type,
            self.entries.is_some(),
        )?;

        let signature = method.sig.clone();
        let ty = output_type(&signature)?;
        let schema_ty = match field.batch {
            true => batch_value_type(&ty, "object")?,
            false => ty.value_type(),
        };

        let (literal, description) = match static_desc::doc_literal(&Docs::of(&method.attrs)) {
            Ok(text) => {
                let tokens = text.as_ref().map(ToTokens::to_token_stream);
                (Some(text), tokens)
            }
            Err(()) => (None, get_rustdoc(&Docs::of(&method.attrs))?),
        };
        let unshared = self.marks(&field);
        if let Some(entries) = &mut self.entries {
            let entry = arguments.entries.as_ref().and_then(|args| {
                let ty = static_desc::static_type(&schema_ty, self.self_type.map(|ty| ty as _))?;
                static_desc::field(
                    crate_name,
                    &field.entry(&name, unshared),
                    &ty,
                    literal.as_ref()?.as_deref(),
                    args,
                )
            });
            match entry {
                Some(entry) => entries.push(entry),
                None => self.entries = None,
            }
        }
        if self.mode == Mode::Full {
            self.resolver(method, &field, &name, &ty, arguments.params, &cfg);
        }
        self.fields.push(Read::Field(Box::new(ReadField {
            name: name.clone(),
            ty: schema_ty,
            description,
            field,
            args,
            cfg,
        })));
        Ok(name)
    }

    /// Adds the shim that calls the method.
    fn resolver(
        &mut self,
        method: &mut ImplItemFn,
        field: &ObjectField,
        name: &str,
        ty: &OutputType<'_>,
        args: Vec<Arg<'_>>,
        cfg: &[Attribute],
    ) {
        let mut is_async = method.sig.asyncness.is_some();
        if !field.batch
            && let Some(outer) = wait::split(method)
        {
            self.table.keep(outer);
            is_async = false;
        }
        let returned = match (&method.sig.output, args.as_slice()) {
            // It can only be about what it returns.
            (ReturnType::Type(_, ty), []) => Span::call_site().located_at(ty.span()),
            _ => quiet(&method.sig.ident),
        };
        let resolver = Method {
            ident: &method.sig.ident,
            at: returned,
            is_async,
            fallible: matches!(ty, OutputType::Result(_)),
            args,
            cfg: cfg.to_vec(),
        };
        let guards = field.guards();
        match field.batch {
            true => self.table.batch(name.to_owned(), resolver, guards),
            false => self.table.call(name.to_owned(), resolver, guards),
        }
    }
}

impl ObjectField {
    fn guards(&self) -> FieldGuard<'_> {
        FieldGuard {
            guard: self.guard.as_ref(),
            skip_object_guard: self.skip_object_guard,
        }
    }

    fn entry<'a>(&'a self, name: &'a str, unshared: Option<Mark>) -> Field<'a> {
        Field {
            name,
            deprecation: &self.deprecation,
            cache_control: &self.cache_control,
            external: self.external,
            requires: self.requires.as_deref(),
            provides: self.provides.as_deref(),
            visible: &self.visible,
            shareable: self.shareable,
            inaccessible: self.inaccessible,
            tags: &self.tags,
            override_from: self.override_from.as_deref(),
            requires_scopes: &self.requires_scopes,
            shared: false,
            unshared,
            federation: self.federation(),
        }
    }
}

/// The statements that add the fields of another object, to a map or a list.
pub fn register_flattened(
    crate_name: &syn::Path,
    ty: &TokenStream,
    to_list: bool,
    unshared: Option<Mark>,
) -> TokenStream {
    let add = match to_list {
        true => quote!(::std::iter::Extend::extend(&mut fields, more);),
        false => quote!(registry.join_fields(&mut fields, more);),
    };
    let mark = unshared.map(|mark| mark_unshared(crate_name, mark));
    code! {[crate_name, ty, mark, add]
        #crate_name::__private::assertions::object::<#ty>();
        {
            let more = registry.flattened_fields::<#ty>();
            #mark
            #add
        }
    }
}

/// Marks the fields in `more`, see [`Unshared::marks`].
pub fn mark_unshared(crate_name: &syn::Path, mark: Mark) -> TokenStream {
    match mark {
        Mark::Unshared => quote!(let more = #crate_name::__private::unshared_fields(more);),
        Mark::Guarded => quote!(let more = #crate_name::__private::guarded_fields(more);),
    }
}

/// The same for an object that a struct holds with no guard before it, if there are others
/// with one. `flattened_fields` counts those: they are asked for as a resolver is.
pub fn register_part(
    crate_name: &syn::Path,
    ty: &TokenStream,
    unshared: Option<Mark>,
) -> TokenStream {
    let mark = unshared.map(|mark| mark_unshared(crate_name, mark));
    code! {[crate_name, ty, mark]
        #crate_name::__private::assertions::object::<#ty>();
        if let ::std::option::Option::Some(#crate_name::__private::MetaType::Object { fields: more, .. }) =
            registry.create_fake_output_type::<#ty>()
        {
            let more = ::std::iter::Iterator::collect(::std::iter::IntoIterator::into_iter(more));
            #mark
            registry.join_fields(&mut fields, more);
        }
    }
}

/// Adds the methods for the derived fields of the others.
pub fn add_derived(crate_name: &syn::Path, items: &mut Vec<ImplItem>) -> GeneratorResult<()> {
    let mut all = Vec::new();
    for item in items.iter() {
        if let ImplItem::Fn(method) = item {
            let field: ObjectField = parse_graphql_attrs(&method.attrs)?.unwrap_or_default();
            for derived in &field.derived {
                all.push(ImplItem::Fn(derive(crate_name, method, derived)?));
            }
        }
    }
    items.append(&mut all);
    Ok(())
}

fn derive(
    crate_name: &syn::Path,
    base: &ImplItemFn,
    derived: &DerivedField,
) -> GeneratorResult<ImplItemFn> {
    let name = &derived.name;
    let into = TokenStream::from_str(&derived.into).map_err(Error::from)?;
    let mut method = base.clone();
    method.sig.ident = name.clone();
    method.sig.output = parse_quote!(-> #crate_name::Result<#into>);

    let inputs = &mut method.sig.inputs;
    let has_context = matches!(inputs.get(1), Some(FnArg::Typed(pat))
        if matches!(ungrouped(&pat.ty), Type::Reference(ty) if is_context(ty)));
    if !has_context && !inputs.is_empty() {
        inputs.insert(1, parse_quote!(__ctx: &#crate_name::Context<'_>));
    }

    let mut params: Vec<&Ident> = Vec::new();
    for input in &method.sig.inputs {
        if let FnArg::Typed(pat) = input {
            match &*pat.pat {
                Pat::Ident(ident) => params.push(&ident.ident),
                _ => return Err(Error::new_spanned(pat, "Must be a simple argument").into()),
            }
        }
    }

    // The `self` of the method and not one of this macro: they are two names when a
    // `macro_rules!` macro wrote the method.
    let receiver = base
        .sig
        .receiver()
        .map_or_else(Default::default, |it| it.self_token);
    // The base method returns a plain value or a `Result`, as written.
    let wait = base.sig.asyncness.map(|_| quote!(.await));
    let base = &base.sig.ident;
    let value = code! {[crate_name, base, receiver, wait; params]
        #crate_name::__returned!(Self::#base(&#receiver, #(#params),*)#wait)?
    };
    let value = match &derived.with {
        Some(with) => quote!(#with(#value)),
        None => quote!(::std::convert::Into::into(#value)),
    };
    method.block = parse_quote!({ ::std::result::Result::Ok(#value) });
    Ok(method)
}

/// Refuses an attribute that only the other of the two macros has.
pub fn refuse_unknown(method: &ImplItemFn, is_set: bool, name: &str) -> Result<(), Error> {
    if !is_set {
        return Ok(());
    }
    let at = method
        .attrs
        .iter()
        .find(|attr| attr.path().is_ident("graphql"));
    Err(Error::new_spanned(at, format!("Unknown option: `{name}`")))
}

/// Takes the first parameter of a `batch` resolver, the objects, and puts a
/// `self` in its place, as every other resolver has.
fn take_batch_objects(method: &mut ImplItemFn) -> Result<FnArg, Error> {
    if method.sig.asyncness.is_none() {
        return Err(Error::new_spanned(
            &method.sig,
            "A batch resolver must be async.",
        ));
    }
    if let Some(attr) = get_cfg_attrs(&method.attrs).first() {
        return Err(Error::new_spanned(
            attr,
            "A batch resolver cannot be left out with `cfg`.",
        ));
    }
    match method.sig.inputs.first_mut() {
        Some(first @ FnArg::Typed(_)) => Ok(std::mem::replace(first, syn::parse_quote!(&self))),
        _ => Err(Error::new_spanned(
            &method.sig,
            "The first parameter of a batch resolver must be the objects: `objects: &[&Self]`.",
        )),
    }
}

/// What a type is a `Vec` of.
pub fn element_of_vec(ty: &Type) -> Option<&Type> {
    if let Type::Path(path) = ty
        && let Some(last) = path.path.segments.last()
        && last.ident == "Vec"
        && let PathArguments::AngleBracketed(args) = &last.arguments
        && let Some(GenericArgument::Type(value)) = args.args.first()
    {
        return Some(value);
    }
    None
}

/// The type of the field a `batch` resolver is for: what it returns a `Vec` of, with a value
/// for `each`.
pub fn batch_value_type(ty: &OutputType<'_>, each: &str) -> Result<Type, Error> {
    let ty = ty.value_type();
    element_of_vec(&ty).cloned().ok_or_else(|| {
        let message =
            format!("A batch resolver must return a `Vec` with one value for each {each}.");
        Error::new_spanned(&ty, message)
    })
}
