// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What the registry has for each field, argument, input field and enum value. There
//! are thousands of them in a large schema, so how one is kept is known here alone.
//!
//! A row borrows its texts from the table of its type, and has those of its own that are
//! made at run time. What few rows have is in a box, which is there for those alone.

use std::{borrow::Cow, sync::LazyLock};

use super::{
    CacheControl, Complexity, ComputeComplexityFn, Deprecation, FederationDirective,
    MetaDirectiveInvocation, MetaVisibleFn, Text, TypeIndex, federation_directives::List,
};
use crate::hash::IndexMap;

#[cfg(feature = "resolvers")]
use super::{InputGuard, InputGuardFn};

/// Parts of a row or a type that are in its box, each with the function that reads it and the one
/// that sets it. There is no box for a part that is set to what a row has without one.
macro_rules! parts {
    ($($(#[$attr:meta])* $kind:ident $part:ident $set:ident;)*) => {
        $(parts!(@$kind [$(#[$attr])*] $part $set);)*
    };
    (@flag $attrs:tt $part:ident $set:ident) => {
        parts!(@part $attrs $part $set bool, bool, more => more.$part, *$part);
    };
    (@unless $attrs:tt $part:ident $set:ident) => {
        parts!(@part $attrs $part $set bool, bool, more => more.$part, !*$part);
    };
    (@text $attrs:tt $part:ident $set:ident) => {
        parts!(@part $attrs $part $set
            Option<&str>, Option<Text>, more => more.$part.as_deref(), $part.is_some());
    };
    (@texts $attrs:tt $part:ident $set:ident) => {
        parts!(@part $attrs $part $set &[Text], Vec<Text>, more => &more.$part, !$part.is_empty());
    };
    (@deprecation $attrs:tt $part:ident $set:ident) => {
        parts!(@part $attrs $part $set
            &Deprecation, Deprecation, more => &more.$part, $part.is_deprecated());
    };
    (@visible $attrs:tt $part:ident $set:ident) => {
        parts!(@part $attrs $part $set
            Option<MetaVisibleFn>, Option<MetaVisibleFn>, more => more.$part, $part.is_some());
    };
    (@directives $attrs:tt $part:ident $set:ident) => {
        parts!(@part $attrs $part $set &[MetaDirectiveInvocation], Vec<MetaDirectiveInvocation>,
            more => &more.$part, !$part.is_empty());
    };
    (@cache_control $attrs:tt $part:ident $set:ident) => {
        parts!(@part $attrs $part $set
            &CacheControl, CacheControl, more => &more.$part, *$part != CacheControl::default());
    };
    (
        @part [$(#[$attr:meta])*] $part:ident $set:ident
        $read:ty, $written:ty, $more:ident => $value:expr, $is_set:expr
    ) => {
        $(#[$attr])*
        #[inline]
        #[must_use]
        pub fn $part(&self) -> $read {
            let $more = self.more();
            $value
        }

        pub fn $set(&mut self, $part: $written) {
            let is_set = {
                let $part = &$part;
                $is_set
            };
            if is_set || self.has_more() {
                self.more_mut().$part = $part;
            }
        }
    };
}

/// The directives of federation that a row or a type may have, which are in its box.
macro_rules! federation_part {
    () => {
        #[doc(hidden)]
        #[must_use]
        pub fn federation(&self) -> &[FederationDirective] {
            &self.more().federation
        }

        #[doc(hidden)] // For the macros.
        pub fn set_federation(&mut self, directives: List<FederationDirective>) {
            if !directives.is_empty() || self.has_more() {
                self.more_mut().federation = directives;
            }
        }
    };
}

/// Why a field may be another for each of those who ask for it.
#[cfg(all(feature = "resolvers", feature = "shared-subscriptions"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UnsharedBy {
    Mark,
    Guard,
    GuardedInput,
}

/// The box of a row or a type.
macro_rules! more {
    ($($(#[$attr:meta])* struct $More:ident for $Row:ident {
        $($(#[$of_part:meta])* $part:ident: $ty:ty = $none:expr,)*
    })*) => {$(
        $(#[$attr])*
        #[derive(Clone)]
        struct $More {
            $($(#[$of_part])* $part: $ty,)*
        }

        impl $Row {
            #[inline]
            fn more(&self) -> &$More {
                static NONE: $More = $More { $($(#[$of_part])* $part: $none,)* };
                self.more.as_deref().unwrap_or(&NONE)
            }

            #[inline]
            fn has_more(&self) -> bool {
                self.more.is_some()
            }

            fn more_mut(&mut self) -> &mut $More {
                self.more.get_or_insert_with(|| {
                    Box::new($More { $($(#[$of_part])* $part: $none,)* })
                })
            }
        }
    )*};
}

more! {
    /// What few arguments and fields of input objects have.
    struct InputValueMore for MetaInputValue {
        deprecation: Deprecation = Deprecation::NoDeprecated,
        visible: Option<MetaVisibleFn> = None,
        inaccessible: bool = false,
        tags: Vec<Text> = Vec::new(),
        pattern: Option<Text> = None,
        directive_invocations: Vec<MetaDirectiveInvocation> = Vec::new(),
        #[cfg(feature = "resolvers")]
        guard: Option<InputGuard> = None,
        federation: List<FederationDirective> = Cow::Borrowed(&[]),
    }

    /// What few fields have.
    struct FieldMore for MetaField {
        deprecation: Deprecation = Deprecation::NoDeprecated,
        cache_control: CacheControl = CacheControl { public: true, max_age: 0 },
        external: bool = false,
        requires: Option<Text> = None,
        provides: Option<Text> = None,
        visible: Option<MetaVisibleFn> = None,
        shareable: bool = false,
        inaccessible: bool = false,
        tags: Vec<Text> = Vec::new(),
        override_from: Option<Text> = None,
        complexity: Option<Complexity> = None,
        directive_invocations: Vec<MetaDirectiveInvocation> = Vec::new(),
        requires_scopes: Vec<Text> = Vec::new(),
        #[cfg(all(feature = "resolvers", feature = "shared-subscriptions"))]
        shared: bool = false,
        #[cfg(all(feature = "resolvers", feature = "shared-subscriptions"))]
        unshared: Option<UnsharedBy> = None,
        federation: List<FederationDirective> = Cow::Borrowed(&[]),
    }

    /// What few values of enums have.
    struct EnumValueMore for MetaEnumValue {
        deprecation: Deprecation = Deprecation::NoDeprecated,
        visible: Option<MetaVisibleFn> = None,
        inaccessible: bool = false,
        tags: Vec<Text> = Vec::new(),
        directive_invocations: Vec<MetaDirectiveInvocation> = Vec::new(),
    }
}

/// An argument or a field of an input object.
#[derive(Clone)]
pub struct MetaInputValue {
    name: Text,
    description: Option<Text>,
    ty: Text,
    default_value: Option<Text>,
    more: Option<Box<InputValueMore>>,
    pub(crate) type_index: TypeIndex,
    is_secret: bool,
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
            default_value: None,
            more: None,
            type_index: TypeIndex::default(),
            is_secret: false,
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

    /// The description of the input value
    #[inline]
    #[must_use]
    pub fn description(&self) -> Option<&str> {
        self.description.as_deref()
    }

    pub fn set_description(&mut self, description: Option<Text>) {
        self.description = description;
    }

    /// The default value of the input value
    #[inline]
    #[must_use]
    pub fn default_value(&self) -> Option<&str> {
        self.default_value.as_deref()
    }

    pub fn set_default_value(&mut self, default_value: Option<Text>) {
        self.default_value = default_value;
    }

    /// Indicate that an input object is secret
    #[inline]
    #[must_use]
    pub fn is_secret(&self) -> bool {
        self.is_secret
    }

    pub fn set_is_secret(&mut self, is_secret: bool) {
        self.is_secret = is_secret;
    }

    parts! {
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

    /// What is asked if a request gives the field of an input object.
    #[cfg(feature = "resolvers")]
    #[inline]
    pub(crate) fn guard(&self) -> Option<&InputGuard> {
        self.more().guard.as_ref()
    }

    #[cfg(feature = "resolvers")]
    pub(crate) fn guard_with(&mut self, guard: InputGuard) {
        self.more_mut().guard = Some(guard);
    }

    #[cfg(feature = "resolvers")]
    #[doc(hidden)]
    pub fn set_guard(&mut self, guard: InputGuardFn) {
        self.guard_with(InputGuard::Macro(guard));
    }

    federation_part!();
}

/// A field of an object or an interface.
#[derive(Clone)]
pub struct MetaField {
    name: Text,
    description: Option<Text>,
    ty: Text,
    /// There are none if it has no arguments, as most have.
    args: Option<Box<IndexMap<Text, MetaInputValue>>>,
    more: Option<Box<FieldMore>>,
    pub(crate) type_index: TypeIndex,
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
            ty,
            args: None,
            more: None,
            type_index: TypeIndex::default(),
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
        static NONE: LazyLock<IndexMap<Text, MetaInputValue>> = LazyLock::new(IndexMap::default);
        match &self.args {
            Some(args) => args,
            None => &NONE,
        }
    }

    /// Whether it has any.
    pub(crate) fn has_args(&self) -> bool {
        self.args.is_some()
    }

    pub fn set_args(&mut self, args: IndexMap<Text, MetaInputValue>) {
        self.args = (!args.is_empty()).then(|| Box::new(args));
    }

    pub fn args_mut(&mut self) -> &mut IndexMap<Text, MetaInputValue> {
        self.args.get_or_insert_default()
    }

    /// The same for one that is not to have any.
    pub(crate) fn args_if_any_mut(&mut self) -> Option<&mut IndexMap<Text, MetaInputValue>> {
        self.args.as_deref_mut()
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

    /// The way that the schema has to calculate the complexity of the field.
    #[inline]
    pub(crate) fn complexity(&self) -> Option<&Complexity> {
        self.more().complexity.as_ref()
    }

    #[doc(hidden)] // For the macros.
    pub fn set_compute_complexity(&mut self, compute: Option<ComputeComplexityFn>) {
        self.set_complexity(compute.map(Complexity::Static));
    }

    pub(crate) fn set_complexity(&mut self, complexity: Option<Complexity>) {
        if complexity.is_some() || self.has_more() {
            self.more_mut().complexity = complexity;
        }
    }

    /// Whether it is a subscription whose subscribers may have their answers together.
    #[cfg(all(feature = "resolvers", feature = "shared-subscriptions"))]
    pub(crate) fn is_shared(&self) -> bool {
        self.more().shared
    }

    /// It is there without the feature too, where it does nothing: the macros may have the
    /// feature when the library of a build script has not.
    #[doc(hidden)] // For the macros.
    pub fn set_shared(&mut self, shared: bool) {
        #[cfg(all(feature = "resolvers", feature = "shared-subscriptions"))]
        if shared {
            self.more_mut().shared = true;
        }
        #[cfg(not(all(feature = "resolvers", feature = "shared-subscriptions")))]
        let _ = shared;
    }

    /// Why the field itself is not the same for all who may ask for it, if so. See
    /// [`Registry::unshared_by`](super::Registry::unshared_by).
    #[cfg(all(feature = "resolvers", feature = "shared-subscriptions"))]
    pub(super) fn unshared_by(&self) -> Option<UnsharedBy> {
        self.more().unshared
    }

    #[cfg(all(feature = "resolvers", feature = "shared-subscriptions"))]
    pub(super) fn set_unshared_by(&mut self, by: UnsharedBy) {
        self.more_mut().unshared = Some(by);
    }

    /// It or its type is marked with `shared = false`. See [`set_shared`](Self::set_shared).
    #[doc(hidden)] // For the macros.
    pub fn set_unshared(&mut self, unshared: bool) {
        #[cfg(all(feature = "resolvers", feature = "shared-subscriptions"))]
        if unshared {
            self.set_unshared_by(UnsharedBy::Mark);
        }
        #[cfg(not(all(feature = "resolvers", feature = "shared-subscriptions")))]
        let _ = unshared;
    }

    /// A guard is asked before it. See [`set_shared`](Self::set_shared).
    #[doc(hidden)] // For the macros.
    pub fn set_guarded(&mut self, guarded: bool) {
        #[cfg(all(feature = "resolvers", feature = "shared-subscriptions"))]
        if guarded && self.unshared_by().is_none() {
            self.set_unshared_by(UnsharedBy::Guard);
        }
        #[cfg(not(all(feature = "resolvers", feature = "shared-subscriptions")))]
        let _ = guarded;
    }

    /// The description of the field
    #[inline]
    #[must_use]
    pub fn description(&self) -> Option<&str> {
        self.description.as_deref()
    }

    pub fn set_description(&mut self, description: Option<Text>) {
        self.description = description;
    }

    parts! {
        /// Used to create HTTP `Cache-Control` header
        cache_control cache_control set_cache_control;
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

    federation_part!();
}

/// A value of an enum.
#[derive(Clone)]
pub struct MetaEnumValue {
    name: Text,
    description: Option<Text>,
    more: Option<Box<EnumValueMore>>,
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
            more: None,
            name_is_checked: false,
        }
    }

    /// The name of the value
    #[inline]
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The description of the value
    #[inline]
    #[must_use]
    pub fn description(&self) -> Option<&str> {
        self.description.as_deref()
    }

    pub fn set_description(&mut self, description: Option<Text>) {
        self.description = description;
    }

    parts! {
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

#[cfg(test)]
mod tests {
    use super::*;

    /// There are as many as the schema has, so what one takes is kept.
    #[test]
    #[cfg(target_pointer_width = "64")]
    fn rows_are_small() {
        assert_eq!(size_of::<MetaField>(), 96);
        assert_eq!(size_of::<MetaInputValue>(), 112);
        assert_eq!(size_of::<MetaEnumValue>(), 64);
    }

    /// The texts of the code are not copied, not even for a copy of the row.
    #[test]
    fn texts_are_borrowed() {
        const NAME: &str = "name";
        const SAID: &str = "What it is";
        let mut value = MetaInputValue::new(NAME, "Int");
        value.set_description(Some(SAID.into()));
        let copy = value.clone();
        for value in [value, copy] {
            assert!(std::ptr::eq(value.name(), NAME));
            assert!(std::ptr::eq(value.description().unwrap(), SAID));
        }
    }

    /// Only a part that is set takes a box, and it can be taken back.
    #[test]
    fn what_few_have_is_apart() {
        let mut field = MetaField::new("name", "Int");
        field.set_tags(Vec::new());
        field.set_shareable(false);
        field.set_requires(None);
        field.set_deprecation(Deprecation::NoDeprecated);
        field.set_cache_control(CacheControl::default());
        field.set_args(IndexMap::default());
        assert!(field.more.is_none() && field.args.is_none());
        assert!(field.args().is_empty() && field.args_if_any_mut().is_none());

        let deprecation = Deprecation::Deprecated {
            reason: Some("Old".into()),
        };
        field.set_deprecation(deprecation);
        field.set_tags(vec!["a".into()]);
        field
            .args_mut()
            .insert("of".into(), MetaInputValue::new("of", "ID"));
        assert_eq!(field.deprecation().reason(), Some("Old"));
        assert_eq!(field.tags(), ["a"]);
        assert_eq!(field.args()["of"].ty(), "ID");
        assert_eq!(field.cache_control(), &CacheControl::default());

        field.set_deprecation(Deprecation::NoDeprecated);
        field.set_tags(Vec::new());
        assert!(!field.deprecation().is_deprecated() && field.tags().is_empty());
    }
}
