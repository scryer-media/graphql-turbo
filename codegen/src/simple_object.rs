use std::str::FromStr;

use crate::attrs::Data;
use proc_macro2::TokenStream;
use quote::quote;
use syn::{Error, Ident, Path, Type, ext::IdentExt};

use crate::{
    Mode,
    args::{
        self, RenameRuleExt, RenameTarget, Resolvability, SimpleObjectField, TypeDirectiveLocation,
    },
    assertion::assert_also_input,
    entry::{Field, FieldCode, Object},
    resolver::register_flattened,
    static_desc,
    table::{ObjectImpl, Table, object_name},
    utils::{
        GeneratorResult, Names, gen_complexity, gen_directive_calls, get_crate_path, get_rustdoc,
        some_text, type_name_of,
    },
};

struct DerivedFieldMetadata {
    ident: Ident,
    into: Type,
    owned: Option<bool>,
    with: Option<Path>,
}

struct SimpleObjectFieldGenerator<'a> {
    field: &'a SimpleObjectField,
    derived: Option<DerivedFieldMetadata>,
}

pub fn generate(object_args: &args::SimpleObject, mode: Mode) -> GeneratorResult<TokenStream> {
    static_desc::table_or_code(|tabled| expand(object_args, mode, tabled))
}

/// With `tabled` the type describes itself in a table, and it is `None` if it
/// cannot. Without, it does so in code.
fn expand(
    object_args: &args::SimpleObject,
    mode: Mode,
    tabled: bool,
) -> GeneratorResult<Option<TokenStream>> {
    let crate_name = get_crate_path(&object_args.crate_path, object_args.internal);
    let ident = &object_args.ident;
    let (impl_generics, ty_generics, where_clause) = object_args.generics.split_for_impl();
    let object_directives = gen_directive_calls(
        &crate_name,
        &object_args.directives,
        TypeDirectiveLocation::Object,
    );
    let type_name = object_args
        .name
        .clone()
        .unwrap_or_else(|| RenameTarget::Type.rename(ident.to_string()));
    let gql_typename = type_name_of(&crate_name, object_args.name_type, &type_name);

    let s = match &object_args.data {
        Data::Struct(e) => e,
        _ => {
            return Err(Error::new_spanned(
                ident,
                "SimpleObject can only be applied to an struct.",
            )
            .into());
        }
    };
    let mut getters = Vec::new();
    let mut table = Table::new(&crate_name, mode);
    let mut schema_fields = Vec::new();

    let mut processed_fields: Vec<SimpleObjectFieldGenerator> = vec![];

    // The static table's fields, `None` once something cannot be static.
    let self_type: Type = syn::parse_quote!(#ident);
    let mut static_fields: Option<Vec<TokenStream>> = (tabled
        && object_args.generics.params.is_empty()
        && object_args.concretes.is_empty()
        && !object_args.name_type
        && object_args.directives.is_empty())
    .then(Vec::new);
    if tabled && static_fields.is_none() {
        return Ok(None);
    }

    // Before processing the fields, we generate the derived fields
    for field in &s.fields {
        processed_fields.push(SimpleObjectFieldGenerator {
            field,
            derived: None,
        });

        for derived in &field.derived {
            if derived.name.is_some() && derived.into.is_some() {
                let name = derived.name.clone().unwrap();
                let into = match syn::parse2::<Type>(
                    TokenStream::from_str(&derived.into.clone().unwrap()).unwrap(),
                ) {
                    Ok(e) => e,
                    _ => {
                        return Err(Error::new_spanned(
                            &name,
                            "derived into must be a valid type.",
                        )
                        .into());
                    }
                };

                let derived = DerivedFieldMetadata {
                    ident: name,
                    into,
                    owned: derived.owned,
                    with: derived.with.clone(),
                };

                processed_fields.push(SimpleObjectFieldGenerator {
                    field,
                    derived: Some(derived),
                })
            }
        }
    }

    let mut names = Names::of("a field");
    for SimpleObjectFieldGenerator { field, derived } in &processed_fields {
        if (field.skip || field.skip_output) && derived.is_none() {
            continue;
        }

        let base_ident = match &field.ident {
            Some(ident) => ident,
            None => return Err(Error::new_spanned(ident, "All fields must be named.").into()),
        };

        let ident = if let Some(derived) = derived {
            &derived.ident
        } else {
            base_ident
        };

        let field_name = field.name.clone().unwrap_or_else(|| {
            object_args
                .rename_fields
                .rename(ident.unraw().to_string(), RenameTarget::Field)
        });
        if !field.flatten {
            names.add(&field_name, ident)?;
        }
        let ty = if let Some(derived) = derived {
            &derived.into
        } else {
            &field.ty
        };

        let owned = if let Some(derived) = derived {
            derived.owned.unwrap_or(field.owned)
        } else {
            field.owned
        };

        let entry = Field {
            name: &field_name,
            deprecation: &field.deprecation,
            cache_control: &field.cache_control,
            external: field.external,
            requires: field.requires.as_deref(),
            provides: field.provides.as_deref(),
            visible: &field.visible,
            shareable: field.shareable,
            inaccessible: field.inaccessible,
            tags: &field.tags,
            override_from: field.override_from.as_deref(),
            requires_scopes: &field.requires_scopes,
        };
        // What a field costs only matters to a query.
        let complexity = field.complexity.as_ref().filter(|_| mode == Mode::Full);
        if tabled && (field.flatten || !field.directives.is_empty() || complexity.is_some()) {
            return Ok(None);
        }
        if let Some(fields) = &mut static_fields {
            let desc = static_desc::doc_literal(&field.attrs)
                .ok()
                .and_then(|description| {
                    let ty = static_desc::static_type(ty, Some(&self_type))?;
                    static_desc::field(&crate_name, &entry, &ty, description.as_deref(), &[])
                });
            match desc {
                Some(desc) => fields.push(desc),
                None => return Ok(None),
            }
        }

        if !tabled {
            schema_fields.push(if field.flatten {
                register_flattened(&crate_name, &quote!(#ty), false)
            } else {
                entry.register(
                    &crate_name,
                    ty,
                    FieldCode {
                        description: get_rustdoc(&field.attrs)?,
                        complexity: gen_complexity(complexity, &[], None)?,
                        directives: &gen_directive_calls(
                            &crate_name,
                            &field.directives,
                            TypeDirectiveLocation::FieldDefinition,
                        ),
                        ..FieldCode::default()
                    },
                )
            });
        }

        let guard = field.guard.as_ref().or(object_args.guard.as_ref());

        let with_function = derived.as_ref().and_then(|x| x.with.as_ref());

        let mut block = match !owned {
            true => quote! {
                &self.#base_ident
            },
            false => quote! {
                ::std::clone::Clone::clone(&self.#base_ident)
            },
        };

        block = match (derived, with_function) {
            (Some(_), Some(with)) => quote! {
                #with(#block)
            },
            (Some(_), None) => quote! {
                ::std::convert::Into::into(#block)
            },
            (_, _) => block,
        };

        let vis = &field.vis;
        let ty = match !owned {
            true => quote! { &#ty },
            false => quote! { #ty },
        };

        if !field.flatten {
            // Only on request: the executor never calls getters, and each is a
            // function for the compiler to check. Interfaces call them on the
            // types implementing them. A plain function returning a ready
            // future, called the same way as an `async fn`.
            if object_args.getters && mode == Mode::Full {
                getters.push(quote! {
                 #[inline]
                 #[allow(missing_docs)]
                 #vis fn #ident(&self, ctx: &#crate_name::Context<'_>) -> ::std::future::Ready<#crate_name::Result<#ty>> {
                     ::std::future::ready(::std::result::Result::Ok(#block))
                 }
                });
            }

            if owned || derived.is_some() {
                let value = if derived.is_some() {
                    quote!({ let value: #ty = #block; value })
                } else {
                    block
                };
                table.make(field_name, value, guard);
            } else {
                table.hold(field_name, block, guard);
            }
        } else {
            let part = quote!(&self.#base_ident);
            match guard {
                Some(guard) => table.guarded_part(part, guard),
                None => table.part(part),
            }
        }
    }

    if !object_args.fake && table.is_empty() {
        return Err(Error::new_spanned(
            ident,
            "A GraphQL Object type must define one or more fields.",
        )
        .into());
    }

    let keys = match &object_args.resolvability {
        Resolvability::Resolvable => None,
        Resolvability::Unresolvable { key: Some(key) } => Some(key.clone()),
        Resolvability::Unresolvable { key: None } => Some(
            processed_fields
                .iter()
                .filter(|g| !g.field.skip && !g.field.skip_output)
                .map(|generator| {
                    let ident = if let Some(derived) = &generator.derived {
                        &derived.ident
                    } else {
                        generator.field.ident.as_ref().unwrap()
                    };
                    generator.field.name.clone().unwrap_or_else(|| {
                        object_args
                            .rename_fields
                            .rename(ident.unraw().to_string(), RenameTarget::Field)
                    })
                })
                .reduce(|mut keys, key| {
                    keys.push(' ');
                    keys.push_str(&key);
                    keys
                })
                .unwrap(),
        ),
    };
    let object = Object {
        cache_control: &object_args.cache_control,
        extends: object_args.extends,
        shareable: object_args.shareable,
        resolvable: matches!(object_args.resolvability, Resolvability::Resolvable),
        keys,
        visible: &object_args.visible,
        inaccessible: object_args.inaccessible,
        interface_object: object_args.interface_object,
        tags: &object_args.tags,
        requires_scopes: &object_args.requires_scopes,
    };
    // A derive macro does not see the other derives of its type, so the compiler
    // has to say it if nothing reads what is only for input.
    let for_input = s
        .fields
        .iter()
        .find(|field| field.is_for_input() && !(field.skip || field.skip_input))
        .and_then(|field| field.ident.as_ref());
    let field_count = schema_fields.len();
    let desc = get_rustdoc(&object_args.attrs)?.map(|docs| some_text(Some(&docs)));
    let object_builder = object.build(&crate_name, desc, &object_directives);

    let mut concat_complex_fields = quote!();
    let mut add_complex_fields = quote!();
    if object_args.complex {
        concat_complex_fields = quote! {
            let more = <Self as #crate_name::ComplexObject>::fields(registry);
            registry.join_fields(&mut fields, more);
        };
        // There the fields are borrowed already.
        add_complex_fields = quote! {
            let more = <Self as #crate_name::ComplexObject>::fields(registry);
            registry.join_fields(fields, more);
        };
    }

    let name = object_name(&crate_name, object_args.name_type, &type_name);
    // Only an object with a resolver for many objects at once is asked for its
    // type, and those resolvers are all in the `ComplexObject` impl.
    let as_any = |generics: bool| {
        (object_args.complex && !object_args.serial && !generics).then(|| {
            quote! {
                fn as_any(&self) -> ::std::option::Option<&dyn ::std::any::Any> {
                    ::std::option::Option::Some(self)
                }
            }
        })
    };

    let static_desc = static_fields.and_then(|fields| {
        let description = static_desc::doc_literal(&object_args.attrs).ok()?;
        let complex = object_args
            .complex
            .then(|| quote!(<#ident as #crate_name::ComplexObject>::FIELD_LIST));
        let desc = static_desc::object(
            &crate_name,
            &type_name,
            description.as_deref(),
            &object,
            &fields,
            complex,
        )?;
        Some(static_desc::type_ref_const(
            &crate_name,
            &ident.to_string(),
            desc,
        ))
    });
    if tabled && static_desc.is_none() {
        return Ok(None);
    }
    let type_ref = static_desc::object_ref(&crate_name);
    let type_info = static_desc::type_info(
        &crate_name,
        mode,
        quote!(OutputType),
        &gql_typename,
        static_desc,
        || {
            quote! {
                #type_ref

                fn create_type_info(registry: &mut #crate_name::registry::Registry) -> #crate_name::registry::Text {
                    registry.create_output_type::<Self, _>(#crate_name::registry::MetaTypeId::Object, |registry| {
                        #crate_name::registry::ObjectBuilder::new(
                            #gql_typename,
                            {
                                let mut fields = #crate_name::hash::map_for(#field_count);
                                #(#schema_fields)*
                                #concat_complex_fields
                                fields
                            },
                        )
                        #object_builder
                        .build()
                    })
                }
            }
        },
    );

    let expanded = if object_args.concretes.is_empty() {
        let as_any = as_any(!object_args.generics.params.is_empty());
        let impls = ObjectImpl {
            crate_name: &crate_name,
            generics: quote!(#impl_generics),
            ty: quote!(#ident #ty_generics),
            where_clause: quote!(#where_clause),
            name,
            serial: object_args.serial,
            complex: object_args.complex,
            is_dyn: false,
            methods: quote!(#as_any),
        }
        .generate(&table);
        let getters = (!getters.is_empty()).then(|| {
            quote! {
                #[allow(clippy::all, clippy::pedantic)]
                impl #impl_generics #ident #ty_generics #where_clause {
                    #(#getters)*
                }
            }
        });
        let assertion = for_input.map(|field| {
            let ident = Ident::new(&ident.to_string(), field.span());
            assert_also_input(
                &crate_name,
                &quote!(#impl_generics),
                &quote!(#ident #ty_generics),
                &quote!(#where_clause),
            )
        });
        quote! {
            #getters

            #assertion

            #impls

            #[allow(clippy::all, clippy::pedantic)]
            impl #impl_generics #crate_name::OutputType for #ident #ty_generics #where_clause {
                #type_info
            }
        }
    } else {
        let mut code = Vec::new();

        let lifetimes: Vec<_> = object_args.generics.lifetimes().collect();

        let type_lifetimes = if !lifetimes.is_empty() {
            Some(quote!(#(#lifetimes,)*))
        } else {
            None
        };

        code.push(quote! {
            impl #impl_generics #ident #ty_generics #where_clause {
                #(#getters)*

                fn __internal_create_type_info_simple_object(
                    registry: &mut #crate_name::registry::Registry,
                    name: &'static ::std::primitive::str,
                    add_complex: fn(
                        &mut #crate_name::registry::Registry,
                        &mut #crate_name::hash::IndexMap<#crate_name::registry::Text, #crate_name::registry::MetaField>,
                    ),
                ) -> #crate_name::registry::Text where Self: #crate_name::OutputType {
                    registry.create_output_type::<Self, _>(#crate_name::registry::MetaTypeId::Object, |registry| {
                        #crate_name::registry::ObjectBuilder::new(
                            ::std::borrow::Cow::Borrowed(name),
                            {
                                let mut fields = #crate_name::hash::map_for(#field_count);
                                #(#schema_fields)*
                                add_complex(registry, &mut fields);
                                fields
                            },
                        )
                        #object_builder
                        .build()
                    })
                }
            }
        });

        for concrete in &object_args.concretes {
            let gql_typename = &concrete.name;
            let params = &concrete.params.0;
            let concrete_type = quote! { #ident<#type_lifetimes #(#params),*> };

            let def_bounds = if !lifetimes.is_empty() || !concrete.bounds.0.is_empty() {
                let bounds = lifetimes
                    .iter()
                    .map(|l| quote!(#l))
                    .chain(concrete.bounds.0.iter().map(|b| quote!(#b)));
                Some(quote!(<#(#bounds),*>))
            } else {
                None
            };

            if for_input.is_some() {
                code.push(assert_also_input(
                    &crate_name,
                    &quote!(#def_bounds),
                    &concrete_type,
                    &TokenStream::new(),
                ));
            }

            let as_any = as_any(def_bounds.is_some());
            let impls = ObjectImpl {
                crate_name: &crate_name,
                generics: quote!(#def_bounds),
                ty: concrete_type.clone(),
                where_clause: TokenStream::new(),
                name: quote!(Static(#gql_typename)),
                serial: object_args.serial,
                complex: object_args.complex,
                is_dyn: false,
                methods: quote!(#as_any),
            }
            .generate(&table);
            let expanded = quote! {
                #impls

                #[allow(clippy::all, clippy::pedantic)]
                impl #def_bounds #crate_name::OutputType for #concrete_type {
                    #type_ref

                    fn type_name() -> ::std::borrow::Cow<'static, ::std::primitive::str> {
                        ::std::borrow::Cow::Borrowed(#gql_typename)
                    }

                    fn create_type_info(registry: &mut #crate_name::registry::Registry) -> #crate_name::registry::Text {
                        Self::__internal_create_type_info_simple_object(registry, #gql_typename, |registry, fields| {
                            #add_complex_fields
                        })
                    }
                }
            };
            code.push(expanded);
        }

        quote!(#(#code)*)
    };

    Ok(Some(expanded))
}
