// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use email_address::{Error, Options};
use graphql_turbo::{InputValueError, InputValueResult, JsonWriter, Scalar, ScalarType, Value};

/// An email address, read as [`email_address`] does. A name in front of it, as in
/// `Joe <joe@example.com>`, is refused.
///
/// This is wider than what an `<input type="email">` accepts: letters that are not
/// ASCII, a quoted name such as `"joe smith"@example.com`, a domain without a dot
/// such as `joe@localhost`, and an address in place of a domain such as
/// `joe@[127.0.0.1]`.
///
/// ```ignore
/// async fn handler(&self, EmailAddress(email): EmailAddress) {
/// }
/// ```
#[cfg_attr(docsrs, doc(cfg(feature = "email-address")))]
pub struct EmailAddress(pub email_address::EmailAddress);

#[Scalar(
    name = "EmailAddress",
    specified_by_url = "https://datatracker.ietf.org/doc/html/rfc5322#section-3.4.1"
)]
/// An email address, as in RFC 5322, without comments and line breaks. It may have
/// characters that are not ASCII.
impl ScalarType for EmailAddress {
    fn parse(value: Value) -> InputValueResult<Self> {
        match &value {
            Value::String(text) => match email_address::EmailAddress::parse_with_options(
                text,
                Options::default().without_display_text(),
            ) {
                Ok(address) => Ok(Self(address)),
                Err(err) => {
                    Err(InputValueError::custom(&err).with_extension("reason", reason(&err)))
                }
            },
            _ => Err(InputValueError::expected_type(value)),
        }
    }

    fn to_value(&self) -> Value {
        Value::String(self.0.as_str().to_owned())
    }

    fn write_json(&self, out: &mut JsonWriter) {
        out.string(self.0.as_str());
    }
}

/// What is wrong with an address, for a program.
fn reason(err: &Error) -> &'static str {
    match err {
        Error::InvalidCharacter => "INVALID_CHARACTER",
        Error::MissingSeparator => "MISSING_SEPARATOR",
        Error::LocalPartEmpty => "LOCAL_PART_EMPTY",
        Error::LocalPartTooLong => "LOCAL_PART_TOO_LONG",
        Error::DomainEmpty => "DOMAIN_EMPTY",
        Error::DomainTooLong => "DOMAIN_TOO_LONG",
        Error::SubDomainEmpty => "SUB_DOMAIN_EMPTY",
        Error::SubDomainTooLong => "SUB_DOMAIN_TOO_LONG",
        Error::DomainTooFew => "DOMAIN_TOO_FEW",
        Error::DomainInvalidSeparator => "DOMAIN_INVALID_SEPARATOR",
        Error::UnbalancedQuotes => "UNBALANCED_QUOTES",
        Error::InvalidComment => "INVALID_COMMENT",
        Error::InvalidIPAddress => "INVALID_IP_ADDRESS",
        Error::UnsupportedDomainLiteral => "UNSUPPORTED_DOMAIN_LITERAL",
        Error::UnsupportedDisplayName => "UNSUPPORTED_DISPLAY_NAME",
        Error::MissingDisplayName => "MISSING_DISPLAY_NAME",
        Error::MissingEndBracket => "MISSING_END_BRACKET",
    }
}

#[cfg(test)]
mod test {
    use super::*;

    fn email(email: &str) -> Result<EmailAddress, InputValueError<EmailAddress>> {
        EmailAddress::parse(Value::String(email.into()))
    }

    #[test]
    fn test_email() {
        assert!(email("joe@example.com").is_ok());
        assert!(email("joe.test@example.com").is_ok());
        assert!(email("email@example-one.com").is_ok());
        assert!(email("1234567890@example.com").is_ok());

        assert!(email("plainaddress").is_err());
        assert!(email("@example.com").is_err());
        assert!(email("email.example.com").is_err());
    }

    #[test]
    fn what_the_documentation_says_is_accepted() {
        for text in [
            "j\u{f6}rg@b\u{fc}cher.example",
            r#""joe smith"@example.com"#,
            "joe@[127.0.0.1]",
            "joe@localhost",
        ] {
            let Ok(address) = email(text) else {
                panic!("{text} is refused");
            };
            assert_eq!(address.to_value(), Value::from(text));
            let mut out = JsonWriter::default();
            address.write_json(&mut out);
            assert_eq!(out.finish(), Value::from(text));
        }
        for text in [
            "joe(home)@example.com",
            "joe @example.com",
            "joe@example.com\n",
            "Joe <joe@example.com>",
            "<joe@example.com>",
        ] {
            assert!(email(text).is_err(), "{text}");
        }
    }

    #[test]
    fn an_error_has_a_reason() {
        let long = format!("{}@example.com", "a".repeat(65));
        for (text, expected) in [
            ("joe.example.com", "MISSING_SEPARATOR"),
            ("@example.com", "LOCAL_PART_EMPTY"),
            (&long, "LOCAL_PART_TOO_LONG"),
            ("joe@example..com", "SUB_DOMAIN_EMPTY"),
            ("Joe <joe@example.com>", "UNSUPPORTED_DISPLAY_NAME"),
        ] {
            let Err(err) = email(text) else {
                panic!("{text} is accepted");
            };
            let err = err.into_server_error(Default::default());
            let found = err.extensions().get("reason");
            assert_eq!(found, Some(&Value::from(expected)), "{text}");
        }
    }
}
