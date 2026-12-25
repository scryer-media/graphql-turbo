//! Whether a schema is valid, section 3 of the specification.

use std::{
    collections::HashMap,
    fmt::{self, Display, Formatter},
};

use indexmap::{IndexMap, IndexSet};

use crate::{
    parser::{parse_const_value, types::OperationType},
    registry::{Deprecation, MetaField, MetaInputValue, MetaType, MetaTypeName, Registry},
    validation::invalid_default,
};

/// Why a schema is not valid.
///
/// `at`, and the like, say where: `Type`, `Type.field`, `Type.field(argument:)`,
/// `Enum.VALUE`, `@directive` or `@directive(argument:)`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum SchemaError {
    /// Two types have this name.
    DuplicateType {
        /// The name.
        name: String,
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
    /// The default of an argument or input field is not of its type.
    InvalidDefault {
        /// The argument or input field.
        at: String,
        /// The default.
        value: String,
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
    /// A directive that can be nowhere.
    NoLocations {
        /// The directive.
        at: String,
    },
}

impl Display for SchemaError {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::DuplicateType { name } => write!(f, "Type \"{name}\" already exists"),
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
            Self::InvalidDefault { at, value } => {
                write!(f, "The default {value} of \"{at}\" is not of its type")
            }
            Self::InvalidOneOfField { at } => write!(
                f,
                "\"{at}\", a field of a oneof input object, must be nullable and without a default"
            ),
            Self::EndlessInputObject { at } => write!(
                f,
                "\"{at}\" leads back to its input object through fields that are all required"
            ),
            Self::NoLocations { at } => write!(f, "\"{at}\" has no locations"),
        }
    }
}

impl std::error::Error for SchemaError {}

type Result = std::result::Result<(), SchemaError>;

/// The types of introspection, which are in the registry like any other.
const INTROSPECTION_TYPES: [&str; 8] = [
    "__Schema",
    "__Type",
    "__TypeKind",
    "__Field",
    "__InputValue",
    "__EnumValue",
    "__Directive",
    "__DirectiveLocation",
];

impl Registry {
    /// Checks what the types, and what builds the registry, do not rule out.
    ///
    /// It takes time in proportion to the size of the schema.
    ///
    /// # Errors
    ///
    /// Returns the first error, in the order of the names of the types.
    pub(crate) fn check(&self) -> Result {
        self.check_roots()?;
        for directive in self.directives.values() {
            let at = format!("@{}", directive.name);
            check_name(&directive.name, || at.clone())?;
            if directive.locations.is_empty() {
                return Err(SchemaError::NoLocations { at });
            }
            self.check_arguments(&at, &directive.args)?;
        }
        for (name, ty) in &self.types {
            if !INTROSPECTION_TYPES.contains(&name.as_str()) {
                self.check_type(name, ty)?;
            }
        }
        self.check_input_cycles()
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
                        name: name.clone(),
                    });
                }
                Some(MetaType::Object {
                    is_subscription, ..
                }) if *is_subscription == (root == OperationType::Subscription) => {}
                Some(_) if seen.contains(&name) => {
                    return Err(SchemaError::DuplicateRoot { name: name.clone() });
                }
                Some(_) => {
                    return Err(SchemaError::InvalidRoot {
                        root,
                        name: name.clone(),
                    });
                }
            }
            if seen.contains(&name) {
                return Err(SchemaError::DuplicateRoot { name: name.clone() });
            }
            seen.push(name);
        }
        Ok(())
    }

    fn check_type(&self, name: &str, ty: &MetaType) -> Result {
        check_name(name, || name.to_string())?;
        let is_empty = match ty {
            MetaType::Scalar { .. } => false,
            MetaType::Object { fields, .. } | MetaType::Interface { fields, .. } => {
                // The query root has two fields for introspection.
                let is_query = name == self.query_type;
                let mut fields = fields.values().filter(|field| {
                    !(is_query && matches!(field.name.as_str(), "__schema" | "__type"))
                });
                let mut is_empty = true;
                fields.try_for_each(|field| {
                    is_empty = false;
                    self.check_field(name, field)
                })?;
                is_empty
            }
            MetaType::Union { possible_types, .. } => {
                for member in possible_types {
                    if !matches!(self.known(name, member)?, MetaType::Object { .. }) {
                        return Err(SchemaError::NotObject {
                            at: name.to_string(),
                            ty: member.clone(),
                        });
                    }
                }
                possible_types.is_empty()
            }
            MetaType::Enum { enum_values, .. } => {
                for value in enum_values.keys() {
                    let at = || format!("{name}.{value}");
                    if matches!(value.as_str(), "true" | "false" | "null") {
                        return Err(SchemaError::ReservedName { at: at() });
                    }
                    check_name(value, at)?;
                }
                enum_values.is_empty()
            }
            MetaType::InputObject {
                input_fields,
                oneof,
                ..
            } => {
                for field in input_fields.values() {
                    let at = || format!("{name}.{}", field.name);
                    self.check_input_value(field, at)?;
                    let is_required = MetaTypeName::create(&field.ty).is_non_null();
                    if *oneof && (is_required || field.default_value.is_some()) {
                        return Err(SchemaError::InvalidOneOfField { at: at() });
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

    fn known(&self, at: &str, name: &str) -> std::result::Result<&MetaType, SchemaError> {
        let name = MetaTypeName::concrete_typename(name);
        self.types
            .get(name)
            .ok_or_else(|| SchemaError::UnknownType {
                at: at.to_string(),
                name: name.to_string(),
            })
    }

    fn check_field(&self, parent: &str, field: &MetaField) -> Result {
        let at = format!("{parent}.{}", field.name);
        check_name(&field.name, || at.clone())?;
        if matches!(self.known(&at, &field.ty)?, MetaType::InputObject { .. }) {
            return Err(SchemaError::NotOutputType {
                at,
                ty: field.ty.clone(),
            });
        }
        self.check_arguments(&at, &field.args)
    }

    fn check_arguments(&self, at: &str, arguments: &IndexMap<String, MetaInputValue>) -> Result {
        arguments.values().try_for_each(|argument| {
            self.check_input_value(argument, || argument_of(at, &argument.name))
        })
    }

    fn check_input_value(&self, value: &MetaInputValue, at: impl Fn() -> String) -> Result {
        check_name(&value.name, &at)?;
        if !self.known(&at(), &value.ty)?.is_input() {
            return Err(SchemaError::NotInputType {
                at: at(),
                ty: value.ty.clone(),
            });
        }
        match &value.default_value {
            Some(default) => {
                let is_valid = parse_const_value(default)
                    .is_ok_and(|default| invalid_default(self, value, &default).is_none());
                if !is_valid {
                    return Err(SchemaError::InvalidDefault {
                        at: at(),
                        value: default.clone(),
                    });
                }
            }
            None if is_required(value)
                && matches!(value.deprecation, Deprecation::Deprecated { .. }) =>
            {
                return Err(SchemaError::DeprecatedRequired { at: at() });
            }
            None => {}
        }
        Ok(())
    }

    /// `IsValidImplementation` for each of the interfaces of a type.
    fn check_interfaces(
        &self,
        name: &str,
        fields: &IndexMap<String, MetaField>,
        interfaces: &IndexSet<String>,
    ) -> Result {
        for interface in interfaces {
            if interface == name {
                return Err(SchemaError::ImplementsItself {
                    at: name.to_string(),
                });
            }
            let MetaType::Interface {
                fields: expected, ..
            } = self.known(name, interface)?
            else {
                return Err(SchemaError::NotInterface {
                    at: name.to_string(),
                    ty: interface.clone(),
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
                        interface: inherited.clone(),
                        of: interface.clone(),
                    });
                }
            }
            for expected in expected.values() {
                let of = format!("{interface}.{}", expected.name);
                match fields.get(&expected.name) {
                    Some(field) => self.check_implementation(name, field, of, expected)?,
                    None => {
                        return Err(SchemaError::MissingField {
                            at: name.to_string(),
                            of,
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
        of: String,
        expected: &MetaField,
    ) -> Result {
        let at = format!("{name}.{}", field.name);
        for expected in expected.args.values() {
            let of = argument_of(&of, &expected.name);
            match field.args.get(&expected.name) {
                None => return Err(SchemaError::MissingArgument { at, of }),
                Some(argument) if argument.ty != expected.ty => {
                    return Err(SchemaError::InvalidArgumentType {
                        at: argument_of(&at, &argument.name),
                        ty: argument.ty.clone(),
                        of,
                        expected: expected.ty.clone(),
                    });
                }
                Some(_) => {}
            }
        }
        for argument in field.args.values() {
            if is_required(argument) && !expected.args.contains_key(&argument.name) {
                return Err(SchemaError::AddedArgument {
                    at: argument_of(&at, &argument.name),
                    of,
                });
            }
        }
        if !self.is_covariant(&field.ty, &expected.ty) {
            return Err(SchemaError::InvalidFieldType {
                at,
                ty: field.ty.clone(),
                of,
                expected: expected.ty.clone(),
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

    /// Checks that no input object has to have itself in it.
    ///
    /// Each is gone into once, without the stack: the chains of them can be long.
    fn check_input_cycles(&self) -> Result {
        let fields = |name| match self.types.get(name) {
            Some(MetaType::InputObject { input_fields, .. }) => Some(input_fields.values()),
            _ => None,
        };
        // Whether all that an input object leads to is known to end.
        let mut ends: HashMap<&str, bool> = HashMap::new();
        for name in self.types.keys() {
            let mut path = Vec::new();
            if !ends.contains_key(name.as_str())
                && let Some(fields) = fields(name.as_str())
            {
                ends.insert(name, false);
                path.push((name.as_str(), fields));
            }
            while let Some((name, rest)) = path.last_mut() {
                let name = *name;
                let Some(field) = rest.next() else {
                    ends.insert(name, true);
                    path.pop();
                    continue;
                };
                let MetaTypeName::NonNull(ty) = MetaTypeName::create(&field.ty) else {
                    continue;
                };
                match (ends.get(ty), fields(ty)) {
                    (Some(false), _) => {
                        return Err(SchemaError::EndlessInputObject {
                            at: format!("{name}.{}", field.name),
                        });
                    }
                    (None, Some(fields)) => {
                        ends.insert(ty, false);
                        path.push((ty, fields));
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    }
}

fn is_required(value: &MetaInputValue) -> bool {
    value.default_value.is_none() && MetaTypeName::create(&value.ty).is_non_null()
}

fn argument_of(at: &str, name: &str) -> String {
    format!("{at}({name}:)")
}

fn check_name(name: &str, at: impl Fn() -> String) -> Result {
    if name.starts_with("__") {
        return Err(SchemaError::ReservedName { at: at() });
    }
    let mut bytes = name.bytes();
    let is_start = |byte: u8| byte == b'_' || byte.is_ascii_alphabetic();
    let is_name = bytes.next().is_some_and(is_start)
        && bytes.all(|byte| is_start(byte) || byte.is_ascii_digit());
    match is_name {
        true => Ok(()),
        false => Err(SchemaError::InvalidName { at: at() }),
    }
}
