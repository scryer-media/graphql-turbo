// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

mod abstract_types;
mod cache_control;
mod check;
mod coordinate;
mod export_sdl;
#[allow(unsafe_code)]
mod static_desc;
#[cfg(feature = "resolvers")]
mod stringify_exec_doc;
mod type_index;

use std::{
    borrow::Cow,
    collections::BTreeMap,
    fmt::{self, Display, Formatter},
    sync::Arc,
};

use abstract_types::AbstractType;
pub use cache_control::CacheControl;
pub use check::SchemaError;
use check::{INTROSPECTION_TYPES, is_of_introspection};
pub use coordinate::{SchemaCoordinate, SchemaCoordinateError, SchemaElement};
pub use export_sdl::SDLExportOptions;
pub use static_desc::*;
#[doc(hidden)]
pub(crate) use static_desc::{Kept, Texts, name_in_list};
#[doc(hidden)]
pub use type_index::TypeIndex;

pub use crate::model::{__DirectiveLocation, location_traits};
#[cfg(feature = "resolvers")]
use crate::parser::types::plan::QueryField;
use crate::{
    Any, Context, CustomDirectiveFactory, ID, InputType, InputValueError, InputValueResult,
    OutputType, Positioned, ScalarType, ServerResult, SubscriptionType, Value,
    by_name::sort_map,
    hash::{HashMap, HashSet, IndexMap, IndexSet},
    int_width::InputRules,
    model::__Schema,
    parser::types::{BaseType as ParsedBaseType, Field, Type as ParsedType, VariableDefinition},
    schema::IntrospectionMode,
    validation::VisitorContext,
};

/// A name or a text of a schema. What the macros know when they run is
/// borrowed from the program itself. Only what is made while the program runs is
/// owned: a dynamic schema's, and the name of a list type or a generic type.
pub type Text = Cow<'static, str>;

/// What a type is called that is not nullable. Every field of a schema asks for
/// one, most often for that of a scalar or of the introspection.
pub(crate) fn non_null_name(name: &str) -> Text {
    Text::Borrowed(match name {
        "Boolean" => "Boolean!",
        "Float" => "Float!",
        "ID" => "ID!",
        "Int" => "Int!",
        "String" => "String!",
        "__Directive" => "__Directive!",
        "__EnumValue" => "__EnumValue!",
        "__Field" => "__Field!",
        "__InputValue" => "__InputValue!",
        "__Schema" => "__Schema!",
        "__Type" => "__Type!",
        name => return Text::Owned([name, "!"].concat()),
    })
}

/// The name of a list, which is not nullable, of items of this type.
/// The name of a list. Those of the scalars that most lists are of are there.
pub(crate) fn list_name(item: &str) -> Text {
    Text::Borrowed(match item {
        "String!" => "[String!]!",
        "Int!" => "[Int!]!",
        "ID!" => "[ID!]!",
        item => return Text::Owned(["[", item, "]!"].concat()),
    })
}

fn strip_brackets(type_name: &str) -> Option<&str> {
    type_name
        .strip_prefix('[')
        .map(|rest| &rest[..rest.len() - 1])
}

#[derive(Clone, Copy, Eq, PartialEq, Debug)]
pub enum MetaTypeName<'a> {
    List(&'a str),
    NonNull(&'a str),
    Named(&'a str),
}

impl Display for MetaTypeName<'_> {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            MetaTypeName::Named(name) => write!(f, "{}", name),
            MetaTypeName::NonNull(name) => write!(f, "{}!", name),
            MetaTypeName::List(name) => write!(f, "[{}]", name),
        }
    }
}

impl MetaTypeName<'_> {
    #[inline]
    pub fn create(type_name: &str) -> MetaTypeName<'_> {
        if let Some(type_name) = type_name.strip_suffix('!') {
            MetaTypeName::NonNull(type_name)
        } else if let Some(type_name) = strip_brackets(type_name) {
            MetaTypeName::List(type_name)
        } else {
            MetaTypeName::Named(type_name)
        }
    }

    #[inline]
    pub fn concrete_typename(type_name: &str) -> &str {
        match MetaTypeName::create(type_name) {
            MetaTypeName::List(type_name) => Self::concrete_typename(type_name),
            MetaTypeName::NonNull(type_name) => Self::concrete_typename(type_name),
            MetaTypeName::Named(type_name) => type_name,
        }
    }

    #[inline]
    pub fn is_non_null(&self) -> bool {
        matches!(self, MetaTypeName::NonNull(_))
    }

    #[inline]
    #[must_use]
    pub fn unwrap_non_null(&self) -> Self {
        match self {
            MetaTypeName::NonNull(ty) => MetaTypeName::create(ty),
            _ => *self,
        }
    }

    #[inline]
    pub fn is_subtype(&self, sub: &MetaTypeName<'_>) -> bool {
        match (self, sub) {
            (MetaTypeName::NonNull(super_type), MetaTypeName::NonNull(sub_type)) => {
                MetaTypeName::create(super_type).is_subtype(&MetaTypeName::create(sub_type))
            }
            (_, MetaTypeName::NonNull(sub_type)) => {
                self.is_subtype(&MetaTypeName::create(sub_type))
            }
            (MetaTypeName::Named(super_type), MetaTypeName::Named(sub_type)) => {
                super_type == sub_type
            }
            (MetaTypeName::List(super_type), MetaTypeName::List(sub_type)) => {
                MetaTypeName::create(super_type).is_subtype(&MetaTypeName::create(sub_type))
            }
            _ => false,
        }
    }

    #[inline]
    pub fn is_list(&self) -> bool {
        match self {
            MetaTypeName::List(_) => true,
            MetaTypeName::NonNull(ty) => MetaTypeName::create(ty).is_list(),
            MetaTypeName::Named(name) => name.ends_with(']'),
        }
    }
}

/// actual directive invocation on SDL definitions
#[derive(Debug, Clone)]
pub struct MetaDirectiveInvocation {
    /// name of directive to invoke
    pub name: Text,
    /// actual arguments passed to directive
    pub args: IndexMap<Text, Value>,
}

impl MetaDirectiveInvocation {
    fn add_argument(
        &mut self,
        name: &'static str,
        value: crate::Result<Value>,
    ) -> std::result::Result<(), SchemaError> {
        match value {
            Ok(value) => {
                self.args.insert(Text::Borrowed(name), value);
                Ok(())
            }
            Err(err) => Err(SchemaError::InvalidDirectiveArgument {
                at: SchemaCoordinate::Directive(&self.name)
                    .argument(name)
                    .to_string(),
                message: err.message,
            }),
        }
    }

    pub fn sdl(&self) -> String {
        let formatted_args = if self.args.is_empty() {
            String::new()
        } else {
            format!(
                "({})",
                self.args
                    .iter()
                    .map(|(name, value)| format!("{}: {}", name, value))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        };
        format!("@{}{}", self.name, formatted_args)
    }
}

/// Adds an argument to a directive where it is used.
///
/// # Errors
///
/// When there is no value for it.
#[doc(hidden)]
pub fn add_directive_argument<T: InputType>(
    directive: &mut MetaDirectiveInvocation,
    name: &'static str,
    value: &T,
) -> std::result::Result<(), SchemaError> {
    directive.add_argument(name, value.to_value())
}

/// Input value metadata
#[derive(Clone)]
pub struct MetaInputValue {
    /// The name of the input value
    pub name: Text,
    /// The description of the input value
    pub description: Option<Text>,
    /// The type of the input value
    pub ty: Text,
    #[doc(hidden)]
    pub type_index: TypeIndex,
    /// Field deprecation
    pub deprecation: Deprecation,
    /// The default value of the input value
    pub default_value: Option<Text>,
    /// A function that uses to check if the input value should be exported to
    /// schemas
    pub visible: Option<MetaVisibleFn>,
    /// Indicate that an input object is not accessible from a supergraph when
    /// using Apollo Federation
    pub inaccessible: bool,
    /// Arbitrary string metadata that will be propagated to the supergraph when
    /// using Apollo Federation. This attribute is repeatable
    pub tags: Vec<Text>,
    /// Indicate that an input object is secret
    pub is_secret: bool,
    /// The pattern of its `regex` validator, which the check of the schema compiles
    pub pattern: Option<Text>,
    /// Custom directive invocations
    pub directive_invocations: Vec<MetaDirectiveInvocation>,
    /// Whether a macro has seen that the name is one, so that nobody looks again.
    #[doc(hidden)]
    pub name_is_checked: bool,
}

impl MetaInputValue {
    pub fn new(name: impl Into<Text>, ty: impl Into<Text>) -> Self {
        Self {
            name: name.into(),
            description: None,
            ty: ty.into(),
            type_index: TypeIndex::default(),
            deprecation: Deprecation::NoDeprecated,
            default_value: None,
            visible: None,
            inaccessible: false,
            tags: Vec::new(),
            is_secret: false,
            pattern: None,
            directive_invocations: Vec::new(),
            name_is_checked: false,
        }
    }
}

type ComputeComplexityFn = fn(
    &VisitorContext<'_>,
    &[Positioned<VariableDefinition>],
    &Field,
    usize,
) -> ServerResult<usize>;

#[cfg(feature = "dynamic-schema")]
pub(crate) type DynamicComplexityFn = Arc<
    dyn Fn(
            &VisitorContext<'_>,
            &[Positioned<VariableDefinition>],
            &Field,
            usize,
        ) -> ServerResult<usize>
        + Send
        + Sync,
>;

#[derive(Debug, Clone, Default)]
pub enum Deprecation {
    #[default]
    NoDeprecated,
    Deprecated {
        reason: Option<Text>,
    },
}

const DEFAULT_DEPRECATION_REASON: &str = "No longer supported";

impl Deprecation {
    #[inline]
    pub fn is_deprecated(&self) -> bool {
        matches!(self, Deprecation::Deprecated { .. })
    }

    /// The reason, or the default of the directive if there is none.
    #[inline]
    pub fn reason(&self) -> Option<&str> {
        match self {
            Deprecation::NoDeprecated => None,
            Deprecation::Deprecated { reason } => {
                Some(reason.as_deref().unwrap_or(DEFAULT_DEPRECATION_REASON))
            }
        }
    }
}

/// Field metadata
#[derive(Clone)]
pub struct MetaField {
    /// The name of the field
    pub name: Text,
    /// The description of the field
    pub description: Option<Text>,
    /// The arguments of the field
    pub args: IndexMap<Text, MetaInputValue>,
    /// The type of the field
    pub ty: Text,
    #[doc(hidden)]
    pub type_index: TypeIndex,
    /// Field deprecation
    pub deprecation: Deprecation,
    /// Used to create HTTP `Cache-Control` header
    pub cache_control: CacheControl,
    /// Mark a field as owned by another service. This allows service A to use
    /// fields from service B while also knowing at runtime the types of that
    /// field.
    pub external: bool,
    /// Annotate the required input fieldset from a base type for a resolver. It
    /// is used to develop a query plan where the required fields may not be
    /// needed by the client, but the service may need additional information
    /// from other services.
    pub requires: Option<Text>,
    /// Annotate the expected returned fieldset from a field on a base type that
    /// is guaranteed to be selectable by the gateway.
    pub provides: Option<Text>,
    /// A function that uses to check if the field should be exported to
    /// schemas
    pub visible: Option<MetaVisibleFn>,
    /// Indicate that an object type's field is allowed to be resolved by
    /// multiple subgraphs
    pub shareable: bool,
    /// Indicate that an object is not accessible from a supergraph when using
    /// Apollo Federation
    pub inaccessible: bool,
    /// Arbitrary string metadata that will be propagated to the supergraph when
    /// using Apollo Federation. This attribute is repeatable
    pub tags: Vec<Text>,
    /// Mark the field as overriding a field currently present on another
    /// subgraph. It is used to migrate fields between subgraphs.
    pub override_from: Option<Text>,
    /// A constant or function to get the complexity
    pub compute_complexity: Option<ComputeComplexityFn>,
    /// The same, for a field of a dynamic schema.
    #[cfg(feature = "dynamic-schema")]
    pub dynamic_complexity: Option<DynamicComplexityFn>,
    /// Custom directive invocations
    pub directive_invocations: Vec<MetaDirectiveInvocation>,
    /// Indicates to composition that the target element is accessible only to
    /// the authenticated supergraph users with the appropriate JWT scopes
    /// when using Apollo Federation.
    pub requires_scopes: Vec<Text>,
    /// Whether the objects in it are sure to be of the types that `ty` stands
    /// for. That goes for the types of the macros and of the library. An
    /// `OutputType` that is written by hand may give any object.
    #[doc(hidden)]
    pub sure: bool,
    /// Whether a macro has seen that the name is one, so that nobody looks again.
    #[doc(hidden)]
    pub name_is_checked: bool,
}

/// Inserts a field into a type's field map and returns it for further setup.
pub(crate) fn add_field<'a>(
    fields: &'a mut IndexMap<Text, MetaField>,
    name: &'static str,
    ty: Text,
) -> &'a mut MetaField {
    let (index, _) = fields.insert_full(Text::Borrowed(name), MetaField::new(name, ty));
    &mut fields[index]
}

/// Inserts an argument or input field into its map and returns it for further
/// setup. See [`Registry::add_field`].
pub(crate) fn add_input_value<'a>(
    values: &'a mut IndexMap<Text, MetaInputValue>,
    name: &'static str,
    ty: Text,
) -> &'a mut MetaInputValue {
    let (index, _) = values.insert_full(Text::Borrowed(name), MetaInputValue::new(name, ty));
    &mut values[index]
}

/// The same for a type that is not in a static table.
#[doc(hidden)]
pub fn add_input<'a, T: InputType>(
    values: &'a mut IndexMap<Text, MetaInputValue>,
    registry: &mut Registry,
    name: &'static str,
) -> &'a mut MetaInputValue {
    let ty = T::create_type_info(registry);
    let type_index = registry.recent.last;
    if values.contains_key(name) {
        registry.clash(Text::Borrowed(name));
    }
    let value = add_input_value(values, name, ty);
    value.type_index = type_index;
    value.name_is_checked = true;
    value.is_secret = T::TYPE_REF.is_secret();
    value
}

impl MetaField {
    /// Whether the schema has a way to calculate the complexity of the field.
    pub(crate) fn calculates_complexity(&self) -> bool {
        #[cfg(feature = "dynamic-schema")]
        if self.dynamic_complexity.is_some() {
            return true;
        }
        self.compute_complexity.is_some()
    }

    pub fn new(name: impl Into<Text>, ty: impl Into<Text>) -> Self {
        Self {
            name: name.into(),
            description: None,
            args: IndexMap::default(),
            ty: ty.into(),
            type_index: TypeIndex::default(),
            deprecation: Deprecation::NoDeprecated,
            cache_control: Default::default(),
            external: false,
            requires: None,
            provides: None,
            visible: None,
            shareable: false,
            inaccessible: false,
            tags: Vec::new(),
            override_from: None,
            compute_complexity: None,
            #[cfg(feature = "dynamic-schema")]
            dynamic_complexity: None,
            directive_invocations: Vec::new(),
            requires_scopes: Vec::new(),
            sure: false,
            name_is_checked: false,
        }
    }
}

#[derive(Clone)]
pub struct MetaEnumValue {
    pub name: Text,
    pub description: Option<Text>,
    pub deprecation: Deprecation,
    pub visible: Option<MetaVisibleFn>,
    pub inaccessible: bool,
    pub tags: Vec<Text>,
    pub directive_invocations: Vec<MetaDirectiveInvocation>,
    /// Whether a macro has seen that the name is one, so that nobody looks again.
    #[doc(hidden)]
    pub name_is_checked: bool,
}

impl MetaEnumValue {
    pub fn new(name: impl Into<Text>) -> Self {
        Self {
            name: name.into(),
            description: None,
            deprecation: Deprecation::NoDeprecated,
            visible: None,
            inaccessible: false,
            tags: Vec::new(),
            directive_invocations: Vec::new(),
            name_is_checked: false,
        }
    }
}

type MetaVisibleFn = fn(&Context<'_>) -> bool;

/// An enum value as the `Enum` derive macro describes it, built into a
/// [`MetaEnumValue`] by [`enum_values`]. Keeps the code generated per value to
/// a table row rather than string allocations and their cleanup.
#[doc(hidden)]
pub struct EnumValueDef {
    pub name: &'static str,
    pub description: Option<&'static str>,
    /// `None` when not deprecated, otherwise the optional reason.
    pub deprecation: Option<Option<&'static str>>,
    pub visible: Option<fn(&Context<'_>) -> bool>,
    pub inaccessible: bool,
    pub tags: &'static [&'static str],
}

impl EnumValueDef {
    /// What a value leaves out. It always has a name.
    pub const DEFAULT: EnumValueDef = EnumValueDef {
        name: "",
        description: None,
        deprecation: None,
        visible: None,
        inaccessible: false,
        tags: &[],
    };
}

/// A value of an enum that has nothing but these.
#[doc(hidden)]
pub const fn enum_value(name: &'static str, description: &'static str) -> EnumValueDef {
    EnumValueDef {
        name,
        description: static_desc::text(description),
        ..EnumValueDef::DEFAULT
    }
}

/// Builds an enum's values from their [`EnumValueDef`]s.
#[doc(hidden)]
pub fn enum_values(defs: &[EnumValueDef]) -> IndexMap<Text, MetaEnumValue> {
    defs.iter()
        .map(|def| {
            let value = MetaEnumValue {
                name: Text::Borrowed(def.name),
                description: def.description.map(Text::Borrowed),
                deprecation: match def.deprecation {
                    None => Deprecation::NoDeprecated,
                    Some(reason) => Deprecation::Deprecated {
                        reason: reason.map(Text::Borrowed),
                    },
                },
                visible: def.visible,
                inaccessible: def.inaccessible,
                tags: def.tags.iter().copied().map(Text::Borrowed).collect(),
                directive_invocations: Vec::new(),
                name_is_checked: true,
            };
            (Text::Borrowed(def.name), value)
        })
        .collect()
}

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
    fn create_fake_type(&self, rust_typename: &'static str) -> MetaType {
        match self {
            MetaTypeId::Scalar => MetaType::Scalar {
                name: Text::Borrowed(""),
                description: None,
                check: None,
                visible: None,
                inaccessible: false,
                tags: vec![],
                specified_by_url: None,
                directive_invocations: vec![],
                requires_scopes: vec![],
                rust_typename: Some(rust_typename),
            },
            MetaTypeId::Object => MetaType::Object {
                name: Text::Borrowed(""),
                description: None,
                fields: Default::default(),
                cache_control: Default::default(),
                extends: false,
                shareable: false,
                resolvable: true,
                inaccessible: false,
                interface_object: false,
                tags: vec![],
                keys: None,
                visible: None,
                is_subscription: false,
                rust_typename: Some(rust_typename),
                directive_invocations: vec![],
                requires_scopes: vec![],
            },
            MetaTypeId::Interface => MetaType::Interface {
                name: Text::Borrowed(""),
                description: None,
                fields: Default::default(),
                possible_types: Default::default(),
                extends: false,
                inaccessible: false,
                tags: vec![],
                keys: None,
                visible: None,
                rust_typename: Some(rust_typename),
                directive_invocations: vec![],
                requires_scopes: vec![],
            },
            MetaTypeId::Union => MetaType::Union {
                name: Text::Borrowed(""),
                description: None,
                possible_types: Default::default(),
                visible: None,
                inaccessible: false,
                tags: vec![],
                rust_typename: Some(rust_typename),
                directive_invocations: vec![],
            },
            MetaTypeId::Enum => MetaType::Enum {
                name: Text::Borrowed(""),
                description: None,
                enum_values: Default::default(),
                visible: None,
                inaccessible: false,
                tags: vec![],
                rust_typename: Some(rust_typename),
                directive_invocations: vec![],
                requires_scopes: vec![],
            },
            MetaTypeId::InputObject => MetaType::InputObject {
                name: Text::Borrowed(""),
                description: None,
                input_fields: Default::default(),
                visible: None,
                inaccessible: false,
                tags: vec![],
                rust_typename: Some(rust_typename),
                oneof: false,
                directive_invocations: vec![],
            },
        }
    }
}

/// The name of a Rust type without its parameters.
fn generic_name(rust_typename: &str) -> &str {
    rust_typename
        .split_once('<')
        .map_or(rust_typename, |(name, _)| name)
}

/// Says why a value is not one of a scalar.
pub type ScalarCheckFn = Arc<dyn Fn(&Value) -> InputValueResult<()> + Send + Sync>;

/// The check of a Rust type that is a scalar.
#[doc(hidden)]
#[must_use]
pub fn scalar_check<T: ScalarType>() -> Option<ScalarCheckFn> {
    Some(Arc::new(|value| {
        T::check(value).map_err(InputValueError::retyped)
    }))
}

/// Type metadata
#[derive(Clone)]
pub enum MetaType {
    /// Scalar
    ///
    /// Reference: <https://spec.graphql.org/October2021/#sec-Scalars>
    Scalar {
        /// The name of the scalar
        name: Text,
        /// the description of the scalar
        description: Option<Text>,
        /// Says why a value is not one of the scalar. Without it, any is.
        check: Option<ScalarCheckFn>,
        /// A function that uses to check if the scalar should be exported to
        /// schemas
        visible: Option<MetaVisibleFn>,
        /// Indicate that a scalar is not accessible from a supergraph when
        /// using Apollo Federation
        ///
        /// Reference: <https://www.apollographql.com/docs/federation/federated-types/federated-directives/#inaccessible>
        inaccessible: bool,
        /// Arbitrary string metadata that will be propagated to the supergraph
        /// when using Apollo Federation. This attribute is repeatable
        ///
        /// Reference: <https://www.apollographql.com/docs/federation/federated-types/federated-directives/#applying-metadata>
        tags: Vec<Text>,
        /// Provide a specification URL for this scalar type, it must link to a
        /// human-readable specification of the data format, serialization and
        /// coercion rules for this scalar.
        specified_by_url: Option<Text>,
        /// custom directive invocations
        directive_invocations: Vec<MetaDirectiveInvocation>,
        /// Indicates to composition that the target element is accessible only
        /// to the authenticated supergraph users with the appropriate
        /// JWT scopes when using Apollo Federation.
        requires_scopes: Vec<Text>,
        /// The Rust type, or one of them if several are this scalar.
        rust_typename: Option<&'static str>,
    },
    /// Object
    ///
    /// Reference: <https://spec.graphql.org/October2021/#sec-Objects>
    Object {
        /// The name of the object
        name: Text,
        /// The description of the object
        description: Option<Text>,
        /// The fields of the object type
        fields: IndexMap<Text, MetaField>,
        /// Used to create HTTP `Cache-Control` header
        cache_control: CacheControl,
        /// Indicates that an object definition is an extension of another
        /// definition of that same type.
        ///
        /// Reference: <https://www.apollographql.com/docs/federation/federated-types/federated-directives/#extends>
        extends: bool,
        /// Indicates that an object type's field is allowed to be resolved by
        /// multiple subgraphs (by default in Federation 2, object fields can be
        /// resolved by only one subgraph).
        ///
        /// Reference: <https://www.apollographql.com/docs/federation/federated-types/federated-directives/#shareable>
        shareable: bool,
        /// Indicates that the subgraph does not define a reference resolver
        /// for this object. Objects are assumed to be resolvable by default.
        ///
        /// Most commonly used to reference an entity defined in another
        /// subgraph without contributing fields. Part of the `@key` directive.
        ///
        /// Reference: <https://www.apollographql.com/docs/federation/federated-types/federated-directives/#key>
        resolvable: bool,
        /// The keys of the object type
        ///
        /// Designates an object type as an [entity](https://www.apollographql.com/docs/federation/entities) and specifies
        /// its key fields (a set of fields that the subgraph can use to
        /// uniquely identify any instance of the entity).
        ///
        /// Reference: <https://www.apollographql.com/docs/federation/federated-types/federated-directives/#key>
        keys: Option<Vec<Text>>,
        /// A function that uses to check if the object should be exported to
        /// schemas
        visible: Option<MetaVisibleFn>,
        /// Indicate that an object is not accessible from a supergraph when
        /// using Apollo Federation
        ///
        /// Reference: <https://www.apollographql.com/docs/federation/federated-types/federated-directives/#inaccessible>
        inaccessible: bool,
        /// During composition, the fields of every `@interfaceObject` are added
        /// both to their corresponding interface definition and to all
        /// entity types that implement that interface.
        ///
        /// Reference: <https://www.apollographql.com/docs/federation/federated-types/federated-directives/#interfaceobject>
        interface_object: bool,
        /// Arbitrary string metadata that will be propagated to the supergraph
        /// when using Apollo Federation. This attribute is repeatable
        ///
        /// Reference: <https://www.apollographql.com/docs/federation/federated-types/federated-directives/#applying-metadata>
        tags: Vec<Text>,
        /// Indicates whether it is a subscription object
        is_subscription: bool,
        /// The Rust typename corresponding to the object
        rust_typename: Option<&'static str>,
        /// custom directive invocations
        directive_invocations: Vec<MetaDirectiveInvocation>,
        /// Indicates to composition that the target element is accessible only
        /// to the authenticated supergraph users with the appropriate
        /// JWT scopes when using Apollo Federation.
        requires_scopes: Vec<Text>,
    },
    /// Interface
    ///
    /// Reference: <https://spec.graphql.org/October2021/#sec-Interfaces>
    Interface {
        /// The name of the interface
        name: Text,
        /// The description of the interface
        description: Option<Text>,
        /// The fields of the interface
        fields: IndexMap<Text, MetaField>,
        /// The object types that implement this interface
        /// Add fields to an entity that's defined in another service
        possible_types: IndexSet<Text>,
        /// Indicates that an interface definition is an extension of another
        /// definition of that same type.
        ///
        /// Reference: <https://www.apollographql.com/docs/federation/federated-types/federated-directives/#extends>
        extends: bool,
        /// The keys of the object type
        ///
        /// Designates an object type as an [entity](https://www.apollographql.com/docs/federation/entities) and specifies
        /// its key fields (a set of fields that the subgraph can use to
        /// uniquely identify any instance of the entity).
        ///
        /// Reference: <https://www.apollographql.com/docs/federation/federated-types/federated-directives/#key>
        keys: Option<Vec<Text>>,
        /// A function that uses to check if the interface should be exported to
        /// schemas
        visible: Option<MetaVisibleFn>,
        /// Indicate that an interface is not accessible from a supergraph when
        /// using Apollo Federation
        ///
        /// Reference: <https://www.apollographql.com/docs/federation/federated-types/federated-directives/#inaccessible>
        inaccessible: bool,
        /// Arbitrary string metadata that will be propagated to the supergraph
        /// when using Apollo Federation. This attribute is repeatable
        ///
        /// Reference: <https://www.apollographql.com/docs/federation/federated-types/federated-directives/#applying-metadata>
        tags: Vec<Text>,
        /// The Rust typename corresponding to the interface
        rust_typename: Option<&'static str>,
        /// custom directive invocations
        directive_invocations: Vec<MetaDirectiveInvocation>,
        /// Indicates to composition that the target element is accessible only
        /// to the authenticated supergraph users with the appropriate
        /// JWT scopes when using Apollo Federation.
        requires_scopes: Vec<Text>,
    },
    /// Union
    ///
    /// Reference: <https://spec.graphql.org/October2021/#sec-Unions>
    Union {
        /// The name of the interface
        name: Text,
        /// The description of the union
        description: Option<Text>,
        /// The object types that could be the union
        possible_types: IndexSet<Text>,
        /// A function that uses to check if the union should be exported to
        /// schemas
        visible: Option<MetaVisibleFn>,
        /// Indicate that an union is not accessible from a supergraph when
        /// using Apollo Federation
        ///
        /// Reference: <https://www.apollographql.com/docs/federation/federated-types/federated-directives/#inaccessible>
        inaccessible: bool,
        /// Arbitrary string metadata that will be propagated to the supergraph
        /// when using Apollo Federation. This attribute is repeatable
        ///
        /// Reference: <https://www.apollographql.com/docs/federation/federated-types/federated-directives/#applying-metadata>
        tags: Vec<Text>,
        /// The Rust typename corresponding to the union
        rust_typename: Option<&'static str>,
        /// custom directive invocations
        directive_invocations: Vec<MetaDirectiveInvocation>,
    },
    /// Enum
    ///
    /// Reference: <https://spec.graphql.org/October2021/#sec-Enums>
    Enum {
        /// The name of the enum
        name: Text,
        /// The description of the enum
        description: Option<Text>,
        /// The values of the enum
        enum_values: IndexMap<Text, MetaEnumValue>,
        /// A function that uses to check if the enum should be exported to
        /// schemas
        visible: Option<MetaVisibleFn>,
        /// Indicate that an enum is not accessible from a supergraph when
        /// using Apollo Federation
        ///
        /// Reference: <https://www.apollographql.com/docs/federation/federated-types/federated-directives/#inaccessible>
        inaccessible: bool,
        /// Arbitrary string metadata that will be propagated to the supergraph
        /// when using Apollo Federation. This attribute is repeatable
        ///
        /// Reference: <https://www.apollographql.com/docs/federation/federated-types/federated-directives/#applying-metadata>
        tags: Vec<Text>,
        /// The Rust typename corresponding to the enum
        rust_typename: Option<&'static str>,
        /// custom directive invocations
        directive_invocations: Vec<MetaDirectiveInvocation>,
        /// Indicates to composition that the target element is accessible only
        /// to the authenticated supergraph users with the appropriate
        /// JWT scopes when using Apollo Federation.
        requires_scopes: Vec<Text>,
    },
    /// Input object
    ///
    /// Reference: <https://spec.graphql.org/October2021/#sec-Input-Objects>
    InputObject {
        /// The name of the input object
        name: Text,
        /// The description of the input object
        description: Option<Text>,
        /// The fields of the input object
        input_fields: IndexMap<Text, MetaInputValue>,
        /// A function that uses to check if the input object should be exported
        /// to schemas
        visible: Option<MetaVisibleFn>,
        /// Indicate that a input object is not accessible from a supergraph
        /// when using Apollo Federation
        ///
        /// Reference: <https://www.apollographql.com/docs/federation/federated-types/federated-directives/#inaccessible>
        inaccessible: bool,
        /// Arbitrary string metadata that will be propagated to the supergraph
        /// when using Apollo Federation. This attribute is repeatable
        ///
        /// Reference: <https://www.apollographql.com/docs/federation/federated-types/federated-directives/#applying-metadata>
        tags: Vec<Text>,
        /// The Rust typename corresponding to the enum
        rust_typename: Option<&'static str>,
        /// Is the oneof input objects
        ///
        /// Reference: <https://github.com/graphql/graphql-spec/pull/825>
        oneof: bool,
        /// custom directive invocations
        directive_invocations: Vec<MetaDirectiveInvocation>,
    },
}

#[derive(Clone)]
pub struct ObjectBuilder {
    name: Text,
    description: Option<Text>,
    fields: IndexMap<Text, MetaField>,
    cache_control: CacheControl,
    extends: bool,
    shareable: bool,
    resolvable: bool,
    keys: Option<Vec<Text>>,
    visible: Option<MetaVisibleFn>,
    inaccessible: bool,
    interface_object: bool,
    tags: Vec<Text>,
    is_subscription: bool,
    rust_typename: Option<&'static str>,
    directive_invocations: Vec<MetaDirectiveInvocation>,
    requires_scopes: Vec<Text>,
}

impl ObjectBuilder {
    pub fn new(name: impl Into<Text>, fields: IndexMap<Text, MetaField>) -> Self {
        Self {
            name: name.into(),
            description: None,
            fields,
            cache_control: Default::default(),
            extends: false,
            shareable: false,
            resolvable: true,
            keys: None,
            visible: None,
            inaccessible: false,
            interface_object: false,
            tags: Vec::new(),
            is_subscription: false,
            rust_typename: None,
            directive_invocations: Vec::new(),
            requires_scopes: Vec::new(),
        }
    }

    #[must_use]
    pub fn description(mut self, description: Option<Text>) -> Self {
        self.description = description;
        self
    }

    #[must_use]
    pub fn cache_control(mut self, cache_control: CacheControl) -> Self {
        self.cache_control = cache_control;
        self
    }

    #[must_use]
    pub fn extends(mut self, extends: bool) -> Self {
        self.extends = extends;
        self
    }

    #[must_use]
    pub fn shareable(mut self, shareable: bool) -> Self {
        self.shareable = shareable;
        self
    }

    #[must_use]
    pub fn resolvable(mut self, resolvable: bool) -> Self {
        self.resolvable = resolvable;
        self
    }

    #[must_use]
    pub fn keys(mut self, keys: Option<Vec<Text>>) -> Self {
        self.keys = keys;
        self
    }

    #[must_use]
    pub fn visible(mut self, visible: Option<MetaVisibleFn>) -> Self {
        self.visible = visible;
        self
    }

    #[must_use]
    pub fn inaccessible(mut self, inaccessible: bool) -> Self {
        self.inaccessible = inaccessible;
        self
    }

    #[must_use]
    pub fn interface_object(mut self, interface_object: bool) -> Self {
        self.interface_object = interface_object;
        self
    }

    #[must_use]
    pub fn tags(mut self, tags: Vec<Text>) -> Self {
        self.tags = tags;
        self
    }

    #[must_use]
    pub fn is_subscription(mut self, is_subscription: bool) -> Self {
        self.is_subscription = is_subscription;
        self
    }

    #[must_use]
    pub fn rust_typename(mut self, rust_typename: &'static str) -> Self {
        self.rust_typename = Some(rust_typename);
        self
    }

    #[must_use]
    pub fn directive_invocations(
        mut self,
        directive_invocations: Vec<MetaDirectiveInvocation>,
    ) -> Self {
        self.directive_invocations = directive_invocations;
        self
    }

    #[must_use]
    pub fn requires_scopes(mut self, requires_scopes: Vec<Text>) -> Self {
        self.requires_scopes = requires_scopes;
        self
    }

    pub fn build(self) -> MetaType {
        MetaType::Object {
            name: self.name,
            description: self.description,
            fields: self.fields,
            cache_control: self.cache_control,
            extends: self.extends,
            shareable: self.shareable,
            resolvable: self.resolvable,
            keys: self.keys,
            visible: self.visible,
            inaccessible: self.inaccessible,
            interface_object: self.interface_object,
            tags: self.tags,
            is_subscription: self.is_subscription,
            rust_typename: self.rust_typename,
            directive_invocations: self.directive_invocations,
            requires_scopes: self.requires_scopes,
        }
    }
}

#[derive(Clone)]
pub struct EnumBuilder {
    name: Text,
    description: Option<Text>,
    enum_values: IndexMap<Text, MetaEnumValue>,
    visible: Option<MetaVisibleFn>,
    inaccessible: bool,
    tags: Vec<Text>,
    rust_typename: Option<&'static str>,
    directive_invocations: Vec<MetaDirectiveInvocation>,
    requires_scopes: Vec<Text>,
}

impl EnumBuilder {
    pub fn new(name: impl Into<Text>, enum_values: IndexMap<Text, MetaEnumValue>) -> Self {
        Self {
            name: name.into(),
            description: None,
            enum_values,
            visible: None,
            inaccessible: false,
            tags: Vec::new(),
            rust_typename: None,
            directive_invocations: Vec::new(),
            requires_scopes: Vec::new(),
        }
    }

    #[must_use]
    pub fn description(mut self, description: Option<Text>) -> Self {
        self.description = description;
        self
    }

    #[must_use]
    pub fn visible(mut self, visible: Option<MetaVisibleFn>) -> Self {
        self.visible = visible;
        self
    }

    #[must_use]
    pub fn inaccessible(mut self, inaccessible: bool) -> Self {
        self.inaccessible = inaccessible;
        self
    }

    #[must_use]
    pub fn tags(mut self, tags: Vec<Text>) -> Self {
        self.tags = tags;
        self
    }

    #[must_use]
    pub fn rust_typename(mut self, rust_typename: &'static str) -> Self {
        self.rust_typename = Some(rust_typename);
        self
    }

    #[must_use]
    pub fn directive_invocations(
        mut self,
        directive_invocations: Vec<MetaDirectiveInvocation>,
    ) -> Self {
        self.directive_invocations = directive_invocations;
        self
    }

    #[must_use]
    pub fn requires_scopes(mut self, requires_scopes: Vec<Text>) -> Self {
        self.requires_scopes = requires_scopes;
        self
    }

    pub fn build(self) -> MetaType {
        MetaType::Enum {
            name: self.name,
            description: self.description,
            enum_values: self.enum_values,
            visible: self.visible,
            inaccessible: self.inaccessible,
            tags: self.tags,
            rust_typename: self.rust_typename,
            directive_invocations: self.directive_invocations,
            requires_scopes: self.requires_scopes,
        }
    }
}

#[derive(Clone)]
pub struct InputObjectBuilder {
    name: Text,
    description: Option<Text>,
    input_fields: IndexMap<Text, MetaInputValue>,
    visible: Option<MetaVisibleFn>,
    inaccessible: bool,
    tags: Vec<Text>,
    rust_typename: Option<&'static str>,
    oneof: bool,
    directive_invocations: Vec<MetaDirectiveInvocation>,
}

impl InputObjectBuilder {
    pub fn new(name: impl Into<Text>, input_fields: IndexMap<Text, MetaInputValue>) -> Self {
        Self {
            name: name.into(),
            description: None,
            input_fields,
            visible: None,
            inaccessible: false,
            tags: Vec::new(),
            rust_typename: None,
            oneof: false,
            directive_invocations: Vec::new(),
        }
    }

    #[must_use]
    pub fn description(mut self, description: Option<Text>) -> Self {
        self.description = description;
        self
    }

    #[must_use]
    pub fn visible(mut self, visible: Option<MetaVisibleFn>) -> Self {
        self.visible = visible;
        self
    }

    #[must_use]
    pub fn inaccessible(mut self, inaccessible: bool) -> Self {
        self.inaccessible = inaccessible;
        self
    }

    #[must_use]
    pub fn tags(mut self, tags: Vec<Text>) -> Self {
        self.tags = tags;
        self
    }

    #[must_use]
    pub fn rust_typename(mut self, rust_typename: &'static str) -> Self {
        self.rust_typename = Some(rust_typename);
        self
    }

    #[must_use]
    pub fn oneof(mut self, oneof: bool) -> Self {
        self.oneof = oneof;
        self
    }

    #[must_use]
    pub fn directive_invocations(
        mut self,
        directive_invocations: Vec<MetaDirectiveInvocation>,
    ) -> Self {
        self.directive_invocations = directive_invocations;
        self
    }

    pub fn build(self) -> MetaType {
        MetaType::InputObject {
            name: self.name,
            description: self.description,
            input_fields: self.input_fields,
            visible: self.visible,
            inaccessible: self.inaccessible,
            tags: self.tags,
            rust_typename: self.rust_typename,
            oneof: self.oneof,
            directive_invocations: self.directive_invocations,
        }
    }
}

impl MetaType {
    /// The directives of the type itself.
    pub(crate) fn directive_invocations(&self) -> &[MetaDirectiveInvocation] {
        match self {
            MetaType::Scalar {
                directive_invocations,
                ..
            }
            | MetaType::Object {
                directive_invocations,
                ..
            }
            | MetaType::Interface {
                directive_invocations,
                ..
            }
            | MetaType::Union {
                directive_invocations,
                ..
            }
            | MetaType::Enum {
                directive_invocations,
                ..
            }
            | MetaType::InputObject {
                directive_invocations,
                ..
            } => directive_invocations,
        }
    }

    /// A scalar whose values are never looked at, for a build without `resolvers`.
    #[allow(clippy::too_many_arguments)]
    pub fn scalar(
        name: Text,
        description: Option<Text>,
        visible: Option<MetaVisibleFn>,
        inaccessible: bool,
        tags: Vec<Text>,
        specified_by_url: Option<Text>,
        directive_invocations: Vec<MetaDirectiveInvocation>,
        requires_scopes: Vec<Text>,
        rust_typename: &'static str,
    ) -> Self {
        MetaType::Scalar {
            name,
            description,
            check: None,
            visible,
            inaccessible,
            tags,
            specified_by_url,
            directive_invocations,
            requires_scopes,
            rust_typename: Some(rust_typename),
        }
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
            MetaType::Object { fields, .. } => Some(&fields),
            MetaType::Interface { fields, .. } => Some(&fields),
            _ => None,
        }
    }

    #[cfg(feature = "resolvers")]
    #[inline]
    pub fn is_visible(&self, ctx: &Context<'_>) -> bool {
        let visible = match self {
            MetaType::Scalar { visible, .. } => visible,
            MetaType::Object { visible, .. } => visible,
            MetaType::Interface { visible, .. } => visible,
            MetaType::Union { visible, .. } => visible,
            MetaType::Enum { visible, .. } => visible,
            MetaType::InputObject { visible, .. } => visible,
        };
        is_visible(ctx, visible)
    }

    #[inline]
    pub fn name(&self) -> &str {
        match self {
            MetaType::Scalar { name, .. } => &name,
            MetaType::Object { name, .. } => name,
            MetaType::Interface { name, .. } => name,
            MetaType::Union { name, .. } => name,
            MetaType::Enum { name, .. } => name,
            MetaType::InputObject { name, .. } => name,
        }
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
        self.name() == "_Entity"
    }

    #[inline]
    pub fn is_possible_type(&self, type_name: &str) -> bool {
        match self {
            MetaType::Interface { possible_types, .. } => possible_types.contains(type_name),
            MetaType::Union { possible_types, .. } => possible_types.contains(type_name),
            MetaType::Object { name, .. } => name == type_name,
            _ => false,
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

    pub fn type_overlap(&self, ty: &MetaType) -> bool {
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

    pub fn rust_typename(&self) -> Option<&'static str> {
        match self {
            MetaType::Scalar { rust_typename, .. } => *rust_typename,
            MetaType::Object { rust_typename, .. } => *rust_typename,
            MetaType::Interface { rust_typename, .. } => *rust_typename,
            MetaType::Union { rust_typename, .. } => *rust_typename,
            MetaType::Enum { rust_typename, .. } => *rust_typename,
            MetaType::InputObject { rust_typename, .. } => *rust_typename,
        }
    }
}

pub struct MetaDirective {
    pub name: Text,
    pub description: Option<Text>,
    pub locations: Vec<__DirectiveLocation>,
    pub args: IndexMap<Text, MetaInputValue>,
    pub is_repeatable: bool,
    /// Whether it should not be used any longer, and why.
    pub deprecation: Deprecation,
    pub visible: Option<MetaVisibleFn>,
    pub composable: Option<Text>,
}

impl MetaDirective {
    /// Whether it can be used where the other one can, with the same arguments.
    fn is_like(&self, other: &Self) -> bool {
        self.is_repeatable == other.is_repeatable
            && self.locations == other.locations
            && self.args.len() == other.args.len()
            && self.args.iter().zip(&other.args).all(|(own, other)| {
                own.0 == other.0
                    && own.1.ty == other.1.ty
                    && own.1.default_value == other.1.default_value
            })
    }
}

/// An argument of a resolver for an entity.
#[doc(hidden)]
pub struct EntityParam {
    pub name: &'static str,
    /// The qualified name of its type, which is in the schema if this is a key.
    pub ty: Text,
    pub is_key: bool,
    pub is_secret: bool,
}

/// A type registry for build schemas
#[derive(Default)]
pub struct Registry {
    /// The description of the schema.
    pub description: Option<Text>,
    /// The seconds that fields may be cached which need a max age and have none.
    pub default_max_age: Option<u32>,
    /// How many bits an `Int` has, and what else a scalar goes by while it is parsed, if
    /// that is a value of the schema itself.
    pub(crate) input: InputRules,
    /// Whether anything in the schema says how long it may be cached.
    pub(crate) uses_cache_control: bool,
    /// The types, in the order of their names once the schema is finished.
    pub types: IndexMap<Text, MetaType>,
    pub directives: BTreeMap<Text, MetaDirective>,
    pub implements: HashMap<Text, IndexSet<Text>>,
    pub query_type: Text,
    pub mutation_type: Option<Text>,
    pub subscription_type: Option<Text>,
    pub introspection_mode: IntrospectionMode,
    pub enable_federation: bool,
    pub federation_subscription: bool,
    pub ignore_name_conflicts: HashSet<Text>,
    pub enable_suggestions: bool,
    /// What counts for selections on interfaces and unions, by their names. It is there
    /// once the schema is finished.
    pub(crate) abstract_types: HashMap<Text, AbstractType>,
    /// What the resolvers for entities take, by the name of the type. It is not in the
    /// schema, but what is secret among it must not be in a log either.
    pub(crate) entity_params: HashMap<Text, IndexMap<Text, MetaInputValue>>,
    /// The first thing that went wrong while the registry was made.
    pub(crate) error: Option<SchemaError>,
    /// A name that two fields have of the type that is being made.
    pub(crate) clash: Option<Text>,
    /// The types that were asked for last. It is there while the types are collected.
    pub(crate) recent: Recent,
    /// The objects whose fields are in a merged one, until it is known which types are
    /// used.
    pub(super) lent: HashMap<usize, Lent>,
    /// Once the types of introspection are there: those of their names that other types
    /// want.
    pub(super) wanted: Option<Vec<Text>>,
}

/// An object that gave its fields to the merged one that it is a member of. Most often
/// nothing else leads to it, so that it is removed, and nobody made a copy of them.
#[derive(Clone, Copy)]
pub(super) struct Lent {
    /// Where the merged object is in [`Registry::types`], in which `lent` has them by where
    /// the member is.
    merged: usize,
    /// The first of the fields in the merged object, and how many there are.
    first: usize,
    count: usize,
}

impl Lent {
    /// The same in a merged object that is there.
    pub(super) fn within(self, merged: usize) -> Self {
        Self { merged, ..self }
    }
}

/// The names of the types that operations start at.
pub(crate) struct RootNames {
    pub(crate) query: Text,
    pub(crate) mutation: Option<Text>,
    pub(crate) subscription: Option<Text>,
}

/// Types that are registered, as they are asked for by code and tables: by the
/// addresses of their names. Most fields are of one that was asked for before, and to
/// find it here takes no comparison of text.
#[derive(Default)]
pub(crate) struct Recent {
    places: Vec<Option<RegisteredType>>,
    /// Which Rust type each one is, by where it is in [`Registry::types`]. `None` for one
    /// that is put there in another way.
    identities: Vec<Option<Identity>>,
    /// Where the type is that was registered or asked for last. Most often it is the one
    /// that code gave the name of.
    pub(super) last: TypeIndex,
    /// Where the type is that is being made.
    making: Option<usize>,
}

#[derive(Clone, Copy)]
struct RegisteredType {
    name: &'static str,
    rust_typename: &'static str,
    type_id: MetaTypeId,
    identity: Identity,
    /// Where it is in [`Registry::types`].
    at: usize,
}

/// What tells a Rust type from others that have the same name in the schema.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Identity {
    /// Nothing but its `type_name`.
    Named,
    /// The address of its table, a `static` that no other type has. The name that is in
    /// one is that of the module with what is written, which two types can share.
    Table(usize),
    /// The table of an enum is a constant, which has no address of its own.
    Enum(std::any::TypeId),
}

impl Recent {
    /// Whether the type at this place is known to be another one.
    fn is_other(&self, at: usize, identity: Identity) -> bool {
        let known = self.identities.get(at).copied().flatten();
        known.is_some_and(|known| known != identity)
    }

    fn identify(&mut self, at: usize, identity: Identity) {
        if self.identities.is_empty() {
            self.identities.reserve(Self::PLACES);
        }
        if self.identities.len() <= at {
            self.identities.resize(at + 1, None);
        }
        self.identities[at] = Some(identity);
    }

    /// Each type has one place, which it may lose to another.
    const PLACES: usize = 64;

    fn place(name: &'static str, rust_typename: &'static str) -> usize {
        // A type has its own name most often, but all generic ones share theirs.
        let at = rust_typename.as_ptr().addr() ^ (name.as_ptr().addr() << 1);
        (at ^ (at >> 6)) % Self::PLACES
    }

    /// Where the type is, if the same was asked for before.
    fn find(
        &self,
        name: &'static str,
        rust_typename: &'static str,
        type_id: MetaTypeId,
        identity: Identity,
    ) -> Option<usize> {
        let place = self.places.get(Self::place(name, rust_typename))?;
        let other = place.as_ref()?;
        (std::ptr::eq(other.name, name)
            && std::ptr::eq(other.rust_typename, rust_typename)
            && other.type_id == type_id
            && other.identity == identity)
            .then_some(other.at)
    }

    fn put(&mut self, ty: RegisteredType) {
        if self.places.is_empty() {
            self.places.resize(Self::PLACES, None);
        }
        self.places[Self::place(ty.name, ty.rust_typename)] = Some(ty);
    }
}

/// Something of a schema that a directive can be used in the definition of.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Defined<'a> {
    Directive(&'a str),
    Type(&'a str),
}

impl Registry {
    /// What every schema starts with: the directives and the scalars of the
    /// specification.
    pub(crate) fn new(roots: RootNames, ignore_name_conflicts: HashSet<Text>) -> Self {
        let mut registry = Self {
            query_type: roots.query,
            mutation_type: roots.mutation,
            subscription_type: roots.subscription,
            ignore_name_conflicts,
            enable_suggestions: true,
            ..Self::default()
        };
        registry.add_system_types();
        registry
    }

    fn add_system_types(&mut self) {
        self.add_directive(MetaDirective {
            name: Text::Borrowed("skip"),
            description: Some(Text::Borrowed("Directs the executor to skip this field or fragment when the `if` argument is true.")),
            locations: vec![
                __DirectiveLocation::FIELD,
                __DirectiveLocation::FRAGMENT_SPREAD,
                __DirectiveLocation::INLINE_FRAGMENT
            ],
            args: {
                let mut args = IndexMap::default();
                args.insert(Text::Borrowed("if"), MetaInputValue {
                    name: Text::Borrowed("if"),
                    description: Some(Text::Borrowed("Skipped when true.")),
                    ty: Text::Borrowed("Boolean!"),
                    type_index: Default::default(),
                    deprecation: Deprecation::NoDeprecated,
                    default_value: None,
                    visible: None,
                    inaccessible: false,
                    tags: Default::default(),
                    is_secret: false,
                    pattern: None,
                    directive_invocations: vec![],
                    name_is_checked: false,
                });
                args
            },
            is_repeatable: false,
            deprecation: Deprecation::NoDeprecated,
            visible: None,
            composable: None,
        });

        self.add_directive(MetaDirective {
            name: Text::Borrowed("include"),
            description: Some(Text::Borrowed("Directs the executor to include this field or fragment only when the `if` argument is true.")),
            locations: vec![
                __DirectiveLocation::FIELD,
                __DirectiveLocation::FRAGMENT_SPREAD,
                __DirectiveLocation::INLINE_FRAGMENT
            ],
            args: {
                let mut args = IndexMap::default();
                args.insert(Text::Borrowed("if"), MetaInputValue {
                    name: Text::Borrowed("if"),
                    description: Some(Text::Borrowed("Included when true.")),
                    ty: Text::Borrowed("Boolean!"),
                    type_index: Default::default(),
                    deprecation: Deprecation::NoDeprecated,
                    default_value: None,
                    visible: None,
                    inaccessible: false,
                    tags: Default::default(),
                    is_secret: false,
                    pattern: None,
                    directive_invocations: vec![],
                    name_is_checked: false,
                });
                args
            },
            is_repeatable: false,
            deprecation: Deprecation::NoDeprecated,
            visible: None,
            composable: None,
        });

        self.add_directive(MetaDirective {
            name: Text::Borrowed("deprecated"),
            description: Some(Text::Borrowed(
                "Marks an element of a GraphQL schema as no longer supported.",
            )),
            locations: vec![
                __DirectiveLocation::FIELD_DEFINITION,
                __DirectiveLocation::ARGUMENT_DEFINITION,
                __DirectiveLocation::INPUT_FIELD_DEFINITION,
                __DirectiveLocation::ENUM_VALUE,
                __DirectiveLocation::DIRECTIVE_DEFINITION,
            ],
            args: {
                let mut args = IndexMap::default();
                args.insert(
                    Text::Borrowed("reason"),
                    MetaInputValue {
                        name: Text::Borrowed("reason"),
                        description: Some(
                            "A reason for why it is deprecated, formatted using Markdown syntax"
                                .into(),
                        ),
                        ty: Text::Borrowed("String!"),
                        type_index: Default::default(),
                        deprecation: Deprecation::NoDeprecated,
                        default_value: Some(r#""No longer supported""#.into()),
                        visible: None,
                        inaccessible: false,
                        tags: Default::default(),
                        is_secret: false,
                        pattern: None,
                        directive_invocations: vec![],
                        name_is_checked: false,
                    },
                );
                args
            },
            is_repeatable: false,
            deprecation: Deprecation::NoDeprecated,
            visible: None,
            composable: None,
        });

        self.add_directive(MetaDirective {
            name: Text::Borrowed("specifiedBy"),
            description: Some(Text::Borrowed("Provides a scalar specification URL for specifying the behavior of custom scalar types.")),
            locations: vec![__DirectiveLocation::SCALAR],
            args: {
                let mut args = IndexMap::default();
                args.insert(
                    Text::Borrowed("url"),
                    MetaInputValue {
                        name: Text::Borrowed("url"),
                        description: Some(Text::Borrowed("URL that specifies the behavior of this scalar.")),
                        ty: Text::Borrowed("String!"),
                        type_index: Default::default(),
                        deprecation: Deprecation::NoDeprecated,
                        default_value: None,
                        visible: None,
                        inaccessible: false,
                        tags: Default::default(),
                        is_secret: false,
                        pattern: None,
                        directive_invocations: vec![],
                        name_is_checked: false,
                    },
                );
                args
            },
            is_repeatable: false,
            deprecation: Deprecation::NoDeprecated,
            visible: None,
            composable: None,
        });

        self.add_directive(MetaDirective {
            name: Text::Borrowed("oneOf"),
            description: Some(
                "Indicates that an Input Object is a OneOf Input Object (and thus requires \
                exactly one of its field be provided)"
                    .into(),
            ),
            locations: vec![__DirectiveLocation::INPUT_OBJECT],
            args: Default::default(),
            is_repeatable: false,
            deprecation: Deprecation::NoDeprecated,
            visible: None,
            composable: None,
        });

        // create system scalars
        <bool as InputType>::create_type_info(self);
        <i32 as InputType>::create_type_info(self);
        // `Float` has double precision. What does not fit an `f32` is an error of the
        // argument that is one.
        <f64 as InputType>::create_type_info(self);
        <String as InputType>::create_type_info(self);
        <ID as InputType>::create_type_info(self);
    }

    pub fn create_input_type<T, F>(&mut self, type_id: MetaTypeId, mut f: F) -> Text
    where
        T: InputType,
        F: FnMut(&mut Registry) -> MetaType,
    {
        self.create_named(
            &mut f,
            type_id,
            std::any::type_name::<T>(),
            T::type_name,
            T::qualified_type_name,
        )
    }

    pub fn create_output_type<T, F>(&mut self, type_id: MetaTypeId, mut f: F) -> Text
    where
        T: OutputType + ?Sized,
        F: FnMut(&mut Registry) -> MetaType,
    {
        self.create_named(
            &mut f,
            type_id,
            std::any::type_name::<T>(),
            T::type_name,
            T::qualified_type_name,
        )
    }

    pub fn create_subscription_type<T, F>(&mut self, mut f: F) -> Text
    where
        T: SubscriptionType + ?Sized,
        F: FnMut(&mut Registry) -> MetaType,
    {
        self.create_named(
            &mut f,
            MetaTypeId::Object,
            std::any::type_name::<T>(),
            T::type_name,
            T::qualified_type_name,
        )
    }

    /// Adds a type unless it is there, and returns its qualified name.
    #[inline(never)]
    fn create_named(
        &mut self,
        f: &mut dyn FnMut(&mut Registry) -> MetaType,
        type_id: MetaTypeId,
        rust_typename: &'static str,
        name: fn() -> Cow<'static, str>,
        qualified_name: fn() -> Text,
    ) -> Text {
        self.create_type(f, name(), rust_typename, type_id, Identity::Named);
        qualified_name()
    }

    pub(crate) fn create_type(
        &mut self,
        f: &mut dyn FnMut(&mut Registry) -> MetaType,
        name: Text,
        rust_typename: &'static str,
        type_id: MetaTypeId,
        identity: Identity,
    ) {
        let literal = match name {
            Text::Borrowed(name) => Some(name),
            Text::Owned(_) => None,
        };
        let known =
            literal.and_then(|name| self.recent.find(name, rust_typename, type_id, identity));
        if let Some(at) = known {
            self.recent.last = TypeIndex::of(at);
            return;
        }
        let asked = |at| {
            literal.map(|name| RegisteredType {
                name,
                rust_typename,
                type_id,
                identity,
                at,
            })
        };
        match self.types.get_full(&name) {
            Some((at, _, ty)) => {
                self.recent.last = TypeIndex::of(at);
                if let Some(wanted) = &mut self.wanted
                    && is_of_introspection(&name)
                {
                    return wanted.push(name);
                }
                if let Some(ty) = asked(at) {
                    self.recent.put(ty);
                }
                if let Some(prev_typename) = ty.rust_typename() {
                    if prev_typename == "__fake_type__" {
                        return;
                    }

                    let is_other = match type_id {
                        // A generic scalar is one for all of its parameters.
                        MetaTypeId::Scalar => {
                            generic_name(rust_typename) != generic_name(prev_typename)
                        }
                        _ => {
                            self.recent.is_other(at, identity)
                                // Most often it is the same text in the same place.
                                || !std::ptr::eq(rust_typename, prev_typename)
                                    && rust_typename != prev_typename
                        }
                    } && !self.ignore_name_conflicts.contains(&name);
                    if is_other || ty.type_id() != type_id {
                        self.error
                            .get_or_insert_with(|| SchemaError::DuplicateType {
                                name: name.to_string(),
                                rust_types: Some([prev_typename, rust_typename]),
                            });
                    }
                }
            }
            None => {
                // Inserting a fake type before calling the function allows recursive types to
                // exist.
                let fake = type_id.create_fake_type(rust_typename);
                let (at, _) = self.types.insert_full(name.clone(), fake);
                self.recent.identify(at, identity);
                if let Some(ty) = asked(at) {
                    self.recent.put(ty);
                }
                // The type may be made while another one is.
                let outer = self.clash.take();
                let outer_type = self.recent.making.replace(at);
                let ty = f(self);
                self.recent.making = outer_type;
                if let Some(member) = std::mem::replace(&mut self.clash, outer) {
                    self.error.get_or_insert_with(|| SchemaError::Duplicate {
                        at: SchemaCoordinate::Member {
                            ty: &name,
                            member: &member,
                        }
                        .to_string(),
                    });
                }
                *self.types.get_mut(&name).unwrap() = ty;
                self.recent.last = TypeIndex::of(at);
            }
        }
    }

    /// Adds a type and returns a copy. Not generic, so that copying one, which is
    /// long, is compiled once.
    #[inline(never)]
    fn create_and_get(
        &mut self,
        create: fn(&mut Registry) -> Text,
        name: fn() -> Cow<'static, str>,
    ) -> MetaType {
        create(self);
        let name = name();
        if let Some(at) = self.types.get_index_of(&*name) {
            self.take_back(at);
        }
        self.types
            .get(&*name)
            .cloned()
            .expect("You definitely encountered a bug!")
    }

    /// Notes that the type which is being made has two fields of this name. No
    /// macro sees the fields of a `ComplexObject`, or of what is flattened or
    /// merged, next to the others. One of the two would be left out.
    fn clash(&mut self, name: Text) {
        self.clash.get_or_insert(name);
    }

    /// Adds fields that are written elsewhere to those of a type.
    #[doc(hidden)]
    pub fn join_fields(
        &mut self,
        fields: &mut IndexMap<Text, MetaField>,
        more: Vec<(Text, MetaField)>,
    ) {
        for (name, field) in more {
            if fields.contains_key(&name) {
                self.clash(name.clone());
            }
            fields.insert(name, field);
        }
    }

    /// The fields of the flattened object `T`.
    #[doc(hidden)]
    pub fn flattened_fields<T: OutputType>(&mut self) -> Vec<(Text, MetaField)> {
        match self.create_fake_output_type::<T>() {
            MetaType::Object { fields, .. } => fields.into_iter().collect(),
            _ => Vec::new(),
        }
    }

    /// Adds the fields of the flattened input object `T`. If that is secret, each of
    /// them is, as part of the object around it.
    #[doc(hidden)]
    pub fn flatten_input<T: InputType>(
        &mut self,
        fields: &mut IndexMap<Text, MetaInputValue>,
        is_secret: bool,
    ) {
        let ty = self.create_fake_input_type::<T>();
        self.flatten_input_fields(ty, fields, is_secret);
    }

    fn flatten_input_fields(
        &mut self,
        ty: MetaType,
        fields: &mut IndexMap<Text, MetaInputValue>,
        is_secret: bool,
    ) {
        if let MetaType::InputObject { input_fields, .. } = ty {
            for (name, mut field) in input_fields {
                field.is_secret |= is_secret;
                if fields.contains_key(&name) {
                    self.clash(name.clone());
                }
                fields.insert(name, field);
            }
        }
    }

    /// The fields of a merged object, whose members register themselves.
    #[doc(hidden)]
    pub fn merged_fields(
        &mut self,
        members: &[fn(&mut Registry) -> Text],
    ) -> (IndexMap<Text, MetaField>, CacheControl) {
        let names: Vec<Text> = members
            .iter()
            .map(|create_type_info| create_type_info(self))
            .collect();
        self.merge_fields(&names)
    }

    /// The same for one that has a cache control beside those of its members.
    #[doc(hidden)]
    pub fn merged_object(
        &mut self,
        cache_control: CacheControl,
        members: &[fn(&mut Registry) -> Text],
    ) -> (IndexMap<Text, MetaField>, CacheControl) {
        let (fields, merged) = self.merged_fields(members);
        (fields, merged.merge(&cache_control))
    }

    /// The same for objects that are there already.
    ///
    /// The fields of a member are moved. Those that turn out to be used get them back, see
    /// [`take_back`](Self::take_back).
    fn merge_fields(&mut self, names: &[Text]) -> (IndexMap<Text, MetaField>, CacheControl) {
        let mut count = 0;
        let mut members = Vec::with_capacity(names.len());
        for name in names {
            let name = MetaTypeName::concrete_typename(name);
            let Some(at) = self.types.get_index_of(name) else {
                continue;
            };
            self.take_back(at);
            if let Some(MetaType::Object {
                fields,
                cache_control,
                ..
            }) = self.types.get(name)
            {
                count += fields.len();
                members.push((at, *cache_control));
            }
        }
        let mut merged_cache_control = members
            .iter()
            .fold(CacheControl::default(), |merged, (_, it)| merged.merge(it));
        // The max age of one member says nothing about the fields of another. If
        // some have none, those that do say it for each of their fields.
        let is_mixed = members.iter().any(|(_, it)| it.max_age == 0);
        if is_mixed {
            merged_cache_control.max_age = 0;
        }
        let mut merged = IndexMap::with_capacity_and_hasher(count, Default::default());
        let mut clash = None;
        for (at, &(member, cache_control)) in members.iter().enumerate() {
            let changes = is_mixed && cache_control.max_age != 0;
            // One that is there twice has them for the second time as well.
            let is_last = members[at + 1..].iter().all(|(other, _)| *other != member);
            let Some((_, MetaType::Object { fields, .. })) = self.types.get_index_mut(member)
            else {
                continue;
            };
            // Those that change here are not those of the member any more.
            let mut fields = match self.recent.making.filter(|_| is_last && !changes) {
                Some(merged_type) if !fields.is_empty() => {
                    let lent = Lent {
                        merged: merged_type,
                        first: merged.len(),
                        count: fields.len(),
                    };
                    self.lent.insert(member, lent);
                    std::mem::take(fields)
                }
                _ => fields.clone(),
            };
            if changes {
                for field in fields.values_mut() {
                    self.set_max_age(field, cache_control.max_age);
                }
            }
            for (name, field) in fields {
                if let Some(other) = merged.insert(name, field) {
                    clash.get_or_insert(other.name);
                }
            }
        }
        if let Some(name) = clash {
            self.clash(name);
        }
        (merged, merged_cache_control)
    }

    /// Gives an object its fields back, if a merged one has them: those of that one are
    /// copied. Whoever looks at the fields of an object before it is known which types are
    /// used has to call this.
    pub(super) fn take_back(&mut self, member: usize) {
        let Some(lent) = self.lent.remove(&member) else {
            return;
        };
        // It may be a member of another one. As a type is there before those that it is
        // merged into are done, this ends.
        self.take_back(lent.merged);
        let fields = self.types.get_index(lent.merged).and_then(|(_, ty)| {
            let fields = ty.fields()?;
            fields.get_range(lent.first..lent.first + lent.count)
        });
        // Without them two had one name, which is an error of its own.
        let own: IndexMap<_, _> = fields
            .into_iter()
            .flatten()
            .map(|(name, field)| (name.clone(), field.clone()))
            .collect();
        if let Some((_, MetaType::Object { fields, .. })) = self.types.get_index_mut(member) {
            *fields = own;
        }
    }

    /// The same for all of them.
    pub(crate) fn take_all_back(&mut self) {
        while let Some(member) = self.lent.keys().next().copied() {
            self.take_back(member);
        }
    }

    /// The fields of an object, which are also those of another one, with more.
    pub(crate) fn fields_of(
        &mut self,
        create_type_info: fn(&mut Registry) -> Text,
    ) -> Vec<(Text, MetaField)> {
        let name = create_type_info(self);
        let name = MetaTypeName::concrete_typename(&name);
        if let Some(at) = self.types.get_index_of(name) {
            self.take_back(at);
        }
        match self.types.get(name) {
            Some(MetaType::Object { fields, .. }) => fields.clone().into_iter().collect(),
            _ => Vec::new(),
        }
    }

    /// Gives a field the max age of the object it is in, unless it has one.
    fn set_max_age(&self, field: &mut MetaField, max_age: i32) {
        if field.cache_control.max_age != 0 {
            return;
        }
        field.cache_control.max_age = match self.concrete_type_by_name(&field.ty) {
            // An object answers for the field, and so does its lack of a max age.
            Some(MetaType::Object { cache_control, .. }) if cache_control.max_age == 0 => 0,
            Some(MetaType::Object { cache_control, .. }) => cache_control.max_age.min(max_age),
            Some(ty) if ty.is_composite() => 0,
            _ => max_age,
        };
    }

    /// Adds the type of a field and the field, and returns the latter for further
    /// setup.
    ///
    /// The derive macros call this instead of building and moving a `MetaField`
    /// in generated code, which keeps the code generated per field small.
    #[doc(hidden)]
    pub fn add_field<'a>(
        &mut self,
        fields: &'a mut IndexMap<Text, MetaField>,
        name: &'static str,
        ty: TypeRef,
    ) -> &'a mut MetaField {
        let created = self.create_type_by_ref(ty);
        let type_index = self.recent.last;
        if fields.contains_key(name) {
            self.clash(Text::Borrowed(name));
        }
        let field = add_field(fields, name, created);
        field.type_index = type_index;
        field.name_is_checked = true;
        field.sure = ty.is_sure();
        field
    }

    /// Adds a field to the list of a `ComplexObject`. See
    /// [`add_field`](Self::add_field).
    #[doc(hidden)]
    pub fn push_field<'a>(
        &mut self,
        fields: &'a mut Vec<(Text, MetaField)>,
        name: &'static str,
        ty: TypeRef,
    ) -> &'a mut MetaField {
        let mut field = MetaField::new(name, self.create_type_by_ref(ty));
        field.type_index = self.recent.last;
        field.name_is_checked = true;
        field.sure = ty.is_sure();
        let index = fields.len();
        fields.push((Text::Borrowed(name), field));
        &mut fields[index].1
    }

    pub fn create_fake_output_type<T: OutputType>(&mut self) -> MetaType {
        self.create_and_get(T::create_type_info, T::type_name)
    }

    pub fn create_fake_input_type<T: InputType>(&mut self) -> MetaType {
        self.create_and_get(T::create_type_info, T::type_name)
    }

    pub fn create_fake_subscription_type<T: SubscriptionType>(&mut self) -> MetaType {
        self.create_and_get(T::create_type_info, T::type_name)
    }

    /// A directive where it is used. If there is no value for one of its
    /// arguments, that is the error of the schema.
    #[doc(hidden)]
    pub fn directive_call(
        &mut self,
        directive: std::result::Result<MetaDirectiveInvocation, SchemaError>,
    ) -> MetaDirectiveInvocation {
        directive.unwrap_or_else(|error| {
            self.error.get_or_insert(error);
            MetaDirectiveInvocation {
                name: Text::Borrowed(""),
                args: IndexMap::default(),
            }
        })
    }

    /// Whether a directive is not there yet. From then on it is, until
    /// [`add_directive`](Self::add_directive) says what it looks like.
    #[doc(hidden)]
    pub fn starts_directive(&mut self, name: &str) -> bool {
        if self.directives.contains_key(name) {
            return false;
        }
        self.add_directive(MetaDirective {
            name: Cow::Owned(name.to_owned()),
            description: None,
            locations: Vec::new(),
            args: IndexMap::default(),
            is_repeatable: false,
            deprecation: Deprecation::NoDeprecated,
            visible: None,
            composable: None,
        });
        true
    }

    /// The first directive that is used in its own definition: on one of its
    /// arguments, in the type of one, or in a directive that is there. It is
    /// where the last use on the way back to it is, such as `@directive(argument:)`
    /// or `Type.field`.
    #[must_use]
    fn directive_cycle(&self) -> Option<String> {
        let mut seen = HashSet::default();
        let mut left = Vec::new();
        self.directives.keys().find_map(|directive| {
            seen.clear();
            left.push(Defined::Directive(directive));
            while let Some(defined) = left.pop() {
                if !seen.insert(defined) {
                    continue;
                }
                for (at, uses) in self.used_in(defined) {
                    if uses == Defined::Directive(directive) {
                        let coordinate = match defined {
                            Defined::Directive(name) => SchemaCoordinate::Directive(name),
                            Defined::Type(name) => SchemaCoordinate::Type(name),
                        };
                        let coordinate = match (defined, at) {
                            (_, None) => coordinate,
                            (Defined::Directive(_), Some(argument)) => {
                                coordinate.argument(argument)
                            }
                            (Defined::Type(_), Some(member)) => coordinate.member(member),
                        };
                        return Some(coordinate.to_string());
                    }
                    left.push(uses);
                }
            }
            None
        })
    }

    /// The directives and the types that something is defined with, and in which
    /// part of it.
    fn used_in<'a>(&'a self, defined: Defined<'a>) -> Vec<(Option<&'a str>, Defined<'a>)> {
        fn applied<'a>(
            at: Option<&'a str>,
            directives: &'a [MetaDirectiveInvocation],
        ) -> impl Iterator<Item = (Option<&'a str>, Defined<'a>)> {
            directives
                .iter()
                .map(move |directive| (at, Defined::Directive(&directive.name)))
        }

        fn inputs<'a>(
            values: &'a IndexMap<Text, MetaInputValue>,
        ) -> impl Iterator<Item = (Option<&'a str>, Defined<'a>)> {
            values.values().flat_map(|value| {
                let at = Some(&*value.name);
                let ty = Defined::Type(MetaTypeName::concrete_typename(&value.ty));
                applied(at, &value.directive_invocations).chain([(at, ty)])
            })
        }

        match defined {
            Defined::Directive(name) => self
                .directives
                .get(name)
                .map(|directive| inputs(&directive.args).collect()),
            Defined::Type(name) => {
                self.types.get(name).map(|ty| match ty {
                    MetaType::Scalar {
                        directive_invocations,
                        ..
                    } => applied(None, directive_invocations).collect(),
                    MetaType::Enum {
                        enum_values,
                        directive_invocations,
                        ..
                    } => applied(None, directive_invocations)
                        .chain(enum_values.values().flat_map(|value| {
                            applied(Some(&value.name), &value.directive_invocations)
                        }))
                        .collect(),
                    MetaType::InputObject {
                        input_fields,
                        directive_invocations,
                        ..
                    } => applied(None, directive_invocations)
                        .chain(inputs(input_fields))
                        .collect(),
                    _ => Vec::new(),
                })
            }
        }
        .unwrap_or_default()
    }

    /// A type says that it implements an interface, and not which interfaces that
    /// one implements. A schema has to name them all, and the objects that an
    /// interface can be do not include other interfaces.
    pub(crate) fn inherit_interfaces(&mut self) {
        // The objects that an interface can be are in the order of this.
        self.sort_types();
        let mut objects = Vec::new();
        for (name, ty) in &self.types {
            let Some(own) = self.implements.get(name) else {
                continue;
            };
            let mut all = own.clone();
            let mut idx = 0;
            while let Some(interface) = all.get_index(idx) {
                if let Some(inherited) = self.implements.get(interface) {
                    all.extend(inherited.iter().cloned().collect::<Vec<_>>());
                }
                idx += 1;
            }
            objects.push((name.clone(), matches!(ty, MetaType::Object { .. }), all));
        }

        for (name, is_object, interfaces) in objects {
            for interface in &interfaces {
                if let Some(MetaType::Interface { possible_types, .. }) =
                    self.types.get_mut(interface)
                {
                    if is_object {
                        possible_types.insert(name.clone());
                    } else {
                        possible_types.shift_remove(&name);
                    }
                }
            }
            self.implements.insert(name, interfaces);
        }
    }

    /// Adds a directive. One that types have is added for each use, so another one of its
    /// name is told by what it looks like.
    pub fn add_directive(&mut self, directive: MetaDirective) {
        if let Some(other) = self.directives.get(&directive.name)
            // One that has just been started has none.
            && !other.locations.is_empty()
            && !directive.is_like(other)
        {
            return self.refuse_directive(&directive.name);
        }
        self.directives.insert(directive.name.clone(), directive);
    }

    /// Adds one that queries can use. Those of the library are there, and those that a
    /// type of the schema has.
    pub(crate) fn add_custom_directive(&mut self, directive: &dyn CustomDirectiveFactory) {
        let name = directive.name();
        if self.directives.contains_key(&name) {
            self.refuse_directive(&name);
        } else {
            directive.register(self);
        }
    }

    /// The error for the second directive of a name.
    fn refuse_directive(&mut self, name: &str) {
        self.error.get_or_insert_with(|| SchemaError::Duplicate {
            at: SchemaCoordinate::Directive(name).to_string(),
        });
    }

    pub fn add_implements(&mut self, ty: Text, interface: Text) {
        self.implements.entry(ty).or_default().insert(interface);
    }

    /// The name of a type as the schema has it. Without such a type it is empty,
    /// which is the name of none.
    pub(crate) fn known_name(&self, type_name: &str) -> &str {
        self.types
            .get_key_value(type_name)
            .map_or("", |(name, _)| name)
    }

    /// Whether a fragment on `condition` is about objects of the type
    /// `type_name`: that is the type itself, an interface it implements, or a
    /// union it is in.
    pub(crate) fn covers(&self, condition: &str, type_name: &str) -> bool {
        type_name == condition
            || self
                .implements
                .get(type_name)
                .is_some_and(|interfaces| interfaces.contains(condition))
            || self
                .types
                .get(condition)
                .is_some_and(|ty| ty.is_possible_type(type_name))
    }

    pub fn add_keys(&mut self, ty: &str, keys: impl Into<Text>) {
        let all_keys = match self.types.get_mut(ty) {
            Some(MetaType::Object { keys: all_keys, .. }) => all_keys,
            Some(MetaType::Interface { keys: all_keys, .. }) => all_keys,
            _ => return,
        };
        if let Some(all_keys) = all_keys {
            all_keys.push(keys.into());
        } else {
            *all_keys = Some(vec![keys.into()]);
        }
    }

    /// Adds what an entity resolver takes. Its keys are a key of the type, where an
    /// input object names its fields too.
    #[doc(hidden)]
    pub fn add_entity_params(&mut self, ty: &Text, params: &[EntityParam]) {
        let mut keys = String::new();
        for param in params.iter().filter(|param| param.is_key) {
            self.write_key(&mut keys, param.name, &param.ty, &mut Vec::new());
        }
        self.add_keys(ty, keys);

        let mut known = self.entity_params.remove(ty).unwrap_or_default();
        for param in params {
            let mut value = MetaInputValue::new(param.name, param.ty.clone());
            value.is_secret = param.is_secret;
            // Two resolvers for one type may take the same one. A representation does
            // not say which of them it is for.
            if let Some(other) = known.get(param.name) {
                value.is_secret |= other.is_secret || !self.is_alike(&other.ty, &value.ty);
            }
            known.insert(value.name.clone(), value);
        }
        self.entity_params.insert(ty.clone(), known);
    }

    /// Whether values of both types have the same secrets in them.
    fn is_alike(&self, a: &str, b: &str) -> bool {
        let has_none = |ty| {
            let ty = self.concrete_type_by_name(ty);
            ty.is_some_and(|ty| !matches!(ty, MetaType::InputObject { .. }))
        };
        MetaTypeName::concrete_typename(a) == MetaTypeName::concrete_typename(b)
            || has_none(a) && has_none(b)
    }

    /// Checks the pattern of an argument that is not in the schema: that of a
    /// resolver for an entity.
    #[doc(hidden)]
    pub fn check_entity_pattern(&mut self, ty: &str, method: &str, name: &str, pattern: &str) {
        #[cfg(feature = "regex")]
        if self.error.is_none()
            && let Err(error) = crate::validators::check_pattern(pattern)
        {
            self.error = Some(SchemaError::InvalidPattern {
                at: format!("{ty}: {method}({name}:)"),
                pattern: pattern.to_owned(),
                error,
            });
        }
        // The macro names `Pattern` as well, which is not there either.
        #[cfg(not(feature = "regex"))]
        let _ = (ty, method, name, pattern);
    }

    /// `within` holds the input objects around the key, so that one that
    /// contains itself ends.
    fn write_key<'a>(
        &'a self,
        keys: &mut String,
        name: &str,
        ty: &'a str,
        within: &mut Vec<&'a str>,
    ) {
        if !keys.is_empty() && !keys.ends_with("{ ") {
            keys.push(' ');
        }
        keys.push_str(name);
        // A list or a nullable object is not taken apart.
        let Some(ty) = ty.strip_suffix('!') else {
            return;
        };
        if let Some(MetaType::InputObject {
            input_fields,
            oneof: false,
            ..
        }) = self.types.get(ty)
            && !within.contains(&ty)
        {
            within.push(ty);
            keys.push_str(" { ");
            for field in input_fields.values() {
                self.write_key(keys, &field.name, &field.ty, within);
            }
            keys.push_str(" }");
            within.pop();
        }
    }

    pub fn concrete_type_by_name(&self, type_name: &str) -> Option<&MetaType> {
        self.types.get(MetaTypeName::concrete_typename(type_name))
    }

    pub fn concrete_type_by_parsed_type(&self, query_type: &ParsedType) -> Option<&MetaType> {
        match &query_type.base {
            ParsedBaseType::Named(name) => self.types.get(name.as_str()),
            ParsedBaseType::List(ty) => self.concrete_type_by_parsed_type(ty),
        }
    }

    /// Finds out whether responses say how long they may be cached.
    pub(crate) fn find_cache_control(&mut self) {
        let none = CacheControl::default();
        self.uses_cache_control = self.default_max_age.is_some()
            || self.types.values().any(|ty| {
                let of_type = match ty {
                    MetaType::Object { cache_control, .. } => *cache_control,
                    _ => none,
                };
                let mut fields = ty.fields().into_iter().flat_map(IndexMap::values);
                of_type != none || fields.any(|field| field.cache_control != none)
            });
    }

    /// What holds for a field that has to have a max age, and has none.
    pub(crate) fn max_age_if_unset(&self) -> CacheControl {
        let max_age = match self.default_max_age {
            None | Some(0) => CacheControl::NO_STORE,
            Some(seconds) => i32::try_from(seconds).unwrap_or(i32::MAX),
        };
        CacheControl {
            public: true,
            max_age,
        }
    }

    /// Which of the fields that every query object has goes by a name.
    #[cfg(feature = "resolvers")]
    pub(crate) fn query_field(&self, name: &str) -> Option<QueryField> {
        let field = match name {
            "__schema" => QueryField::Schema,
            "__type" => QueryField::Type,
            "_entities" => QueryField::Entities,
            "_service" => QueryField::Service,
            _ => return None,
        };
        let is_there = field.is_introspection() || self.enable_federation || self.has_entities();
        is_there.then_some(field)
    }

    /// Whether operations start at this object.
    pub(crate) fn is_root(&self, name: &str) -> bool {
        self.query_type == name
            || self.mutation_type.as_deref() == Some(name)
            || self.subscription_type.as_deref() == Some(name)
    }

    pub(crate) fn has_entities(&self) -> bool {
        self.types.values().any(|ty| match ty {
            MetaType::Object {
                keys: Some(keys),
                resolvable: true,
                ..
            }
            | MetaType::Interface {
                keys: Some(keys), ..
            } => !keys.is_empty(),
            _ => false,
        })
    }

    /// The objects that a representation can name. Objects of an interface with
    /// `@key` are among them, as its entity resolver returns one of those.
    fn entities(&self) -> IndexSet<Text> {
        let mut entities = IndexSet::default();
        for ty in self.types.values() {
            match ty {
                MetaType::Object {
                    name,
                    keys: Some(keys),
                    resolvable: true,
                    ..
                } if !keys.is_empty() => {
                    entities.insert(name.clone());
                }
                MetaType::Interface {
                    keys: Some(keys),
                    possible_types,
                    ..
                } if !keys.is_empty() => {
                    let objects = possible_types.iter().filter(|name| {
                        matches!(
                            self.types.get(*name),
                            Some(MetaType::Object {
                                resolvable: true,
                                ..
                            })
                        )
                    });
                    entities.extend(objects.cloned());
                }
                _ => {}
            }
        }
        entities
    }

    /// Each type annotated with @key should be added to the _Entity union.
    /// If no types are annotated with the key directive, then the _Entity union
    /// and Query._entities field should be removed from the schema.
    ///
    /// [Reference](https://www.apollographql.com/docs/federation/federation-spec/#resolve-requests-for-entities).
    fn create_entity_type_and_root_field(&mut self) {
        let possible_types = self.entities();

        // Without it the check of the roots has the error.
        if let Some(MetaType::Object { fields, .. }) = self.types.get_mut(&self.query_type) {
            fields.insert(
                Text::Borrowed("_service"),
                MetaField {
                    name: Text::Borrowed("_service"),
                    description: None,
                    args: Default::default(),
                    ty: Text::Borrowed("_Service!"),
                    type_index: Default::default(),
                    deprecation: Default::default(),
                    cache_control: Default::default(),
                    external: false,
                    requires: None,
                    provides: None,
                    shareable: false,
                    inaccessible: false,
                    tags: Default::default(),
                    override_from: None,
                    visible: None,
                    compute_complexity: None,
                    #[cfg(feature = "dynamic-schema")]
                    dynamic_complexity: None,
                    directive_invocations: vec![],
                    requires_scopes: vec![],
                    sure: false,
                    name_is_checked: false,
                },
            );
        }

        if !possible_types.is_empty() {
            self.types.insert(
                Text::Borrowed("_Entity"),
                MetaType::Union {
                    name: Text::Borrowed("_Entity"),
                    description: None,
                    possible_types,
                    visible: None,
                    inaccessible: false,
                    tags: Default::default(),
                    rust_typename: Some("graphql_turbo::federation::Entity"),
                    directive_invocations: vec![],
                },
            );

            if let Some(MetaType::Object { fields, .. }) = self.types.get_mut(&self.query_type) {
                fields.insert(
                    Text::Borrowed("_entities"),
                    MetaField {
                        name: Text::Borrowed("_entities"),
                        description: None,
                        args: {
                            let mut args = IndexMap::default();
                            args.insert(
                                Text::Borrowed("representations"),
                                MetaInputValue {
                                    name: Text::Borrowed("representations"),
                                    description: None,
                                    ty: Text::Borrowed("[_Any!]!"),
                                    type_index: Default::default(),
                                    deprecation: Deprecation::NoDeprecated,
                                    default_value: None,
                                    visible: None,
                                    inaccessible: false,
                                    tags: Default::default(),
                                    is_secret: false,
                                    pattern: None,
                                    directive_invocations: vec![],
                                    name_is_checked: false,
                                },
                            );
                            args
                        },
                        ty: Text::Borrowed("[_Entity]!"),
                        type_index: Default::default(),
                        deprecation: Default::default(),
                        cache_control: Default::default(),
                        external: false,
                        requires: None,
                        provides: None,
                        shareable: false,
                        visible: None,
                        inaccessible: false,
                        tags: Default::default(),
                        override_from: None,
                        compute_complexity: None,
                        #[cfg(feature = "dynamic-schema")]
                        dynamic_complexity: None,
                        directive_invocations: vec![],
                        requires_scopes: vec![],
                        sure: false,
                        name_is_checked: false,
                    },
                );
            }
        }
    }

    /// What introspection adds must not be there: it would take its place, or have it
    /// replaced.
    fn refuse_introspection_names(&mut self) {
        let mut is_there = INTROSPECTION_TYPES
            .iter()
            .filter(|name| match &self.wanted {
                Some(wanted) => wanted.contains(&Text::Borrowed(**name)),
                None => self.types.contains_key(**name),
            })
            .map(|name| SchemaCoordinate::Type(name).to_string());
        let query = SchemaCoordinate::Type(&self.query_type);
        let fields = self.types.get(&self.query_type).and_then(MetaType::fields);
        let field = ["__schema", "__type"]
            .into_iter()
            .find(|name| fields.is_some_and(|fields| fields.contains_key(*name)))
            .map(|name| query.member(name).to_string());
        if let Some(at) = field.or_else(|| is_there.next()) {
            self.error.get_or_insert(SchemaError::ReservedName { at });
        }
    }

    /// Adds the types of introspection when the others are there, so that all are sorted at
    /// once. If one has the name of another, [`finish_introspection`] has the error for it.
    ///
    /// [`finish_introspection`]: Self::finish_introspection
    pub(crate) fn create_introspection_types(&mut self) {
        if self.wanted.is_none()
            && !INTROSPECTION_TYPES
                .iter()
                .any(|name| self.types.contains_key(*name))
        {
            __Schema::create_type_info(self);
            self.wanted = Some(Vec::new());
        }
    }

    /// Adds the fields of introspection to the query, and the types if they are missing.
    pub(crate) fn finish_introspection(&mut self) {
        self.refuse_introspection_names();
        if self.wanted.is_none() {
            __Schema::create_type_info(self);
        }

        if let Some(MetaType::Object { fields, .. }) = self.types.get_mut(&self.query_type) {
            fields.reserve_exact(2);
            fields.insert(
                Text::Borrowed("__schema"),
                MetaField {
                    name: Text::Borrowed("__schema"),
                    description: Some(Text::Borrowed(
                        "Access the current type schema of this server.",
                    )),
                    args: Default::default(),
                    ty: Text::Borrowed("__Schema!"),
                    type_index: Default::default(),
                    deprecation: Default::default(),
                    cache_control: Default::default(),
                    external: false,
                    requires: None,
                    provides: None,
                    shareable: false,
                    inaccessible: false,
                    tags: Default::default(),
                    visible: None,
                    compute_complexity: None,
                    #[cfg(feature = "dynamic-schema")]
                    dynamic_complexity: None,
                    override_from: None,
                    directive_invocations: vec![],
                    requires_scopes: vec![],
                    sure: false,
                    name_is_checked: false,
                },
            );

            fields.insert(
                Text::Borrowed("__type"),
                MetaField {
                    name: Text::Borrowed("__type"),
                    description: Some(Text::Borrowed(
                        "Request the type information of a single type.",
                    )),
                    args: {
                        let mut args = IndexMap::default();
                        args.insert(
                            Text::Borrowed("name"),
                            MetaInputValue {
                                name: Text::Borrowed("name"),
                                description: None,
                                ty: Text::Borrowed("String!"),
                                type_index: Default::default(),
                                deprecation: Deprecation::NoDeprecated,
                                default_value: None,
                                visible: None,
                                inaccessible: false,
                                tags: Default::default(),
                                is_secret: false,
                                pattern: None,
                                directive_invocations: vec![],
                                name_is_checked: false,
                            },
                        );
                        args
                    },
                    ty: Text::Borrowed("__Type"),
                    type_index: Default::default(),
                    deprecation: Default::default(),
                    cache_control: Default::default(),
                    external: false,
                    requires: None,
                    provides: None,
                    shareable: false,
                    inaccessible: false,
                    tags: Default::default(),
                    override_from: None,
                    visible: None,
                    compute_complexity: None,
                    #[cfg(feature = "dynamic-schema")]
                    dynamic_complexity: None,
                    directive_invocations: vec![],
                    requires_scopes: vec![],
                    sure: false,
                    name_is_checked: false,
                },
            );
        }
    }

    pub(crate) fn create_federation_types(&mut self) {
        <Any as InputType>::create_type_info(self);

        self.types.insert(
            Text::Borrowed("_Service"),
            MetaType::Object {
                name: Text::Borrowed("_Service"),
                description: None,
                fields: {
                    let mut fields = IndexMap::default();
                    fields.insert(
                        Text::Borrowed("sdl"),
                        MetaField {
                            name: Text::Borrowed("sdl"),
                            description: None,
                            args: Default::default(),
                            ty: Text::Borrowed("String!"),
                            type_index: Default::default(),
                            deprecation: Default::default(),
                            cache_control: Default::default(),
                            external: false,
                            requires: None,
                            provides: None,
                            shareable: false,
                            visible: None,
                            inaccessible: false,
                            tags: Default::default(),
                            override_from: None,
                            compute_complexity: None,
                            #[cfg(feature = "dynamic-schema")]
                            dynamic_complexity: None,
                            directive_invocations: vec![],
                            requires_scopes: vec![],
                            sure: false,
                            name_is_checked: false,
                        },
                    );
                    fields
                },
                cache_control: Default::default(),
                extends: false,
                shareable: false,
                resolvable: true,
                interface_object: false,
                keys: None,
                visible: None,
                inaccessible: false,
                tags: Default::default(),
                is_subscription: false,
                rust_typename: Some("graphql_turbo::federation::Service"),
                directive_invocations: vec![],
                requires_scopes: vec![],
            },
        );

        self.create_entity_type_and_root_field();
    }

    pub fn names(&self) -> Vec<String> {
        let mut names = HashSet::default();

        for d in self.directives.values() {
            names.insert(d.name.clone());
            names.extend(d.args.values().map(|arg| arg.name.clone()));
        }

        for ty in self.types.values() {
            match ty {
                MetaType::Scalar { name, .. } | MetaType::Union { name, .. } => {
                    names.insert(name.clone());
                }
                MetaType::Object { name, fields, .. }
                | MetaType::Interface { name, fields, .. } => {
                    names.insert(name.clone());
                    names.extend(
                        fields
                            .values()
                            .map(|field| {
                                std::iter::once(field.name.clone())
                                    .chain(field.args.values().map(|arg| arg.name.clone()))
                            })
                            .flatten(),
                    );
                }
                MetaType::Enum {
                    name, enum_values, ..
                } => {
                    names.insert(name.clone());
                    names.extend(enum_values.values().map(|value| value.name.clone()));
                }
                MetaType::InputObject {
                    name, input_fields, ..
                } => {
                    names.insert(name.clone());
                    names.extend(input_fields.values().map(|field| field.name.clone()));
                }
            }
        }

        names.into_iter().map(Text::into_owned).collect()
    }

    pub fn set_description(&mut self, name: impl AsRef<str>, desc: impl Into<Text>) {
        let desc = desc.into();
        match self.types.get_mut(name.as_ref()) {
            Some(MetaType::Scalar { description, .. }) => *description = Some(desc),
            Some(MetaType::Object { description, .. }) => *description = Some(desc),
            Some(MetaType::Interface { description, .. }) => *description = Some(desc),
            Some(MetaType::Union { description, .. }) => *description = Some(desc),
            Some(MetaType::Enum { description, .. }) => *description = Some(desc),
            Some(MetaType::InputObject { description, .. }) => *description = Some(desc),
            None => {}
        }
    }

    /// Puts the fields of all types in the order of their names.
    pub(crate) fn sort_fields(&mut self) {
        for ty in self.types.values_mut() {
            match ty {
                MetaType::Object { fields, .. } | MetaType::Interface { fields, .. } => {
                    sort_map(fields);
                }
                MetaType::InputObject { input_fields, .. } => {
                    sort_map(input_fields);
                }
                MetaType::Scalar { .. } | MetaType::Enum { .. } | MetaType::Union { .. } => {}
            }
        }
    }

    /// Puts the values of all enums in the order of their names.
    pub(crate) fn sort_enum_values(&mut self) {
        for ty in self.types.values_mut() {
            if let MetaType::Enum { enum_values, .. } = ty {
                sort_map(enum_values);
            }
        }
    }

    /// Which of these types a field, an argument, also of a directive, or an input value has.
    #[cfg(feature = "dynamic-schema")]
    pub(crate) fn refers_to(&self, names: &[&str]) -> Vec<bool> {
        let mut found = vec![false; names.len()];
        let mut look = |ty: &str| {
            let ty = MetaTypeName::concrete_typename(ty);
            if let Some(found) = names
                .iter()
                .position(|name| *name == ty)
                .and_then(|at| found.get_mut(at))
            {
                *found = true;
            }
        };
        for ty in self.types.values() {
            if let MetaType::InputObject { input_fields, .. } = ty {
                input_fields.values().for_each(|field| look(&field.ty));
            }
            for field in ty.fields().into_iter().flat_map(IndexMap::values) {
                look(&field.ty);
                field.args.values().for_each(|arg| look(&arg.ty));
            }
        }
        for directive in self.directives.values() {
            directive.args.values().for_each(|arg| look(&arg.ty));
        }
        found
    }

    #[cfg(feature = "resolvers")]
    pub fn find_visible_types(&self, ctx: &Context<'_>) -> HashSet<&str> {
        let mut visible_types = HashSet::default();

        fn traverse_field<'a>(
            ctx: &Context<'_>,
            registry: &'a Registry,
            visible_types: &mut HashSet<&'a str>,
            field: &'a MetaField,
        ) {
            if !is_visible(ctx, &field.visible) {
                return;
            }

            let type_name = MetaTypeName::concrete_typename(&field.ty);
            traverse_type(ctx, registry, visible_types, type_name);
            // Without its type the field is left out, and its arguments are with it.
            if !visible_types.contains(type_name) {
                return;
            }
            for arg in field.args.values() {
                traverse_input_value(ctx, registry, visible_types, arg);
            }
        }

        fn traverse_input_value<'a>(
            ctx: &Context<'_>,
            registry: &'a Registry,
            visible_types: &mut HashSet<&'a str>,
            input_value: &'a MetaInputValue,
        ) {
            if !is_visible(ctx, &input_value.visible) {
                return;
            }

            traverse_type(
                ctx,
                registry,
                visible_types,
                MetaTypeName::concrete_typename(&input_value.ty),
            );
        }

        fn traverse_type<'a>(
            ctx: &Context<'_>,
            registry: &'a Registry,
            visible_types: &mut HashSet<&'a str>,
            type_name: &'a str,
        ) {
            if visible_types.contains(type_name) {
                return;
            }

            if let Some(ty) = registry.types.get(type_name) {
                if !ty.is_visible(ctx) {
                    return;
                }

                visible_types.insert(type_name);
                for name in registry.implements.get(type_name).into_iter().flatten() {
                    traverse_type(ctx, registry, visible_types, name);
                }
                match ty {
                    MetaType::Object { fields, .. } => {
                        for field in fields.values() {
                            traverse_field(ctx, registry, visible_types, field);
                        }
                    }
                    MetaType::Interface {
                        fields,
                        possible_types,
                        ..
                    } => {
                        for field in fields.values() {
                            traverse_field(ctx, registry, visible_types, field);
                        }
                        for type_name in possible_types.iter() {
                            traverse_type(ctx, registry, visible_types, type_name);
                        }
                    }
                    MetaType::Union { possible_types, .. } => {
                        for type_name in possible_types.iter() {
                            traverse_type(ctx, registry, visible_types, type_name);
                        }
                    }
                    MetaType::InputObject { input_fields, .. } => {
                        for field in input_fields.values() {
                            traverse_input_value(ctx, registry, visible_types, field);
                        }
                    }
                    _ => {}
                }
            }
        }

        for directive in self.directives.values() {
            if is_visible(ctx, &directive.visible) {
                for arg in directive.args.values() {
                    traverse_input_value(ctx, self, &mut visible_types, arg);
                }
            }
        }

        for type_name in Some(&self.query_type)
            .into_iter()
            .chain(self.mutation_type.iter())
            .chain(self.subscription_type.iter())
        {
            traverse_type(ctx, self, &mut visible_types, type_name);
        }

        for ty in self.types.values().filter(|ty| match ty {
            MetaType::Object {
                keys: Some(keys), ..
            }
            | MetaType::Interface {
                keys: Some(keys), ..
            } => !keys.is_empty(),
            _ => false,
        }) {
            traverse_type(ctx, self, &mut visible_types, ty.name());
        }

        for ty in self.types.values() {
            if let MetaType::Interface { possible_types, .. } = ty
                && ty.is_visible(ctx)
                && !visible_types.contains(ty.name())
            {
                for type_name in possible_types.iter() {
                    if visible_types.contains(type_name.as_ref()) {
                        traverse_type(ctx, self, &mut visible_types, ty.name());
                        break;
                    }
                }
            }
        }

        self.types
            .values()
            .filter_map(|ty| {
                let name = ty.name();
                if name.starts_with("__") || visible_types.contains(name) {
                    Some(name)
                } else {
                    None
                }
            })
            .collect()
    }
}

/// Whether a request may see what has a type, which is one with modifiers. If the type
/// is hidden, what has it is too, or it would be found there.
pub(crate) fn has_visible_type(visible_types: &HashSet<&str>, ty: &str) -> bool {
    visible_types.contains(MetaTypeName::concrete_typename(ty))
}

pub(crate) fn is_visible(ctx: &Context<'_>, visible: &Option<MetaVisibleFn>) -> bool {
    match visible {
        Some(f) => f(ctx),
        None => true,
    }
}

fn is_system_type(name: &str) -> bool {
    if name.starts_with("__") {
        return true;
    }

    name == "Boolean" || name == "Int" || name == "Float" || name == "String" || name == "ID"
}

#[cfg(test)]
mod test {
    use crate::registry::MetaDirectiveInvocation;

    #[test]
    fn test_directive_invocation_dsl() {
        let expected = r#"@testDirective(int_value: 1, str_value: "abc")"#;
        assert_eq!(
            expected.to_string(),
            MetaDirectiveInvocation {
                name: "testDirective".into(),
                args: [
                    ("int_value".into(), 1u32.into()),
                    ("str_value".into(), "abc".into())
                ]
                .into_iter()
                .collect(),
            }
            .sdl()
        )
    }
}

#[cfg(test)]
mod tests {
    #[cfg(feature = "resolvers")]
    use super::Defined;
    use crate::*;

    #[test]
    fn directives_that_need_each_other() {
        #[TypeDirective(internal, location = "ArgumentDefinition", location = "Object")]
        fn left(#[graphql(directive = right::apply(None))] a: Option<i32>) {}

        #[TypeDirective(internal, location = "ArgumentDefinition")]
        fn right(#[graphql(directive = left::apply(Some(1)))] b: Option<i32>) {}

        struct Query;

        #[Object(internal, directive = left::apply(None))]
        impl Query {
            async fn value(&self) -> i32 {
                1
            }
        }

        // Making the schema ends, and the check tells.
        let at = "@right(b:)".to_owned();
        assert_eq!(
            Schema::new(Query, EmptyMutation, EmptySubscription).err(),
            Some(registry::SchemaError::EndlessDirective { at })
        );
    }

    #[test]
    fn a_directive_in_the_type_of_its_argument() {
        #[derive(InputObject)]
        #[graphql(internal)]
        struct Limits {
            #[graphql(directive = limited::apply(None))]
            most: i32,
            within: Option<Box<Limits>>,
        }

        #[TypeDirective(internal, location = "InputFieldDefinition", location = "Object")]
        fn limited(limits: Option<Limits>) {}

        struct Query;

        #[Object(internal, directive = limited::apply(None))]
        impl Query {
            async fn value(&self) -> i32 {
                1
            }
        }

        let at = "Limits.most".to_owned();
        assert_eq!(
            Schema::new(Query, EmptyMutation, EmptySubscription).err(),
            Some(registry::SchemaError::EndlessDirective { at })
        );
    }

    // The resolver of an internal type has an argument, for which only `resolvers` has
    // the functions.
    #[cfg(feature = "resolvers")]
    #[test]
    fn a_type_that_needs_itself_is_not_a_cycle_of_directives() {
        #[derive(InputObject)]
        #[graphql(internal)]
        struct Tree {
            #[graphql(directive = noted::apply("One more.".to_owned()))]
            next: Option<Box<Tree>>,
        }

        #[TypeDirective(internal, location = "InputFieldDefinition")]
        fn noted(text: String) {}

        #[TypeDirective(internal, location = "Object")]
        fn planted(tree: Option<Tree>) {}

        struct Query;

        #[Object(internal, directive = planted::apply(None))]
        impl Query {
            async fn value(&self, tree: Option<Tree>) -> bool {
                tree.is_some_and(|tree| tree.next.is_some())
            }
        }

        let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
        let registry = schema.registry();
        assert_eq!(registry.directive_cycle(), None);
        let used = registry.used_in(Defined::Type("Tree"));
        assert!(used.contains(&(Some("next"), Defined::Directive("noted"))));
    }
}
