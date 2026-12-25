//! The resolvers of an `impl` with `#[Object]` or `#[ComplexObject]`, which
//! are the same but for what the two macros put around them.

use std::str::FromStr;

use proc_macro2::{Ident, TokenStream};
use quote::{ToTokens, quote};
use syn::{
    Error, Expr, FnArg, GenericArgument, Generics, ImplItem, ImplItemFn, Pat, PatIdent,
    PathArguments, ReturnType, Type, ext::IdentExt, parse_quote,
};

use crate::{
    Mode,
    args::{
        Argument, DerivedField, ObjectField, RenameRule, RenameRuleExt, RenameTarget,
        TypeDirectiveLocation,
    },
    assertion::{TypeKind, assert_kind},
    entry::{Field, FieldCode, InputMap, InputValue},
    output_type::OutputType,
    static_desc,
    table::{Arg, Method, Table},
    utils::{
        GeneratorResult, InputArg, extract_input_args, gen_complexity, gen_directive_calls,
        generate_default, get_cfg_attrs, get_rustdoc, parse_graphql_attrs,
    },
    wait,
};

/// The arguments of a field.
pub struct Arguments<'a> {
    /// The statements that put them in the registry.
    pub register: Vec<TokenStream>,
    /// Their table entries, or `None` when one cannot be static.
    pub entries: Option<Vec<TokenStream>>,
    pub params: Vec<Arg<'a>>,
}

impl<'a> Arguments<'a> {
    pub fn new(
        crate_name: &syn::Path,
        args: &'a [InputArg],
        rename_args: Option<RenameRule>,
        self_type: Option<&Type>,
    ) -> GeneratorResult<Self> {
        let mut all = Self {
            register: Vec::new(),
            entries: Some(Vec::new()),
            params: Vec::new(),
        };
        for (ident, ty, arg) in args {
            let name = arg_name(ident, arg, rename_args);
            let value = InputValue::argument(&name, ty, arg)?;
            all.register.push(value.register(
                crate_name,
                InputMap::Field,
                ty,
                arg.desc.as_ref().map(|desc| desc as &dyn ToTokens),
                &gen_directive_calls(
                    crate_name,
                    &arg.directives,
                    TypeDirectiveLocation::ArgumentDefinition,
                ),
            ));
            if let Some(entries) = &mut all.entries {
                let entry = arg
                    .directives
                    .is_empty()
                    .then(|| {
                        let ty = static_desc::static_type(ty, self_type)?;
                        static_desc::input_value(crate_name, &value, &ty, arg.desc.as_deref())
                    })
                    .flatten();
                match entry {
                    Some(entry) => entries.push(entry),
                    None => all.entries = None,
                }
            }
            let default = value.default;
            all.params.push(Arg {
                ident,
                ty,
                name,
                default,
                process_with: &arg.process_with,
                validator: &arg.validator,
            });
        }
        Ok(all)
    }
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
            deprecation: &arg.deprecation,
            visible: &arg.visible,
            inaccessible: arg.inaccessible,
            tags: &arg.tags,
            secret: arg.secret,
            pattern: crate::validators::pattern(&arg.validator),
        })
    }
}

/// The type a resolver returns.
pub fn output_type<'a>(output: &'a ReturnType, otherwise: &str) -> GeneratorResult<OutputType<'a>> {
    match output {
        ReturnType::Type(_, ty) => Ok(OutputType::parse(ty)?),
        ReturnType::Default => Err(Error::new_spanned(output, otherwise).into()),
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
    /// The guard of fields that have none.
    pub guard: Option<&'a Expr>,
    /// The parameters of the `impl` of a `ComplexObject`, whose fields go to a
    /// list.
    pub complex: Option<&'a Generics>,
    pub table: Table,
    /// The statements that put the fields in the registry.
    pub register: Vec<TokenStream>,
    /// The table entries of the fields, `None` once one cannot be static.
    pub entries: Option<Vec<TokenStream>>,
}

impl Resolvers<'_> {
    /// Adds the fields of what a method returns.
    pub fn flatten(&mut self, method: &mut ImplItemFn, field: &ObjectField) -> GeneratorResult<()> {
        self.entries = None;
        // Only used to inject the context placeholder if required.
        extract_input_args(self.crate_name, method)?;

        let ty = output_type(
            &method.sig.output,
            "Flatten resolver must have a return type",
        )?;
        self.table.flatten(
            Method {
                ident: &method.sig.ident,
                is_async: method.sig.asyncness.is_some(),
                fallible: matches!(ty, OutputType::Result(_)),
                args: Vec::new(),
                cfg: get_cfg_attrs(&method.attrs),
            },
            field.guard.as_ref().or(self.guard),
        );
        let ty = ty.value_type();
        if let Some(generics) = self.complex {
            self.register.push(assert_kind(
                self.crate_name,
                &generics.params.to_token_stream(),
                &quote!(#ty),
                TypeKind::Object,
            ));
        }
        self.register
            .push(register_flattened(self.crate_name, &quote!(#ty)));
        Ok(())
    }

    /// Adds the field a method resolves, and returns its name.
    pub fn field(
        &mut self,
        method: &mut ImplItemFn,
        field: &ObjectField,
    ) -> GeneratorResult<String> {
        let crate_name = self.crate_name;
        let mut is_async = method.sig.asyncness.is_some();
        let cfg = get_cfg_attrs(&method.attrs);
        let name = field.name.clone().unwrap_or_else(|| {
            self.rename_fields
                .rename(method.sig.ident.unraw().to_string(), RenameTarget::Field)
        });

        // The first parameter of a batch resolver is the objects instead of
        // `self`.
        let objects = match field.batch {
            true => Some(take_batch_objects(method)?),
            false => None,
        };
        let args = extract_input_args(crate_name, method)?;
        if let Some(objects) = objects {
            method.sig.inputs[0] = objects;
        }
        let arguments = Arguments::new(crate_name, &args, self.rename_args, self.self_type)?;

        let output = method.sig.output.clone();
        let ty = output_type(&output, "Resolver must have a return type")?;
        let schema_ty = match field.batch {
            true => batch_value_type(&ty)?,
            false => ty.value_type(),
        };

        // What a field costs only matters to a query.
        let complexity = field
            .complexity
            .as_ref()
            .filter(|_| self.mode == Mode::Full);

        let entry = field.entry(&name);
        if !cfg.is_empty() || !field.directives.is_empty() || complexity.is_some() {
            self.entries = None;
        }
        if let Some(entries) = &mut self.entries {
            let entry = arguments.entries.as_ref().and_then(|args| {
                let description = static_desc::doc_literal(&method.attrs).ok()?;
                let ty = static_desc::static_type(&schema_ty, self.self_type)?;
                static_desc::field(crate_name, &entry, &ty, description.as_deref(), args)
            });
            match entry {
                Some(entry) => entries.push(entry),
                None => self.entries = None,
            }
        }
        let register = entry.register(
            crate_name,
            &schema_ty,
            FieldCode {
                description: get_rustdoc(&method.attrs)?,
                args: &arguments.register,
                complexity: gen_complexity(complexity, &args, self.rename_args)?,
                directives: &gen_directive_calls(
                    crate_name,
                    &field.directives,
                    TypeDirectiveLocation::FieldDefinition,
                ),
                to_list: self.complex.is_some(),
            },
        );
        self.register.push(quote!(#(#cfg)* #register));
        if self.mode == Mode::SchemaOnly {
            return Ok(name);
        }

        if !field.batch
            && let Some(outer) = wait::split(method)
        {
            self.table.keep(outer);
            is_async = false;
        }
        let resolver = Method {
            ident: &method.sig.ident,
            is_async,
            fallible: matches!(ty, OutputType::Result(_)),
            args: arguments.params,
            cfg,
        };
        let guard = field.guard.as_ref().or(self.guard);
        match field.batch {
            true => self.table.batch(name.clone(), resolver, guard),
            false => self.table.call(name.clone(), resolver, guard),
        }
        Ok(name)
    }
}

impl ObjectField {
    fn entry<'a>(&'a self, name: &'a str) -> Field<'a> {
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
        }
    }
}

/// The statements that add the fields of another object, to a map or a list.
pub fn register_flattened(crate_name: &syn::Path, ty: &TokenStream) -> TokenStream {
    quote! {
        <#ty as #crate_name::OutputType>::create_type_info(registry);
        if let #crate_name::registry::MetaType::Object { fields: obj_fields, .. } =
            registry.create_fake_output_type::<#ty>() {
            fields.extend(obj_fields);
        }
    }
}

/// Adds the methods for the derived fields of the others.
pub fn add_derived(
    crate_name: &syn::Path,
    self_ty: &Type,
    items: &mut Vec<ImplItem>,
) -> GeneratorResult<()> {
    let mut all = Vec::new();
    for item in items.iter() {
        if let ImplItem::Fn(method) = item {
            let field: ObjectField = parse_graphql_attrs(&method.attrs)?.unwrap_or_default();
            for derived in &field.derived {
                if let Some(method) = derive(crate_name, self_ty, method, derived)? {
                    all.push(ImplItem::Fn(method));
                }
            }
        }
    }
    items.append(&mut all);
    Ok(())
}

fn derive(
    crate_name: &syn::Path,
    self_ty: &Type,
    base: &ImplItemFn,
    derived: &DerivedField,
) -> GeneratorResult<Option<ImplItemFn>> {
    let (Some(name), Some(into)) = (&derived.name, &derived.into) else {
        return Ok(None);
    };
    let into = TokenStream::from_str(into).map_err(Error::from)?;
    let mut method = base.clone();
    method.sig.ident = name.clone();
    method.sig.output = parse_quote!(-> #crate_name::Result<#into>);

    let inputs = &mut method.sig.inputs;
    let has_context = matches!(inputs.get(1), Some(FnArg::Typed(pat)) if is_context(&pat.ty));
    if !has_context && !inputs.is_empty() {
        inputs.insert(1, parse_quote!(ctx: &Context<'_>));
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
    let base = &base.sig.ident;
    let value = quote! {{
        use #crate_name::resolver_utils::{FieldReturnResult as _, FieldReturnValue as _};
        let value = #self_ty::#base(&#receiver, #(#params),*).await;
        (&value).field_return_kind().convert(value)?
    }};
    let value = match &derived.with {
        Some(with) => quote!(#with(#value)),
        None => quote!(#value.into()),
    };
    method.block = parse_quote!({ ::std::result::Result::Ok(#value) });
    Ok(Some(method))
}

/// Whether a type is a reference to a `Context`.
fn is_context(ty: &Type) -> bool {
    match ty {
        Type::Group(group) => is_context(&group.elem),
        Type::Reference(reference) => matches!(
            &*reference.elem,
            Type::Path(path) if path.path.segments.last().is_some_and(|it| it.ident == "Context")
        ),
        _ => false,
    }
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
    Err(Error::new_spanned(at, format!("Unknown field: `{name}`")))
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

/// The type of the field a `batch` resolver is for: what it returns a `Vec` of.
fn batch_value_type(ty: &OutputType<'_>) -> Result<Type, Error> {
    let ty = ty.value_type();
    if let Type::Path(path) = &ty
        && let Some(last) = path.path.segments.last()
        && last.ident == "Vec"
        && let PathArguments::AngleBracketed(args) = &last.arguments
        && let Some(GenericArgument::Type(value)) = args.args.first()
    {
        return Ok(value.clone());
    }
    Err(Error::new_spanned(
        &ty,
        "A batch resolver must return a `Vec` with one value for each object.",
    ))
}
