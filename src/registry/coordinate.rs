// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What names one element of a schema, section 2.14 of the specification.

use std::fmt::{self, Display, Formatter, Write};

use crate::registry::{
    MetaDirective, MetaEnumValue, MetaField, MetaInputValue, MetaType, Registry,
};

/// The name of one element of a schema, for documentation, logs and tools.
///
/// It is read with [`parse`](Self::parse) and written with [`Display`], which give
/// the same text. Where the names come from a program, they are not checked.
///
/// ```
/// use graphql_turbo::registry::SchemaCoordinate;
///
/// let coordinate = SchemaCoordinate::parse("Query.books(first:)")?;
/// assert_eq!(
///     coordinate,
///     SchemaCoordinate::Argument { ty: "Query", field: "books", argument: "first" }
/// );
/// assert_eq!(coordinate.to_string(), "Query.books(first:)");
/// # Ok::<_, graphql_turbo::registry::SchemaCoordinateError>(())
/// ```
///
/// [Reference](https://spec.graphql.org/September2026/#sec-Schema-Coordinates).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SchemaCoordinate<'a> {
    /// `Type`
    Type(&'a str),
    /// `Type.field`, `Input.field` or `Enum.VALUE`
    Member {
        /// The type.
        ty: &'a str,
        /// The field, input field or enum value.
        member: &'a str,
    },
    /// `Type.field(argument:)`
    Argument {
        /// The type.
        ty: &'a str,
        /// The field.
        field: &'a str,
        /// The argument.
        argument: &'a str,
    },
    /// `@directive`
    Directive(&'a str),
    /// `@directive(argument:)`
    DirectiveArgument {
        /// The directive.
        directive: &'a str,
        /// The argument.
        argument: &'a str,
    },
}

/// What a [`SchemaCoordinate`] names.
#[derive(Clone, Copy)]
#[non_exhaustive]
pub enum SchemaElement<'a> {
    /// A type.
    Type(&'a MetaType),
    /// A field of an object, an interface or a subscription.
    Field(&'a MetaField),
    /// A field of an input object.
    InputField(&'a MetaInputValue),
    /// A value of an enum.
    EnumValue(&'a MetaEnumValue),
    /// An argument of a field.
    Argument(&'a MetaInputValue),
    /// A directive.
    Directive(&'a MetaDirective),
    /// An argument of a directive.
    DirectiveArgument(&'a MetaInputValue),
}

/// Why a [`SchemaCoordinate`] is not read, or cannot name anything.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum SchemaCoordinateError {
    /// The text is not a schema coordinate.
    Syntax {
        /// How many bytes of it are read.
        offset: usize,
    },
    /// The type, field or directive that the element would be in is not there.
    NotFound {
        /// Its coordinate.
        at: String,
    },
    /// The type that the element would be in is of a kind that has no such
    /// elements: a scalar or a union, or for an argument an enum or an input
    /// object.
    InvalidKind {
        /// The type.
        at: String,
    },
}

impl Display for SchemaCoordinateError {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Syntax { offset } => write!(f, "Not a schema coordinate after {offset} bytes"),
            Self::NotFound { at } => write!(f, "The schema does not have \"{at}\""),
            Self::InvalidKind { at } => {
                write!(f, "\"{at}\" is not of a kind that has such an element")
            }
        }
    }
}

impl std::error::Error for SchemaCoordinateError {}

impl<'a> SchemaCoordinate<'a> {
    /// Reads a coordinate. It has no spaces, commas or comments in it.
    ///
    /// # Errors
    ///
    /// [`SchemaCoordinateError::Syntax`] if the text is not one.
    pub fn parse(text: &'a str) -> Result<Self, SchemaCoordinateError> {
        let mut rest = Rest { text, offset: 0 };
        let coordinate = if rest.eat(b'@') {
            let directive = rest.name()?;
            match rest.argument()? {
                Some(argument) => Self::DirectiveArgument {
                    directive,
                    argument,
                },
                None => Self::Directive(directive),
            }
        } else {
            let ty = rest.name()?;
            if rest.eat(b'.') {
                let member = rest.name()?;
                match rest.argument()? {
                    Some(argument) => Self::Argument {
                        ty,
                        field: member,
                        argument,
                    },
                    None => Self::Member { ty, member },
                }
            } else {
                Self::Type(ty)
            }
        };
        match rest.offset == text.len() {
            true => Ok(coordinate),
            false => Err(rest.error()),
        }
    }

    /// That of a field or an enum value of a type. Nothing else has any.
    pub(crate) fn member(self, member: &'a str) -> Self {
        match self {
            Self::Type(ty) => Self::Member { ty, member },
            _ => self,
        }
    }

    /// That of an argument of a field or a directive. Nothing else has any.
    pub(crate) fn argument(self, argument: &'a str) -> Self {
        match self {
            Self::Member { ty, member } => Self::Argument {
                ty,
                field: member,
                argument,
            },
            Self::Directive(directive) => Self::DirectiveArgument {
                directive,
                argument,
            },
            _ => self,
        }
    }
}

impl Display for SchemaCoordinate<'_> {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        let argument = match *self {
            Self::Type(name) => return f.write_str(name),
            Self::Member { ty, member } => return write!(f, "{ty}.{member}"),
            Self::Directive(name) => return write!(f, "@{name}"),
            Self::Argument {
                ty,
                field,
                argument,
            } => {
                write!(f, "{ty}.{field}")?;
                argument
            }
            Self::DirectiveArgument {
                directive,
                argument,
            } => {
                write!(f, "@{directive}")?;
                argument
            }
        };
        f.write_char('(')?;
        f.write_str(argument)?;
        f.write_str(":)")
    }
}

/// What is left to read of a coordinate.
struct Rest<'a> {
    text: &'a str,
    offset: usize,
}

impl<'a> Rest<'a> {
    fn error(&self) -> SchemaCoordinateError {
        SchemaCoordinateError::Syntax {
            offset: self.offset,
        }
    }

    fn eat(&mut self, byte: u8) -> bool {
        let is_next = self.text.as_bytes().get(self.offset) == Some(&byte);
        self.offset += usize::from(is_next);
        is_next
    }

    fn name(&mut self) -> Result<&'a str, SchemaCoordinateError> {
        let rest = self.text.get(self.offset..).unwrap_or("");
        let is_part = |byte: u8| byte == b'_' || byte.is_ascii_alphanumeric();
        let length = rest.bytes().take_while(|byte| is_part(*byte)).count();
        match rest.get(..length) {
            Some(name) if name.starts_with(|c: char| !c.is_ascii_digit()) => {
                self.offset += length;
                Ok(name)
            }
            _ => Err(self.error()),
        }
    }

    /// `(name:)`, if there is one.
    fn argument(&mut self) -> Result<Option<&'a str>, SchemaCoordinateError> {
        if !self.eat(b'(') {
            return Ok(None);
        }
        let name = self.name()?;
        match self.eat(b':') && self.eat(b')') {
            true => Ok(Some(name)),
            false => Err(self.error()),
        }
    }
}

fn field<'a>(ty: &'a MetaType, name: &str) -> Option<&'a MetaField> {
    let fields = ty.fields()?;
    fields.get(name).filter(|_| !name.starts_with("__"))
}

impl Registry {
    /// What a coordinate names, or `None` if what it would be in is there and it is
    /// not.
    ///
    /// The types and fields of introspection are no elements of a schema, so they
    /// are not found. What is not [visible](MetaField::visible) to a request is.
    ///
    /// # Errors
    ///
    /// If what it would be in is not there, or cannot have such an element.
    pub fn resolve_coordinate(
        &self,
        coordinate: SchemaCoordinate<'_>,
    ) -> Result<Option<SchemaElement<'_>>, SchemaCoordinateError> {
        let ty = |name: &str| {
            let is_element = !name.starts_with("__");
            self.types.get(name).filter(|_| is_element)
        };
        let not_found = |coordinate: SchemaCoordinate<'_>| SchemaCoordinateError::NotFound {
            at: coordinate.to_string(),
        };
        let invalid = |ty: &str| SchemaCoordinateError::InvalidKind { at: ty.to_owned() };

        Ok(match coordinate {
            SchemaCoordinate::Type(name) => ty(name).map(SchemaElement::Type),
            SchemaCoordinate::Member { ty: name, member } => {
                match ty(name).ok_or_else(|| not_found(SchemaCoordinate::Type(name)))? {
                    ty @ (MetaType::Object { .. } | MetaType::Interface { .. }) => {
                        field(ty, member).map(SchemaElement::Field)
                    }
                    MetaType::InputObject { input_fields, .. } => {
                        input_fields.get(member).map(SchemaElement::InputField)
                    }
                    MetaType::Enum { enum_values, .. } => {
                        enum_values.get(member).map(SchemaElement::EnumValue)
                    }
                    MetaType::Scalar { .. } | MetaType::Union { .. } => return Err(invalid(name)),
                }
            }
            SchemaCoordinate::Argument {
                ty: name,
                field: member,
                argument,
            } => {
                let found = ty(name).ok_or_else(|| not_found(SchemaCoordinate::Type(name)))?;
                if found.fields().is_none() {
                    return Err(invalid(name));
                }
                let field = field(found, member)
                    .ok_or_else(|| not_found(SchemaCoordinate::Member { ty: name, member }))?;
                field.args().get(argument).map(SchemaElement::Argument)
            }
            SchemaCoordinate::Directive(name) => {
                self.directives.get(name).map(SchemaElement::Directive)
            }
            SchemaCoordinate::DirectiveArgument {
                directive: name,
                argument,
            } => {
                let directive = self
                    .directives
                    .get(name)
                    .ok_or_else(|| not_found(SchemaCoordinate::Directive(name)))?;
                let argument = directive.args.get(argument);
                argument.map(SchemaElement::DirectiveArgument)
            }
        })
    }
}
