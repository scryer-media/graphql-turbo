// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

macro_rules! impl_set_description {
    ($($parts:ident)?) => {
        /// Set the description
        #[inline]
        pub fn description(mut self, description: impl Into<String>) -> Self {
            self.$($parts.)?description = Some($crate::registry::Text::Owned(description.into()));
            self
        }
    };
}

macro_rules! impl_set_deprecation {
    ($($parts:ident)?) => {
        /// Set the deprecation
        #[inline]
        pub fn deprecation(mut self, reason: Option<&str>) -> Self {
            self.$($parts.)?deprecation = $crate::registry::Deprecation::Deprecated { reason: reason.map(|reason| $crate::registry::Text::Owned(reason.to_owned())) };
            self
        }
    };
}

macro_rules! impl_set_extends {
    () => {
        /// Indicates that an object or interface definition is an extension of another
        /// definition of that same type.
        #[inline]
        pub fn extends(self) -> Self {
            Self {
                extends: true,
                ..self
            }
        }
    };
}

macro_rules! impl_set_inaccessible {
    ($($parts:ident)?) => {
        /// Indicate that an enum is not accessible from a supergraph when using
        /// Apollo Federation
        ///
        /// Reference: <https://www.apollographql.com/docs/federation/federated-types/federated-directives/#inaccessible>
        #[inline]
        pub fn inaccessible(mut self) -> Self {
            self.$($parts.)?inaccessible = true;
            self
        }
    };
}

macro_rules! impl_set_interface_object {
    () => {
        /// During composition, the fields of every `@interfaceObject` are added
        /// both to their corresponding interface definition and to all
        /// entity types that implement that interface.
        ///
        /// Reference: <https://www.apollographql.com/docs/federation/federated-types/federated-directives/#interfaceobject>
        #[inline]
        pub fn interface_object(self) -> Self {
            Self {
                interface_object: true,
                ..self
            }
        }
    };
}

macro_rules! impl_set_tags {
    ($($parts:ident)?) => {
        /// Arbitrary string metadata that will be propagated to the supergraph
        /// when using Apollo Federation. This attribute is repeatable
        ///
        /// Reference: <https://www.apollographql.com/docs/federation/federated-types/federated-directives/#applying-metadata>
        #[inline]
        pub fn tags<I: IntoIterator<Item = T>, T: Into<String>>(mut self, tags: I) -> Self {
            self.$($parts.)?tags = tags.into_iter().map(|tag| $crate::registry::Text::Owned(tag.into())).collect();
            self
        }
    };
}

macro_rules! impl_set_requires_scopes {
    ($($parts:ident)?) => {
        /// Set the scopes that a request needs for it, which the router checks when using
        /// Apollo Federation. Each item is a set of scopes with spaces between them, all of
        /// which are needed. One of the sets is enough.
        ///
        /// Reference: <https://www.apollographql.com/docs/graphos/reference/federation/directives#requiresscopes>
        #[inline]
        pub fn requires_scopes<I: IntoIterator<Item = T>, T: Into<String>>(
            mut self,
            scopes: I,
        ) -> Self {
            self.$($parts.)?requires_scopes =
                scopes.into_iter().map(|set| $crate::registry::Text::Owned(set.into())).collect();
            self
        }
    };
}

macro_rules! impl_set_authenticated_and_policy {
    ($($parts:ident)?) => {
        /// Only a request that is authenticated gets it, which the router checks when using
        /// Apollo Federation.
        ///
        /// Reference: <https://www.apollographql.com/docs/graphos/reference/federation/directives#authenticated>
        #[inline]
        pub fn authenticated(mut self) -> Self {
            $crate::registry::FederationDirective::Authenticated
                .add_to(&mut self.$($parts.)?federation);
            self
        }

        /// Set the policies that the router asks for it when using Apollo Federation. Each
        /// item is a set of policies with spaces between them, all of which have to
        /// agree. One of the sets is enough.
        ///
        /// Reference: <https://www.apollographql.com/docs/graphos/reference/federation/directives#policy>
        #[inline]
        pub fn policy<I: IntoIterator<Item = T>, T: Into<String>>(mut self, policies: I) -> Self {
            let sets = policies.into_iter().map(|set| $crate::registry::Text::Owned(set.into()));
            $crate::registry::FederationDirective::Policy(sets.collect())
                .add_to(&mut self.$($parts.)?federation);
            self
        }
    };
}

macro_rules! impl_set_cost {
    ($($parts:ident)?) => {
        /// Set what the router counts for it in the cost of an operation when using Apollo
        /// Federation.
        ///
        /// Reference: <https://www.apollographql.com/docs/graphos/reference/federation/directives#cost>
        #[inline]
        pub fn cost(mut self, weight: i32) -> Self {
            $crate::registry::FederationDirective::Cost(weight)
                .add_to(&mut self.$($parts.)?federation);
            self
        }
    };
}

macro_rules! impl_set_cache_tag {
    ($($parts:ident)?) => {
        /// Add a tag to what the router caches of it when using Apollo Federation, such as
        /// `user-{$key.id}` for an entity. There can be several.
        ///
        /// Reference: <https://www.apollographql.com/docs/graphos/reference/federation/directives#cachetag>
        #[inline]
        pub fn cache_tag(mut self, format: impl Into<String>) -> Self {
            let format = $crate::registry::Text::Owned(format.into());
            $crate::registry::FederationDirective::CacheTag(format)
                .add_to(&mut self.$($parts.)?federation);
            self
        }
    };
}

macro_rules! impl_set_context {
    () => {
        /// Add a name under which the arguments of the fields below it get values of it, with
        /// [`from_context`](super::InputValue::from_context), when using Apollo Federation.
        /// There can be several.
        ///
        /// Reference: <https://www.apollographql.com/docs/graphos/reference/federation/directives#context>
        #[inline]
        pub fn context(mut self, name: impl Into<String>) -> Self {
            let name = $crate::registry::Text::Owned(name.into());
            $crate::registry::FederationDirective::Context(name).add_to(&mut self.federation);
            self
        }
    };
}

macro_rules! impl_set_external {
    ($($parts:ident)?) => {
        /// Mark a field as owned by another service. This allows service A to use
        /// fields from service B while also knowing at runtime the types of that
        /// field.
        #[inline]
        pub fn external(mut self) -> Self {
            self.$($parts.)?external = true;
            self
        }
    };
}

macro_rules! impl_set_requires {
    ($($parts:ident)?) => {
        /// Annotate the required input fieldset from a base type for a resolver. It
        /// is used to develop a query plan where the required fields may not be
        /// needed by the client, but the service may need additional information
        /// from other services.
        #[inline]
        pub fn requires(mut self, fields: impl Into<String>) -> Self {
            self.$($parts.)?requires = Some($crate::registry::Text::Owned(fields.into()));
            self
        }
    };
}

macro_rules! impl_set_provides {
    ($($parts:ident)?) => {
        /// Annotate the expected returned fieldset from a field on a base type that
        /// is guaranteed to be selectable by the gateway.
        #[inline]
        pub fn provides(mut self, fields: impl Into<String>) -> Self {
            self.$($parts.)?provides = Some($crate::registry::Text::Owned(fields.into()));
            self
        }
    };
}

macro_rules! impl_set_shareable {
    ($($parts:ident)?) => {
        /// Indicate that an object type's field is allowed to be resolved by
        /// multiple subgraphs
        #[inline]
        pub fn shareable(mut self) -> Self {
            self.$($parts.)?shareable = true;
            self
        }
    };
}

macro_rules! impl_set_override_from {
    ($($parts:ident)?) => {
        /// Indicate that an object type's field is allowed to be resolved by
        /// multiple subgraphs
        #[inline]
        pub fn override_from(mut self, name: impl Into<String>) -> Self {
            self.$($parts.)?override_from = Some($crate::registry::Text::Owned(name.into()));
            self
        }
    };
}

macro_rules! impl_directive {
    ($($parts:ident)?) => {
        /// Attach directive to the entity
        #[inline]
        pub fn directive(mut self, directive: Directive) -> Self {
            self.$($parts.)?directives.push(directive);
            self
        }
    };
}

macro_rules! impl_set_visible {
    ($($parts:ident)?) => {
        /// Set what says whether it is in introspection for a request. Without
        /// it, it always is.
        ///
        /// What is not visible still runs: a [`guard`](super::Field::guard)
        /// refuses that.
        #[inline]
        pub fn visible(mut self, visible: fn(&$crate::Context<'_>) -> bool) -> Self {
            self.$($parts.)?visible = Some(visible);
            self
        }
    };
}

macro_rules! impl_set_cache_control {
    () => {
        /// Set how long it may be cached
        #[inline]
        pub fn cache_control(self, cache_control: $crate::CacheControl) -> Self {
            Self {
                cache_control,
                ..self
            }
        }
    };
}

macro_rules! impl_guard {
    () => {
        /// Add a guard, which is asked before the arguments are read and the
        /// resolver runs. With more than one, all of them have to agree.
        ///
        /// The guards of the type that has the field are asked before, and have to agree
        /// as well. [`skip_object_guard`](Self::skip_object_guard) leaves them out.
        #[inline]
        pub fn guard(mut self, guard: impl $crate::Guard + Send + Sync + 'static) -> Self {
            self.guards.push(guard);
            self
        }

        /// Do not ask the guards of the type that has the field before this one. Those of
        /// the field itself are asked. Without any, everyone may have the field.
        #[inline]
        pub fn skip_object_guard(mut self) -> Self {
            self.skip_object_guard = true;
            self
        }
    };
}

macro_rules! impl_guard_of_fields {
    () => {
        /// Add a guard for the fields, which is asked before the arguments of one are
        /// read and its resolver runs. With more than one, all of them have to agree.
        ///
        /// The guards of a field itself are asked after these, and have to agree as well.
        /// `skip_object_guard` on a field leaves these out for it.
        #[inline]
        pub fn guard(mut self, guard: impl $crate::Guard + Send + Sync + 'static) -> Self {
            self.guards.push(guard);
            self
        }
    };
}

macro_rules! impl_set_complexity {
    () => {
        /// Set what calculates the complexity of the field, from its arguments and
        /// the complexity of what is selected in it. By default it is that and 1.
        ///
        /// The arguments are as the request has them, with the defaults of those
        /// that it leaves out.
        ///
        /// See also: [`SchemaBuilder::limit_complexity`](super::SchemaBuilder::limit_complexity)
        ///
        /// ```
        /// use graphql_turbo::{Value, dynamic::*};
        ///
        /// let users = Field::new("users", TypeRef::named_nn_list("User"), |_| {
        ///     FieldFuture::from_value(None)
        /// })
        /// .argument(InputValue::new("first", TypeRef::named(TypeRef::INT)).default_value(10))
        /// .complexity(|args, child| {
        ///     let first = args.get("first").and_then(|it| it.u64().ok()).unwrap_or(1);
        ///     usize::try_from(first).unwrap_or(usize::MAX).saturating_mul(child)
        /// });
        /// ```
        #[inline]
        pub fn complexity(
            self,
            complexity: impl Fn(&ObjectAccessor<'_>, usize) -> usize + Send + Sync + 'static,
        ) -> Self {
            Self {
                complexity: Some(Arc::new(complexity)),
                ..self
            }
        }
    };
}

/// The setters that the fields of all types have, in their
/// [`FieldParts`](super::field_parts::FieldParts).
macro_rules! impl_field_parts {
    () => {
        impl_set_description!(parts);
        impl_set_visible!(parts);
        impl_set_deprecation!(parts);
        impl_directive!(parts);

        /// Add an argument to the field
        #[inline]
        pub fn argument(mut self, input_value: InputValue) -> Self {
            let name = input_value.name.clone();
            let parts = &mut self.parts;
            insert(
                &mut parts.arguments,
                &mut parts.duplicate,
                name,
                input_value,
            );
            self
        }
    };
}

/// The setters for Apollo Federation that the fields of objects and interfaces have.
macro_rules! impl_federated_field_parts {
    () => {
        impl_set_external!(parts);
        impl_set_requires!(parts);
        impl_set_provides!(parts);
        impl_set_shareable!(parts);
        impl_set_inaccessible!(parts);
        impl_set_tags!(parts);
        impl_set_override_from!(parts);
        impl_set_requires_scopes!(parts);
        impl_set_authenticated_and_policy!(parts);
    };
}
