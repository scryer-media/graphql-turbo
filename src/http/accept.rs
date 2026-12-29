// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::fmt;

use super::{RequestOptions, ResponseFormat};
use crate::{ParseRequestError, Response};

/// Decides from the header `Accept` which content type the response has.
///
/// `accept` has the values of the header, one for each time that it is there. A
/// type with a more specific range takes its weight from that range, and one with
/// the weight 0 is not accepted. The type with the higher weight is taken. If both
/// have the same one, it is `application/graphql-response+json` if the client
/// names that type, and otherwise `application/json`: a client that takes
/// anything does not say that it knows the newer type. That is also what a request
/// without the header gets. [`ResponseFormat`] says what is different for errors.
///
/// # Errors
///
/// [`ParseRequestError::NotAcceptable`] if the client accepts neither type. If it
/// accepts the parts of a `multipart/mixed` response, or if
/// [`RequestOptions::accept_check`] is off, then what is not such a response is
/// sent as `application/graphql-response+json`.
pub fn response_format<'a>(
    accept: impl IntoIterator<Item = &'a str>,
    opts: &RequestOptions,
) -> Result<ResponseFormat, ParseRequestError> {
    decide(&mut accept.into_iter(), opts)
}

fn decide(
    accept: &mut dyn Iterator<Item = &str>,
    opts: &RequestOptions,
) -> Result<ResponseFormat, ParseRequestError> {
    let mut wanted = Wanted::default();
    accept.for_each(|value| wanted.read(value));
    let Wanted {
        mut graphql,
        mut json,
        mixed,
        ranges,
    } = wanted;
    if ranges == 0 {
        graphql.weight = 1;
        json.weight = 1;
    }
    if graphql.weight == 0 && json.weight == 0 {
        return if mixed.weight > 0 || !opts.accept_check {
            Ok(ResponseFormat::GraphqlResponse)
        } else {
            Err(ParseRequestError::NotAcceptable)
        };
    }
    let named = graphql.specificity == Specificity::Named;
    Ok(
        if graphql.weight > json.weight || (graphql.weight == json.weight && named) {
            ResponseFormat::GraphqlResponse
        } else if opts.legacy_status {
            ResponseFormat::LegacyJson
        } else if graphql.weight == 0 {
            ResponseFormat::JsonOnly
        } else {
            ResponseFormat::Json
        },
    )
}

/// How much a client wants each of the types that a response can have. It reads the
/// values of the header `Accept`, one after the other.
#[derive(Debug, Default)]
pub(super) struct Wanted {
    graphql: Weight,
    json: Weight,
    /// The parts of a `multipart/mixed` body.
    mixed: Weight,
    /// How many ranges there were.
    ranges: usize,
}

impl Wanted {
    pub(super) fn read(&mut self, accept: &str) {
        for range in split(accept, b',') {
            let place = self.ranges;
            self.ranges += 1;
            let Some(Range {
                name,
                weight,
                is_events,
            }) = parse_range(range)
            else {
                continue;
            };
            self.graphql
                .read(name, "application", "graphql-response+json", weight, place);
            self.json.read(name, "application", "json", weight, place);
            // A client that takes anything does not say that it knows these.
            if is_events && name.0 != "*" && name.1 != "*" {
                self.mixed.read(name, "multipart", "mixed", weight, place);
            }
        }
    }

    /// Whether parts are wanted more than any type of JSON, or as much and are named
    /// first.
    pub(super) fn is_mixed(&self) -> bool {
        let mixed = &self.mixed;
        mixed.weight > 0
            && [&self.graphql, &self.json].into_iter().all(|json| {
                mixed.weight > json.weight
                    || (mixed.weight == json.weight
                        && (json.specificity < Specificity::Named || mixed.place < json.place))
            })
    }
}

/// How exactly a range names a type. A later one goes before an earlier one.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Specificity {
    #[default]
    None,
    AnyType,
    AnySubtype,
    Named,
}

/// How much a client wants a type.
#[derive(Debug, Default)]
struct Weight {
    specificity: Specificity,
    /// In thousandths.
    weight: u16,
    /// Which one of the ranges gave it.
    place: usize,
}

impl Weight {
    fn read(&mut self, range: (&str, &str), kind: &str, subtype: &str, weight: u16, place: usize) {
        let specificity = match range {
            ("*", "*") => Specificity::AnyType,
            (range, "*") if range.eq_ignore_ascii_case(kind) => Specificity::AnySubtype,
            (range, sub)
                if range.eq_ignore_ascii_case(kind) && sub.eq_ignore_ascii_case(subtype) =>
            {
                Specificity::Named
            }
            _ => return,
        };
        // Of ranges that are as exact, the first one with the highest weight counts.
        if (specificity, weight) > (self.specificity, self.weight) {
            *self = Self {
                specificity,
                weight,
                place,
            };
        }
    }
}

/// A range such as `application/*;q=0.5`.
struct Range<'a> {
    name: (&'a str, &'a str),
    /// In thousandths.
    weight: u16,
    /// Whether it has the parameters of the protocol for subscriptions in parts.
    is_events: bool,
}

/// `None` if the range is malformed or asks for another charset than UTF-8.
fn parse_range(range: &str) -> Option<Range<'_>> {
    let mut parts = split(range, b';');
    let name = parts.next()?.split_once('/')?;
    let mut weight = 1_000;
    let mut has_boundary = false;
    let mut has_version = false;
    for parameter in parts {
        let (name, value) = parameter.split_once('=')?;
        let value = value.trim_matches('"');
        if name.eq_ignore_ascii_case("q") {
            weight = parse_weight(value)?;
        } else if name.eq_ignore_ascii_case("charset") && !value.eq_ignore_ascii_case("utf-8") {
            return None;
        } else if name.eq_ignore_ascii_case("boundary") {
            has_boundary = value == "graphql";
        } else if name.eq_ignore_ascii_case("subscriptionSpec") {
            has_version = value == "1.0";
        }
    }
    Some(Range {
        name,
        weight,
        is_events: has_boundary && has_version,
    })
}

/// Reads a weight from 0 to 1 with up to three decimals, in thousandths.
fn parse_weight(value: &str) -> Option<u16> {
    let (whole, decimals) = value.split_once('.').unwrap_or((value, ""));
    if decimals.len() > 3 || !decimals.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let digits = decimals.bytes().chain([b'0'; 3]).take(3);
    let thousandths = digits.fold(0, |sum, digit| sum * 10 + u16::from(digit - b'0'));
    match whole {
        "0" => Some(thousandths),
        "1" if thousandths == 0 => Some(1_000),
        _ => None,
    }
}

/// Whether the byte is in the text. It goes over all of it, many bytes at once.
fn has(text: &str, byte: u8) -> bool {
    text.bytes().fold(false, |has, it| has | (it == byte))
}

/// The trimmed parts between the separators that are not in quotes, without the
/// empty ones.
fn split(text: &str, separator: u8) -> impl Iterator<Item = &str> {
    let mut rest = Some(text);
    let quotes = has(text, b'"');
    std::iter::from_fn(move || {
        while let Some(text) = rest {
            let part = match end(text, separator, quotes) {
                Some(end) => {
                    rest = Some(&text[end + 1..]);
                    &text[..end]
                }
                None => {
                    rest = None;
                    text
                }
            };
            let part = part.trim();
            if !part.is_empty() {
                return Some(part);
            }
        }
        None
    })
}

fn end(text: &str, separator: u8, quotes: bool) -> Option<usize> {
    if !quotes {
        return text.bytes().position(|byte| byte == separator);
    }
    let mut quoted = false;
    let mut escaped = false;
    text.bytes().position(|byte| {
        if escaped {
            escaped = false;
        } else if quoted && byte == b'\\' {
            escaped = true;
        } else if byte == b'"' {
            quoted = !quoted;
        } else {
            return !quoted && byte == separator;
        }
        false
    })
}

/// Why an HTTP request is refused, and the content type to say so in.
#[derive(Debug)]
#[non_exhaustive]
pub struct RequestRefusal {
    /// What is wrong with the request.
    pub error: ParseRequestError,
    /// The content type of the response.
    pub format: ResponseFormat,
}

impl RequestRefusal {
    /// The response to the request. See [`ParseRequestError::to_response`].
    #[must_use]
    pub fn to_response(&self) -> Response {
        self.error.to_response(self.format)
    }
}

impl fmt::Display for RequestRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.error.fmt(f)
    }
}

impl std::error::Error for RequestRefusal {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.error.source()
    }
}

/// The client is one that takes `application/graphql-response+json`.
impl From<ParseRequestError> for RequestRefusal {
    fn from(error: ParseRequestError) -> Self {
        Self {
            error,
            format: ResponseFormat::GraphqlResponse,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::format::{self, GRAPHQL_RESPONSE};

    const GRAPHQL: Option<ResponseFormat> = Some(ResponseFormat::GraphqlResponse);
    const JSON: Option<ResponseFormat> = Some(ResponseFormat::Json);
    const JSON_ONLY: Option<ResponseFormat> = Some(ResponseFormat::JsonOnly);

    fn format(accept: &[&str]) -> Option<ResponseFormat> {
        match response_format(accept.iter().copied(), &RequestOptions::default()) {
            Ok(format) => Some(format),
            Err(ParseRequestError::NotAcceptable) => None,
            Err(err) => panic!("{err}"),
        }
    }

    #[test]
    fn the_client_decides_on_the_content_type() {
        for (accept, expected) in [
            ("", JSON),
            (" , ", JSON),
            ("application/json", JSON_ONLY),
            ("application/graphql-response+json", GRAPHQL),
            ("Application/GraphQL-Response+JSON", GRAPHQL),
            ("application/graphql-response+json; charset=utf-8", GRAPHQL),
            (
                r#"application/graphql-response+json;charset="UTF-8""#,
                GRAPHQL,
            ),
            (
                "application/graphql-response+json; charset=iso-8859-1",
                None,
            ),
            // The same weight.
            (
                "application/json, application/graphql-response+json",
                GRAPHQL,
            ),
            ("application/graphql-response+json, */*", GRAPHQL),
            // The weights decide.
            (
                "application/graphql-response+json, application/json;q=0.9",
                GRAPHQL,
            ),
            (
                "application/graphql-response+json;q=0.9, application/json",
                JSON,
            ),
            ("application/graphql-response+json;q=0.1, */*", JSON),
            ("application/json;q=0.1, */*;q=0.2", GRAPHQL),
            ("application/json;q=0.001", JSON_ONLY),
            // Wildcards.
            ("*/*", JSON),
            ("application/*", JSON),
            ("text/html,application/xml;q=0.9,*/*;q=0.8", JSON),
            ("*/*, application/json;q=0", GRAPHQL),
            ("application/*;q=0, application/json", JSON_ONLY),
            ("*/*, application/graphql-response+json;q=0", JSON_ONLY),
            // Neither is accepted.
            ("text/html", None),
            ("text/*", None),
            ("application/json;q=0", None),
            ("application/json;q=0.000, text/html", None),
            ("*/*;q=0", None),
            // Quotes.
            (r#"text/html;a=", application/json""#, None),
            (r#"text/html;a="\", application/json", */*"#, JSON),
            // Malformed parts are left out.
            ("json", None),
            ("application/json;q=2", None),
            ("application/json;q=nan", None),
            ("application/json;q", None),
            ("application/json;q=0.1234, */*", JSON),
        ] {
            assert_eq!(format(&[accept]), expected, "{accept}");
        }
        assert_eq!(format(&[]), JSON);
        assert_eq!(
            format(&["text/html", "application/graphql-response+json"]),
            GRAPHQL
        );
    }

    #[test]
    fn a_client_can_ask_for_what_is_not_a_response_of_json() {
        let mixed = "multipart/mixed; boundary=graphql; subscriptionSpec=1.0";
        assert_eq!(format(&[mixed]), GRAPHQL);
        assert_eq!(format(&["text/html", mixed]), GRAPHQL);
        assert_eq!(format(&[&format!("{mixed};q=0")]), None);
        let off = RequestOptions::default().accept_check(false);
        assert_eq!(
            response_format(["text/event-stream"], &off).ok(),
            Some(ResponseFormat::GraphqlResponse)
        );
        assert_eq!(response_format(["application/json"], &off).ok(), JSON_ONLY);
    }

    #[test]
    fn a_server_can_keep_the_old_status() {
        let legacy = RequestOptions::default().legacy_status(true);
        for (accept, expected) in [
            ("application/json", Some(ResponseFormat::LegacyJson)),
            ("*/*", Some(ResponseFormat::LegacyJson)),
            ("", Some(ResponseFormat::LegacyJson)),
            ("application/graphql-response+json", GRAPHQL),
            ("text/html", None),
        ] {
            assert_eq!(
                response_format([accept], &legacy).ok(),
                expected,
                "{accept}"
            );
        }
    }

    #[test]
    fn the_type_of_an_error_is_the_newer_one_where_it_is_accepted() {
        for (format, ok, error) in [
            (
                ResponseFormat::GraphqlResponse,
                GRAPHQL_RESPONSE,
                GRAPHQL_RESPONSE,
            ),
            (ResponseFormat::Json, format::JSON, GRAPHQL_RESPONSE),
            (ResponseFormat::JsonOnly, format::JSON, format::JSON),
            (ResponseFormat::LegacyJson, format::JSON, format::JSON),
        ] {
            assert_eq!(format.content_type(http::StatusCode::OK), ok);
            for status in [
                http::StatusCode::BAD_REQUEST,
                http::StatusCode::UNPROCESSABLE_ENTITY,
                http::StatusCode::INTERNAL_SERVER_ERROR,
            ] {
                assert_eq!(format.content_type(status), error, "{format:?}");
            }
        }
    }
}
