// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What the registry has for each field, argument, input field and enum value. There
//! are thousands of them in a large schema, so how one is kept is known here alone.

#[cfg(feature = "dynamic-schema")]
use super::DynamicComplexityFn;
use super::{
    CacheControl, ComputeComplexityFn, Deprecation, MetaDirectiveInvocation, MetaVisibleFn, Text,
    TypeIndex,
};
use crate::hash::IndexMap;

/// Parts of a row, each with the function that reads it and the one that sets it.
macro_rules! parts {
    ($($(#[$attr:meta])* $kind:ident $part:ident $set:ident;)*) => {
        $(parts!(@$kind $(#[$attr])* $part $set);)*
    };
    (@flag $(#[$attr:meta])* $part:ident $set:ident) => {
        $(#[$attr])*
        #[inline]
        #[must_use]
        pub fn $part(&self) -> bool {
            self.$part
        }

        pub fn $set(&mut self, $part: bool) {
            self.$part = $part;
        }
    };
    (@text $(#[$attr:meta])* $part:ident $set:ident) => {
        $(#[$attr])*
        #[inline]
        #[must_use]
        pub fn $part(&self) -> Option<&str> {
            self.$part.as_deref()
        }

        pub fn $set(&mut self, $part: Option<Text>) {
            self.$part = $part;
        }
    };
    (@texts $(#[$attr:meta])* $part:ident $set:ident) => {
        $(#[$attr])*
        #[inline]
        #[must_use]
        pub fn $part(&self) -> &[Text] {
            &self.$part
        }

        pub fn $set(&mut self, $part: Vec<Text>) {
            self.$part = $part;
        }
    };
    (@deprecation $(#[$attr:meta])* $part:ident $set:ident) => {
        $(#[$attr])*
        #[inline]
        #[must_use]
        pub fn $part(&self) -> &Deprecation {
            &self.$part
        }

        pub fn $set(&mut self, $part: Deprecation) {
            self.$part = $part;
        }
    };
    (@visible $(#[$attr:meta])* $part:ident $set:ident) => {
        $(#[$attr])*
        #[inline]
        #[must_use]
        pub fn $part(&self) -> Option<MetaVisibleFn> {
            self.$part
        }

        pub fn $set(&mut self, $part: Option<MetaVisibleFn>) {
            self.$part = $part;
        }
    };
    (@directives $(#[$attr:meta])* $part:ident $set:ident) => {
        $(#[$attr])*
        #[inline]
        #[must_use]
        pub fn $part(&self) -> &[MetaDirectiveInvocation] {
            &self.$part
        }

        pub fn $set(&mut self, $part: Vec<MetaDirectiveInvocation>) {
            self.$part = $part;
        }
    };
}

/// An argument or a field of an input object.
#[derive(Clone)]
pub struct MetaInputValue {
    name: Text,
    description: Option<Text>,
    ty: Text,
    pub(crate) type_index: TypeIndex,
    deprecation: Deprecation,
    default_value: Option<Text>,
    visible: Option<MetaVisibleFn>,
    inaccessible: bool,
    tags: Vec<Text>,
    is_secret: bool,
    pattern: Option<Text>,
    directive_invocations: Vec<MetaDirectiveInvocation>,
    /// Whether a macro has seen that the name is one, so that nobody looks again.
    pub(crate) name_is_checked: bool,
}

impl MetaInputValue {
    pub fn new(name: impl Into<Text>, ty: impl Into<Text>) -> Self {
        Self::described(name.into(), None, ty.into())
    }

    pub(crate) fn described(name: Text, description: Option<Text>, ty: Text) -> Self {
        Self {
            name,
            description,
            ty,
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

    /// The name of the input value
    #[inline]
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The type of the input value
    #[inline]
    #[must_use]
    pub fn ty(&self) -> &str {
        &self.ty
    }

    pub fn set_ty(&mut self, ty: impl Into<Text>) {
        self.ty = ty.into();
        self.type_index = TypeIndex::default();
    }

    parts! {
        /// The description of the input value
        text description set_description;
        /// The default value of the input value
        text default_value set_default_value;
        /// Indicate that an input object is secret
        flag is_secret set_is_secret;
        /// Whether it should not be used any longer, and why
        deprecation deprecation set_deprecation;
        /// A function that uses to check if the input value should be exported to
        /// schemas
        visible visible set_visible;
        /// Indicate that an input object is not accessible from a supergraph when
        /// using Apollo Federation
        flag inaccessible set_inaccessible;
        /// Arbitrary string metadata that will be propagated to the supergraph when
        /// using Apollo Federation. This attribute is repeatable
        texts tags set_tags;
        /// The pattern of its `regex` validator, which the check of the schema compiles
        text pattern set_pattern;
        /// Custom directive invocations
        directives directive_invocations set_directive_invocations;
    }
}

/// A field of an object or an interface.
#[derive(Clone)]
pub struct MetaField {
    name: Text,
    description: Option<Text>,
    args: IndexMap<Text, MetaInputValue>,
    ty: Text,
    pub(crate) type_index: TypeIndex,
    deprecation: Deprecation,
    cache_control: CacheControl,
    external: bool,
    requires: Option<Text>,
    provides: Option<Text>,
    visible: Option<MetaVisibleFn>,
    shareable: bool,
    inaccessible: bool,
    tags: Vec<Text>,
    override_from: Option<Text>,
    compute_complexity: Option<ComputeComplexityFn>,
    #[cfg(feature = "dynamic-schema")]
    dynamic_complexity: Option<DynamicComplexityFn>,
    directive_invocations: Vec<MetaDirectiveInvocation>,
    requires_scopes: Vec<Text>,
    /// See [`is_sure`](Self::is_sure).
    pub(crate) sure: bool,
    /// Whether a macro has seen that the name is one, so that nobody looks again.
    pub(crate) name_is_checked: bool,
}

impl MetaField {
    pub fn new(name: impl Into<Text>, ty: impl Into<Text>) -> Self {
        Self::described(name.into(), None, ty.into())
    }

    pub(crate) fn described(name: Text, description: Option<Text>, ty: Text) -> Self {
        Self {
            name,
            description,
            args: IndexMap::default(),
            ty,
            type_index: TypeIndex::default(),
            deprecation: Deprecation::NoDeprecated,
            cache_control: CacheControl::default(),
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

    /// The name of the field
    #[inline]
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The type of the field
    #[inline]
    #[must_use]
    pub fn ty(&self) -> &str {
        &self.ty
    }

    pub fn set_ty(&mut self, ty: impl Into<Text>) {
        self.ty = ty.into();
        self.type_index = TypeIndex::default();
        self.sure = false;
    }

    /// The arguments of the field
    #[inline]
    #[must_use]
    pub fn args(&self) -> &IndexMap<Text, MetaInputValue> {
        &self.args
    }

    pub fn set_args(&mut self, args: IndexMap<Text, MetaInputValue>) {
        self.args = args;
    }

    pub fn args_mut(&mut self) -> &mut IndexMap<Text, MetaInputValue> {
        &mut self.args
    }

    /// Whether the objects in it are sure to be of the types that `ty` stands
    /// for. That goes for the types of the macros and of the library. An
    /// `OutputType` that is written by hand may give any object.
    #[doc(hidden)]
    #[inline]
    #[must_use]
    pub fn is_sure(&self) -> bool {
        self.sure
    }

    /// Used to create HTTP `Cache-Control` header
    #[inline]
    #[must_use]
    pub fn cache_control(&self) -> &CacheControl {
        &self.cache_control
    }

    pub fn set_cache_control(&mut self, cache_control: CacheControl) {
        self.cache_control = cache_control;
    }

    /// A constant or function to get the complexity
    #[inline]
    #[must_use]
    pub fn compute_complexity(&self) -> Option<ComputeComplexityFn> {
        self.compute_complexity
    }

    pub fn set_compute_complexity(&mut self, compute_complexity: Option<ComputeComplexityFn>) {
        self.compute_complexity = compute_complexity;
    }

    /// The same, for a field of a dynamic schema.
    #[cfg(feature = "dynamic-schema")]
    #[inline]
    pub(crate) fn dynamic_complexity(&self) -> Option<&DynamicComplexityFn> {
        self.dynamic_complexity.as_ref()
    }

    #[cfg(feature = "dynamic-schema")]
    pub(crate) fn set_dynamic_complexity(
        &mut self,
        dynamic_complexity: Option<DynamicComplexityFn>,
    ) {
        self.dynamic_complexity = dynamic_complexity;
    }

    /// Whether the schema has a way to calculate the complexity of the field.
    pub(crate) fn calculates_complexity(&self) -> bool {
        #[cfg(feature = "dynamic-schema")]
        if self.dynamic_complexity.is_some() {
            return true;
        }
        self.compute_complexity.is_some()
    }

    parts! {
        /// The description of the field
        text description set_description;
        /// Whether it should not be used any longer, and why
        deprecation deprecation set_deprecation;
        /// Mark a field as owned by another service. This allows service A to use
        /// fields from service B while also knowing at runtime the types of that
        /// field.
        flag external set_external;
        /// Annotate the required input fieldset from a base type for a resolver. It
        /// is used to develop a query plan where the required fields may not be
        /// needed by the client, but the service may need additional information
        /// from other services.
        text requires set_requires;
        /// Annotate the expected returned fieldset from a field on a base type that
        /// is guaranteed to be selectable by the gateway.
        text provides set_provides;
        /// A function that uses to check if the field should be exported to
        /// schemas
        visible visible set_visible;
        /// Indicate that an object type's field is allowed to be resolved by
        /// multiple subgraphs
        flag shareable set_shareable;
        /// Indicate that an object is not accessible from a supergraph when using
        /// Apollo Federation
        flag inaccessible set_inaccessible;
        /// Arbitrary string metadata that will be propagated to the supergraph when
        /// using Apollo Federation. This attribute is repeatable
        texts tags set_tags;
        /// Mark the field as overriding a field currently present on another
        /// subgraph. It is used to migrate fields between subgraphs.
        text override_from set_override_from;
        /// Custom directive invocations
        directives directive_invocations set_directive_invocations;
        /// Indicates to composition that the target element is accessible only to
        /// the authenticated supergraph users with the appropriate JWT scopes
        /// when using Apollo Federation.
        texts requires_scopes set_requires_scopes;
    }
}

/// A value of an enum.
#[derive(Clone)]
pub struct MetaEnumValue {
    name: Text,
    description: Option<Text>,
    deprecation: Deprecation,
    visible: Option<MetaVisibleFn>,
    inaccessible: bool,
    tags: Vec<Text>,
    directive_invocations: Vec<MetaDirectiveInvocation>,
    /// Whether a macro has seen that the name is one, so that nobody looks again.
    pub(crate) name_is_checked: bool,
}

impl MetaEnumValue {
    pub fn new(name: impl Into<Text>) -> Self {
        Self::described(name.into(), None)
    }

    pub(crate) fn described(name: Text, description: Option<Text>) -> Self {
        Self {
            name,
            description,
            deprecation: Deprecation::NoDeprecated,
            visible: None,
            inaccessible: false,
            tags: Vec::new(),
            directive_invocations: Vec::new(),
            name_is_checked: false,
        }
    }

    /// The name of the value
    #[inline]
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    parts! {
        /// The description of the value
        text description set_description;
        /// Whether it should not be used any longer, and why
        deprecation deprecation set_deprecation;
        /// A function that uses to check if the value should be exported to schemas
        visible visible set_visible;
        /// Indicate that a value is not accessible from a supergraph when using
        /// Apollo Federation
        flag inaccessible set_inaccessible;
        /// Arbitrary string metadata that will be propagated to the supergraph when
        /// using Apollo Federation. This attribute is repeatable
        texts tags set_tags;
        /// Custom directive invocations
        directives directive_invocations set_directive_invocations;
    }
}
