use std::str::FromStr;

use crate::attrs::Data;
use proc_macro2::TokenStream;
use quote::{ToTokens, quote};
use syn::{Error, Ident, Path, Type, ext::IdentExt};

use crate::{
    Mode,
    args::{
        self, RenameRuleExt, RenameTarget, Resolvability, SimpleObjectField, TypeDirectiveLocation,
    },
    assertion::assert_also_input,
    code::code,
    entry::{Field, FieldCode, Object},
    resolver::register_flattened,
    static_desc::{self, FieldTable},
    table::{Held, ObjectImpl, Table, held_entries, object_name, where_self},
    utils::{
        GeneratorResult, gen_complexity, gen_directive_calls, get_crate_path, get_rustdoc,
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
                register_flattened(&crate_name, &quote!(#ty))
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
                let held = Held {
                    field: base_ident.clone(),
                    name: field_name,
                    description: described.unwrap_or_default(),
                    extra,
                };
                table.hold(held, guard);
            }
        } else {
            let part = quote!(&self.#base_ident);
            match guard {
                Some(guard) => table.guarded_part(part, guard),
                None => table.part(part),
            }
        }
    }

    let has_table = static_fields
        .as_ref()
        .is_some_and(|fields| !fields.is_empty());
    if !object_args.fake && table.is_empty() && !has_table {
        return Err(Error::new_spanned(
            ident,
            "A GraphQL Object type must define one or more fields.",
        )
        .into());
    }

    let own_getters = |getters: &[TokenStream]| {
        (!getters.is_empty()).then(|| {
            code! {[impl_generics, ident, ty_generics, where_clause; getters]
                #[allow(clippy::all, clippy::pedantic)]
                impl #impl_generics #ident #ty_generics #where_clause {
                    #(#getters)*
                }
            }
        })
    };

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
        subscription: false,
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
    let assertion = for_input.map(|field| {
        let ident = Ident::new(&ident.to_string(), field.span());
        assert_also_input(
            &crate_name,
            &quote!(#impl_generics),
            &quote!(#ident #ty_generics),
            &quote!(#where_clause),
        )
    });
    let complex = object_args
        .complex
        .then(|| quote!(<#ident as #crate_name::ComplexObject>::FIELD_LIST));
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
        if let Some(object) = desc.from_library(&crate_name, "__object", ident, None) {
            return Ok(Some(quote!(#object #assertion)));
        }
    }
    let field_count = schema_fields.len();
    let desc = get_rustdoc(&object_args.attrs)?.map(|docs| some_text(Some(&docs)));
    let object_builder = object.build(&crate_name, desc, &object_directives);

    let mut concat_complex_fields = quote!();
    if object_args.complex {
        concat_complex_fields = code! {[crate_name]
            fields.extend(<Self as #crate_name::ComplexObject>::fields(registry));
        };
    }

    let name = object_name(&crate_name, object_args.name_type, &type_name);
    // Only an object with a resolver for many objects at once is asked for its
    // type, and those resolvers are all in the `ComplexObject` impl.
    let as_any = |generics: bool| {
        (object_args.complex && !object_args.serial && !generics).then(|| {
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
            FieldTable::Other(quote!(#crate_name::registry::ObjectFields::Held(#entries)))
        } else {
            static_desc::described(&crate_name, &fields)
        }
    });
    let map = match &fields {
        Some(fields) => quote!(registry.described_fields(const { #fields })),
        None => code!([crate_name, field_count; schema_fields] {
            let mut fields = #crate_name::hash::map_for(#field_count);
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
            return Ok(Some(quote!(#getters #assertion #object)));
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

            fn create_type_info(registry: &mut #crate_name::registry::Registry) -> #crate_name::registry::Text {
                registry.create_output_type::<Self, _>(#crate_name::registry::MetaTypeId::Object, |registry| {
                    #crate_name::registry::ObjectBuilder::new(
                        #gql_typename,
                        {
                            #[allow(unused_mut)]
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
        code! {[getters, assertion, held_fields, impls, impl_generics, crate_name, ident, ty_generics, where_clause, type_info]
            #getters

            #assertion

            #held_fields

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
                .then(|| quote!(<#ty as #crate_name::ComplexObject>::FIELD_LIST));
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
                    const __INTERNAL_OBJECT_FIELDS: #crate_name::registry::ObjectFields = #fields;
                }
            });
        }
        let create = (!object_args.concretes.iter().all(has_table)).then(|| {
            code! {[crate_name, map, object_builder]
                fn __internal_create_type_info_simple_object(
                    registry: &mut #crate_name::registry::Registry,
                    name: &'static str,
                    add_complex: fn(
                        &mut #crate_name::registry::Registry,
                        &mut #crate_name::hash::IndexMap<#crate_name::registry::Text, #crate_name::registry::MetaField>,
                    ),
                ) -> #crate_name::registry::Text where Self: #crate_name::OutputType {
                    registry.create_output_type::<Self, _>(#crate_name::registry::MetaTypeId::Object, |registry| {
                        #crate_name::registry::ObjectBuilder::new(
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
                code! {[type_ref, crate_name, gql_typename, concat_complex_fields]
                    #type_ref

                    fn create_type_info(registry: &mut #crate_name::registry::Registry) -> #crate_name::registry::Text {
                        Self::__internal_create_type_info_simple_object(registry, #gql_typename, |registry, fields| {
                            #concat_complex_fields
                        })
                    }
                }
            });
            let expanded = code! {[impls, def_bounds, crate_name, concrete_type, type_info]
                #impls

                #[allow(clippy::all, clippy::pedantic)]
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
