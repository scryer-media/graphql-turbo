// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::str::FromStr;

use crate::attrs::Data;
use proc_macro2::TokenStream;
use quote::{ToTokens, quote};
use syn::{Error, Ident, Path, Type, ext::IdentExt};

use crate::{
    Mode,
    args::{
        self, RenameRuleExt, RenameTarget, Resolvability, SimpleObjectField, TypeDirectiveLocation,
        Unshared,
    },
    assertion::{Also, Derived},
    code::code,
    entry::{Field, FieldCode, Object},
    resolver::{mark_unshared, register_flattened, register_part},
    static_desc::{self, FieldTable},
    table::{FieldGuard, Held, ObjectImpl, Table, held_entries, object_name, where_self},
    utils::{
        GeneratorResult, Named, Names, description_if_any, gen_complexity, gen_directive_calls,
        get_crate_path, get_rustdoc, type_name_of,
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
    let mut expanded = static_desc::table_or_code(|tabled| expand(object_args, mode, tabled))?;
    let derived = Derived {
        crate_path: &object_args.crate_path,
        internal: object_args.internal,
        ident: &object_args.ident,
        generics: &object_args.generics,
        concretes: &object_args.concretes,
    };
    expanded.extend(derived.assert_also(Also::Input, object_args.for_input()));
    if object_args.complex {
        let crate_name = get_crate_path(&object_args.crate_path, object_args.internal);
        let ident = &object_args.ident;
        let (impl_generics, ty_generics, where_clause) = object_args.generics.split_for_impl();
        expanded.extend(quote! {
            impl #impl_generics #crate_name::__private::HasComplex for #ident #ty_generics #where_clause {}
        });
    }
    Ok(expanded)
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
    )?;
    let type_name = object_args
        .name
        .clone()
        .unwrap_or_else(|| RenameTarget::Type.rename(ident.to_string()));
    let gql_typename = type_name_of(
        &crate_name,
        Named::ty(object_args.internal),
        object_args.name_type,
        &type_name,
        ident,
    )?;

    let s = match &object_args.data {
        Data::Struct(e) => e,
        _ => {
            return Err(
                Error::new_spanned(ident, "SimpleObject can only be applied to a struct.").into(),
            );
        }
    };
    let mut getters = Vec::new();
    let mut table = Table::new(&crate_name, mode);
    table.guard_object(object_args.guard.as_ref());
    let mut schema_fields = Vec::new();
    let mut empty_description = false;

    let mut processed_fields: Vec<SimpleObjectFieldGenerator> = vec![];

    // The table of the fields, `None` once something needs code.
    let mut static_fields = Some(Vec::new());
    if tabled
        && !(object_args.generics.params.is_empty()
            && object_args.concretes.is_empty()
            && !object_args.name_type
            && object_args.directives.is_empty())
    {
        return Ok(None);
    }

    // All that is needed then is the table.
    let only_table = tabled && mode == Mode::SchemaOnly;

    // Before processing the fields, we generate the derived fields
    for field in &s.fields {
        processed_fields.push(SimpleObjectFieldGenerator {
            field,
            derived: None,
        });

        for derived in &field.derived {
            let name = &derived.name;
            let into = TokenStream::from_str(&derived.into)
                .map_err(Error::from)
                .and_then(syn::parse2::<Type>)
                .map_err(|_| Error::new_spanned(name, "derived into must be a valid type."))?;
            processed_fields.push(SimpleObjectFieldGenerator {
                field,
                derived: Some(DerivedFieldMetadata {
                    ident: name.clone(),
                    into,
                    owned: derived.owned,
                    with: derived.with.clone(),
                }),
            })
        }
    }

    // As `Table::part` tells them apart.
    let is_guarded = |field: &args::SimpleObjectField| {
        field.guard.is_some() || (object_args.guard.is_some() && !field.skip_object_guard)
    };
    let has_guarded_part = (s.fields.iter()).any(|field| field.flatten && is_guarded(field));

    let mut names = Names::of(Named::Field);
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
        let ty: &dyn ToTokens = if let Some(derived) = derived {
            &derived.into
        } else {
            &field.ty
        };

        let owned = if let Some(derived) = derived {
            derived.owned.unwrap_or(field.owned)
        } else {
            field.owned
        };

        let unshared = field
            .unshared
            .marks(object_args.unshared, is_guarded(field), mode);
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
            shared: false,
            unshared,
            federation: field.federation(),
        };
        entry
            .federation
            .check(field.ident.as_ref(), &field.override_from)?;
        if field.flatten {
            entry.federation.refuse(ident, "A flattened field")?;
        }
        // What a field costs only matters to a query.
        let complexity = field.complexity.as_ref().filter(|_| mode == Mode::Full);
        let in_code = field.flatten || !field.directives.is_empty() || complexity.is_some();
        // The type, the description and the rest.
        let parts = (|| {
            let description = static_desc::doc_literal(&field.attrs).ok()?;
            let ty = if tabled {
                static_desc::static_type(ty, Some(&object_args.ident))?
            } else {
                quote!(#ty)
            };
            let extra = if only_table {
                None
            } else {
                static_desc::field_extra(&crate_name, &entry)?
            };
            Some((ty, description, extra))
        })();
        let desc = parts
            .as_ref()
            .filter(|_| !in_code)
            .and_then(|(ty, description, _)| {
                static_desc::field(&crate_name, &entry, ty, description.as_deref(), &[])
            });
        match (desc, &mut static_fields) {
            (Some(desc), Some(fields)) => fields.push(desc),
            (None, _) if tabled => return Ok(None),
            (None, _) => static_fields = None,
            (Some(_), None) => {}
        }
        if only_table {
            continue;
        }
        let (described, extra) = match parts {
            Some((_, description, extra)) => (description, extra),
            None => (None, None),
        };
        // An empty description is not in the table of the object's own fields.
        empty_description |= described.as_deref() == Some("");

        if !tabled {
            schema_fields.push(if field.flatten {
                match has_guarded_part && !is_guarded(field) {
                    true => register_part(&crate_name, &quote!(#ty), unshared),
                    false => register_flattened(&crate_name, &quote!(#ty), false, unshared),
                }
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
                        )?,
                        ..FieldCode::default()
                    },
                )
            });
        }

        let guards = FieldGuard {
            guard: field.guard.as_ref(),
            skip_object_guard: field.skip_object_guard,
        };

        let with_function = derived.as_ref().and_then(|x| x.with.as_ref());

        let mut block = match !owned {
            true => quote! {
                &self.#base_ident
            },
            false => code! {[base_ident]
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
                getters.push(code! {[vis, ident, crate_name, ty, block]
                 #[doc = "The value of the field."]
                 #[inline]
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
                table.make(field_name, value, guards);
            } else {
                let held = Held {
                    field: base_ident.clone(),
                    at: field.ty.span(),
                    name: field_name,
                    description: described.unwrap_or_default(),
                    extra,
                };
                table.hold(held, guards);
            }
        } else {
            table.part(quote!(&self.#base_ident), guards);
        }
    }

    let has_table = static_fields
        .as_ref()
        .is_some_and(|fields| !fields.is_empty());
    if table.is_empty() && !has_table {
        return Err(Error::new_spanned(
            ident,
            "A GraphQL Object type must define one or more fields.",
        )
        .into());
    }

    let own_getters = |getters: &[TokenStream]| {
        (!getters.is_empty()).then(|| {
            code! {[impl_generics, ident, ty_generics, where_clause; getters]
                impl #impl_generics #ident #ty_generics #where_clause {
                    #(#getters)*
                }
            }
        })
    };

    let keys = match &object_args.resolvability {
        Resolvability::Resolvable => None,
        Resolvability::Unresolvable { key: Some(key) } => Some(key.clone()),
        Resolvability::Unresolvable { key: None } => {
            let mut names = Vec::new();
            for generator in &processed_fields {
                if generator.field.skip || generator.field.skip_output {
                    continue;
                }
                let derived = generator.derived.as_ref().map(|derived| &derived.ident);
                let ident = derived.or(generator.field.ident.as_ref());
                let name = generator.field.name.clone().or_else(|| {
                    let ident = ident?.unraw().to_string();
                    Some(object_args.rename_fields.rename(ident, RenameTarget::Field))
                });
                names.extend(name);
            }
            Some(names.join(" "))
        }
    };
    // The guard of the struct is asked before the fields of its `ComplexObject` as well.
    let is_guarded = object_args.guard.is_some();
    let mark = (object_args.unshared).marks(Unshared(false), is_guarded, mode);
    let complex_unshared = mark.filter(|_| object_args.complex);
    let object = Object {
        cache_control: &object_args.cache_control,
        extends: object_args.extends,
        shareable: object_args.shareable,
        resolvable: matches!(object_args.resolvability, Resolvability::Resolvable),
        keys,
        visible: &object_args.visible,
        inaccessible: object_args.inaccessible,
        interface_object: object_args.interface_object,
        subscription: false,
        tags: &object_args.tags,
        requires_scopes: &object_args.requires_scopes,
        complex_unshared,
        federation: object_args.federation(),
    };
    let complex = object_args
        .complex
        .then(|| quote!(<#ident as #crate_name::__private::ComplexObject>::FIELD_LIST));
    if only_table && let Some(fields) = &static_fields {
        let Ok(description) = static_desc::doc_literal(&object_args.attrs) else {
            return Ok(None);
        };
        let desc = static_desc::object_desc(
            &crate_name,
            [&ident.to_string(), &type_name],
            description.as_deref(),
            &object,
            &static_desc::described(&crate_name, fields),
            complex.clone(),
        );
        let Some(desc) = desc else {
            return Ok(None);
        };
        if let Some(object) = desc.by_library(&crate_name, "__object", ident, None) {
            return Ok(Some(object));
        }
    }
    let field_count = schema_fields.len();
    let desc = description_if_any(&object_args.attrs)?;
    let object_builder = object.build(&crate_name, desc, &object_directives);

    let mut concat_complex_fields = quote!();
    let mut add_complex_fields = quote!();
    if object_args.complex {
        let mark = complex_unshared.map(|mark| mark_unshared(&crate_name, mark));
        concat_complex_fields = code! {[crate_name, mark]
            let more = <Self as #crate_name::__private::ComplexObject>::fields(registry);
            #mark
            registry.join_fields(&mut fields, more);
        };
        // There the fields are borrowed already.
        add_complex_fields = code! {[crate_name, mark]
            let more = <Self as #crate_name::__private::ComplexObject>::fields(registry);
            #mark
            registry.join_fields(fields, more);
        };
    }

    let name = object_name(&crate_name, object_args.name_type, &type_name);
    // Only an object with a resolver for many objects at once is asked for its
    // type, and those resolvers are all in the `ComplexObject` impl.
    let as_any = |generics: bool| {
        (object_args.complex && !generics).then(|| {
            code! {[]
                fn as_any(&self) -> ::std::option::Option<&dyn ::std::any::Any> {
                    ::std::option::Option::Some(self)
                }
            }
        })
    };

    // The object's own fields are described once, where it says how it has them.
    let fields = static_fields.map(|fields| {
        if mode == Mode::Full && table.only_holds() && !table.is_empty() && !empty_description {
            let entries = if tabled {
                held_entries(&crate_name, &quote!(#ident))
            } else {
                held_entries(&crate_name, &quote!(Self))
            };
            FieldTable::Other(quote!(#crate_name::__private::ObjectFields::Held(#entries)))
        } else {
            static_desc::described(&crate_name, &fields)
        }
    });
    let map = match &fields {
        Some(fields) => quote!(registry.described_fields(const { #fields })),
        None => code!([crate_name, field_count; schema_fields] {
            let mut fields = #crate_name::__private::map_for(#field_count);
            #(#schema_fields)*
            fields
        }),
    };
    let one_table = tabled
        && table.is_plain()
        && !empty_description
        && !(object_args.complex || object_args.serial)
        && object_args.concretes.is_empty()
        && object_args.generics.params.is_empty();
    if one_table {
        let description = static_desc::doc_literal(&object_args.attrs).unwrap_or_default();
        let whole = static_desc::object_desc(
            &crate_name,
            [&ident.to_string(), &type_name],
            description.as_deref(),
            &object,
            &FieldTable::Other(TokenStream::new()),
            None,
        )
        .and_then(|desc| table.whole(object_args.internal, ident, &desc));
        if let Some(object) = whole {
            let getters = own_getters(&getters);
            return Ok(Some(quote!(#getters #object)));
        }
    }
    let static_desc = fields.as_ref().filter(|_| tabled).and_then(|fields| {
        let description = static_desc::doc_literal(&object_args.attrs).ok()?;
        static_desc::object(
            &crate_name,
            [&ident.to_string(), &type_name],
            description.as_deref(),
            &object,
            fields,
            complex.clone(),
        )
    });
    if tabled && static_desc.is_none() {
        return Ok(None);
    }
    let type_ref = static_desc::object_ref(&crate_name);
    let type_info = static_desc::type_info(&gql_typename, static_desc, || {
        code! {[type_ref, crate_name, gql_typename, map, concat_complex_fields, object_builder]
            #type_ref

            fn create_type_info(registry: &mut #crate_name::__private::Registry) -> #crate_name::__private::Text {
                registry.create_output_type::<Self, _>(#crate_name::__private::MetaTypeId::Object, |registry| {
                    #crate_name::__private::ObjectBuilder::new(
                        #gql_typename,
                        {
                            let mut fields = #map;
                            #concat_complex_fields
                            fields
                        },
                    )
                    #object_builder
                    .build()
                })
            }
        }
    });

    let held_fields = table.fields(
        object_args.internal,
        [
            quote!(#impl_generics),
            quote!(#ident #ty_generics),
            where_self(
                where_clause,
                (!object_args.concretes.is_empty()).then(|| quote!(#crate_name::OutputType)),
            ),
        ],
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
            tabled,
            methods: quote!(#as_any),
        }
        .generate(&table);
        let getters = own_getters(&getters);
        code! {[getters, held_fields, impls, impl_generics, crate_name, ident, ty_generics, where_clause, type_info]
            #getters


            #held_fields

            #impls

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

        // The fields are in a table with the type's parameters. Each concrete type has
        // one of its own around it, unless it has parameters as well.
        let desc_of = |name: &str, concrete: &args::ConcreteType, ty: &TokenStream| {
            fields.as_ref()?;
            if !object_args.directives.is_empty() || !concrete.bounds.0.is_empty() {
                return None;
            }
            let description = static_desc::doc_literal(&object_args.attrs).ok()?;
            let complex = object_args
                .complex
                .then(|| quote!(<#ty as #crate_name::__private::ComplexObject>::FIELD_LIST));
            static_desc::object(
                &crate_name,
                [&static_desc::rust_name(ty), name],
                description.as_deref(),
                &object,
                &FieldTable::Other(quote!(<#ty>::__INTERNAL_OBJECT_FIELDS)),
                complex,
            )
        };
        let has_table = |concrete: &args::ConcreteType| {
            lifetimes.is_empty() && desc_of("", concrete, &quote!(#ident)).is_some()
        };
        if object_args.concretes.iter().any(has_table) {
            let where_clause = where_self(where_clause, Some(quote!(#crate_name::OutputType)));
            code.push(code! {[impl_generics, ident, ty_generics, where_clause, crate_name, fields]
                impl #impl_generics #ident #ty_generics #where_clause {
                    const __INTERNAL_OBJECT_FIELDS: #crate_name::__private::ObjectFields = #fields;
                }
            });
        }
        let create = (!object_args.concretes.iter().all(has_table)).then(|| {
            code! {[crate_name, map, object_builder]
                fn __internal_create_type_info_simple_object(
                    registry: &mut #crate_name::__private::Registry,
                    name: &'static ::std::primitive::str,
                    add_complex: fn(
                        &mut #crate_name::__private::Registry,
                        &mut #crate_name::hash::IndexMap<#crate_name::__private::Text, #crate_name::__private::MetaField>,
                    ),
                ) -> #crate_name::__private::Text where Self: #crate_name::OutputType {
                    registry.create_output_type::<Self, _>(#crate_name::__private::MetaTypeId::Object, |registry| {
                        #crate_name::__private::ObjectBuilder::new(
                            ::std::borrow::Cow::Borrowed(name),
                            {
                                let mut fields = #map;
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
        code.push(
            code! {[held_fields, impl_generics, ident, ty_generics, where_clause, create; getters]
                #held_fields

                impl #impl_generics #ident #ty_generics #where_clause {
                    #(#getters)*

                    #create
                }
            },
        );

        for concrete in &object_args.concretes {
            let gql_typename = &concrete.name;
            Named::Type.check(gql_typename, ident)?;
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

            let as_any = as_any(def_bounds.is_some());
            let desc = has_table(concrete)
                .then(|| desc_of(gql_typename, concrete, &concrete_type))
                .flatten();
            let impls = ObjectImpl {
                crate_name: &crate_name,
                generics: quote!(#def_bounds),
                ty: concrete_type.clone(),
                where_clause: TokenStream::new(),
                name: quote!(Static(#gql_typename)),
                serial: object_args.serial,
                complex: object_args.complex,
                is_dyn: false,
                tabled: desc.is_some(),
                methods: quote!(#as_any),
            }
            .generate(&table);
            let name = quote!(::std::borrow::Cow::Borrowed(#gql_typename));
            let type_info = static_desc::type_info(&name, desc, || {
                code! {[type_ref, crate_name, gql_typename, add_complex_fields]
                    #type_ref

                    fn create_type_info(registry: &mut #crate_name::__private::Registry) -> #crate_name::__private::Text {
                        Self::__internal_create_type_info_simple_object(registry, #gql_typename, |registry, fields| {
                            #add_complex_fields
                        })
                    }
                }
            });
            let expanded = code! {[impls, def_bounds, crate_name, concrete_type, type_info]
                #impls

                impl #def_bounds #crate_name::OutputType for #concrete_type {
                    #type_info
                }
            };
            code.push(expanded);
        }

        quote!(#(#code)*)
    };

    Ok(Some(expanded))
}
