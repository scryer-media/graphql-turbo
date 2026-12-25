use std::{
    borrow::Cow,
    fmt::{self, Display, Formatter},
    sync::OnceLock,
};

use regex::Regex;

use super::{Message, Text, refuse};
use crate::{ErrorCode, InputType, InputValueError, error::InputErrorParts};

/// A regular expression that is compiled once.
///
/// The `regex` validator makes one for each place it is written in. For a scalar
/// of a dynamic schema, [`compile`](Self::compile) one before the schema is built.
///
/// # Examples
///
/// ```
/// use graphql_turbo::{Value, dynamic, validators::Pattern};
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let digits = Pattern::compile("^[0-9]{5}$")?;
/// let zip = dynamic::Scalar::new("Zip").validator(move |value| match value {
///     Value::String(text) if digits.is_match(text) => Ok(()),
///     _ => Err("expected five digits"),
/// });
/// # Ok(())
/// # }
/// ```
#[derive(Debug)]
pub struct Pattern {
    text: Cow<'static, str>,
    compiled: OnceLock<Result<Regex, PatternError>>,
}

impl Pattern {
    /// Compiles the pattern when it is first used.
    ///
    /// The macros use it, where the check of the schema refuses a pattern that is
    /// not valid. One that nothing checked matches no text.
    #[must_use]
    pub const fn new(pattern: &'static str) -> Self {
        Self {
            text: Cow::Borrowed(pattern),
            compiled: OnceLock::new(),
        }
    }

    /// Compiles the pattern now.
    ///
    /// # Errors
    ///
    /// If it is not a regular expression that the crate `regex` takes.
    pub fn compile(pattern: impl Into<Cow<'static, str>>) -> Result<Self, PatternError> {
        let text = pattern.into();
        let regex = compile(&text)?;
        Ok(Self {
            text,
            compiled: OnceLock::from(Ok(regex)),
        })
    }

    /// The pattern as text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// Whether it matches a part of `text`. A pattern for all of it begins with
    /// `^` and ends with `$`.
    #[must_use]
    pub fn is_match(&self, text: &str) -> bool {
        self.get().is_ok_and(|regex| regex.is_match(text))
    }

    fn get(&self) -> Result<&Regex, &PatternError> {
        self.compiled.get_or_init(|| compile(&self.text)).as_ref()
    }

    fn check(&self, text: &str, type_name: super::TypeName) -> Result<(), Box<InputErrorParts>> {
        let pattern = self.as_str();
        match self.get() {
            Ok(regex) if regex.is_match(text) => Ok(()),
            Ok(_) => Err(refuse(
                type_name,
                ErrorCode::ValuePatternMismatch,
                Message::Without(&format_args!(
                    "value doesn't match expected format '{pattern}'"
                )),
                [("pattern", pattern.into())],
            )),
            Err(err) => Err(refuse(
                type_name,
                ErrorCode::InternalServerError,
                Message::Without(&format_args!("the pattern '{pattern}' is not valid{err}")),
                [],
            )),
        }
    }
}

pub(crate) fn compile(pattern: &str) -> Result<Regex, PatternError> {
    Regex::new(pattern).map_err(|err| PatternError::of(pattern, &err))
}

/// Why a pattern cannot be used.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct PatternError {
    /// What kind of error it is.
    pub kind: PatternErrorKind,
    /// The byte of the pattern where the error is, if it is in one place.
    pub offset: Option<usize>,
    /// What the crate `regex` says about it, for people.
    pub message: String,
}

/// The kind of a [`PatternError`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum PatternErrorKind {
    /// It is not a regular expression.
    Syntax,
    /// It takes more memory than the crate `regex` allows for one pattern.
    TooLarge,
    /// Another one, which a newer version of the crate `regex` has.
    Other,
}

impl PatternError {
    fn of(pattern: &str, err: &regex::Error) -> Self {
        let (kind, syntax) = match err {
            // It has the place in its text only, so the parser is asked again.
            regex::Error::Syntax(_) => (
                PatternErrorKind::Syntax,
                match regex_syntax::parse(pattern) {
                    Err(regex_syntax::Error::Parse(err)) => {
                        Some((err.span().start.offset, err.kind().to_string()))
                    }
                    Err(regex_syntax::Error::Translate(err)) => {
                        Some((err.span().start.offset, err.kind().to_string()))
                    }
                    _ => None,
                },
            ),
            regex::Error::CompiledTooBig(_) => (PatternErrorKind::TooLarge, None),
            _ => (PatternErrorKind::Other, None),
        };
        match syntax {
            Some((offset, message)) => Self {
                kind,
                offset: Some(offset),
                message,
            },
            None => Self {
                kind,
                offset: None,
                message: err.to_string(),
            },
        }
    }
}

/// ` at byte 3: unclosed group`, to go on with after the pattern.
impl Display for PatternError {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        if let Some(offset) = self.offset {
            write!(f, " at byte {offset}")?;
        }
        write!(f, ": {}", self.message)
    }
}

impl std::error::Error for PatternError {}

/// Checks that a string has a part that matches `pattern`.
///
/// # Errors
///
/// [`ErrorCode::ValuePatternMismatch`] if it does not.
pub fn regex<T: Text + ?Sized>(
    value: &T,
    pattern: &Pattern,
) -> Result<(), InputValueError<T::Input>> {
    pattern
        .check(value.text(), T::Input::type_name)
        .map_err(InputValueError::from_parts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_part_of_the_text_is_enough() {
        let digits = Pattern::new("[0-9]+");
        assert!(regex(&"123".to_string(), &digits).is_ok());
        assert!(regex(&"abc123xyz".to_string(), &digits).is_ok());
        assert!(regex(&"abc".to_string(), &digits).is_err());
        let whole = Pattern::new("^[0-9]+$");
        assert!(regex(&"abc123xyz".to_string(), &whole).is_err());
    }

    #[test]
    fn says_where_a_pattern_is_wrong() {
        for (pattern, kind, offset) in [
            ("(", PatternErrorKind::Syntax, Some(0)),
            ("[a-z]+)", PatternErrorKind::Syntax, Some(6)),
            (r"\p{Nothing}", PatternErrorKind::Syntax, Some(0)),
            ("(a{1000}){1000}", PatternErrorKind::TooLarge, None),
        ] {
            let err = Pattern::compile(pattern).expect_err(pattern);
            assert_eq!((err.kind, err.offset), (kind, offset), "{pattern}: {err}");
            assert!(
                !err.message.is_empty() && !err.message.contains('\n'),
                "{err}"
            );
        }
    }

    #[test]
    fn a_wrong_pattern_that_nothing_checked_is_no_fault_of_the_client() {
        let pattern = Pattern::new("(");
        assert!(!pattern.is_match("("));
        let err = regex(&"(".to_string(), &pattern)
            .expect_err("it matches nothing")
            .into_server_error(crate::Pos::default());
        assert_eq!(err.code, Some(ErrorCode::InternalServerError));
    }
}
