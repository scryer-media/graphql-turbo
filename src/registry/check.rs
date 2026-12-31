// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Whether a schema is valid, section 3 of the specification.

use std::fmt::{self, Display, Formatter};

use crate::hash::{HashMap, HashSet, IndexMap, IndexSet};
use crate::{
    LimitKind, Value as ConstValue,
    parser::{parse_const_value, types::OperationType},
    registry::{
        __DirectiveLocation, Deprecation, MetaDirective, MetaDirectiveInvocation, MetaField,
        MetaInputValue, MetaType, MetaTypeName, Registry, SchemaCoordinate, Text,
        export_sdl::FEDERATION_DIRECTIVES,
    },
    validation::invalid_default,
};

/// Why a schema is not valid.
///
/// `at`, and the like, say where: the text of a [`SchemaCoordinate`].
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum SchemaError {
    /// Two types have this name.
    DuplicateType {
        /// The name.
        name: String,
        /// The Rust types that have it, if the types are of Rust. It is one type
        /// twice if that is, say, both an object and an input object.
        rust_types: Option<[&'static str; 2]>,
    },
    /// A type has two fields, or enum values, of one name, a field has two such
    /// arguments, or the schema two such directives. The fields of a type are also
    /// those of its `ComplexObject` and what is flattened or merged into it. One of the
    /// directives can be that which the SDL for federation imports for an attribute such
    /// as `cost`.
    Duplicate {
        /// The second of them.
        at: String,
    },
    /// A type is said twice to implement an interface.
    DuplicateInterface {
        /// The type.
        at: String,
        /// The interface.
        interface: String,
    },
    /// A union has a member twice.
    DuplicateMember {
        /// The union.
        at: String,
        /// The member.
        ty: String,
    },
    /// A type that the schema does not have is used.
    UnknownType {
        /// What uses it.
        at: String,
        /// The type.
        name: String,
    },
    /// A name with other characters than letters, digits and `_`, or with a digit
    /// first.
    InvalidName {
        /// What has the name.
        at: String,
    },
    /// A name that begins with `__`, or an enum value `true`, `false` or `null`.
    ReservedName {
        /// What has the name.
        at: String,
    },
    /// A root type that is not an object, or a subscription that is not one.
    InvalidRoot {
        /// Which root it is.
        root: OperationType,
        /// The type.
        name: String,
    },
    /// One type is the root of two kinds of operations.
    DuplicateRoot {
        /// The type.
        name: String,
    },
    /// An object, interface or input object without fields, an enum without
    /// values, or a union without members.
    Empty {
        /// The type.
        at: String,
    },
    /// A field returns an input object.
    NotOutputType {
        /// The field.
        at: String,
        /// The type it returns.
        ty: String,
    },
    /// An argument or input field is of an object, an interface or a union.
    NotInputType {
        /// The argument or input field.
        at: String,
        /// Its type.
        ty: String,
    },
    /// The member of a union is not an object.
    NotObject {
        /// The union.
        at: String,
        /// The member.
        ty: String,
    },
    /// A type implements one that is not an interface.
    NotInterface {
        /// The type that implements it.
        at: String,
        /// The one that is not an interface.
        ty: String,
    },
    /// An interface implements itself, or one that implements it.
    ImplementsItself {
        /// The interface.
        at: String,
    },
    /// A type does not implement an interface that one of its interfaces does.
    MissingInterface {
        /// The type.
        at: String,
        /// The interface that it has to implement.
        interface: String,
        /// The interface that implements it.
        of: String,
    },
    /// A type does not have a field of its interface.
    MissingField {
        /// The type.
        at: String,
        /// The field of the interface.
        of: String,
    },
    /// The type of a field is neither that of the field of the interface nor a
    /// more specific one.
    InvalidFieldType {
        /// The field.
        at: String,
        /// Its type.
        ty: String,
        /// The field of the interface.
        of: String,
        /// The type of that.
        expected: String,
    },
    /// A field does not have an argument that the interface has for it.
    MissingArgument {
        /// The field.
        at: String,
        /// The argument of the interface.
        of: String,
    },
    /// The type of an argument is not that which the interface has for it.
    InvalidArgumentType {
        /// The argument.
        at: String,
        /// Its type.
        ty: String,
        /// The argument of the interface.
        of: String,
        /// The type of that.
        expected: String,
    },
    /// A field has a required argument that its interface does not have.
    AddedArgument {
        /// The argument.
        at: String,
        /// The field of the interface.
        of: String,
    },
    /// A required argument or input field is deprecated.
    DeprecatedRequired {
        /// The argument or input field.
        at: String,
    },
    /// A field is deprecated, and that of its interface is not.
    DeprecatedImplementation {
        /// The field.
        at: String,
        /// The field of the interface.
        of: String,
    },
    /// The default of an argument or input field is not of its type.
    InvalidDefault {
        /// The argument or input field.
        at: String,
        /// The default.
        value: String,
    },
    /// The pattern of a `regex` validator is not a regular expression, or one that
    /// is too large.
    #[cfg(feature = "regex")]
    #[cfg_attr(docsrs, doc(cfg(feature = "regex")))]
    InvalidPattern {
        /// The argument or input field.
        at: String,
        /// The pattern.
        pattern: String,
        /// What is wrong with it, and where.
        error: crate::validators::PatternError,
    },
    /// An argument of a directive has no value where the directive is used.
    InvalidDirectiveArgument {
        /// The argument.
        at: String,
        /// What is wrong with it.
        message: String,
    },
    /// A field of a oneof input object is of a non-null type or has a default.
    InvalidOneOfField {
        /// The input field.
        at: String,
    },
    /// An input object that has to have itself in it.
    EndlessInputObject {
        /// The field that leads back to it.
        at: String,
    },
    /// The default of an input field, with those of the input objects in it, has
    /// itself in it.
    EndlessDefault {
        /// The input field.
        at: String,
    },
    /// A directive that is used in its own definition: on one of its arguments, in
    /// the type of one, or in the definition of a directive that is there.
    EndlessDirective {
        /// The last use on the way back to it.
        at: String,
    },
    /// A directive that the schema does not have is used.
    UnknownDirective {
        /// What it is on.
        at: String,
        /// The directive.
        directive: String,
    },
    /// `@deprecated`, `@specifiedBy` or `@oneOf` is used as a directive of your
    /// own. The type, field or value has a setting for it, which also does what
    /// the directive says.
    BuiltinDirective {
        /// What it is on.
        at: String,
        /// The directive.
        directive: String,
    },
    /// A directive is used on something that it is not for.
    MisplacedDirective {
        /// What it is on.
        at: String,
        /// The directive.
        directive: String,
        /// The location of `at`, which the directive does not have.
        location: __DirectiveLocation,
    },
    /// A directive is used with an argument that it does not have.
    UnknownDirectiveArgument {
        /// What the directive is on.
        at: String,
        /// The argument.
        argument: String,
    },
    /// A directive is used without an argument that it requires.
    MissingDirectiveArgument {
        /// What the directive is on.
        at: String,
        /// The argument.
        argument: String,
    },
    /// The value of an argument of a directive is not of its type.
    InvalidDirectiveValue {
        /// What the directive is on.
        at: String,
        /// The argument.
        argument: String,
        /// The value.
        value: String,
    },
    /// A directive that is not repeatable is used twice on one thing.
    RepeatedDirective {
        /// What it is on.
        at: String,
        /// The directive.
        directive: String,
    },
    /// An object, an interface or a subscription of a dynamic schema has more than 65535
    /// fields.
    TooManyFields {
        /// The type.
        at: String,
    },
    /// A directive that can be nowhere.
    NoLocations {
        /// The directive.
        at: String,
    },
    /// A setter of the builder allows requests that are nested deeper than there is stack
    /// for.
    LimitTooLarge {
        /// The limit.
        limit: LimitKind,
        /// What the setter was given.
        value: usize,
        /// The most that it can be given.
        most: usize,
    },
    /// The fields of a oneof input object are made arguments of a field. A request would have
    /// to give one of them alone, which nothing in the schema says.
    FlattenedOneof {
        /// The field.
        at: String,
        /// The input object.
        ty: String,
    },
    /// A directive for the operations of a dynamic schema that cannot be on a field, which is
    /// the only thing it would run for.
    NotOnFields {
        /// The directive.
        at: String,
    },
    /// An argument of a field of an interface of a dynamic schema has a guard. Nothing would
    /// ask it, as the resolver is that of the object: put it on the argument there.
    GuardOnInterface {
        /// The argument.
        at: String,
    },
    /// The builder says that no event of a subscription is resolved at a time, or too many.
    EventsAtOnce {
        /// What `subscription_events_at_once` was given.
        value: usize,
        /// The most that it can be given.
        most: usize,
    },
    /// The type of a field has too many lists in each other. A request selects such a field
    /// inside itself, and each of the lists takes some of the stack every time.
    NestedLists {
        /// The field.
        at: String,
        /// How many lists there can be in each other.
        most: usize,
    },
}

/// How many lists the type of a field may have in each other.
const MOST_NESTED_LISTS: usize = 8;

// As the text says, since `unwrap` shows this. A derived one is `#[inline]`, so
// each crate that builds a schema would compile it.
impl fmt::Debug for SchemaError {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.debug_tuple("SchemaError")
            .field(&format_args!("{self}"))
            .finish()
    }
}

impl Display for SchemaError {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::DuplicateType {
                name,
                rust_types: None,
            } => write!(f, "Type \"{name}\" already exists"),
            // Such as two in two functions, for which there is no path to say.
            Self::DuplicateType {
                name,
                rust_types: Some([first, second]),
            } if first == second => write!(
                f,
                "Type \"{name}\" already exists: two types that are both `{first}` have the same \
                 name. Give one of them another with `#[graphql(name = \"...\")]`"
            ),
            Self::DuplicateType {
                name,
                rust_types: Some([first, second]),
            } => write!(
                f,
                "Type \"{name}\" already exists: `{first}` and `{second}` have the same name. Give one of \
                 them another with `#[graphql(name = \"...\")]`, or a generic one with \
                 `#[graphql(concrete(..))]`"
            ),
            Self::Duplicate { at } => write!(f, "\"{at}\" already exists"),
            Self::DuplicateInterface { at, interface } => {
                write!(f, "\"{at}\" already implements \"{interface}\"")
            }
            Self::DuplicateMember { at, ty } => {
                write!(f, "Union \"{at}\" already has the member \"{ty}\"")
            }
            Self::UnknownType { at, name } => {
                write!(f, "Type \"{name}\", which \"{at}\" uses, not found")
            }
            Self::InvalidName { at } => write!(f, "\"{at}\" does not have a valid name"),
            Self::ReservedName { at } => write!(f, "\"{at}\" has a name that is reserved"),
            Self::InvalidRoot { root, name } => {
                let kind = match root {
                    OperationType::Subscription => "a subscription",
                    _ => "an object",
                };
                write!(f, "The {root} root \"{name}\" must be {kind}")
            }
            Self::DuplicateRoot { name } => {
                write!(f, "\"{name}\" is the root of two kinds of operations")
            }
            Self::FlattenedOneof { at, ty } => write!(
                f,
                "\"{at}\" has the fields of \"{ty}\" as arguments, which is a oneof input object"
            ),
            Self::Empty { at } => write!(f, "Type \"{at}\" has nothing in it"),
            Self::NotOutputType { at, ty } => {
                write!(
                    f,
                    "Field \"{at}\" returns \"{ty}\", which is not an output type"
                )
            }
            Self::NotInputType { at, ty } => {
                write!(f, "\"{at}\" takes \"{ty}\", which is not an input type")
            }
            Self::NotObject { at, ty } => {
                write!(f, "Member \"{ty}\" of union \"{at}\" is not an object")
            }
            Self::NotInterface { at, ty } => {
                write!(f, "\"{at}\" implements \"{ty}\", which is not an interface")
            }
            Self::ImplementsItself { at } => write!(f, "Interface \"{at}\" implements itself"),
            Self::MissingInterface { at, interface, of } => write!(
                f,
                "\"{at}\" implements \"{of}\", but not \"{interface}\", which that implements"
            ),
            Self::MissingField { at, of } => {
                write!(
                    f,
                    "\"{at}\" does not have the field \"{of}\" of its interface"
                )
            }
            Self::InvalidFieldType {
                at,
                ty,
                of,
                expected,
            } => write!(
                f,
                "Field \"{at}\" returns \"{ty}\", but \"{of}\" returns \"{expected}\""
            ),
            Self::MissingArgument { at, of } => {
                write!(f, "Field \"{at}\" does not have the argument \"{of}\"")
            }
            Self::InvalidArgumentType {
                at,
                ty,
                of,
                expected,
            } => write!(
                f,
                "Argument \"{at}\" is of type \"{ty}\", but \"{of}\" is of type \"{expected}\""
            ),
            Self::AddedArgument { at, of } => {
                write!(
                    f,
                    "Argument \"{at}\" is required, but \"{of}\" does not have it"
                )
            }
            Self::DeprecatedRequired { at } => write!(f, "\"{at}\" is required and deprecated"),
            Self::DeprecatedImplementation { at, of } => {
                write!(f, "Field \"{at}\" is deprecated, but \"{of}\" is not")
            }
            Self::InvalidDefault { at, value } => {
                write!(f, "The default {value} of \"{at}\" is not of its type")
            }
            #[cfg(feature = "regex")]
            Self::InvalidPattern { at, pattern, error } => {
                write!(f, "The pattern '{pattern}' of \"{at}\" is not valid{error}")
            }
            Self::InvalidDirectiveArgument { at, message } => {
                write!(f, "\"{at}\" has no value: {message}")
            }
            Self::InvalidOneOfField { at } => write!(
                f,
                "\"{at}\", a field of a oneof input object, must be nullable and without a default"
            ),
            Self::EndlessInputObject { at } => write!(
                f,
                "\"{at}\" leads back to its input object through fields that are all required"
            ),
            Self::EndlessDefault { at } => write!(
                f,
                "The default of \"{at}\" needs itself, as it leaves out a field with a default"
            ),
            Self::EndlessDirective { at } => {
                write!(
                    f,
                    "\"{at}\" uses a directive in the definition of that directive"
                )
            }
            Self::UnknownDirective { at, directive } => {
                write!(
                    f,
                    "Directive \"{directive}\", which \"{at}\" has, not found"
                )
            }
            Self::BuiltinDirective { at, directive } => write!(
                f,
                "\"{at}\" has \"{directive}\" as a directive of your own, and not its setting for that"
            ),
            Self::MisplacedDirective {
                at,
                directive,
                location,
            } => write!(
                f,
                "\"{at}\" has \"{directive}\", which is not for the location {location:?}"
            ),
            Self::UnknownDirectiveArgument { at, argument } => write!(
                f,
                "\"{at}\" has a directive with the argument \"{argument}\", which that does not have"
            ),
            Self::MissingDirectiveArgument { at, argument } => write!(
                f,
                "\"{at}\" has a directive without the argument \"{argument}\", which is required"
            ),
            Self::InvalidDirectiveValue {
                at,
                argument,
                value,
            } => write!(
                f,
                "\"{at}\" has a directive with {value} for \"{argument}\", which is not of its type"
            ),
            Self::RepeatedDirective { at, directive } => write!(
                f,
                "\"{at}\" has \"{directive}\" twice, which is not repeatable"
            ),
            Self::TooManyFields { at } => write!(f, "\"{at}\" has more than 65535 fields"),
            Self::NoLocations { at } => write!(f, "\"{at}\" has no locations"),
            Self::NotOnFields { at } => write!(
                f,
                "\"{at}\" is a directive for operations and does not have the location FIELD"
            ),
            Self::GuardOnInterface { at } => write!(
                f,
                "\"{at}\" has a guard, which has to be on the argument of the objects that \
                 implement the interface"
            ),
            Self::LimitTooLarge { limit, value, most } => write!(
                f,
                "The limit {} is {value}, and can be {most} at most",
                limit.as_str()
            ),
            Self::EventsAtOnce { value, most } => write!(
                f,
                "The number of events of a subscription at once is {value}, and can be 1 to {most}"
            ),
            Self::NestedLists { at, most } => write!(
                f,
                "Field \"{at}\" returns more than {most} lists in each other"
            ),
        }
    }
}

impl std::error::Error for SchemaError {}

type Result = std::result::Result<(), SchemaError>;

/// The types of introspection, which are in the registry like any other.
pub(super) const INTROSPECTION_TYPES: [&str; 8] = [
    "__Schema",
    "__Type",
    "__TypeKind",
    "__Field",
    "__InputValue",
    "__EnumValue",
    "__Directive",
    "__DirectiveLocation",
];

/// Whether introspection has a type of this name.
pub(super) fn is_of_introspection(name: &str) -> bool {
    name.starts_with("__") && INTROSPECTION_TYPES.contains(&name)
}

impl Registry {
    /// Checks what the types, and what builds the registry, do not rule out.
    ///
    /// It takes time in proportion to the size of the schema.
    ///
    /// # Errors
    ///
    /// Returns the first error: what went wrong while the registry was made, or
    /// what is not valid in it, in the order of the names of the types.
    pub(crate) fn check(&self) -> Result {
        if let Some(error) = &self.error {
            return Err(error.clone());
        }
        self.check_roots()?;
        for directive in self.directives.values() {
            let at = SchemaCoordinate::Directive(&directive.name);
            check_name(&directive.name, at)?;
            if directive.locations.is_empty() {
                return Err(SchemaError::NoLocations { at: at.to_string() });
            }
            self.check_arguments(at, &directive.args)?;
        }
        if let Some(name) = self.imported_twice() {
            let at = SchemaCoordinate::Directive(name).to_string();
            return Err(SchemaError::Duplicate { at });
        }
        for (name, ty) in &self.types {
            if !is_of_introspection(name) {
                self.check_type(name, ty)?;
            }
        }
        self.check_input_cycles()?;
        self.check_default_cycles()?;
        match self.directive_cycle() {
            Some(at) => Err(SchemaError::EndlessDirective { at }),
            None => Ok(()),
        }
    }

    fn check_roots(&self) -> Result {
        let roots = [
            (OperationType::Query, Some(&self.query_type)),
            (OperationType::Mutation, self.mutation_type.as_ref()),
            (OperationType::Subscription, self.subscription_type.as_ref()),
        ];
        let mut seen = Vec::new();
        for (root, name) in roots {
            let Some(name) = name else { continue };
            match self.types.get(name) {
                None => {
                    return Err(SchemaError::UnknownType {
                        at: "schema".to_string(),
                        name: name.to_string(),
                    });
                }
                Some(MetaType::Object {
                    is_subscription, ..
                }) if *is_subscription == (root == OperationType::Subscription) => {}
                Some(_) if seen.contains(&name) => {
                    return Err(SchemaError::DuplicateRoot {
                        name: name.to_string(),
                    });
                }
                Some(_) => {
                    return Err(SchemaError::InvalidRoot {
                        root,
                        name: name.to_string(),
                    });
                }
            }
            if seen.contains(&name) {
                return Err(SchemaError::DuplicateRoot {
                    name: name.to_string(),
                });
            }
            seen.push(name);
        }
        Ok(())
    }

    fn check_type(&self, name: &str, ty: &MetaType) -> Result {
        let at = SchemaCoordinate::Type(name);
        check_name(name, at)?;
        let location = match ty {
            MetaType::Scalar { .. } => __DirectiveLocation::SCALAR,
            MetaType::Object { .. } => __DirectiveLocation::OBJECT,
            MetaType::Interface { .. } => __DirectiveLocation::INTERFACE,
            MetaType::Union { .. } => __DirectiveLocation::UNION,
            MetaType::Enum { .. } => __DirectiveLocation::ENUM,
            MetaType::InputObject { .. } => __DirectiveLocation::INPUT_OBJECT,
        };
        self.check_directives(at, location, ty.directive_invocations())?;
        let is_empty = match ty {
            MetaType::Scalar { .. } => false,
            MetaType::Object { fields, .. } | MetaType::Interface { fields, .. } => {
                // The query root has two fields for introspection.
                let is_query = name == self.query_type;
                let mut fields = fields
                    .values()
                    .filter(|field| !(is_query && matches!(field.name(), "__schema" | "__type")));
                let mut is_empty = true;
                fields.try_for_each(|field| {
                    is_empty = false;
                    self.check_field(name, field)
                })?;
                is_empty
            }
            MetaType::Union { possible_types, .. } => {
                for member in possible_types {
                    if !matches!(self.known(at, member)?, MetaType::Object { .. }) {
                        return Err(SchemaError::NotObject {
                            at: name.to_string(),
                            ty: member.to_string(),
                        });
                    }
                }
                possible_types.is_empty()
            }
            MetaType::Enum { enum_values, .. } => {
                for (value, meta) in enum_values {
                    let at = at.member(value);
                    let location = __DirectiveLocation::ENUM_VALUE;
                    self.check_directives(at, location, meta.directive_invocations())?;
                    if !meta.name_is_checked {
                        if matches!(value.as_ref(), "true" | "false" | "null") {
                            return Err(SchemaError::ReservedName { at: at.to_string() });
                        }
                        check_name(value, at)?;
                    }
                }
                enum_values.is_empty()
            }
            MetaType::InputObject {
                input_fields,
                oneof,
                ..
            } => {
                for field in input_fields.values() {
                    let at = at.member(field.name());
                    self.check_input_value(field, at)?;
                    let is_required = MetaTypeName::create(field.ty()).is_non_null();
                    if *oneof && (is_required || field.default_value().is_some()) {
                        return Err(SchemaError::InvalidOneOfField { at: at.to_string() });
                    }
                }
                input_fields.is_empty()
            }
        };
        if is_empty {
            return Err(SchemaError::Empty {
                at: name.to_string(),
            });
        }
        if let Some(interfaces) = self.implements.get(name)
            && let Some(fields) = ty.fields()
        {
            self.check_interfaces(name, fields, interfaces)?;
        }
        Ok(())
    }

    /// The type that is named, with nothing around it.
    fn known(
        &self,
        at: SchemaCoordinate<'_>,
        name: &str,
    ) -> std::result::Result<&MetaType, SchemaError> {
        self.types
            .get(name)
            .ok_or_else(|| SchemaError::UnknownType {
                at: at.to_string(),
                name: name.to_string(),
            })
    }

    fn known_type<'a>(
        &self,
        at: SchemaCoordinate<'_>,
        ty: Option<&'a MetaType>,
        name: &str,
    ) -> std::result::Result<&'a MetaType, SchemaError> {
        ty.ok_or_else(|| SchemaError::UnknownType {
            at: at.to_string(),
            name: MetaTypeName::concrete_typename(name).to_string(),
        })
    }

    fn check_field(&self, parent: &str, field: &MetaField) -> Result {
        let at = SchemaCoordinate::Type(parent).member(field.name());
        if !field.name_is_checked {
            check_name(field.name(), at)?;
        }
        if matches!(
            self.known_type(at, field.concrete_type(self), field.ty())?,
            MetaType::InputObject { .. }
        ) {
            return Err(SchemaError::NotOutputType {
                at: at.to_string(),
                ty: field.ty().to_string(),
            });
        }
        let lists = field.ty().bytes().take_while(|byte| *byte == b'[');
        if lists.count() > MOST_NESTED_LISTS {
            return Err(SchemaError::NestedLists {
                at: at.to_string(),
                most: MOST_NESTED_LISTS,
            });
        }
        let location = __DirectiveLocation::FIELD_DEFINITION;
        self.check_directives(at, location, field.directive_invocations())?;
        self.check_arguments(at, field.args())
    }

    /// Checks the directives of something at `location`.
    fn check_directives(
        &self,
        at: SchemaCoordinate<'_>,
        location: __DirectiveLocation,
        directives: &[MetaDirectiveInvocation],
    ) -> Result {
        for (idx, directive) in directives.iter().enumerate() {
            let name = &*directive.name;
            let coordinate = SchemaCoordinate::Directive(name);
            // These are never used as one: they would only say it, and not do it.
            if matches!(name, "deprecated" | "specifiedBy" | "oneOf") {
                return Err(SchemaError::BuiltinDirective {
                    at: at.to_string(),
                    directive: coordinate.to_string(),
                });
            }
            let Some(definition) = self.directives.get(name) else {
                // The SDL imports these.
                if self.enable_federation && FEDERATION_DIRECTIVES.contains(&name) {
                    continue;
                }
                return Err(SchemaError::UnknownDirective {
                    at: at.to_string(),
                    directive: coordinate.to_string(),
                });
            };
            if !definition.locations.contains(&location) {
                return Err(SchemaError::MisplacedDirective {
                    at: at.to_string(),
                    directive: coordinate.to_string(),
                    location,
                });
            }
            let mut before = directives.iter().take(idx);
            if !definition.is_repeatable && before.any(|it| it.name == name) {
                return Err(SchemaError::RepeatedDirective {
                    at: at.to_string(),
                    directive: coordinate.to_string(),
                });
            }
            self.check_directive_arguments(at, definition, directive)?;
        }
        Ok(())
    }

    fn check_directive_arguments(
        &self,
        at: SchemaCoordinate<'_>,
        definition: &MetaDirective,
        directive: &MetaDirectiveInvocation,
    ) -> Result {
        let argument = |name: &str| {
            let directive = SchemaCoordinate::Directive(&definition.name);
            directive.argument(name).to_string()
        };
        for (name, value) in &directive.args {
            let Some(expected) = definition.args.get(name) else {
                return Err(SchemaError::UnknownDirectiveArgument {
                    at: at.to_string(),
                    argument: argument(name),
                });
            };
            if invalid_default(self, expected, value).is_some() {
                return Err(SchemaError::InvalidDirectiveValue {
                    at: at.to_string(),
                    argument: argument(name),
                    value: value.to_string(),
                });
            }
        }
        let mut required = definition.args.values().filter(|it| is_required(it));
        match required.find(|it| !directive.args.contains_key(it.name())) {
            Some(missing) => Err(SchemaError::MissingDirectiveArgument {
                at: at.to_string(),
                argument: argument(missing.name()),
            }),
            None => Ok(()),
        }
    }

    fn check_arguments(
        &self,
        at: SchemaCoordinate<'_>,
        arguments: &IndexMap<Text, MetaInputValue>,
    ) -> Result {
        arguments
            .values()
            .try_for_each(|argument| self.check_input_value(argument, at.argument(argument.name())))
    }

    fn check_input_value(&self, value: &MetaInputValue, at: SchemaCoordinate<'_>) -> Result {
        if !value.name_is_checked {
            check_name(value.name(), at)?;
        }
        let location = match at {
            SchemaCoordinate::Member { .. } => __DirectiveLocation::INPUT_FIELD_DEFINITION,
            _ => __DirectiveLocation::ARGUMENT_DEFINITION,
        };
        self.check_directives(at, location, value.directive_invocations())?;
        if !self
            .known_type(at, value.concrete_type(self), value.ty())?
            .is_input()
        {
            return Err(SchemaError::NotInputType {
                at: at.to_string(),
                ty: value.ty().to_string(),
            });
        }
        #[cfg(feature = "regex")]
        if let Some(pattern) = value.pattern()
            && let Err(error) = crate::validators::check_pattern(pattern)
        {
            return Err(SchemaError::InvalidPattern {
                at: at.to_string(),
                pattern: pattern.to_string(),
                error,
            });
        }
        match value.default_value() {
            Some(default) => {
                let is_valid = parse_const_value(default)
                    .is_ok_and(|default| invalid_default(self, value, &default).is_none());
                if !is_valid {
                    return Err(SchemaError::InvalidDefault {
                        at: at.to_string(),
                        value: default.to_string(),
                    });
                }
            }
            None if is_required(value)
                && matches!(value.deprecation(), Deprecation::Deprecated { .. }) =>
            {
                return Err(SchemaError::DeprecatedRequired { at: at.to_string() });
            }
            None => {}
        }
        Ok(())
    }

    /// `IsValidImplementation` for each of the interfaces of a type.
    fn check_interfaces(
        &self,
        name: &str,
        fields: &IndexMap<Text, MetaField>,
        interfaces: &IndexSet<Text>,
    ) -> Result {
        for interface in interfaces {
            if interface == name {
                return Err(SchemaError::ImplementsItself {
                    at: name.to_string(),
                });
            }
            let MetaType::Interface {
                fields: expected, ..
            } = self.known(SchemaCoordinate::Type(name), interface)?
            else {
                return Err(SchemaError::NotInterface {
                    at: name.to_string(),
                    ty: interface.to_string(),
                });
            };
            for inherited in self.implements.get(interface).into_iter().flatten() {
                if inherited == name {
                    return Err(SchemaError::ImplementsItself {
                        at: name.to_string(),
                    });
                }
                if !interfaces.contains(inherited) {
                    return Err(SchemaError::MissingInterface {
                        at: name.to_string(),
                        interface: inherited.to_string(),
                        of: interface.to_string(),
                    });
                }
            }
            for expected in expected.values() {
                let of = SchemaCoordinate::Type(interface).member(expected.name());
                match fields.get(expected.name()) {
                    Some(field) => self.check_implementation(name, field, of, expected)?,
                    None => {
                        return Err(SchemaError::MissingField {
                            at: name.to_string(),
                            of: of.to_string(),
                        });
                    }
                }
            }
        }
        Ok(())
    }

    /// Checks a field against that of an interface, whose coordinate is `of`.
    fn check_implementation(
        &self,
        name: &str,
        field: &MetaField,
        of: SchemaCoordinate<'_>,
        expected: &MetaField,
    ) -> Result {
        let at = SchemaCoordinate::Type(name).member(field.name());
        for expected in expected.args().values() {
            let of = of.argument(expected.name());
            match field.args().get(expected.name()) {
                None => {
                    return Err(SchemaError::MissingArgument {
                        at: at.to_string(),
                        of: of.to_string(),
                    });
                }
                Some(argument) if argument.ty() != expected.ty() => {
                    return Err(SchemaError::InvalidArgumentType {
                        at: at.argument(argument.name()).to_string(),
                        ty: argument.ty().to_string(),
                        of: of.to_string(),
                        expected: expected.ty().to_string(),
                    });
                }
                Some(_) => {}
            }
        }
        for argument in field.args().values() {
            if is_required(argument) && !expected.args().contains_key(argument.name()) {
                return Err(SchemaError::AddedArgument {
                    at: at.argument(argument.name()).to_string(),
                    of: of.to_string(),
                });
            }
        }
        if !self.is_covariant(field.ty(), expected.ty()) {
            return Err(SchemaError::InvalidFieldType {
                at: at.to_string(),
                ty: field.ty().to_string(),
                of: of.to_string(),
                expected: expected.ty().to_string(),
            });
        }
        if field.deprecation().is_deprecated() && !expected.deprecation().is_deprecated() {
            return Err(SchemaError::DeprecatedImplementation {
                at: at.to_string(),
                of: of.to_string(),
            });
        }
        Ok(())
    }

    /// `IsValidImplementationFieldType`
    fn is_covariant(&self, ty: &str, expected: &str) -> bool {
        match (MetaTypeName::create(ty), MetaTypeName::create(expected)) {
            (MetaTypeName::NonNull(ty), MetaTypeName::NonNull(expected)) => {
                self.is_covariant(ty, expected)
            }
            (MetaTypeName::NonNull(ty), _) => self.is_covariant(ty, expected),
            (MetaTypeName::List(ty), MetaTypeName::List(expected)) => {
                self.is_covariant(ty, expected)
            }
            (MetaTypeName::Named(ty), MetaTypeName::Named(expected)) => {
                let is_member = || {
                    matches!(
                        self.types.get(expected),
                        Some(MetaType::Union { possible_types, .. }) if possible_types.contains(ty)
                    )
                };
                let implements = || {
                    self.implements
                        .get(ty)
                        .is_some_and(|interfaces| interfaces.contains(expected))
                };
                ty == expected || is_member() || implements()
            }
            _ => false,
        }
    }

    /// `InputObjectHasUnbreakableCycle` for all input objects: each has a value that
    /// ends.
    ///
    /// Found from those that need no other one, without the stack: the chains of
    /// them can be long.
    fn check_input_cycles(&self) -> Result {
        // The input object that a value of the field has in it, if it has to.
        let needed = |field: &MetaInputValue, oneof| {
            let ty = match MetaTypeName::create(field.ty()) {
                MetaTypeName::NonNull(ty) => ty,
                MetaTypeName::Named(ty) if oneof => ty,
                _ => return None,
            };
            // A list can be empty.
            if ty.starts_with('[') {
                return None;
            }
            match field.concrete_type(self) {
                Some(ty @ MetaType::InputObject { .. }) => Some(ty.name()),
                _ => None,
            }
        };
        // How many of those that it needs are not known to end, and who needs them.
        let mut open: HashMap<&str, usize> = HashMap::default();
        let mut users: HashMap<&str, Vec<&str>> = HashMap::default();
        let mut ends = Vec::new();
        for (name, ty) in &self.types {
            let MetaType::InputObject {
                input_fields,
                oneof,
                ..
            } = ty
            else {
                continue;
            };
            let found = input_fields.values().map(|field| needed(field, *oneof));
            let left = match oneof {
                // One field that ends is enough.
                true => usize::from(found.clone().all(|name| name.is_some())),
                false => found.clone().flatten().count(),
            };
            if left == 0 {
                ends.push(name.as_ref());
                continue;
            }
            open.insert(name.as_ref(), left);
            for needed in found.flatten() {
                users.entry(needed).or_default().push(name.as_ref());
            }
        }
        while let Some(name) = ends.pop() {
            for user in users.remove(name).unwrap_or_default() {
                let Some(left) = open.get_mut(user) else {
                    continue;
                };
                *left -= 1;
                if *left == 0 {
                    open.remove(user);
                    ends.push(user);
                }
            }
        }
        // Each of the others needs another one of them: from the first, that leads to
        // a field that comes back.
        let mut next = self.types.keys().map(AsRef::as_ref);
        let mut next = next.find(|name| open.contains_key(name));
        let mut seen = HashSet::default();
        while let Some(name) = next.take() {
            seen.insert(name);
            open.remove(name);
            let Some(MetaType::InputObject {
                input_fields,
                oneof,
                ..
            }) = self.types.get(name)
            else {
                break;
            };
            for field in input_fields.values() {
                match needed(field, *oneof) {
                    Some(needed) if open.contains_key(needed) => {
                        next = Some(needed);
                        break;
                    }
                    Some(needed) if seen.contains(needed) => {
                        return Err(SchemaError::EndlessInputObject {
                            at: SchemaCoordinate::Type(name)
                                .member(field.name())
                                .to_string(),
                        });
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    }

    /// `InputObjectDefaultValueHasCycle` for all input objects.
    ///
    /// The default of a field leads to those of the fields that it leaves out. Each
    /// is gone into once.
    fn check_default_cycles(&self) -> Result {
        // Whether all that a default leads to is known to end.
        let mut ends: HashMap<Coordinate<'_>, bool> = HashMap::default();
        for (name, ty) in &self.types {
            let MetaType::InputObject { input_fields, .. } = ty else {
                continue;
            };
            for field in input_fields.values() {
                let coordinate = (name.as_ref(), field.name());
                if field.default_value().is_none() || ends.contains_key(&coordinate) {
                    continue;
                }
                let next = self.next_defaults(field);
                if next.is_empty() {
                    continue;
                }
                let mut path = vec![(coordinate, next)];
                ends.insert(coordinate, false);
                while let Some((coordinate, rest)) = path.last_mut() {
                    let Some((ty, field)) = rest.pop() else {
                        ends.insert(*coordinate, true);
                        path.pop();
                        continue;
                    };
                    let coordinate = (ty, field.name());
                    match ends.get(&coordinate) {
                        Some(true) => {}
                        Some(false) => {
                            return Err(SchemaError::EndlessDefault {
                                at: SchemaCoordinate::Type(ty).member(field.name()).to_string(),
                            });
                        }
                        None => {
                            ends.insert(coordinate, false);
                            path.push((coordinate, self.next_defaults(field)));
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// The fields with a default that the default of this one leaves out, and the
    /// input objects they are in.
    fn next_defaults<'a>(
        &'a self,
        field: &'a MetaInputValue,
    ) -> Vec<(&'a str, &'a MetaInputValue)> {
        let mut found = Vec::new();
        if let Some(default) = field.default_value()
            // Without an object in it there is nothing that it can leave out.
            && default.contains('{')
            && let Ok(default) = parse_const_value(default)
        {
            self.find_defaults(field.ty(), &default, &mut found);
        }
        found
    }

    fn find_defaults<'a>(
        &'a self,
        ty: &'a str,
        value: &ConstValue,
        found: &mut Vec<(&'a str, &'a MetaInputValue)>,
    ) {
        match value {
            ConstValue::List(items) => {
                for item in items {
                    self.find_defaults(ty, item, found);
                }
            }
            ConstValue::Object(values) => {
                let name = MetaTypeName::concrete_typename(ty);
                let Some(MetaType::InputObject { input_fields, .. }) = self.types.get(name) else {
                    return;
                };
                for field in input_fields.values() {
                    match values.get(field.name()) {
                        Some(value) => self.find_defaults(field.ty(), value, found),
                        None if field.default_value().is_some() => found.push((name, field)),
                        None => {}
                    }
                }
            }
            _ => {}
        }
    }
}

/// An input object and one of its fields.
type Coordinate<'a> = (&'a str, &'a str);

fn is_required(value: &MetaInputValue) -> bool {
    value.default_value().is_none() && MetaTypeName::create(value.ty()).is_non_null()
}

fn check_name(name: &str, at: SchemaCoordinate<'_>) -> Result {
    if name.starts_with("__") {
        return Err(SchemaError::ReservedName { at: at.to_string() });
    }
    match is_name(name.as_bytes()) {
        true => Ok(()),
        false => Err(SchemaError::InvalidName { at: at.to_string() }),
    }
}

/// Whether it is a `Name` of the specification. It looks at eight bytes at a time.
fn is_name(name: &[u8]) -> bool {
    if name.first().is_none_or(u8::is_ascii_digit) {
        return false;
    }
    let (words, rest) = name.as_chunks::<8>();
    let end = match (name.last_chunk::<8>(), name.first_chunk::<4>()) {
        // The last word may have some of the bytes of the one before it.
        (Some(end), _) => u64::from_le_bytes(*end),
        (None, Some(start)) => {
            let end = name.last_chunk::<4>().copied().unwrap_or(*start);
            u64::from(u32::from_le_bytes(*start)) << 32 | u64::from(u32::from_le_bytes(end))
        }
        (None, None) => {
            let mut word = [b'_'; 8];
            word.iter_mut().zip(rest).for_each(|(to, from)| *to = *from);
            u64::from_le_bytes(word)
        }
    };
    words
        .iter()
        .all(|word| has_name_bytes(u64::from_le_bytes(*word)))
        && has_name_bytes(end)
}

/// Whether all bytes of the word are letters of ASCII, digits or `_`.
fn has_name_bytes(word: u64) -> bool {
    const ONES: u64 = u64::from_le_bytes([1; 8]);
    const HIGH: u64 = ONES << 7;
    if word & HIGH != 0 {
        return false;
    }
    // No byte is over 0x7f, so that no sum goes into the next byte. The high bit of each
    // says whether the byte is at least that large.
    let from = |word: u64, byte: u8| word + ONES * u64::from(0x80 - byte);
    let within = |word, first: u8, last: u8| from(word, first) & !from(word, last + 1);
    let letters = within(word | (ONES * 0x20), b'a', b'z');
    let others = within(word, b'0', b'9') | within(word, b'_', b'_');
    (letters | others) & HIGH == HIGH
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each byte at each place of names of each length.
    #[test]
    fn names() {
        assert!(!is_name(b""));
        for length in 1..=20 {
            for at in 0..length {
                for byte in 0..=u8::MAX {
                    let mut name = b"aZ_z0A9b8Yq_x7Kc1_dE"[..length].to_vec();
                    name[at] = byte;
                    let is_right = match byte {
                        b'a'..=b'z' | b'A'..=b'Z' | b'_' => true,
                        b'0'..=b'9' => at > 0,
                        _ => false,
                    };
                    assert_eq!(is_name(&name), is_right, "{byte} at {at} of {length}");
                }
            }
        }
    }
}
