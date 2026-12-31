// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What the registry has for each type. A type is made with the builder of its kind
//! and read with the functions of [`MetaType`]. As in a row, its texts are borrowed from
//! its table and what few types have is in a box.

use std::borrow::Cow;

use super::{
    CacheControl, FederationDirective, MetaDirectiveInvocation, MetaEnumValue, MetaField,
    MetaInputValue, MetaVisibleFn, ScalarCheckFn, Text, federation, federation_directives::List,
};
#[cfg(feature = "resolvers")]
use super::{Context, is_visible};
use crate::hash::{IndexMap, IndexSet};

#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub enum MetaTypeId {
    Scalar,
    Object,
    Interface,
    Union,
    Enum,
    InputObject,
}

impl MetaTypeId {
    /// A type without a name or members, which stands for one that is being made.
    pub(super) fn placeholder(self, rust_typename: &'static str) -> MetaType {
        let mut ty = match self {
            MetaTypeId::Scalar => ScalarBuilder::new("").build(),
            MetaTypeId::Object => ObjectBuilder::new("", IndexMap::default()).build(),
            MetaTypeId::Interface => InterfaceBuilder::new("", IndexMap::default()).build(),
            MetaTypeId::Union => UnionBuilder::new("", IndexSet::default()).build(),
            MetaTypeId::Enum => EnumBuilder::new("", IndexMap::default()).build(),
            MetaTypeId::InputObject => InputObjectBuilder::new("", IndexMap::default()).build(),
        };
        ty.about_mut().rust_typename = Some(rust_typename);
        ty
    }
}

more! {
    /// What few types have.
    struct TypeMore for MetaTypeAbout {
        visible: Option<MetaVisibleFn> = None,
        inaccessible: bool = false,
        tags: Vec<Text> = Vec::new(),
        directive_invocations: Vec<MetaDirectiveInvocation> = Vec::new(),
        requires_scopes: Vec<Text> = Vec::new(),
        keys: Vec<Text> = Vec::new(),
        extends: bool = false,
        shareable: bool = false,
        resolvable: bool = true,
        interface_object: bool = false,
        specified_by_url: Option<Text> = None,
        federation: List<FederationDirective> = Cow::Borrowed(&[]),
    }
}

/// What a type of any kind has, for the functions of [`MetaType`] to read.
#[derive(Clone)]
pub struct MetaTypeAbout {
    name: Text,
    description: Option<Text>,
    rust_typename: Option<&'static str>,
    more: Option<Box<TypeMore>>,
}

impl MetaTypeAbout {
    fn new(name: Text) -> Self {
        Self {
            name,
            description: None,
            rust_typename: None,
            more: None,
        }
    }
}

/// Type metadata
#[derive(Clone)]
pub enum MetaType {
    /// Scalar
    ///
    /// Reference: <https://spec.graphql.org/September2026/#sec-Scalars>
    Scalar {
        about: MetaTypeAbout,
        /// Says why a value is not one of the scalar. Without it, any is.
        check: Option<ScalarCheckFn>,
    },
    /// Object
    ///
    /// Reference: <https://spec.graphql.org/September2026/#sec-Objects>
    Object {
        about: MetaTypeAbout,
        /// The fields of the object type
        fields: IndexMap<Text, MetaField>,
        /// Used to create HTTP `Cache-Control` header
        cache_control: CacheControl,
        /// Indicates whether it is a subscription object
        is_subscription: bool,
    },
    /// Interface
    ///
    /// Reference: <https://spec.graphql.org/September2026/#sec-Interfaces>
    Interface {
        about: MetaTypeAbout,
        /// The fields of the interface
        fields: IndexMap<Text, MetaField>,
        /// The object types that implement this interface
        possible_types: Box<IndexSet<Text>>,
    },
    /// Union
    ///
    /// Reference: <https://spec.graphql.org/September2026/#sec-Unions>
    Union {
        about: MetaTypeAbout,
        /// The object types that could be the union
        possible_types: IndexSet<Text>,
    },
    /// Enum
    ///
    /// Reference: <https://spec.graphql.org/September2026/#sec-Enums>
    Enum {
        about: MetaTypeAbout,
        /// The values of the enum
        enum_values: IndexMap<Text, MetaEnumValue>,
    },
    /// Input object
    ///
    /// Reference: <https://spec.graphql.org/September2026/#sec-Input-Objects>
    InputObject {
        about: MetaTypeAbout,
        /// The fields of the input object
        input_fields: IndexMap<Text, MetaInputValue>,
        /// Is the oneof input objects
        ///
        /// Reference: <https://github.com/graphql/graphql-spec/pull/825>
        oneof: bool,
    },
}

/// The builder of each kind of type, with what is said about a type of any kind and
/// what is said about that kind alone.
macro_rules! builders {
    ($(
        $(#[$attr:meta])*
        $Builder:ident($($arg:ident: $of:ty),*) => $Kind:ident { $($init:tt)* }
        $(, $part:ident: $ty:ty => $set:ident)*;
    )*) => {$(
        $(#[$attr])*
        #[derive(Clone)]
        pub struct $Builder(MetaType);

        impl $Builder {
            pub fn new(name: impl Into<Text> $(, $arg: $of)*) -> Self {
                let about = MetaTypeAbout::new(name.into());
                Self(MetaType::$Kind { about, $($init)* })
            }

            #[must_use]
            pub fn description(mut self, description: Option<Text>) -> Self {
                self.0.set_description(description);
                self
            }

            #[must_use]
            pub fn rust_typename(mut self, rust_typename: &'static str) -> Self {
                self.0.about_mut().rust_typename = Some(rust_typename);
                self
            }

            builders!(@set
                visible: Option<MetaVisibleFn> => set_visible,
                inaccessible: bool => set_inaccessible,
                tags: Vec<Text> => set_tags,
                directive_invocations: Vec<MetaDirectiveInvocation> => set_directive_invocations
                $(, $part: $ty => $set)*
            );

            #[doc(hidden)] // For the macros.
            #[must_use]
            pub fn federation(mut self, directives: List<FederationDirective>) -> Self {
                self.0.set_federation(directives);
                self
            }

            #[must_use]
            pub fn build(self) -> MetaType {
                self.0
            }
        }
    )*};
    (@set $($part:ident: $ty:ty => $set:ident),*) => {$(
        #[must_use]
        pub fn $part(mut self, $part: $ty) -> Self {
            self.0.$set($part);
            self
        }
    )*};
}

builders! {
    /// Makes a scalar.
    ScalarBuilder() => Scalar { check: None },
        specified_by_url: Option<Text> => set_specified_by_url,
        requires_scopes: Vec<Text> => set_requires_scopes;
    /// Makes an object.
    ObjectBuilder(fields: IndexMap<Text, MetaField>) => Object {
        fields,
        cache_control: CacheControl::default(),
        is_subscription: false,
    },
        extends: bool => set_extends,
        shareable: bool => set_shareable,
        resolvable: bool => set_resolvable,
        keys: Vec<Text> => set_keys,
        interface_object: bool => set_interface_object,
        requires_scopes: Vec<Text> => set_requires_scopes;
    /// Makes an interface.
    InterfaceBuilder(fields: IndexMap<Text, MetaField>) => Interface {
        fields,
        possible_types: Box::default(),
    },
        extends: bool => set_extends,
        keys: Vec<Text> => set_keys,
        requires_scopes: Vec<Text> => set_requires_scopes;
    /// Makes a union.
    UnionBuilder(possible_types: IndexSet<Text>) => Union { possible_types };
    /// Makes an enum.
    EnumBuilder(enum_values: IndexMap<Text, MetaEnumValue>) => Enum { enum_values },
        requires_scopes: Vec<Text> => set_requires_scopes;
    /// Makes an input object.
    InputObjectBuilder(input_fields: IndexMap<Text, MetaInputValue>) => InputObject {
        input_fields,
        oneof: false,
    };
}

/// All that the macros know of a scalar.
#[doc(hidden)]
pub struct ScalarParts {
    pub name: Text,
    pub description: Option<Text>,
    pub check: Option<ScalarCheckFn>,
    pub visible: Option<MetaVisibleFn>,
    pub inaccessible: bool,
    pub tags: Vec<Text>,
    pub specified_by_url: Option<Text>,
    pub directive_invocations: Vec<MetaDirectiveInvocation>,
    pub requires_scopes: Vec<Text>,
    pub rust_typename: &'static str,
}

impl ScalarParts {
    pub fn build(self) -> MetaType {
        ScalarBuilder::new(self.name)
            .description(self.description)
            .check(self.check)
            .visible(self.visible)
            .inaccessible(self.inaccessible)
            .tags(self.tags)
            .specified_by_url(self.specified_by_url)
            .directive_invocations(self.directive_invocations)
            .requires_scopes(self.requires_scopes)
            .rust_typename(self.rust_typename)
            .build()
    }
}

impl ScalarBuilder {
    /// Says why a value is not one of the scalar. Without it, any is.
    #[must_use]
    pub fn check(mut self, says: Option<ScalarCheckFn>) -> Self {
        if let MetaType::Scalar { check, .. } = &mut self.0 {
            *check = says;
        }
        self
    }
}

impl ObjectBuilder {
    #[must_use]
    pub fn cache_control(mut self, of_type: CacheControl) -> Self {
        if let MetaType::Object { cache_control, .. } = &mut self.0 {
            *cache_control = of_type;
        }
        self
    }

    #[must_use]
    pub fn is_subscription(mut self, is_one: bool) -> Self {
        if let MetaType::Object {
            is_subscription, ..
        } = &mut self.0
        {
            *is_subscription = is_one;
        }
        self
    }
}

impl InterfaceBuilder {
    /// The object types that implement it, if they are known by now.
    #[must_use]
    pub fn possible_types(mut self, types: IndexSet<Text>) -> Self {
        if let MetaType::Interface { possible_types, .. } = &mut self.0 {
            **possible_types = types;
        }
        self
    }
}

impl InputObjectBuilder {
    #[must_use]
    pub fn oneof(mut self, is_one: bool) -> Self {
        if let MetaType::InputObject { oneof, .. } = &mut self.0 {
            *oneof = is_one;
        }
        self
    }
}

impl MetaType {
    #[inline]
    fn about(&self) -> &MetaTypeAbout {
        match self {
            MetaType::Scalar { about, .. }
            | MetaType::Object { about, .. }
            | MetaType::Interface { about, .. }
            | MetaType::Union { about, .. }
            | MetaType::Enum { about, .. }
            | MetaType::InputObject { about, .. } => about,
        }
    }

    fn about_mut(&mut self) -> &mut MetaTypeAbout {
        match self {
            MetaType::Scalar { about, .. }
            | MetaType::Object { about, .. }
            | MetaType::Interface { about, .. }
            | MetaType::Union { about, .. }
            | MetaType::Enum { about, .. }
            | MetaType::InputObject { about, .. } => about,
        }
    }

    #[inline]
    fn more(&self) -> &TypeMore {
        self.about().more()
    }

    fn has_more(&self) -> bool {
        self.about().has_more()
    }

    fn more_mut(&mut self) -> &mut TypeMore {
        self.about_mut().more_mut()
    }

    /// The name of the type.
    #[inline]
    #[must_use]
    pub fn name(&self) -> &str {
        &self.about().name
    }

    /// The description of the type.
    #[inline]
    #[must_use]
    pub fn description(&self) -> Option<&str> {
        self.about().description.as_deref()
    }

    pub fn set_description(&mut self, description: Option<Text>) {
        self.about_mut().description = description;
    }

    /// The Rust type, or one of them if several are this type.
    #[must_use]
    pub fn rust_typename(&self) -> Option<&'static str> {
        self.about().rust_typename
    }

    parts! {
        /// A function that says for a request whether the type is there for it.
        visible visible set_visible;
        /// Indicate that the type is not accessible from a supergraph when using
        /// Apollo Federation
        ///
        /// Reference: <https://www.apollographql.com/docs/federation/federated-types/federated-directives/#inaccessible>
        flag inaccessible set_inaccessible;
        /// Arbitrary string metadata that will be propagated to the supergraph when
        /// using Apollo Federation. This attribute is repeatable
        ///
        /// Reference: <https://www.apollographql.com/docs/federation/federated-types/federated-directives/#applying-metadata>
        texts tags set_tags;
        /// The directives of the type itself.
        directives directive_invocations set_directive_invocations;
        /// Indicates to composition that the type is accessible only to the
        /// authenticated supergraph users with the appropriate JWT scopes when using
        /// Apollo Federation. A union and an input object have none.
        texts requires_scopes set_requires_scopes;
        /// The keys of an object or an interface, if it is an entity.
        ///
        /// Designates an object type as an [entity](https://www.apollographql.com/docs/federation/entities) and specifies
        /// its key fields (a set of fields that the subgraph can use to uniquely
        /// identify any instance of the entity).
        ///
        /// Reference: <https://www.apollographql.com/docs/federation/federated-types/federated-directives/#key>
        texts keys set_keys;
        /// Indicates that the definition of an object or an interface is an extension
        /// of another definition of that same type.
        ///
        /// Reference: <https://www.apollographql.com/docs/federation/federated-types/federated-directives/#extends>
        flag extends set_extends;
        /// Indicates that an object type's field is allowed to be resolved by
        /// multiple subgraphs (by default in Federation 2, object fields can be
        /// resolved by only one subgraph).
        ///
        /// Reference: <https://www.apollographql.com/docs/federation/federated-types/federated-directives/#shareable>
        flag shareable set_shareable;
        /// Whether the subgraph defines a reference resolver for this object, as is
        /// assumed.
        ///
        /// It does not mostly to reference an entity defined in another subgraph
        /// without contributing fields. Part of the `@key` directive.
        ///
        /// Reference: <https://www.apollographql.com/docs/federation/federated-types/federated-directives/#key>
        unless resolvable set_resolvable;
        /// During composition, the fields of every `@interfaceObject` are added both
        /// to their corresponding interface definition and to all entity types that
        /// implement that interface.
        ///
        /// Reference: <https://www.apollographql.com/docs/federation/federated-types/federated-directives/#interfaceobject>
        flag interface_object set_interface_object;
        /// Provide a specification URL for a scalar, it must link to a human-readable
        /// specification of the data format, serialization and coercion rules for it.
        text specified_by_url set_specified_by_url;
    }

    federation_part!();

    #[doc(hidden)] // For the macro of a scalar, which has no builder.
    #[must_use]
    pub fn with_federation(mut self, directives: List<FederationDirective>) -> Self {
        self.set_federation(directives);
        self
    }

    pub(super) fn add_key(&mut self, key: Text) {
        self.more_mut().keys.push(key);
    }

    #[inline]
    pub fn type_id(&self) -> MetaTypeId {
        match self {
            MetaType::Scalar { .. } => MetaTypeId::Scalar,
            MetaType::Object { .. } => MetaTypeId::Object,
            MetaType::Interface { .. } => MetaTypeId::Interface,
            MetaType::Union { .. } => MetaTypeId::Union,
            MetaType::Enum { .. } => MetaTypeId::Enum,
            MetaType::InputObject { .. } => MetaTypeId::InputObject,
        }
    }

    #[inline]
    pub fn field_by_name(&self, name: &str) -> Option<&MetaField> {
        self.fields().and_then(|fields| fields.get(name))
    }

    #[inline]
    pub fn fields(&self) -> Option<&IndexMap<Text, MetaField>> {
        match self {
            MetaType::Object { fields, .. } | MetaType::Interface { fields, .. } => Some(fields),
            MetaType::Scalar { .. }
            | MetaType::Union { .. }
            | MetaType::Enum { .. }
            | MetaType::InputObject { .. } => None,
        }
    }

    #[cfg(feature = "resolvers")]
    #[inline]
    pub fn is_visible(&self, ctx: &Context<'_>) -> bool {
        is_visible(ctx, self.visible())
    }

    #[inline]
    pub fn is_composite(&self) -> bool {
        matches!(
            self,
            MetaType::Object { .. } | MetaType::Interface { .. } | MetaType::Union { .. }
        )
    }

    #[inline]
    pub fn is_abstract(&self) -> bool {
        matches!(self, MetaType::Interface { .. } | MetaType::Union { .. })
    }

    #[inline]
    pub fn is_leaf(&self) -> bool {
        matches!(self, MetaType::Enum { .. } | MetaType::Scalar { .. })
    }

    #[inline]
    pub fn is_input(&self) -> bool {
        matches!(
            self,
            MetaType::Enum { .. } | MetaType::Scalar { .. } | MetaType::InputObject { .. }
        )
    }

    /// Whether this type leaves it to its fields to have a max age.
    pub(crate) fn lacks_max_age(&self) -> bool {
        match self {
            MetaType::Object { cache_control, .. } => !cache_control.has_max_age(),
            _ => true,
        }
    }

    /// Whether this is the union of the entities of a subgraph.
    pub(crate) fn is_entity_union(&self) -> bool {
        self.name() == federation::ENTITY
    }

    #[inline]
    pub(crate) fn is_possible_type(&self, type_name: &str) -> bool {
        match self {
            MetaType::Object { .. } => self.name() == type_name,
            _ => self
                .possible_types()
                .is_some_and(|types| types.contains(type_name)),
        }
    }

    #[inline]
    pub fn possible_types(&self) -> Option<&IndexSet<Text>> {
        match self {
            MetaType::Interface { possible_types, .. } => Some(possible_types),
            MetaType::Union { possible_types, .. } => Some(possible_types),
            _ => None,
        }
    }

    pub(crate) fn type_overlap(&self, ty: &MetaType) -> bool {
        if std::ptr::eq(self, ty) {
            return true;
        }

        match (self.is_abstract(), ty.is_abstract()) {
            (true, true) => self
                .possible_types()
                .iter()
                .copied()
                .flatten()
                .any(|type_name| ty.is_possible_type(type_name)),
            (true, false) => self.is_possible_type(ty.name()),
            (false, true) => ty.is_possible_type(self.name()),
            (false, false) => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// There are as many as the schema has, so what one takes is kept.
    #[test]
    #[cfg(target_pointer_width = "64")]
    fn types_are_small() {
        assert_eq!(size_of::<MetaTypeAbout>(), 72);
        // The state of the hasher has 8 bytes, and 16 with `hash-siphash`.
        let state = size_of::<crate::hash::HashState>();
        assert_eq!(size_of::<MetaType>(), 144 + state);
    }

    /// Only a part that is set takes a box, and it can be taken back.
    #[test]
    fn what_few_have_is_apart() {
        let mut ty = ObjectBuilder::new("A", IndexMap::default())
            .description(Some("What it is".into()))
            .rust_typename("a::A")
            .resolvable(true)
            .extends(false)
            .keys(Vec::new())
            .cache_control(CacheControl {
                public: false,
                max_age: 0,
            })
            .build();
        assert!(!ty.has_more());
        assert!(ty.resolvable() && !ty.extends() && ty.keys().is_empty());
        assert_eq!((ty.name(), ty.description()), ("A", Some("What it is")));
        assert_eq!(ty.rust_typename(), Some("a::A"));
        assert!(matches!(ty, MetaType::Object { cache_control, .. } if !cache_control.public));

        ty.set_resolvable(false);
        ty.add_key("id".into());
        ty.set_tags(vec!["a".into()]);
        assert!(!ty.resolvable() && !ty.shareable());
        assert_eq!(
            (ty.keys(), ty.tags()),
            (&["id".into()][..], &["a".into()][..])
        );

        ty.set_resolvable(true);
        ty.set_keys(Vec::new());
        assert!(ty.resolvable() && ty.keys().is_empty());
    }
}
