use std::{
    borrow::Cow,
    fmt::{self, Display, Formatter},
};

use graphql_turbo_value::json;

/// The parameters of a request that are in the query of its URL.
#[derive(Debug, Default, PartialEq)]
pub(super) struct Parameters {
    pub(super) query: Option<String>,
    pub(super) operation_name: Option<String>,
    pub(super) variables: Option<String>,
    pub(super) extensions: Option<String>,
}

/// What is wrong with the parameters of a request.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum ParameterError {
    /// The parameter is there more than once.
    Duplicate(&'static str),
    /// The parameter has to be there, and is not.
    Missing(&'static str),
    /// The value of the parameter is not the JSON it has to be.
    Invalid(&'static str, json::Error),
}

impl Display for ParameterError {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Duplicate(name) => {
                write!(f, "the parameter `{name}` is there more than once")
            }
            Self::Missing(name) => write!(f, "the parameter `{name}` is missing"),
            Self::Invalid(name, err) => write!(f, "the parameter `{name}` is invalid: {err}"),
        }
    }
}

impl std::error::Error for ParameterError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Duplicate(_) | Self::Missing(_) => None,
            Self::Invalid(_, err) => Some(err),
        }
    }
}

impl Parameters {
    /// Reads `application/x-www-form-urlencoded` text. Parameters with other
    /// names are left out.
    pub(super) fn parse(input: &str) -> Result<Self, ParameterError> {
        let mut parameters = Self::default();
        for pair in input.split('&') {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            let (name, slot) = match &*decode(name) {
                "query" => ("query", &mut parameters.query),
                "operationName" | "operation_name" => {
                    ("operationName", &mut parameters.operation_name)
                }
                "variables" => ("variables", &mut parameters.variables),
                "extensions" => ("extensions", &mut parameters.extensions),
                _ => continue,
            };
            if slot.replace(decode(value).into_owned()).is_some() {
                return Err(ParameterError::Duplicate(name));
            }
        }
        Ok(parameters)
    }
}

/// Replaces `+` and percent-encoded bytes. A `%` without two digits after it
/// stands for itself, and bytes that are not UTF-8 are replaced.
fn decode(text: &str) -> Cow<'_, str> {
    if !text.contains(['+', '%']) {
        return Cow::Borrowed(text);
    }
    let digit = |byte: Option<&u8>| char::from(*byte?).to_digit(16);
    let mut bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    while let Some((&byte, rest)) = bytes.split_first() {
        bytes = rest;
        decoded.push(match byte {
            b'+' => b' ',
            b'%' => match (digit(rest.first()), digit(rest.get(1))) {
                (Some(high), Some(low)) => {
                    bytes = rest.get(2..).unwrap_or_default();
                    // Two hexadecimal digits are a byte.
                    (high << 4 | low) as u8
                }
                _ => byte,
            },
            _ => byte,
        });
    }
    Cow::Owned(match String::from_utf8(decoded) {
        Ok(text) => text,
        Err(err) => String::from_utf8_lossy(err.as_bytes()).into_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_decode() {
        for (text, decoded) in [
            ("", ""),
            ("a.b", "a.b"),
            ("a+b%20c", "a b c"),
            ("%7Ba%7d%2B", "{a}+"),
            ("%C3%A9 \u{e9}", "\u{e9} \u{e9}"),
            ("%", "%"),
            ("%4", "%4"),
            ("%%41", "%A"),
            ("%g1%1g", "%g1%1g"),
            ("%+1", "% 1"),
            ("%\u{e9}", "%\u{e9}"),
            ("a%FFb", "a\u{fffd}b"),
        ] {
            assert_eq!(decode(text), decoded, "{text}");
        }
    }

    #[test]
    fn test_parameters() {
        assert_eq!(Parameters::parse(""), Ok(Parameters::default()));
        let some = |text: &str| Some(text.to_string());
        assert_eq!(
            Parameters::parse("&%71uery=a%3Db=c&x=1&x=2&variables&operationName=o&"),
            Ok(Parameters {
                query: some("a=b=c"),
                operation_name: some("o"),
                variables: some(""),
                extensions: None,
            })
        );
        assert_eq!(
            Parameters::parse("query=a&query=b"),
            Err(ParameterError::Duplicate("query"))
        );
        assert_eq!(
            Parameters::parse("operation_name=a&operationName=b"),
            Err(ParameterError::Duplicate("operationName"))
        );
    }
}
