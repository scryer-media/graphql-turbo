use std::{
    borrow::Cow,
    fmt::{self, Display, Formatter},
};

use graphql_turbo_value::json;

/// The parameters of a request that are in the query of its URL, as they are
/// there: [`decode`] gives their values.
#[derive(Debug, Default, PartialEq)]
pub(super) struct Parameters<'a> {
    pub(super) query: Option<&'a str>,
    pub(super) operation_name: Option<&'a str>,
    pub(super) variables: Option<&'a str>,
    pub(super) extensions: Option<&'a str>,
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

impl<'a> Parameters<'a> {
    /// Reads `application/x-www-form-urlencoded` text. Parameters with other
    /// names are left out.
    pub(super) fn parse(input: &'a str) -> Result<Self, ParameterError> {
        let mut parameters = Self::default();
        for pair in input.split('&') {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            let (name, slot) = match decode(name, &mut Vec::new()).as_ref() {
                "query" => ("query", &mut parameters.query),
                "operationName" | "operation_name" => {
                    ("operationName", &mut parameters.operation_name)
                }
                "variables" => ("variables", &mut parameters.variables),
                "extensions" => ("extensions", &mut parameters.extensions),
                _ => continue,
            };
            if slot.replace(value).is_some() {
                return Err(ParameterError::Duplicate(name));
            }
        }
        Ok(parameters)
    }
}

/// Replaces `+` and percent-encoded bytes. A `%` without two digits after it
/// stands for itself, and bytes that are not UTF-8 are replaced.
///
/// The result is in `decoded` if it differs from the text, so that several values
/// can use the same memory one after the other.
pub(super) fn decode<'a>(text: &'a str, decoded: &'a mut Vec<u8>) -> Cow<'a, str> {
    let mut bytes = text.as_bytes();
    let escape = |bytes: &[u8]| bytes.iter().position(|byte| matches!(byte, b'+' | b'%'));
    let Some(mut plain) = escape(bytes) else {
        return Cow::Borrowed(text);
    };
    decoded.clear();
    decoded.reserve(bytes.len());
    loop {
        let (run, rest) = bytes.split_at(plain);
        decoded.extend_from_slice(run);
        bytes = match rest {
            [] => break,
            [b'%', high, low, rest @ ..] if let Some(byte) = byte_of(*high, *low) => {
                decoded.push(byte);
                rest
            }
            [byte, rest @ ..] => {
                decoded.push(if *byte == b'+' { b' ' } else { *byte });
                rest
            }
        };
        plain = escape(bytes).unwrap_or(bytes.len());
    }
    match std::str::from_utf8(decoded) {
        Ok(text) => Cow::Borrowed(text),
        Err(_) => String::from_utf8_lossy(decoded),
    }
}

/// What two hexadecimal digits stand for.
fn byte_of(high: u8, low: u8) -> Option<u8> {
    let digit = |digit: u8| match digit {
        b'0'..=b'9' => Some(digit - b'0'),
        b'a'..=b'f' => Some(digit - b'a' + 10),
        b'A'..=b'F' => Some(digit - b'A' + 10),
        _ => None,
    };
    Some(digit(high)? << 4 | digit(low)?)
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
            assert_eq!(decode(text, &mut Vec::new()), decoded, "{text}");
        }
    }

    #[test]
    fn test_parameters() {
        assert_eq!(Parameters::parse(""), Ok(Parameters::default()));
        assert_eq!(
            Parameters::parse("&%71uery=a%3Db=c&x=1&x=2&variables&operationName=o&"),
            Ok(Parameters {
                query: Some("a%3Db=c"),
                operation_name: Some("o"),
                variables: Some(""),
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
