// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use super::{MetaField, MetaInputValue, MetaType, MetaTypeName, Registry, SchemaError, Text};
use crate::{by_name::sort_map, hash::IndexMap};

/// Where a type is in [`Registry::types`].
///
/// It is there from when the schema is finished, as the types do not change any more
/// then. Before that a type is looked up by its name.
#[doc(hidden)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TypeIndex(u32);

impl Default for TypeIndex {
    fn default() -> Self {
        Self::UNKNOWN
    }
}

impl TypeIndex {
    const UNKNOWN: Self = Self(u32::MAX);
}

impl MetaField {
    /// The type of the field without the lists and non-nulls around it.
    #[inline]
    pub(crate) fn concrete_type<'a>(&self, registry: &'a Registry) -> Option<&'a MetaType> {
        registry.type_at(self.type_index, &self.ty)
    }
}

impl MetaInputValue {
    /// The type of the value without the lists and non-nulls around it.
    #[inline]
    pub(crate) fn concrete_type<'a>(&self, registry: &'a Registry) -> Option<&'a MetaType> {
        registry.type_at(self.type_index, &self.ty)
    }
}

impl Registry {
    #[inline]
    fn type_at(&self, at: TypeIndex, ty: &str) -> Option<&MetaType> {
        match self.types.get_index(at.0 as usize) {
            Some((_, ty)) => Some(ty),
            None => self.concrete_type_by_name(ty),
        }
    }

    /// Puts the types in the order of their names, which is the one that all who go
    /// over them see.
    pub(crate) fn sort_types(&mut self) {
        if !self.types.keys().is_sorted() {
            sort_map(&mut self.types);
            // It goes by where the types were.
            self.recent = Default::default();
        }
    }

    /// Checks the registry, to which nothing is added after this.
    ///
    /// # Errors
    ///
    /// Returns the first rule that the schema breaks.
    pub(crate) fn finish(&mut self) -> Result<(), SchemaError> {
        self.recent = Default::default();
        self.sort_types();
        self.index_types();
        self.check()?;
        self.inherit_secrets();
        self.find_cache_control();
        self.find_abstract_types();
        Ok(())
    }

    /// Tells each field, argument and input field where its type is.
    fn index_types(&mut self) {
        // They are in the types that are looked in, so that all are found first.
        let mut found = Vec::new();
        for directive in self.directives.values() {
            self.find_types(&directive.args, &mut found);
        }
        for ty in self.types.values() {
            if let MetaType::InputObject { input_fields, .. } = ty {
                self.find_types(input_fields, &mut found);
            }
            for field in ty.fields().into_iter().flat_map(IndexMap::values) {
                found.push(self.index_of(&field.ty));
                self.find_types(&field.args, &mut found);
            }
        }

        let mut found = found.into_iter();
        for directive in self.directives.values_mut() {
            put_types(&mut directive.args, &mut found);
        }
        for ty in self.types.values_mut() {
            match ty {
                MetaType::InputObject { input_fields, .. } => put_types(input_fields, &mut found),
                MetaType::Object { fields, .. } | MetaType::Interface { fields, .. } => {
                    for field in fields.values_mut() {
                        field.type_index = found.next().unwrap_or_default();
                        put_types(&mut field.args, &mut found);
                    }
                }
                MetaType::Scalar { .. } | MetaType::Union { .. } | MetaType::Enum { .. } => {}
            }
        }
    }

    fn find_types(&self, values: &IndexMap<Text, MetaInputValue>, found: &mut Vec<TypeIndex>) {
        found.extend(values.values().map(|value| self.index_of(&value.ty)));
    }

    fn index_of(&self, ty: &str) -> TypeIndex {
        self.types
            .get_index_of(MetaTypeName::concrete_typename(ty))
            .and_then(|at| u32::try_from(at).ok())
            .map_or(TypeIndex::UNKNOWN, TypeIndex)
    }
}

fn put_types(
    values: &mut IndexMap<Text, MetaInputValue>,
    found: &mut impl Iterator<Item = TypeIndex>,
) {
    for value in values.values_mut() {
        value.type_index = found.next().unwrap_or_default();
    }
}

#[cfg(all(test, feature = "resolvers"))]
mod tests {
    use super::*;
    use crate::*;

    #[derive(InputObject)]
    #[graphql(internal)]
    struct Zebra {
        ants: Option<Vec<Ant>>,
    }

    #[derive(InputObject)]
    #[graphql(internal)]
    struct Ant {
        legs: i32,
    }

    #[derive(SimpleObject)]
    #[graphql(internal)]
    struct Moth {
        wings: Vec<Option<i64>>,
    }

    struct Query;

    #[Object(internal)]
    impl Query {
        async fn moths(&self, _zebra: Zebra) -> Option<Vec<Moth>> {
            None
        }
    }

    /// Whether each knows the type that its name is of.
    fn check(registry: &Registry) {
        let name_of = |ty: Option<&MetaType>| ty.map(|ty| ty.name().to_string());
        let check = |at: TypeIndex, ty: &str| {
            assert_ne!(at, TypeIndex::UNKNOWN, "{ty}");
            let name = MetaTypeName::concrete_typename(ty);
            assert_eq!(name_of(registry.type_at(at, "")).as_deref(), Some(name));
        };
        for ty in registry.types.values() {
            for field in ty.fields().into_iter().flat_map(IndexMap::values) {
                check(field.type_index, &field.ty);
                for arg in field.args.values() {
                    check(arg.type_index, &arg.ty);
                }
            }
            if let MetaType::InputObject { input_fields, .. } = ty {
                for field in input_fields.values() {
                    check(field.type_index, &field.ty);
                }
            }
        }
        for directive in registry.directives.values() {
            for arg in directive.args.values() {
                check(arg.type_index, &arg.ty);
            }
        }
        assert!(registry.types.keys().is_sorted());
        assert!(registry.types.iter().all(|(name, ty)| name == ty.name()));
    }

    #[test]
    fn each_field_knows_its_type() {
        let schema = Schema::build(Query, EmptyMutation, EmptySubscription);
        // One that is added late, and is before the others.
        let schema = schema.register_input_type::<Aphid>().finish().unwrap();
        check(schema.registry());
        assert!(schema.registry().types.contains_key("Aphid"));
    }

    #[derive(InputObject)]
    #[graphql(internal)]
    struct Aphid {
        ant: Option<Ant>,
    }

    #[test]
    fn before_that_it_is_found_by_its_name() {
        let mut registry =
            Schema::<Query, EmptyMutation, EmptySubscription>::create_registry(Default::default());
        let ty = |registry: &Registry| {
            let field = registry.types["Query"].field_by_name("moths").unwrap();
            assert_eq!(field.concrete_type(registry).unwrap().name(), "Moth");
            field.type_index
        };
        assert_eq!(ty(&registry), TypeIndex::UNKNOWN);
        registry.finish().unwrap();
        assert_ne!(ty(&registry), TypeIndex::UNKNOWN);
    }

    #[cfg(feature = "dynamic-schema")]
    #[test]
    fn so_does_one_of_a_dynamic_schema() {
        use crate::dynamic::{Field, FieldFuture, InputObject, InputValue, Object, TypeRef};

        let field = |name| {
            Field::new(name, TypeRef::named_nn_list("Moth"), |_| {
                FieldFuture::Value(None)
            })
        };
        let moths = field("moths").argument(InputValue::new("zebra", TypeRef::named("Zebra")));
        let schema = dynamic::Schema::build("Query", None, None)
            .register(Object::new("Query").field(moths))
            .register(
                InputObject::new("Zebra").field(InputValue::new("next", TypeRef::named("Zebra"))),
            )
            .register(Object::new("Moth").field(field("others")))
            .finish()
            .unwrap();
        check(&schema.0.env.registry);
    }
}
