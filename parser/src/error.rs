// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::fmt::{self, Display, Formatter};

use graphql_turbo_value::Name;
use serde_core::{Serialize, Serializer};

use crate::{Pos, types::OperationType};

/// Parser error.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// A syntax error occurred.
    Syntax {
        /// What is wrong.
        kind: SyntaxError,
        /// The position of what is wrong.
        pos: Pos,
    },
    /// The schema contained multiple query, mutation or subscription roots.
    MultipleRoots {
        /// The type of root that was duplicated.
        root: OperationType,
        /// The position of the schema.
        schema: Pos,
        /// The position of the second root.
        pos: Pos,
    },
    /// The schema contained no query root.
    MissingQueryRoot {
        /// The position of the schema.
        pos: Pos,
    },
    /// Multiple operations were found in a document with an anonymous one.
    MultipleOperations {
        /// The position of the anonymous operation.
        anonymous: Pos,
        /// The position of the other operation.
        operation: Pos,
    },
    /// An operation is defined multiple times in a document.
    OperationDuplicated {
        /// The name of the operation.
        operation: Name,
        /// The position of the first definition.
        first: Pos,
        /// The position of the second definition.
        second: Pos,
    },
    /// A fragment is defined multiple times in a document.
    FragmentDuplicated {
        /// The name of the fragment.
        fragment: Name,
        /// The position of the first definition.
        first: Pos,
        /// The position of the second definition.
        second: Pos,
    },
    /// An input object has a field more than once.
    InputFieldDuplicated {
        /// The name of the field.
        field: Name,
        /// The position of the second one.
        pos: Pos,
    },
    /// The document does not contain any operation.
    MissingOperation,
    /// Values or types are nested too deep.
    RecursionLimitExceeded {
        /// The position of the first one that is too deep.
        pos: Pos,
    },
    /// Selection sets are nested too deep.
    TooManyNestedSelections {
        /// The position of the first one that is too deep.
        pos: Pos,
    },
    /// The document has more items than [`parse_query`](crate::parse_query) allows.
    TooManyItems {
        /// The position of the first one that is too many.
        pos: Pos,
    },
}

/// What is wrong in an [`Error::Syntax`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum SyntaxError {
    /// Something else has to be there.
    Unexpected {
        /// What has to be there.
        expected: Expected,
        /// The character that is there, or `None` at the end of the document.
        found: Option<char>,
    },
    /// A name that has another meaning there: `on` for a fragment, and `true`,
    /// `false` and `null` for the value of an enum.
    ReservedName,
    /// A number that is not written like one, such as `01`, `1.` or `1x`.
    InvalidNumber,
    /// A number that is too large.
    NumberOutOfRange,
    /// A string without its closing quote on the same line.
    UnterminatedString,
    /// A block string without its closing quotes.
    UnterminatedBlockString,
    /// A backslash in a string that does not begin an escape, or one that stands
    /// for a surrogate, which is not a character.
    InvalidEscape,
}

/// What has to be at a place in a document.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Expected {
    /// An operation or a fragment.
    ExecutableDefinition,
    /// A definition or an extension of the type system.
    TypeSystemDefinition,
    /// The definition of a type, a directive or the schema, which is what a description is
    /// for.
    DescribedDefinition,
    /// The name of a kind of type, `schema` or `directive`, after `extend`.
    ExtendedDefinition,
    /// Something that an extension adds.
    Extension,
    /// A field, a fragment spread or an inline fragment.
    Selection,
    /// A name.
    Name,
    /// A type.
    Type,
    /// A value.
    Value,
    /// A value without variables.
    ConstValue,
    /// `query`, `mutation` or `subscription`.
    OperationType,
    /// A place where a directive can be.
    DirectiveLocation,
    /// This punctuation character.
    Punctuator(char),
    /// Nothing more.
    End,
    /// This keyword.
    Keyword(&'static str),
}

impl Error {
    /// Get an iterator over the positions of the error.
    ///
    /// The iterator is ordered from most important to least important position.
    #[must_use]
    pub fn positions(&self) -> ErrorPositions {
        let (first, second) = match *self {
            Self::Syntax { pos, .. }
            | Self::MissingQueryRoot { pos }
            | Self::InputFieldDuplicated { pos, .. }
            | Self::RecursionLimitExceeded { pos }
            | Self::TooManyNestedSelections { pos }
            | Self::TooManyItems { pos } => (Some(pos), None),
            Self::MultipleRoots { schema, pos, .. } => (Some(pos), Some(schema)),
            Self::MultipleOperations {
                anonymous,
                operation,
            } => (Some(anonymous), Some(operation)),
            Self::OperationDuplicated { first, second, .. }
            | Self::FragmentDuplicated { first, second, .. } => (Some(second), Some(first)),
            Self::MissingOperation => (None, None),
        };
        ErrorPositions(first, second)
    }
}

impl Display for Error {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Syntax { kind, .. } => write!(f, "syntax error: {kind}"),
            Self::MissingQueryRoot { .. } => f.write_str("schema definition is missing query root"),
            Self::MultipleRoots { root, .. } => {
                write!(f, "multiple {} roots in schema definition", root)
            }
            Self::MultipleOperations { .. } => f.write_str("document contains multiple operations"),
            Self::OperationDuplicated { operation, .. } => {
                write!(f, "operation {} is defined twice", operation)
            }
            Self::FragmentDuplicated { fragment, .. } => {
                write!(f, "fragment {} is defined twice", fragment)
            }
            Self::InputFieldDuplicated { field, .. } => {
                write!(f, "input field {} is given twice", field)
            }
            Self::MissingOperation => f.write_str("document does not contain an operation"),
            Self::RecursionLimitExceeded { .. } => f.write_str("recursion limit exceeded."),
            Self::TooManyNestedSelections { .. } => {
                f.write_str("selection sets are nested too deep.")
            }
            Self::TooManyItems { .. } => f.write_str("the document has too many items"),
        }
    }
}

impl std::error::Error for Error {}

impl Display for SyntaxError {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Unexpected { expected, found } => {
                write!(f, "expected {expected}, found ")?;
                return match found {
                    Some(found) => write!(f, "{found:?}"),
                    None => f.write_str("the end of the document"),
                };
            }
            Self::ReservedName => "this name is reserved",
            Self::InvalidNumber => "invalid number",
            Self::NumberOutOfRange => "number out of range",
            Self::UnterminatedString => "string without an end",
            Self::UnterminatedBlockString => "block string without an end",
            Self::InvalidEscape => "invalid escape in a string",
        })
    }
}

impl std::error::Error for SyntaxError {}

impl Display for Expected {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::ExecutableDefinition => "an operation or a fragment",
            Self::TypeSystemDefinition => "a definition",
            Self::DescribedDefinition => "the definition of a type, a directive or the schema",
            Self::ExtendedDefinition => "`schema`, `directive` or a kind of type",
            Self::Extension => "something to extend with",
            Self::Selection => "a selection",
            Self::Name => "a name",
            Self::Type => "a type",
            Self::Value => "a value",
            Self::ConstValue => "a value without variables",
            Self::OperationType => "`query`, `mutation` or `subscription`",
            Self::DirectiveLocation => "a directive location",
            Self::End => "nothing more",
            Self::Punctuator(punctuator) => return write!(f, "`{punctuator}`"),
            Self::Keyword(keyword) => return write!(f, "`{keyword}`"),
        })
    }
}

/// An alias for `Result<T, Error>`.
pub type Result<T> = std::result::Result<T, Error>;

/// An iterator over the positions inside an error.
///
/// Constructed from the `Error::positions` function.
#[derive(Debug, Clone)]
pub struct ErrorPositions(Option<Pos>, Option<Pos>);

impl Iterator for ErrorPositions {
    type Item = Pos;

    fn next(&mut self) -> Option<Self::Item> {
        self.0.take().or_else(|| self.1.take())
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let len = self.len();
        (len, Some(len))
    }
}

impl DoubleEndedIterator for ErrorPositions {
    fn next_back(&mut self) -> Option<Self::Item> {
        self.1.take().or_else(|| self.0.take())
    }
}

impl std::iter::FusedIterator for ErrorPositions {}

impl ExactSizeIterator for ErrorPositions {
    fn len(&self) -> usize {
        usize::from(self.0.is_some()) + usize::from(self.1.is_some())
    }
}

impl Serialize for ErrorPositions {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serializer.collect_seq(self.clone())
    }
}
