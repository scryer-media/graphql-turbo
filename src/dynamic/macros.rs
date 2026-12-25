// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

macro_rules! impl_set_description {
    () => {
        /// Set the description
        #[inline]
        pub fn description(self, description: impl Into<String>) -> Self {
            Self {
                description: Some($crate::registry::Text::Owned(description.into())),
                ..self
            }
        }
    };
}

macro_rules! impl_set_deprecation {
    () => {
        /// Set the deprecation
        #[inline]
        pub fn deprecation(self, reason: Option<&str>) -> Self {
            Self {
                deprecation: Deprecation::Deprecated {
                    reason: reason.map(|reason| $crate::registry::Text::Owned(reason.to_owned())),
                },
                ..self
            }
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
    () => {
        /// Indicate that an enum is not accessible from a supergraph when using
        /// Apollo Federation
        ///
        /// Reference: <https://www.apollographql.com/docs/federation/federated-types/federated-directives/#inaccessible>
        #[inline]
        pub fn inaccessible(self) -> Self {
            Self {
                inaccessible: true,
                ..self
            }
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
    () => {
        /// Arbitrary string metadata that will be propagated to the supergraph
        /// when using Apollo Federation. This attribute is repeatable
        ///
        /// Reference: <https://www.apollographql.com/docs/federation/federated-types/federated-directives/#applying-metadata>
        #[inline]
        pub fn tags<I: IntoIterator<Item = T>, T: Into<String>>(self, tags: I) -> Self {
            Self {
                tags: tags
                    .into_iter()
                    .map(|tag| $crate::registry::Text::Owned(tag.into()))
                    .collect(),
                ..self
            }
        }
    };
}

macro_rules! impl_set_external {
    () => {
        /// Mark a field as owned by another service. This allows service A to use
        /// fields from service B while also knowing at runtime the types of that
        /// field.
        #[inline]
        pub fn external(self) -> Self {
            Self {
                external: true,
                ..self
            }
        }
    };
}

macro_rules! impl_set_requires {
    () => {
        /// Annotate the required input fieldset from a base type for a resolver. It
        /// is used to develop a query plan where the required fields may not be
        /// needed by the client, but the service may need additional information
        /// from other services.
        #[inline]
        pub fn requires(self, fields: impl Into<String>) -> Self {
            Self {
                requires: Some($crate::registry::Text::Owned(fields.into())),
                ..self
            }
        }
    };
}

macro_rules! impl_set_provides {
    () => {
        /// Annotate the expected returned fieldset from a field on a base type that
        /// is guaranteed to be selectable by the gateway.
        #[inline]
        pub fn provides(self, fields: impl Into<String>) -> Self {
            Self {
                provides: Some($crate::registry::Text::Owned(fields.into())),
                ..self
            }
        }
    };
}

macro_rules! impl_set_shareable {
    () => {
        /// Indicate that an object type's field is allowed to be resolved by
        /// multiple subgraphs
        #[inline]
        pub fn shareable(self) -> Self {
            Self {
                shareable: true,
                ..self
            }
        }
    };
}

macro_rules! impl_set_override_from {
    () => {
        /// Indicate that an object type's field is allowed to be resolved by
        /// multiple subgraphs
        #[inline]
        pub fn override_from(self, name: impl Into<String>) -> Self {
            Self {
                override_from: Some($crate::registry::Text::Owned(name.into())),
                ..self
            }
        }
    };
}

macro_rules! impl_directive {
    () => {
        /// Attach directive to the entity
        #[inline]
        pub fn directive(mut self, directive: Directive) -> Self {
            self.directives.push(directive);

            self
        }
    };
}

macro_rules! impl_set_visible {
    () => {
        /// Set what says whether it is in introspection for a request. Without
        /// it, it always is.
        ///
        /// What is not visible still runs: a [`guard`](super::Field::guard)
        /// refuses that.
        #[inline]
        pub fn visible(self, visible: fn(&$crate::Context<'_>) -> bool) -> Self {
            Self {
                visible: Some(visible),
                ..self
            }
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
