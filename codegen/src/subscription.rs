use proc_macro2::{Span, TokenStream};
use quote::quote;
use syn::{
    Error, Ident, ImplItem, ItemImpl, ReturnType, Type, TypeImplTrait, TypeParamBound,
    ext::IdentExt,
};

use crate::{
    args::{self, RenameRuleExt, RenameTarget, SubscriptionField, TypeDirectiveLocation},
    output_type::OutputType,
    table::{Arg, check, read_args},
    utils::{
        GeneratorResult, extract_input_args, gen_deprecation, gen_directive_calls,
        generate_default, get_cfg_attrs, get_crate_path, get_rustdoc, get_type_path_and_name,
        parse_complexity_expr, parse_graphql_attrs, remove_graphql_attrs, visible_fn,
    },
};

pub fn generate(
    subscription_args: &args::Subscription,
    item_impl: &mut ItemImpl,
) -> GeneratorResult<TokenStream> {
    let crate_name = get_crate_path(&subscription_args.crate_path, subscription_args.internal);
    let (self_ty, self_name) = get_type_path_and_name(item_impl.self_ty.as_ref())?;
    let generics = &item_impl.generics;
    let where_clause = &item_impl.generics.where_clause;
    let extends = subscription_args.extends;
    let directives = gen_directive_calls(
        &crate_name,
        &subscription_args.directives,
        TypeDirectiveLocation::Object,
    );

    let gql_typename = if !subscription_args.name_type {
        let name = subscription_args
            .name
            .clone()
            .unwrap_or_else(|| RenameTarget::Type.rename(self_name.clone()));
        quote!(::std::borrow::Cow::Borrowed(#name))
    } else {
        quote!(<Self as #crate_name::TypeName>::type_name())
    };
    let gql_typename_string = if !subscription_args.name_type {
        let name = subscription_args
            .name
            .clone()
            .unwrap_or_else(|| RenameTarget::Type.rename(self_name.clone()));
        quote!(::std::string::ToString::to_string(#name))
    } else {
        quote!(::std::string::ToString::to_string(&#gql_typename))
    };

    let desc = if subscription_args.use_type_description {
        quote! { ::std::option::Option::Some(::std::string::ToString::to_string(<Self as #crate_name::Description>::description())) }
    } else {
        get_rustdoc(&item_impl.attrs)?
            .map(|s| quote!(::std::option::Option::Some(::std::string::ToString::to_string(#s))))
            .unwrap_or_else(|| quote!(::std::option::Option::None))
    };

    let mut subscribes = Vec::new();
    let mut schema_fields = Vec::new();

    for item in &mut item_impl.items {
        if let ImplItem::Fn(method) = item {
            let field: SubscriptionField = parse_graphql_attrs(&method.attrs)?.unwrap_or_default();
            if field.skip {
                remove_graphql_attrs(&mut method.attrs);
                continue;
            }

            let ident = method.sig.ident.clone();
            let field_name = field.name.clone().unwrap_or_else(|| {
                subscription_args
                    .rename_fields
                    .rename(method.sig.ident.unraw().to_string(), RenameTarget::Field)
            });
            let field_desc_value = get_rustdoc(&method.attrs)?;
            let has_field_desc = field_desc_value.is_some();
            let field_desc = field_desc_value
                .map(|s| quote! {::std::option::Option::Some(::std::string::ToString::to_string(#s))})
                .unwrap_or_else(|| quote! {::std::option::Option::None});
            let field_deprecation = gen_deprecation(&field.deprecation, &crate_name);
            let has_deprecation = !matches!(field.deprecation, args::Deprecation::NoDeprecated);
            let cfg_attrs = get_cfg_attrs(&method.attrs);

            if method.sig.asyncness.is_none() {
                return Err(Error::new_spanned(
                    method,
                    "The subscription stream function must be asynchronous",
                )
                .into());
            }

            let mut schema_args = Vec::new();
            let mut params = Vec::new();
            let args = extract_input_args::<args::SubscriptionFieldArgument>(&crate_name, method)?;

            for (
                ident,
                ty,
                args::SubscriptionFieldArgument {
                    name,
                    desc,
                    default,
                    default_with,
                    validator,
                    process_with,
                    visible: arg_visible,
                    secret,
                    deprecation,
                },
            ) in &args
            {
                let name = name.clone().unwrap_or_else(|| {
                    subscription_args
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

                let has_visible = arg_visible.is_some();
                let visible = visible_fn(arg_visible);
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
                if *secret {
                    arg_sets.push(quote!(arg.is_secret = true;));
                }

                schema_args.push(quote! {
                    {
                        let mut arg = #crate_name::registry::MetaInputValue::new(
                            ::std::string::ToString::to_string(#name),
                            <#ty as #crate_name::InputType>::create_type_info(registry),
                        );
                        #(#arg_sets)*
                        field.args.insert(::std::string::ToString::to_string(#name), arg);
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

            let ty = match &method.sig.output {
                ReturnType::Type(_, ty) => OutputType::parse(ty)?,
                ReturnType::Default => {
                    return Err(Error::new_spanned(
                        &method.sig.output,
                        "Resolver must have a return type",
                    )
                    .into());
                }
            };
            let res_ty = ty.value_type();
            let stream_ty = if let Type::ImplTrait(TypeImplTrait { bounds, .. }) = &res_ty {
                let mut r = None;
                for b in bounds {
                    if let TypeParamBound::Trait(b) = b {
                        r = Some(quote! { dyn #b });
                    }
                }
                quote! { #r }
            } else {
                quote! { #res_ty }
            };

            let has_visible = !matches!(field.visible, None | Some(args::Visible::None));
            let visible = visible_fn(&field.visible);
            let complexity = if let Some(complexity) = &field.complexity {
                let (variables, expr) = parse_complexity_expr(complexity.clone())?;
                let mut parse_args = Vec::new();
                for variable in variables {
                    if let Some((
                        ident,
                        ty,
                        args::SubscriptionFieldArgument {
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
                            subscription_args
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
                        ::std::result::Result::Ok(#expr)
                    })
                }
            } else {
                quote! { ::std::option::Option::None }
            };

            let has_complexity = field.complexity.is_some();
            let has_directives = !field.directives.is_empty();
            let directives = gen_directive_calls(
                &crate_name,
                &field.directives,
                TypeDirectiveLocation::FieldDefinition,
            );

            let mut field_sets = Vec::new();
            if has_field_desc {
                field_sets.push(quote!(field.description = #field_desc;));
            }
            if has_deprecation {
                field_sets.push(quote!(field.deprecation = #field_deprecation;));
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

            schema_fields.push(quote! {
                #(#cfg_attrs)*
                {
                    let mut field = #crate_name::registry::MetaField::new(
                        ::std::string::ToString::to_string(#field_name),
                        <<#stream_ty as #crate_name::futures_util::stream::Stream>::Item as #crate_name::OutputType>::create_type_info(registry),
                    );
                    #(#schema_args)*
                    #(#field_sets)*
                    fields.insert(::std::string::ToString::to_string(#field_name), field);
                }
            });

            let read_args = read_args(&crate_name, "Subscribed", params.iter())?;
            let use_params = params.iter().map(|arg| &arg.ident.ident);
            let call = quote!(self.#ident(ctx, #(#use_params),*));
            let fallible = matches!(ty, OutputType::Result(_));
            // It is where the method is, so that errors about what it returns are
            // too.
            let constructor = |name| Ident::new(name, Span::call_site().located_at(ident.span()));
            let subscribe = match field.guard.as_ref().or(subscription_args.guard.as_ref()) {
                Some(guard) => {
                    let check = check(&crate_name, guard);
                    let constructor = constructor("try_subscribe");
                    let result = if fallible {
                        quote!(#call.await.map_err(::std::convert::Into::into))
                    } else {
                        quote!(#crate_name::Result::Ok(#call.await))
                    };
                    quote! {
                        #crate_name::resolver_utils::#constructor(async move {
                            #check
                            let result: #crate_name::Result<_> = #result;
                            result
                        })
                    }
                }
                None => {
                    let constructor = constructor(if fallible {
                        "try_subscribe"
                    } else {
                        "subscribe"
                    });
                    quote!(#crate_name::resolver_utils::#constructor(#call))
                }
            };
            subscribes.push(quote! {
                #(#cfg_attrs)*
                #field_name => {
                    #read_args
                    #subscribe
                }
            });

            remove_graphql_attrs(&mut method.attrs);
        }
    }

    if subscribes.is_empty() {
        return Err(Error::new_spanned(
            self_ty,
            "A GraphQL Object type must define one or more fields.",
        )
        .into());
    }

    let visible = visible_fn(&subscription_args.visible);
    let field_count = schema_fields.len();

    let expanded = quote! {
        #[allow(clippy::all, clippy::pedantic)]
        #[allow(unused_braces, unused_variables)]
        impl #generics #crate_name::SubscriptionType for #self_ty #where_clause {
            fn type_name() -> ::std::borrow::Cow<'static, ::std::primitive::str> {
                #gql_typename
            }

            #[allow(bare_trait_objects)]
            fn create_type_info(registry: &mut #crate_name::registry::Registry) -> ::std::string::String {
                registry.create_subscription_type::<Self, _>(|registry| #crate_name::registry::MetaType::Object {
                    name: #gql_typename_string,
                    description: #desc,
                    fields: {
                        let mut fields = #crate_name::indexmap::IndexMap::with_capacity(#field_count);
                        #(#schema_fields)*
                        fields
                    },
                    cache_control: ::std::default::Default::default(),
                    extends: #extends,
                    keys: ::std::option::Option::None,
                    visible: #visible,
                    shareable: false,
                    resolvable: true,
                    inaccessible: false,
                    interface_object: false,
                    tags: ::std::default::Default::default(),
                    is_subscription: true,
                    rust_typename: ::std::option::Option::Some(::std::any::type_name::<Self>()),
                    directive_invocations: ::std::vec![ #(#directives),* ],
                    requires_scopes: ::std::vec![],
                })
            }

            #[allow(non_snake_case, unused_mut)]
            fn subscribe<'__gql>(
                &'__gql self,
                ctx: &'__gql #crate_name::Context<'__gql>,
            ) -> #crate_name::resolver_utils::Subscribed<'__gql> {
                match ctx.item.node.name.node.as_str() {
                    #(#subscribes)*
                    _ => #crate_name::resolver_utils::Subscribed::none(),
                }
            }
        }
    };

    Ok(expanded)
}
