use std::str::FromStr;

use proc_macro2::Ident;
use proc_macro2::TokenStream;
use quote::quote;
use syn::{
    Block, Error, FnArg, GenericArgument, ImplItem, ImplItemFn, ItemImpl, Pat, PathArguments,
    ReturnType, Token, Type, TypeReference, ext::IdentExt, punctuated::Punctuated,
};

use crate::{
    args::{self, RenameRuleExt, RenameTarget, TypeDirectiveLocation},
    output_type::OutputType,
    static_desc,
    table::{Arg, Guard, Method, Table},
    utils::{
        GeneratorResult, extract_input_args, gen_deprecation, gen_directive_calls,
        generate_default, get_cfg_attrs, get_crate_path, get_rustdoc, get_type_path_and_name,
        is_option_type, parse_complexity_expr, parse_graphql_attrs, remove_graphql_attrs,
        visible_fn,
    },
};

pub fn generate(
    object_args: &args::ComplexObject,
    item_impl: &mut ItemImpl,
) -> GeneratorResult<TokenStream> {
    let crate_name = get_crate_path(&object_args.crate_path, object_args.internal);
    let (self_ty, _) = get_type_path_and_name(item_impl.self_ty.as_ref())?;
    let generics = &item_impl.generics;
    let where_clause = &item_impl.generics.where_clause;

    let mut table = Table::new(&crate_name);
    let mut schema_fields = Vec::new();
    // The static table's fields, `None` once something cannot be static.
    let self_type: Option<Type> = match item_impl.self_ty.as_ref() {
        Type::Path(_) => Some(item_impl.self_ty.as_ref().clone()),
        _ => None,
    };
    let mut static_fields: Option<Vec<TokenStream>> =
        (generics.params.is_empty() && self_type.is_some()).then(Vec::new);

    // Computation of the derived fields
    let mut derived_impls = vec![];
    for item in &mut item_impl.items {
        if let ImplItem::Fn(method) = item {
            let method_args: args::ComplexObjectField =
                parse_graphql_attrs(&method.attrs)?.unwrap_or_default();

            for derived in method_args.derived {
                if let Some(name) = derived.name
                    && let Some(into) = derived.into
                {
                    let base_function_name = &method.sig.ident;
                    let with = derived.with;
                    let into = Type::Verbatim(TokenStream::from_str(&into).unwrap());

                    let mut new_impl = method.clone();
                    new_impl.sig.ident = name;
                    new_impl.sig.output =
                        syn::parse2::<ReturnType>(quote! { -> #crate_name::Result<#into> })
                            .expect("invalid result type");

                    let should_create_context = new_impl.sig.inputs.iter().nth(1).is_none_or(|x| {
                        if let FnArg::Typed(pat) = x
                            && let Type::Reference(TypeReference { elem, .. }) = (match &*pat.ty {
                                Type::Group(group) => &*group.elem,
                                ty => ty,
                            })
                            && let Type::Path(path) = elem.as_ref()
                        {
                            return path.path.segments.last().unwrap().ident != "Context";
                        };
                        true
                    });

                    if should_create_context {
                        let arg_ctx = syn::parse2::<FnArg>(quote! { ctx: &Context<'_> })
                            .expect("invalid arg type");
                        new_impl.sig.inputs.insert(1, arg_ctx);
                    }

                    let other_atts: Punctuated<Ident, Token![,]> = Punctuated::from_iter(
                        new_impl
                            .sig
                            .inputs
                            .iter()
                            .filter_map(|x| match x {
                                FnArg::Typed(pat) => match &*pat.pat {
                                    Pat::Ident(ident) => Some(Ok(ident.ident.clone())),
                                    _ => Some(Err(Error::new_spanned(
                                        pat,
                                        "Must be a simple argument",
                                    ))),
                                },
                                FnArg::Receiver(_) => None,
                            })
                            .collect::<Result<Vec<Ident>, Error>>()?
                            .into_iter(),
                    );

                    // The base method returns a plain value or a `Result`, as written.
                    let base_value = quote! {{
                        use #crate_name::resolver_utils::{FieldReturnResult as _, FieldReturnValue as _};
                        let value = #self_ty::#base_function_name(&self, #other_atts).await;
                        (&value).field_return_kind().convert(value)?
                    }};
                    let new_block = match with {
                        Some(with) => quote!({
                            ::std::result::Result::Ok(#with(#base_value))
                        }),
                        None => quote!({
                            ::std::result::Result::Ok(#base_value.into())
                        }),
                    };

                    new_impl.block = syn::parse2::<Block>(new_block).expect("invalid block");

                    derived_impls.push(ImplItem::Fn(new_impl));
                }
            }
        }
    }
    item_impl.items.append(&mut derived_impls);

    for item in &mut item_impl.items {
        if let ImplItem::Fn(method) = item {
            let method_args: args::ComplexObjectField =
                parse_graphql_attrs(&method.attrs)?.unwrap_or_default();
            if method_args.skip {
                remove_graphql_attrs(&mut method.attrs);
                continue;
            }
            let is_async = method.sig.asyncness.is_some();
            let cfg_attrs = get_cfg_attrs(&method.attrs);

            if method_args.flatten || !cfg_attrs.is_empty() {
                static_fields = None;
            }
            if method_args.flatten {
                // Only used to inject the context placeholder if required.
                extract_input_args::<args::Argument>(&crate_name, method)?;

                let ty = match &method.sig.output {
                    ReturnType::Type(_, ty) => OutputType::parse(ty)?,
                    ReturnType::Default => {
                        return Err(Error::new_spanned(
                            &method.sig.output,
                            "Flatten resolver must have a return type",
                        )
                        .into());
                    }
                };
                table.flatten(
                    Method {
                        ident: &method.sig.ident,
                        is_async,
                        fallible: matches!(ty, OutputType::Result(_)),
                        args: Vec::new(),
                        cfg: cfg_attrs,
                    },
                    method_args.guard.as_ref().or(object_args.guard.as_ref()),
                );
                let ty = ty.value_type();

                let assert_generics = (!generics.params.is_empty()).then(|| {
                    let generics_list = &generics.params;
                    quote! { for(#generics_list) }
                });

                schema_fields.push(quote! {
                    #crate_name::static_assertions_next::assert_impl!(#assert_generics #ty: #crate_name::ObjectType);
                    <#ty>::create_type_info(registry);
                    if let #crate_name::registry::MetaType::Object { fields: obj_fields, .. } =
                        registry.create_fake_output_type::<#ty>() {
                        fields.extend(obj_fields);
                    }
                });

                remove_graphql_attrs(&mut method.attrs);
                continue;
            }

            let field_name = method_args.name.clone().unwrap_or_else(|| {
                object_args
                    .rename_fields
                    .rename(method.sig.ident.unraw().to_string(), RenameTarget::Field)
            });
            let field_desc_value = get_rustdoc(&method.attrs)?;
            let has_field_desc = field_desc_value.is_some();
            let field_desc = field_desc_value
                .map(|s| quote! { ::std::option::Option::Some(::std::string::ToString::to_string(#s)) })
                .unwrap_or_else(|| quote! {::std::option::Option::None});
            let field_deprecation = gen_deprecation(&method_args.deprecation, &crate_name);
            let external = method_args.external;
            let shareable = method_args.shareable;
            let directives = gen_directive_calls(
                &crate_name,
                &method_args.directives,
                TypeDirectiveLocation::FieldDefinition,
            );
            let override_from = match &method_args.override_from {
                Some(from) => {
                    quote! { ::std::option::Option::Some(::std::string::ToString::to_string(#from)) }
                }
                None => quote! { ::std::option::Option::None },
            };
            let inaccessible = method_args.inaccessible;
            let tags = method_args
                .tags
                .iter()
                .map(|tag| quote!(::std::string::ToString::to_string(#tag)))
                .collect::<Vec<_>>();
            let requires_scopes = method_args
                .requires_scopes
                .iter()
                .map(|scopes| quote!(::std::string::ToString::to_string(#scopes)))
                .collect::<Vec<_>>();
            let requires = match &method_args.requires {
                Some(requires) => {
                    quote! { ::std::option::Option::Some(::std::string::ToString::to_string(#requires)) }
                }
                None => quote! { ::std::option::Option::None },
            };
            let provides = match &method_args.provides {
                Some(provides) => {
                    quote! { ::std::option::Option::Some(::std::string::ToString::to_string(#provides)) }
                }
                None => quote! { ::std::option::Option::None },
            };
            let cache_control = {
                let public = method_args.cache_control.is_public();
                let max_age = if method_args.cache_control.no_cache {
                    -1
                } else {
                    method_args.cache_control.max_age as i32
                };
                quote! {
                    #crate_name::CacheControl {
                        public: #public,
                        max_age: #max_age,
                    }
                }
            };

            let has_cache_control = method_args.cache_control.no_cache
                || method_args.cache_control.max_age != 0
                || !method_args.cache_control.is_public();
            let has_deprecation =
                !matches!(method_args.deprecation, args::Deprecation::NoDeprecated);
            let has_external = external;
            let has_shareable = shareable;
            let has_inaccessible = inaccessible;
            let has_requires = method_args.requires.is_some();
            let has_provides = method_args.provides.is_some();
            let has_override_from = method_args.override_from.is_some();
            let has_visible = !matches!(method_args.visible, None | Some(args::Visible::None));
            let has_tags = !method_args.tags.is_empty();
            let has_complexity = method_args.complexity.is_some();
            let has_directives = !method_args.directives.is_empty();
            let has_requires_scopes = !method_args.requires_scopes.is_empty();

            // Its first parameter is the objects instead of `self`.
            let objects = if method_args.batch {
                Some(take_batch_objects(method)?)
            } else {
                None
            };
            let args = extract_input_args::<args::Argument>(&crate_name, method)?;
            if let Some(objects) = objects {
                method.sig.inputs[0] = objects;
            }
            let mut schema_args = Vec::new();
            let mut params = Vec::new();

            for (
                ident,
                ty,
                args::Argument {
                    name,
                    desc,
                    default,
                    default_with,
                    validator,
                    process_with,
                    visible,
                    inaccessible,
                    tags,
                    secret,
                    directives,
                    deprecation,
                    ..
                },
            ) in &args
            {
                let name = name.clone().unwrap_or_else(|| {
                    object_args
                        .rename_args
                        .rename(ident.ident.unraw().to_string(), RenameTarget::Argument)
                });
                let has_desc = desc.is_some();
                let default = generate_default(default, default_with, ty)?;
                let schema_default = default.as_ref().map(|value| {
                    quote! {
                        ::std::option::Option::Some(#crate_name::registry::default_text::<#ty>(&#value))
                    }
                });

                let has_visible = visible.is_some();
                let visible = visible_fn(visible);
                let has_tags = !tags.is_empty();
                let tags = tags
                    .iter()
                    .map(|tag| quote!(::std::string::ToString::to_string(#tag)))
                    .collect::<Vec<_>>();
                let has_directives = !directives.is_empty();
                let directives = gen_directive_calls(
                    &crate_name,
                    directives,
                    TypeDirectiveLocation::ArgumentDefinition,
                );
                let has_deprecation = !matches!(deprecation, args::Deprecation::NoDeprecated);
                let deprecation_expr = gen_deprecation(deprecation, &crate_name);

                let mut arg_sets = Vec::new();
                if has_desc {
                    let desc = desc.as_ref().expect("checked desc");
                    arg_sets.push(quote! {
                        arg.description = ::std::option::Option::Some(::std::string::ToString::to_string(#desc));
                    });
                }
                if let Some(schema_default) = schema_default {
                    arg_sets.push(quote!(arg.default_value = #schema_default;));
                }
                if has_deprecation {
                    arg_sets.push(quote!(arg.deprecation = #deprecation_expr;));
                }
                if has_visible {
                    arg_sets.push(quote!(arg.visible = #visible;));
                }
                if *inaccessible {
                    arg_sets.push(quote!(arg.inaccessible = true;));
                }
                if has_tags {
                    arg_sets.push(quote!(arg.tags = ::std::vec![ #(#tags),* ];));
                }
                if *secret {
                    arg_sets.push(quote!(arg.is_secret = true;));
                }
                if has_directives {
                    arg_sets
                        .push(quote!(arg.directive_invocations = ::std::vec![ #(#directives),* ];));
                }

                schema_args.push(quote! {
                    {
                        let arg = #crate_name::registry::add_input_value(
                            &mut field.args,
                            #name,
                            <#ty as #crate_name::InputType>::create_type_info(registry),
                        );
                        #(#arg_sets)*
                    }
                });

                params.push(Arg {
                    ident,
                    ty,
                    name,
                    default,
                    process_with,
                    validator,
                });
            }

            let output = method.sig.output.clone();
            let ty = match &output {
                ReturnType::Type(_, ty) => OutputType::parse(ty)?,
                ReturnType::Default => {
                    return Err(
                        Error::new_spanned(&output, "Resolver must have a return type").into(),
                    );
                }
            };
            let schema_ty = if method_args.batch {
                batch_value_type(&ty)?
            } else {
                ty.value_type()
            };
            let visible = visible_fn(&method_args.visible);

            let complexity = if let Some(complexity) = &method_args.complexity {
                let (variables, expr) = parse_complexity_expr(complexity.clone())?;
                let mut parse_args = Vec::new();
                for variable in variables {
                    if let Some((
                        ident,
                        ty,
                        args::Argument {
                            name,
                            default,
                            default_with,
                            ..
                        },
                    )) = args
                        .iter()
                        .find(|(pat_ident, _, _)| pat_ident.ident == variable)
                    {
                        let default = match generate_default(default, default_with, ty)? {
                            Some(default) => {
                                quote! { ::std::option::Option::Some(|| -> #ty { #default }) }
                            }
                            None => quote! { ::std::option::Option::None },
                        };
                        let name = name.clone().unwrap_or_else(|| {
                            object_args
                                .rename_args
                                .rename(ident.ident.unraw().to_string(), RenameTarget::Argument)
                        });
                        parse_args.push(quote! {
                            let #ident: #ty = __ctx.param_value(__variables_definition, __field, #name, #default)?;
                        });
                    }
                }
                quote! {
                    Some(|__ctx, __variables_definition, __field, child_complexity| {
                        #(#parse_args)*
                        Ok(#expr)
                    })
                }
            } else {
                quote! { ::std::option::Option::None }
            };

            let mut field_sets = Vec::new();
            if has_field_desc {
                field_sets.push(quote!(field.description = #field_desc;));
            }
            if has_deprecation {
                field_sets.push(quote!(field.deprecation = #field_deprecation;));
            }
            if has_cache_control {
                field_sets.push(quote!(field.cache_control = #cache_control;));
            }
            if has_external {
                field_sets.push(quote!(field.external = true;));
            }
            if has_provides {
                field_sets.push(quote!(field.provides = #provides;));
            }
            if has_requires {
                field_sets.push(quote!(field.requires = #requires;));
            }
            if has_shareable {
                field_sets.push(quote!(field.shareable = true;));
            }
            if has_inaccessible {
                field_sets.push(quote!(field.inaccessible = true;));
            }
            if has_tags {
                field_sets.push(quote!(field.tags = ::std::vec![ #(#tags),* ];));
            }
            if has_override_from {
                field_sets.push(quote!(field.override_from = #override_from;));
            }
            if has_visible {
                field_sets.push(quote!(field.visible = #visible;));
            }
            if has_complexity {
                field_sets.push(quote!(field.compute_complexity = #complexity;));
            }
            if has_directives {
                field_sets
                    .push(quote!(field.directive_invocations = ::std::vec![ #(#directives),* ];));
            }
            if has_requires_scopes {
                field_sets
                    .push(quote!(field.requires_scopes = ::std::vec![ #(#requires_scopes),* ];));
            }

            if let Some(fields) = &mut static_fields {
                let desc = (method_args.directives.is_empty() && method_args.complexity.is_none())
                    .then(|| {
                        let description = static_desc::doc_literal(&method.attrs).ok()?;
                        let self_type = self_type.as_ref();
                        let ty = static_desc::static_type(&schema_ty, self_type)?;
                        let args = static_desc::args(
                            &crate_name,
                            self_type,
                            args.iter().map(|(ident, ty, arg)| {
                                let name = arg.name.clone().unwrap_or_else(|| {
                                    object_args.rename_args.rename(
                                        ident.ident.unraw().to_string(),
                                        RenameTarget::Argument,
                                    )
                                });
                                (name, ty, arg)
                            }),
                        )?;
                        static_desc::field(
                            &crate_name,
                            &static_desc::Field {
                                name: &field_name,
                                description: description.as_deref(),
                                ty: &ty,
                                args,
                                deprecation: &method_args.deprecation,
                                cache_control: &method_args.cache_control,
                                external: method_args.external,
                                requires: method_args.requires.as_deref(),
                                provides: method_args.provides.as_deref(),
                                visible: &method_args.visible,
                                shareable: method_args.shareable,
                                inaccessible: method_args.inaccessible,
                                tags: &method_args.tags,
                                override_from: method_args.override_from.as_deref(),
                                requires_scopes: &method_args.requires_scopes,
                            },
                        )
                    })
                    .flatten();
                match desc {
                    Some(desc) => fields.push(desc),
                    None => static_fields = None,
                }
            }

            schema_fields.push(quote! {
                #(#cfg_attrs)*
                {
                    let mut field = #crate_name::registry::MetaField::new(
                        ::std::string::ToString::to_string(#field_name),
                        <#schema_ty as #crate_name::OutputType>::create_type_info(registry),
                    );
                    #(#schema_args)*
                    #(#field_sets)*
                    fields.push((::std::string::ToString::to_string(#field_name), field));
                }
            });

            let guard = method_args
                .guard
                .as_ref()
                .or(object_args.guard.as_ref())
                .map(|expr| Guard {
                    expr,
                    nullable: is_option_type(&schema_ty),
                });
            let batch = method_args.batch;
            let resolver = Method {
                ident: &method.sig.ident,
                is_async,
                fallible: matches!(ty, OutputType::Result(_)),
                args: params,
                cfg: cfg_attrs,
            };
            if batch {
                table.batch(field_name, resolver, guard)?;
            } else {
                table.call(field_name, resolver, guard)?;
            }

            remove_graphql_attrs(&mut method.attrs);
        }
    }

    let field_list = match static_fields {
        Some(fields) => quote! {
            const FIELD_LIST: #crate_name::registry::FieldList =
                #crate_name::registry::FieldList::Static(&[ #(#fields),* ]);

            fn fields(registry: &mut #crate_name::registry::Registry) -> ::std::vec::Vec<(::std::string::String, #crate_name::registry::MetaField)> {
                <Self as #crate_name::ComplexObject>::FIELD_LIST.build(registry)
            }
        },
        None => quote! {
            fn fields(registry: &mut #crate_name::registry::Registry) -> ::std::vec::Vec<(::std::string::String, #crate_name::registry::MetaField)> {
                let mut fields = ::std::vec::Vec::new();
                #(#schema_fields)*
                fields
            }
        },
    };

    let entries = table.table(None, false, None);
    let slots = table.methods(false);
    let shims = table.shims(quote!(impl #generics #self_ty), quote!(#where_clause));
    let expanded = quote! {
        #shims

        #[allow(clippy::all, clippy::pedantic, unused_variables, unused_braces, unused_parens)]
        impl #generics #crate_name::ComplexObject for #self_ty #where_clause {
            #field_list

            const TABLE: &'static #crate_name::resolver_utils::ObjectTable = #entries;

            #slots
        }
    };

    Ok(expanded)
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
