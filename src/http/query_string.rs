// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{
    borrow::Cow,
    fmt::{self, Display, Formatter},
};

use graphql_turbo_value::json;

use crate::hex;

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
    /// names are left out. One that need not be there is not, if it is empty.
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
        // GraphQL over HTTP takes these for the same.
        for optional in [
            &mut parameters.operation_name,
            &mut parameters.variables,
            &mut parameters.extensions,
        ] {
            optional.take_if(|value| value.is_empty());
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
            [b'%', high, low, rest @ ..] if let Some(byte) = hex::byte([*high, *low]) => {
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

/// Where the first `+` or `%` is.
///
/// Most text up to one is short. Where it is not, as in a hash, a block of bytes is
/// looked at with a few instructions.
fn escape(bytes: &[u8]) -> Option<usize> {
    let is_escape = |byte: &u8| matches!(byte, b'+' | b'%');
    let (start, rest) = bytes.split_at_checked(16).unwrap_or((bytes, &[]));
    if let Some(at) = start.iter().position(is_escape) {
        return Some(at);
    }
    let blocks = rest.as_chunks::<16>().0.iter();
    let is_plain = |block: &&[u8; 16]| !block.iter().fold(false, |any, byte| any | is_escape(byte));
    let plain = start.len() + 16 * blocks.take_while(is_plain).count();
    let at = bytes[plain..].iter().position(is_escape)?;
    Some(plain + at)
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
            ("0123456789abcdef", "0123456789abcdef"),
            ("0123456789abcde+", "0123456789abcde "),
            (
                "0123456789abcdef0123456789abcdef%22012+",
                "0123456789abcdef0123456789abcdef\"012 ",
            ),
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
                variables: None,
                extensions: None,
            })
        );
        assert_eq!(
            Parameters::parse("query=&variables=&extensions=&operationName="),
            Ok(Parameters {
                query: Some(""),
                ..Parameters::default()
            })
        );
        assert_eq!(
            Parameters::parse("variables=&variables=%7B%7D"),
            Err(ParameterError::Duplicate("variables"))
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
